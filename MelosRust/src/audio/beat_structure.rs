use std::collections::VecDeque;

const PEAK_FLOOR: f32 = 0.15;
const BASELINE_WINDOW_S: f32 = 3.0;
const BASELINE_MIN_S: f32 = 2.0;
const DROP_JUMP_RATIO: f32 = 2.0; // +6 dB linear amplitude jump
const DROP_HOLD_RATIO: f32 = 1.75; // +4.9 dB sustained post-drop floor
const DROP_SUSTAIN_S: f32 = 0.35; // ~0.35 s sustained energy before firing
const MIN_DROP_RMS_NORM: f32 = 0.40;
const MIN_DROP_ABS_RMS: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Normal = 0,
    Breakdown = 1,
    Build = 2,
    Drop = 3,
}

struct OnePole {
    att: f32,
    rel: f32,
    v: f32,
}

impl OnePole {
    fn new(att: f32, rel: f32) -> Self {
        Self { att, rel, v: 0.0 }
    }

    fn step(&mut self, x: f32, dt: f32) -> f32 {
        let tau = if x > self.v { self.att } else { self.rel };
        self.v += (x - self.v) * (1.0 - (-dt / tau.max(1e-4)).exp());
        self.v
    }

    fn step_with_tau(&mut self, x: f32, dt: f32, att: f32, rel: f32) -> f32 {
        let tau = if x > self.v { att } else { rel };
        self.v += (x - self.v) * (1.0 - (-dt / tau.max(1e-4)).exp());
        self.v
    }
}

/// Realtime musical structure tracker with mixed-scale input guards,
/// 2–4 s baseline drop detection (+6 dB, sustained ~0.35 s), and smooth slope tracking.
pub struct BeatStructure {
    pub phase: Phase,
    pub calm: f32,
    pub tension: f32,
    pub drop: f32,
    pub drop_event: bool,
    pub drop_strength: f32,
    pub inhale: f32,

    peak_rms: f32,
    peak_bass: f32,
    peak_high: f32,
    fast: OnePole,
    fast_raw: OnePole,
    bass_fast: OnePole,
    bass_fast_raw: OnePole,
    bass_slow_raw: OnePole,
    slow: OnePole,
    long: OnePole,
    hi_slow: OnePole,
    slope_lp: OnePole,
    hist: VecDeque<(f32, f32)>, // (dt, raw_energy)
    hist_dur: f32,
    prev_slow: f32,
    t_in: f32,
    track_time: f32,
    low_t: f32,
    high_t: f32,
    cool: f32,
    drop_confirm_t: f32,
    drop_confirm_base: f32,
    drop_confirm_peak: f32,
}

impl Default for BeatStructure {
    fn default() -> Self {
        Self::new()
    }
}

impl BeatStructure {
    pub fn new() -> Self {
        Self {
            phase: Phase::Normal,
            calm: 0.0,
            tension: 0.0,
            drop: 0.0,
            drop_event: false,
            drop_strength: 0.0,
            inhale: 0.0,
            peak_rms: PEAK_FLOOR,
            peak_bass: PEAK_FLOOR,
            peak_high: PEAK_FLOOR,
            fast: OnePole::new(0.025, 0.22),
            fast_raw: OnePole::new(0.025, 0.22),
            bass_fast: OnePole::new(0.025, 0.22),
            bass_fast_raw: OnePole::new(0.025, 0.22),
            bass_slow_raw: OnePole::new(1.8, 1.8),
            slow: OnePole::new(1.6, 1.6),
            long: OnePole::new(3.0, 18.0),
            hi_slow: OnePole::new(1.2, 1.2),
            slope_lp: OnePole::new(0.18, 0.18),
            hist: VecDeque::with_capacity(256),
            hist_dur: 0.0,
            prev_slow: 0.0,
            t_in: 0.0,
            track_time: 0.0,
            low_t: 0.0,
            high_t: 0.0,
            cool: 0.0,
            drop_confirm_t: 0.0,
            drop_confirm_base: 0.0,
            drop_confirm_peak: 0.0,
        }
    }

