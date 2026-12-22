use std::collections::VecDeque;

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
}

/// 1-to-1 port of Kotlin `BeatStructure`.
pub struct BeatStructure {
    pub phase: Phase,
    pub calm: f32,
    pub tension: f32,
    pub drop: f32,
    pub drop_event: bool,
    pub drop_strength: f32,
    pub inhale: f32,

    peak: f32,
    fast: OnePole,
    bass_fast: OnePole,
    bass_slow: OnePole,
    hi_fast: OnePole,
    slow: OnePole,
    long: OnePole,
    hi_slow: OnePole,
    hist: VecDeque<f32>,
    prev_slow: f32,
    t_in: f32,
    track_time: f32,
    low_t: f32,
    high_t: f32,
    cool: f32,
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
            peak: 0.05,
            fast: OnePole::new(0.02, 0.20),
            bass_fast: OnePole::new(0.02, 0.20),
            bass_slow: OnePole::new(1.6, 1.6),
            hi_fast: OnePole::new(0.02, 0.20),
            slow: OnePole::new(1.8, 1.8),
            long: OnePole::new(3.0, 40.0),
            hi_slow: OnePole::new(1.2, 1.2),
            hist: VecDeque::new(),
            prev_slow: 0.0,
            t_in: 0.0,
            track_time: 0.0,
            low_t: 0.0,
            high_t: 0.0,
            cool: 0.0,
        }
    }

    pub fn notify_drop_ahead(&mut self) {
        self.inhale = 1.0;
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn update(&mut self, dt: f32, rms: f32, bass: f32, high: f32) {
        let d = if dt.is_finite() { dt.clamp(1e-3, 0.1) } else { 0.016 };
        let rms = if rms.is_finite() { rms.clamp(0.0, 100.0) } else { 0.0 };
        let bass = if bass.is_finite() { bass.clamp(0.0, 100.0) } else { 0.0 };
        let high = if high.is_finite() { high.clamp(0.0, 100.0) } else { 0.0 };
        self.drop_event = false;
        let e = 0.6 * rms + 0.4 * bass;
        if e > 0.005 {
            self.track_time += d;
        }
        self.peak = e.max(self.peak * (-d / 25.0).exp()).max(0.05);
        let en = (e / self.peak).clamp(0.0, 1.0);
        let bn = (bass / self.peak).clamp(0.0, 1.0);
        let hn = (high / self.peak).clamp(0.0, 1.0);

        let f = self.fast.step(en, d);
        let bf = self.bass_fast.step(bn, d);
        let bs = self.bass_slow.step(bn, d);
        let hf = self.hi_fast.step(hn, d);
        let sl = self.slow.step(en, d);
        let hs = self.hi_slow.step(hn, d);
        if matches!(self.phase, Phase::Normal | Phase::Drop) && sl > 0.2 {
            self.long.step(en, d);
        }

        let lg = self.long.v.max(0.15);
        let ratio = sl / lg;

        self.hist.push_back(sl);
        let n = ((0.4 / d) as usize).max(1);
        while self.hist.len() > n {
            self.hist.pop_front();
        }
        let slow_prev = *self.hist.front().unwrap_or(&sl);
        let slope = (sl - self.prev_slow) / d;
        self.prev_slow = sl;

        self.t_in += d;
        self.cool = (self.cool - d).max(0.0);
        self.low_t = if ratio < 0.62 { self.low_t + d } else { 0.0 };
        self.high_t = if ratio > 0.85 { self.high_t + d } else { 0.0 };

        match self.phase {
            Phase::Normal => {
                let direct = self.track_time > 4.0
                    && self.cool == 0.0
                    && f > (0.72 * lg).max(1.45 * slow_prev)
                    && (bf > 0.48f32.max(bs * 1.50) || hf > 0.60);
                if direct {
                    self.drop_event = true;
                    self.drop_strength = ((f - slow_prev) / lg * 1.15).clamp(0.0, 1.0);
                    self.drop = 1.0;
                    self.phase = Phase::Drop;
                    self.t_in = 0.0;
                    self.cool = 8.0;
                } else if self.low_t > 0.5 && self.long.v > 0.2 {
                    self.phase = Phase::Breakdown;
                    self.t_in = 0.0;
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
                let hit = self.t_in > 0.8
                    && self.cool == 0.0
                    && f > (0.62 * lg).max(1.75 * slow_prev)
                    && (bf > 0.42f32.max(bs * 1.35) || hf > 0.5);
                if hit {
                    self.drop_event = true;
                    self.drop_strength = ((f - slow_prev) / lg).clamp(0.0, 1.0);
                    self.drop = 1.0;
                    self.phase = Phase::Drop;
                    self.t_in = 0.0;
                    self.cool = 6.0;
                } else if self.high_t > 0.6 {
                    self.phase = Phase::Normal;
                    self.t_in = 0.0;
                }
            }
            Phase::Drop => {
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
        if !self.omega.is_finite() { self.omega = 0.0; }
        if !self.kick_v.is_finite() { self.kick_v = 0.0; }
        if !self.play.is_finite() { self.play = 0.0; }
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
}