    pub fn notify_drop_ahead(&mut self) {
        self.inhale = 1.0;
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Computes a time-weighted linear baseline over the older portion of the 3.0 s
    /// history (excluding the most recent `exclude_recent_s` so the rising edge does
    /// not contaminate its own baseline). Returns `None` until at least `BASELINE_MIN_S`
    /// of baseline history has accumulated.
    fn baseline_raw_energy(&self, exclude_recent_s: f32) -> Option<f32> {
        if self.hist_dur < BASELINE_MIN_S + exclude_recent_s {
            return None;
        }
        let mut back_t = 0.0_f32;
        let mut sum = 0.0_f64;
        let mut dur = 0.0_f64;
        for &(dt, val) in self.hist.iter().rev() {
            if back_t < exclude_recent_s {
                back_t += dt;
                continue;
            }
            sum += val as f64 * dt as f64;
            dur += dt as f64;
        }
        if dur < BASELINE_MIN_S as f64 {
            return None;
        }
        Some((sum / dur) as f32)
    }

    pub fn update(&mut self, dt: f32, rms: f32, bass: f32, high: f32) {
        let d = if dt.is_finite() { dt.clamp(1e-3, 0.1) } else { 0.016 };
        let rms = if rms.is_finite() { rms.clamp(0.0, 100.0) } else { 0.0 };
        let bass_in = if bass.is_finite() { bass.clamp(0.0, 100.0) } else { 0.0 };
        let high_in = if high.is_finite() { high.clamp(0.0, 100.0) } else { 0.0 };
        self.drop_event = false;

        // Guard against mixed log-compressed bands (0..1) paired with linear RMS:
        // when bass/high appear inflated far above quiet linear RMS, softly scale
        // them toward linear loudness so quiet ambient tracks never clip to 1.0.
        let bass_eff = if rms < 0.08 && bass_in > rms * 2.5 {
            let scale = (rms / 0.08).sqrt().clamp(0.0, 1.0);
            (bass_in * scale).min((rms * 2.0).max(0.0))
        } else {
            bass_in
        };
        let high_eff = if rms < 0.08 && high_in > rms * 2.5 {
            let scale = (rms / 0.08).sqrt().clamp(0.0, 1.0);
            (high_in * scale).min((rms * 2.0).max(0.0))
        } else {
            high_in
        };

        let e = 0.65 * rms + 0.35 * bass_eff;
        if e > 0.012 {
            self.track_time += d;
        }

        let decay = (-d / 45.0).exp();
        self.peak_rms = e.max(self.peak_rms * decay).max(PEAK_FLOOR);
        self.peak_bass = bass_eff.max(self.peak_bass * decay).max(PEAK_FLOOR);
        self.peak_high = high_eff.max(self.peak_high * decay).max(PEAK_FLOOR);

        let en = (e / self.peak_rms).clamp(0.0, 1.0);
        let bn = (bass_eff / self.peak_bass).clamp(0.0, 1.0);
        let hn = (high_eff / self.peak_high).clamp(0.0, 1.0);

        let f = self.fast.step(en, d);
        let f_raw = self.fast_raw.step(e, d);
        let bf = self.bass_fast.step(bn, d);
        let bf_raw = self.bass_fast_raw.step(bass_eff, d);
        let bs_raw = self.bass_slow_raw.step(bass_eff, d);
        let sl = self.slow.step(en, d);
        let hs = self.hi_slow.step(hn, d);

        // Always allow `long` to adapt downward slowly during quiet verses so we
        // never get trapped in Breakdown forever.
        if sl > 0.04 {
            match self.phase {
                Phase::Normal | Phase::Drop => {
                    self.long.step_with_tau(en, d, 3.0, 22.0);
                }
                Phase::Breakdown | Phase::Build => {
                    self.long.step_with_tau(en, d, 4.0, 12.0);
                }
            }
        }

        let lg = self.long.v.max(0.15);
        let ratio = sl / lg;

        // Time-accurate rolling 3.0 s linear energy history (immune to dt jitter and
        // peak-follower compression during sudden drops).
        self.hist.push_back((d, e));
        self.hist_dur += d;
        while self.hist_dur > BASELINE_WINDOW_S + 0.5 && self.hist.len() > 1 {
            if let Some((old_dt, _)) = self.hist.pop_front() {
                self.hist_dur -= old_dt;
            }
        }

        let raw_slope = (sl - self.prev_slow) / d;
        self.prev_slow = sl;
        let slope = self.slope_lp.step(raw_slope, d);

        self.t_in += d;
        self.cool = (self.cool - d).max(0.0);
        self.low_t = if ratio < 0.66 { self.low_t + d } else { 0.0 };
        self.high_t = if ratio > 0.85 { self.high_t + d } else { 0.0 };

        let baseline_raw = self.baseline_raw_energy(0.35);

        match self.phase {
            Phase::Normal => {
                let can_try = self.track_time > 3.5 && self.cool == 0.0 && e >= MIN_DROP_ABS_RMS;
                if can_try {
                    if self.drop_confirm_t > 0.0 {
                        // Проверяем мгновенную энергию e, чтобы короткий всплеск (< 0.35 с) не добирал
                        // порог за счёт хвоста сглаженного fast_raw.
                        let sustained = e >= self.drop_confirm_base * DROP_HOLD_RATIO
                            && f_raw >= self.drop_confirm_base * DROP_HOLD_RATIO
                            && f >= MIN_DROP_RMS_NORM
                            && bf >= 0.30
                            && bf_raw >= bs_raw.max(0.02) * 1.15;
                        if sustained {
                            self.drop_confirm_t += d;
                            self.drop_confirm_peak = self.drop_confirm_peak.max(f_raw);
                            if self.drop_confirm_t >= DROP_SUSTAIN_S {
                                self.fire_drop(self.drop_confirm_peak, self.drop_confirm_base, 8.0);
                            }
                        } else {
                            self.drop_confirm_t = 0.0;
                        }
                    } else if let Some(base) = baseline_raw {
                        let base_eff = base.max(0.03);
                        let trigger = f_raw >= base_eff * DROP_JUMP_RATIO
                            && f >= MIN_DROP_RMS_NORM
                            && bf >= 0.38
                            && bf_raw >= bs_raw.max(0.02) * 1.40;
                        if trigger {
                            self.drop_confirm_t = d;
                            self.drop_confirm_base = base_eff;
                            self.drop_confirm_peak = f_raw;
                        }
                    }
                } else {
                    self.drop_confirm_t = 0.0;
                }

                if self.phase == Phase::Normal && self.low_t > 0.6 && self.long.v > 0.22 {
                    self.phase = Phase::Breakdown;
                    self.t_in = 0.0;
                    self.drop_confirm_t = 0.0;
                }
            }
            Phase::Breakdown | Phase::Build => {
                let rising = slope > 0.015 || hs > 0.35;
                let target = if rising { ((ratio - 0.12) / 0.58).clamp(0.0, 1.0) } else { 0.0 };
                self.tension += (target - self.tension) * (1.0 - (-d / 0.45).exp());
                if self.phase == Phase::Breakdown && self.tension > 0.26 {
                    self.phase = Phase::Build;
                } else if self.phase == Phase::Build && self.tension < 0.14 {
                    self.phase = Phase::Breakdown;
                }

                let can_try = self.t_in > 0.8 && self.cool == 0.0 && e >= MIN_DROP_ABS_RMS;
                if can_try {
                    if self.drop_confirm_t > 0.0 {
                        let sustained = e >= self.drop_confirm_base * DROP_HOLD_RATIO
                            && f_raw >= self.drop_confirm_base * DROP_HOLD_RATIO
                            && f >= MIN_DROP_RMS_NORM
                            && bf >= 0.28
                            && bf_raw >= bs_raw.max(0.02) * 1.15;
                        if sustained {
                            self.drop_confirm_t += d;
                            self.drop_confirm_peak = self.drop_confirm_peak.max(f_raw);
                            if self.drop_confirm_t >= DROP_SUSTAIN_S {
                                self.fire_drop(self.drop_confirm_peak, self.drop_confirm_base, 6.0);
                            }
                        } else {
                            self.drop_confirm_t = 0.0;
                        }
                    } else if let Some(base) = baseline_raw {
                        let base_eff = base.max(0.03);
                        let trigger = f_raw >= base_eff * DROP_JUMP_RATIO
                            && f >= MIN_DROP_RMS_NORM
                            && bf >= 0.34
                            && bf_raw >= bs_raw.max(0.02) * 1.35;
                        if trigger {
                            self.drop_confirm_t = d;
                            self.drop_confirm_base = base_eff;
                            self.drop_confirm_peak = f_raw;
                        }
                    }
                } else {
                    self.drop_confirm_t = 0.0;
                }

                if matches!(self.phase, Phase::Breakdown | Phase::Build) && self.high_t > 0.7 {
                    self.phase = Phase::Normal;
                    self.t_in = 0.0;
                    self.drop_confirm_t = 0.0;
                }
            }
            Phase::Drop => {
                self.drop_confirm_t = 0.0;
                if self.t_in > 12.0 || (self.t_in > 2.5 && ratio < 0.72) {
                    self.phase = Phase::Normal;
                    self.t_in = 0.0;
                }
            }
        }

        if !matches!(self.phase, Phase::Breakdown | Phase::Build) {
            self.tension *= (-d / 0.3).exp();
        }
        let calm_target = if matches!(self.phase, Phase::Breakdown | Phase::Build) {
            (1.0 - ratio / 0.65).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.calm += (calm_target - self.calm) * (1.0 - (-d / 0.6).exp());
        let drop_tau = if self.phase == Phase::Drop { 2.4 } else { 0.85 };
        self.drop *= (-d / drop_tau).exp();
        if self.phase == Phase::Drop && ratio > 0.76 {
            self.drop = self.drop.max(0.55 * ratio.clamp(0.0, 1.0));
        }
        self.inhale = (self.inhale - d / 0.5).max(0.0);
    }

    fn fire_drop(&mut self, peak_raw: f32, base_raw: f32, cool_s: f32) {
        let ratio = (peak_raw / base_raw.max(0.03)) - 1.0;
        self.drop_event = true;
        self.drop_strength = (ratio / 2.0).clamp(0.35, 1.0);
        self.drop = 1.0;
        self.phase = Phase::Drop;
        self.t_in = 0.0;
        self.cool = cool_s;
        self.drop_confirm_t = 0.0;
    }
}

/// 1-to-1 port of Kotlin `SpinGovernor`.
pub struct SpinGovernor {
    base_idle: f32,
    base_play: f32,
    bass_gain: f32,
    max_speed: f32,
    kick_cap: f32,
    pub omega: f32,
    kick_v: f32,
    target: f32,
    play: f32,
}

impl Default for SpinGovernor {
    fn default() -> Self {
        Self::new()
    }
}

impl SpinGovernor {
    pub fn new() -> Self {
        Self {
            base_idle: 0.03,
            base_play: 0.10,
            bass_gain: 0.16,
            max_speed: 0.35,
            kick_cap: 0.22,
            omega: 0.0,
            kick_v: 0.0,
            target: 0.03,
            play: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.omega = 0.0;
        self.kick_v = 0.0;
        self.play = 0.0;
        self.target = self.base_idle;
    }

    pub fn kick(&mut self, amount: f32) {
        if !amount.is_finite() {
            return;
        }
        self.kick_v = self.kick_cap.min(self.kick_v + amount.clamp(0.0, self.kick_cap));
    }

    pub fn step(&mut self, dt: f32, playing: bool, bass01: f32, calm: f32, tension: f32) -> f32 {
        let d = if dt.is_finite() { dt.clamp(0.0, 0.05) } else { 0.016 };
        if !self.omega.is_finite() {
            self.omega = 0.0;
        }
        if !self.kick_v.is_finite() {
            self.kick_v = 0.0;
        }
        if !self.play.is_finite() {
            self.play = 0.0;
        }
        let b = if bass01.is_finite() { bass01.clamp(0.0, 1.0) } else { 0.0 };
        let c = if calm.is_finite() { calm.clamp(0.0, 1.0) } else { 0.0 };
        let t = if tension.is_finite() { tension.clamp(0.0, 1.0) } else { 0.0 };

        self.play += ((if playing { 1.0 } else { 0.0 }) - self.play) * (1.0 - (-d / 0.8).exp());
        let driven = self.base_play + self.bass_gain * b;
        let calm_k = 1.0 - 0.85 * c;
        let build_k = 1.0 + 0.6 * t;
        self.target = ((self.base_idle + (driven - self.base_idle) * self.play) * calm_k * build_k)
            .min(self.max_speed);
        self.kick_v *= (-d / 0.6).exp();
        let want = self.target + self.kick_v;
        self.omega += (want - self.omega) * (1.0 - (-d / 0.35).exp());
        self.omega
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_structure_sanitizes_nan_inputs() {
        let mut bs = BeatStructure::new();
        bs.update(f32::NAN, f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        bs.update(0.016, 0.5, 0.4, 0.3);
        assert!(bs.calm.is_finite());
        assert!(bs.tension.is_finite());
        assert!(bs.drop.is_finite());
    }

    #[test]
    fn quiet_music_and_mixed_log_bands_never_trigger_false_drops() {
        let mut bs = BeatStructure::new();
        let dt = 1.0 / 60.0;
        let mut drops = 0;
        // 12 s of quiet ambient audio where log-compressed bass/high are much larger than linear rms
        for i in 0..(12 * 60) {
            let pulse = if i % 40 < 6 { 0.008 } else { 0.0 };
            let rms = 0.012 + pulse;
            let bass = 0.35 + pulse * 10.0;
            let high = 0.45 + if i % 15 < 2 { 0.35 } else { 0.0 };
            bs.update(dt, rms, bass, high);
            if bs.drop_event {
                drops += 1;
            }
        }
        assert_eq!(drops, 0, "quiet ambient with log-scaled bands must not fire drops");
    }

    #[test]
    fn single_treble_strum_never_triggers_drop() {
        let mut bs = BeatStructure::new();
        let dt = 1.0 / 60.0;
        let mut drops = 0;
        // 6 s steady moderate track
        for _ in 0..(6 * 60) {
            bs.update(dt, 0.16, 0.12, 0.10);
            if bs.drop_event {
                drops += 1;
            }
        }
        // Bright solo-treble strums (high -> 0.95) with flat bass and modest rms
        for _ in 0..90 {
            bs.update(dt, 0.18, 0.12, 0.95);
            if bs.drop_event {
                drops += 1;
            }
        }
        assert_eq!(drops, 0, "solo treble strum must not trigger a drop");
    }

    #[test]
    fn sustained_6db_drop_fires_after_baseline_and_sustain() {
        let mut bs = BeatStructure::new();
        let dt = 1.0 / 60.0;
        let mut early_drops = 0;
        // 5 s quiet-moderate baseline
        for _ in 0..(5 * 60) {
            bs.update(dt, 0.14, 0.11, 0.08);
            if bs.drop_event {
                early_drops += 1;
            }
        }
        assert_eq!(early_drops, 0);

        // Brief 0.15 s spike (< 0.35 s sustain) should NOT fire a drop
        let mut spike_drops = 0;
        for _ in 0..9 {
            bs.update(dt, 0.45, 0.42, 0.30);
            if bs.drop_event {
                spike_drops += 1;
            }
        }
        for _ in 0..60 {
            bs.update(dt, 0.14, 0.11, 0.08);
            if bs.drop_event {
                spike_drops += 1;
            }
        }
        assert_eq!(spike_drops, 0, "brief spike shorter than sustain must not fire a drop");

        // Now a sustained > +6 dB drop lasting 1.5 s SHOULD fire exactly once
        let mut real_drops = 0;
        let mut fire_frame = None;
        for f in 0..90 {
            bs.update(dt, 0.50, 0.48, 0.35);
            if bs.drop_event {
                real_drops += 1;
                fire_frame = Some(f);
            }
        }
        assert_eq!(real_drops, 1, "sustained +6 dB drop must fire exactly once");
        assert!(
            fire_frame.unwrap() >= 20,
            "drop must wait for ~0.35 s sustain window, fired at frame {:?}",
            fire_frame
        );
    }

    #[test]
    fn quiet_verse_exits_breakdown_instead_of_staying_trapped() {
        let mut bs = BeatStructure::new();
        let dt = 1.0 / 60.0;
        // Loud intro establishes high `long` energy
        for _ in 0..(6 * 60) {
            bs.update(dt, 0.60, 0.55, 0.40);
        }
        // Long quiet verse (~25 s) at 0.25 (still audible, well below 0.60)
        let mut entered_breakdown = false;
        for _ in 0..(25 * 60) {
            bs.update(dt, 0.25, 0.22, 0.16);
            if bs.phase == Phase::Breakdown {
                entered_breakdown = true;
            }
        }
        assert!(entered_breakdown, "expected to enter Breakdown on drop to quiet verse");
        assert_eq!(
            bs.phase,
            Phase::Normal,
            "quiet verse must eventually adapt `long` and exit Breakdown"
        );
    }
}
