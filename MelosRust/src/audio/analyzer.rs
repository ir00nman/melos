use crate::core::now_ms;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Instant;

/// Legacy public FFT size constant kept for API compatibility.
/// Internally the analyzer adapts to 2048 (>= 44.1 kHz) and 4096 (>= 88.2 kHz).
#[allow(dead_code)]
pub const FFT_N: usize = 1024;
pub const BANDS: usize = 24;

// Sample-rate-independent DSP constants (all durations in milliseconds).
const RING_LEN: usize = 1 << 15; // 32768 samples (~341 ms @ 96 kHz, ~743 ms @ 44.1 kHz)
const SUPERFLUX_GAMMA: f32 = 100.0; // Böck & Widmer log-magnitude compression factor
const SUPERFLUX_LAG_MS: f64 = 23.0; // Lagged reference frame distance (~2 hops)
const LAG_BUF_CAP: usize = 5; // Supports lag up to 4 hops

const MED_WIN_MS: f64 = 650.0; // Causal moving-median / MAD window
const PROM_WIN_MS: f64 = 85.0; // Local-minimum prominence lookback window
const WARMUP_HOPS: u64 = 60; // Suppress triggers during initial 60 hops after flush()

const KICK_REFRACTORY_MS: f64 = 190.0;
const HAT_REFRACTORY_MS: f64 = 95.0;
const DROP_REFRACTORY_MS: f64 = 8_000.0;

const ABS_RMS_GATE: f32 = 0.006; // ~ -44.4 dBFS linear RMS absolute gate
const REL_RMS_GATE_FRAC: f32 = 0.12; // Reject onsets below 12% of running ref RMS

const KICK_MAD_K: f32 = 2.4;
const KICK_DELTA: f32 = 0.16;
const KICK_PROM_MIN: f32 = 0.12;

const HAT_MAD_K: f32 = 2.6;
const HAT_DELTA: f32 = 0.14;
const HAT_PROM_MIN: f32 = 0.10;
const HAT_FLATNESS_MIN: f32 = 0.15;

// Tempo estimation & PLL constants (65–200 BPM).
const MIN_PERIOD_MS: f32 = 300.0; // 200 BPM
const MAX_PERIOD_MS: f32 = 923.1; // 65 BPM
const PRIOR_CENTER_MS: f32 = 500.0; // 120 BPM log-Gaussian prior center
const PRIOR_SIGMA: f32 = 0.75; // Gentle log-Gaussian width
const IOI_BIN_MS: f32 = 2.0;
const IOI_BINS: usize = 500; // 0..1000 ms at 2 ms resolution
const IOI_WINDOW_MS: f64 = 12_000.0;
const IOI_MAX_LAG_MS: f64 = 3_500.0;
const PLL_ALPHA: f64 = 0.22; // Damped phase correction gain
const PLL_BETA: f64 = 0.015; // Gentle tempo frequency correction gain

// Energy history for drop detection.
const EHIST_MS: f64 = 8_000.0;
const DROP_RECENT_MS: f64 = 300.0;
const DROP_BASE_START_MS: f64 = 500.0;
const DROP_BASE_END_MS: f64 = 3_500.0;
const DROP_JUMP_RATIO: f32 = 1.95; // ~ +5.8..+6 dB

const TAP_GAP_RESET_MS: i64 = 400;

#[inline]
fn fft_size_for_sr(sr: u32) -> usize {
    if sr >= 88_200 {
        4096
    } else {
        2048
    }
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct AnalyzerFrame {
    pub at: i64,
    pub bands: [f32; BANDS],
    pub level: f32,
    pub bass: f32,
    pub treble: f32,
    pub intensity: f32,
    pub low_energy: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum AnalyzerEvent {
    Kick { at: i64, power: f32 },
    Hat { at: i64, power: f32 },
    Drop { at: i64, power: f32 },
}

impl AnalyzerEvent {
    pub fn at(&self) -> i64 {
        match *self {
            AnalyzerEvent::Kick { at, .. }
            | AnalyzerEvent::Hat { at, .. }
            | AnalyzerEvent::Drop { at, .. } => at,
        }
    }
}

#[derive(Clone)]
struct BandFilter {
    start: usize,
    weights: Vec<f32>,
    inv_weight_sum: f32,
    // Fallback fractional bin index when a narrow low band contains zero integer bins.
    center_bin_f: f32,
}

struct PendingPeak {
    valid: bool,
    sf: f32,
    thr: f32,
    prom: f32,
    at: i64,
    time_ms: f64,
    power: f32,
    gate_ok: bool,
}

impl PendingPeak {
    fn empty() -> Self {
        Self {
            valid: false,
            sf: 0.0,
            thr: 0.0,
            prom: 0.0,
            at: 0,
            time_ms: 0.0,
            power: 0.0,
            gate_ok: false,
        }
    }
}

struct Inner {
    sample_rate: i64,
    fft_n: usize,
    hop_size: usize,
    hop_ms: f64,
    lag_hops: usize,
    med_win_len: usize,
    prom_win_len: usize,
    ehist_len: usize,

    ring: Vec<f32>,
    written: u64,
    next_hop: u64,

    window: Vec<f32>,
    win_norm: f32,
    re: Vec<f32>,
    im: Vec<f32>,
    mag: Vec<f32>,
    log_mag: Vec<f32>,
    log_lag: Vec<Vec<f32>>,
    log_lag_idx: usize,
    log_lag_count: usize,

    // Frequency bin ranges (inclusive lo, inclusive hi)
    kick_lo: usize,
    kick_hi: usize,
    click_lo: usize,
    click_hi: usize,
    snare_body_lo: usize,
    snare_body_hi: usize,
    snare_crack_lo: usize,
    snare_crack_hi: usize,
    mid_lo: usize,
    mid_hi: usize,
    hat_lo: usize,
    hat_hi: usize,

    filters: Vec<BandFilter>,

    kick_flux_hist: VecDeque<f32>,
    hat_flux_hist: VecDeque<f32>,
    kick_prom_hist: VecDeque<f32>,
    hat_prom_hist: VecDeque<f32>,
    scratch_sort: Vec<f32>,

    prev2_kick_sf: f32,
    prev2_hat_sf: f32,
    pend_kick: PendingPeak,
    pend_hat: PendingPeak,

    ref_rms: f32,
    ref_low_rms: f32,
    peak_low_e: f32,

    last_kick_ms: f64,
    last_hat_ms: f64,
    last_drop_ms: f64,

    energy: Vec<f32>,
    e_idx: usize,
    e_count: usize,
    e_sum: f64,

    hop: u64,
    onsets_ms: VecDeque<f64>,
    /// Beat period in float hops (kept for fractional precision).
    period: f32,
    /// Beat period in milliseconds (source of truth across sample rates).
    period_ms: f32,
    /// PLL predicted next beat timestamp in sample-clock ms.
    phase_ms: f64,
    confidence: f32,
    rival_ms: f32,
    rival_hits: u32,
    last_estimate_ms: f64,

    events: VecDeque<AnalyzerEvent>,
    frames: VecDeque<AnalyzerFrame>,
    output_latency_ms: i64,
}

impl Inner {
    fn new() -> Self {
        let output_latency_ms = std::env::var("MELOS_LATENCY_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut s = Self {
            sample_rate: 44_100,
            fft_n: 2048,
            hop_size: 512,
            hop_ms: 512_000.0 / 44_100.0,
            lag_hops: 2,
            med_win_len: 56,
            prom_win_len: 8,
            ehist_len: 690,
            ring: vec![0.0; RING_LEN],
            written: 0,
            next_hop: 2048,
            window: Vec::new(),
            win_norm: 1.0,
            re: Vec::new(),
            im: Vec::new(),
            mag: Vec::new(),
            log_mag: Vec::new(),
            log_lag: Vec::new(),
            log_lag_idx: 0,
            log_lag_count: 0,
            kick_lo: 1,
            kick_hi: 2,
            click_lo: 2,
            click_hi: 3,
            snare_body_lo: 2,
            snare_body_hi: 3,
            snare_crack_lo: 3,
            snare_crack_hi: 4,
            mid_lo: 2,
            mid_hi: 4,
            hat_lo: 4,
            hat_hi: 5,
            filters: Vec::new(),
            kick_flux_hist: VecDeque::with_capacity(96),
            hat_flux_hist: VecDeque::with_capacity(96),
            kick_prom_hist: VecDeque::with_capacity(16),
            hat_prom_hist: VecDeque::with_capacity(16),
            scratch_sort: Vec::with_capacity(128),
            prev2_kick_sf: 0.0,
            prev2_hat_sf: 0.0,
            pend_kick: PendingPeak::empty(),
            pend_hat: PendingPeak::empty(),
            ref_rms: 0.05,
            ref_low_rms: 0.03,
            peak_low_e: 0.05,
            last_kick_ms: -1e9,
            last_hat_ms: -1e9,
            last_drop_ms: -1e9,
            energy: Vec::new(),
            e_idx: 0,
            e_count: 0,
            e_sum: 0.0,
            hop: 0,
            onsets_ms: VecDeque::with_capacity(64),
            period: 0.0,
            period_ms: 0.0,
            phase_ms: 0.0,
            confidence: 0.0,
            rival_ms: 0.0,
            rival_hits: 0,
            last_estimate_ms: 0.0,
            events: VecDeque::with_capacity(64),
            frames: VecDeque::with_capacity(64),
            output_latency_ms,
        };
        s.configure(44_100);
        s
    }

    fn configure(&mut self, sr: u32) {
        let sr_clamped = sr.max(8_000);
        let fft_n = fft_size_for_sr(sr_clamped);
        let hop_size = fft_n / 4; // 75% Hann overlap -> ~10.7–11.6 ms at 44.1/48/96 kHz
        let hop_ms = (hop_size as f64 * 1000.0) / sr_clamped as f64;
        let bins = fft_n / 2;

        self.sample_rate = sr_clamped as i64;
        self.fft_n = fft_n;
        self.hop_size = hop_size;
        self.hop_ms = hop_ms;
        self.lag_hops = ((SUPERFLUX_LAG_MS / hop_ms).round() as usize).clamp(1, LAG_BUF_CAP - 1);
        self.med_win_len = ((MED_WIN_MS / hop_ms).round() as usize).clamp(24, 128);
        self.prom_win_len = ((PROM_WIN_MS / hop_ms).round() as usize).clamp(4, 24);
        self.ehist_len = ((EHIST_MS / hop_ms).round() as usize).clamp(200, 1600);

        let mut window = vec![0.0f32; fft_n];
        let mut win_sum = 0.0f64;
        for (i, w) in window.iter_mut().enumerate() {
            let v = 0.5 - 0.5 * (2.0 * PI * i as f64 / (fft_n - 1) as f64).cos();
            *w = v as f32;
            win_sum += v;
        }
        self.window = window;
        self.win_norm = (2.0 / win_sum.max(1.0)) as f32;

        self.re = vec![0.0; fft_n];
        self.im = vec![0.0; fft_n];
        self.mag = vec![0.0; bins];
        self.log_mag = vec![0.0; bins];
        self.log_lag = (0..LAG_BUF_CAP).map(|_| vec![0.0; bins]).collect();
        self.log_lag_idx = 0;
        self.log_lag_count = 0;

        let bin_of = |hz: f64, lo_min: usize| -> usize {
            ((hz * fft_n as f64) / sr_clamped as f64)
                .round()
                .clamp(lo_min as f64, (bins - 1) as f64) as usize
        };
        let bin_lo = |hz: f64| -> usize { bin_of(hz, 1).min(bins - 2) };
        let bin_hi = |hz: f64, lo: usize| -> usize { bin_of(hz, lo).max(lo).min(bins - 1) };

        self.kick_lo = bin_lo(40.0);
        self.kick_hi = bin_hi(135.0, self.kick_lo + 1);
        self.click_lo = bin_lo(2000.0);
        self.click_hi = bin_hi(4000.0, self.click_lo + 1);
        self.snare_body_lo = bin_lo(150.0);
        self.snare_body_hi = bin_hi(300.0, self.snare_body_lo + 1);
        self.snare_crack_lo = bin_lo(1800.0);
        self.snare_crack_hi = bin_hi(5500.0, self.snare_crack_lo + 1);
        self.mid_lo = bin_lo(250.0);
        self.mid_hi = bin_hi(2500.0, self.mid_lo + 1);
        self.hat_lo = bin_lo(6000.0);
        self.hat_hi = bin_hi((14_000.0_f64).min(0.47 * sr_clamped as f64), self.hat_lo + 1);

        // Strictly distinct triangular log-frequency filterbank for BANDS = 24.
        let f_min = 32.0_f64;
        let f_max = (18_000.0_f64).min(0.48 * sr_clamped as f64);
        let ratio = (f_max / f_min).powf(1.0 / BANDS as f64);
        let bin_hz = sr_clamped as f64 / fft_n as f64;
        let mut filters = Vec::with_capacity(BANDS);
        for b in 0..BANDS {
            let f_lo = f_min * ratio.powi(b as i32);
            let f_c = f_min * ratio.powf(b as f64 + 0.5);
            let f_hi = f_min * ratio.powi(b as i32 + 1);
            let k_start = (f_lo / bin_hz).ceil().max(1.0) as usize;
            let k_end = (f_hi / bin_hz).floor().min((bins - 1) as f64) as usize;
            let mut weights = Vec::new();
            let mut w_sum = 0.0_f32;
            if k_start <= k_end {
                for k in k_start..=k_end {
                    let fk = k as f64 * bin_hz;
                    let w = if fk <= f_c {
                        ((fk - f_lo) / (f_c - f_lo).max(1e-6)).clamp(0.0, 1.0)
                    } else {
                        ((f_hi - fk) / (f_hi - f_c).max(1e-6)).clamp(0.0, 1.0)
                    } as f32;
                    weights.push(w);
                    w_sum += w;
                }
            }
            let start = if w_sum > 1e-5 { k_start } else { 1 };
            if w_sum <= 1e-5 {
                weights.clear();
                w_sum = 1.0;
            }
            filters.push(BandFilter {
                start,
                weights,
                inv_weight_sum: 1.0 / w_sum,
                center_bin_f: (f_c / bin_hz).clamp(1.0, (bins - 2) as f64) as f32,
            });
        }
        self.filters = filters;
        self.energy = vec![0.0; self.ehist_len];
        self.reset_state();
    }

    fn reset_state(&mut self) {
        self.events.clear();
        self.frames.clear();
        self.ring.fill(0.0);
        self.written = 0;
        self.next_hop = self.fft_n as u64;
        for buf in &mut self.log_lag {
            buf.fill(0.0);
        }
        self.log_lag_idx = 0;
        self.log_lag_count = 0;
        self.kick_flux_hist.clear();
        self.hat_flux_hist.clear();
        self.kick_prom_hist.clear();
        self.hat_prom_hist.clear();
        // Pre-fill flux rings with quiet baseline so MAD/median start sane after flush().
        self.kick_flux_hist.resize(self.med_win_len, 0.0);
        self.hat_flux_hist.resize(self.med_win_len, 0.0);
        self.kick_prom_hist.resize(self.prom_win_len, 0.0);
        self.hat_prom_hist.resize(self.prom_win_len, 0.0);
        self.prev2_kick_sf = 0.0;
        self.prev2_hat_sf = 0.0;
        self.pend_kick = PendingPeak::empty();
        self.pend_hat = PendingPeak::empty();
        self.ref_rms = 0.05;
        self.ref_low_rms = 0.03;
        self.peak_low_e = 0.05;
        self.last_kick_ms = -1e9;
        self.last_hat_ms = -1e9;
        self.last_drop_ms = -1e9;
        self.energy.fill(0.0);
        self.e_idx = 0;
        self.e_count = 0;
        self.e_sum = 0.0;
        self.hop = 0;
        self.onsets_ms.clear();
        self.period = 0.0;
        self.period_ms = 0.0;
        self.phase_ms = 0.0;
        self.confidence = 0.0;
        self.rival_ms = 0.0;
        self.rival_hits = 0;
        self.last_estimate_ms = 0.0;
    }

    fn flush(&mut self) {
        self.reset_state();
    }

    fn median_and_mad(hist: &VecDeque<f32>, scratch_sort: &mut Vec<f32>) -> (f32, f32) {
        let n = hist.len();
        if n == 0 {
            return (0.0, 0.0);
        }
        scratch_sort.clear();
        scratch_sort.extend(hist.iter().copied());
        let mid = n / 2;
        scratch_sort.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
        let med = scratch_sort[mid];
        for v in scratch_sort.iter_mut() {
            *v = (*v - med).abs();
        }
        scratch_sort.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
        let mad = scratch_sort[mid];
        (med, mad)
    }

    fn estimate_period(&mut self) {
        if self.onsets_ms.len() < 6 {
            return;
        }
        let mut hist = [0.0f32; IOI_BINS];
        let list_len = self.onsets_ms.len();
        for i in 0..list_len {
            let ti = self.onsets_ms[i];
            for &tj in self.onsets_ms.iter().take(list_len).skip(i + 1) {
                let d = tj - ti;
                if d > IOI_MAX_LAG_MS {
                    break;
                }
                for m in 1..=4 {
                    let q = (d / m as f64) as f32;
                    if !(MIN_PERIOD_MS..=MAX_PERIOD_MS).contains(&q) {
                        continue;
                    }
                    let b_f = q / IOI_BIN_MS;
                    let center = b_f.round() as isize;
                    let w_base = 1.0 / m as f32;
                    for off in -2..=2_isize {
                        let idx = center + off;
                        if idx >= 0 && (idx as usize) < IOI_BINS {
                            let diff = (idx as f32) - b_f;
                            let g = (-0.5 * (diff / 1.2) * (diff / 1.2)).exp();
                            hist[idx as usize] += w_base * g;
                        }
                    }
                }
            }
        }

        let lo_b = ((MIN_PERIOD_MS / IOI_BIN_MS).floor() as usize).max(1);
        let hi_b = ((MAX_PERIOD_MS / IOI_BIN_MS).ceil() as usize).min(IOI_BINS - 2);
        let mut best = 0usize;
        let mut best_v = 0.0f32;
        let mut scores = [0.0f32; IOI_BINS];
        for b in lo_b..=hi_b {
            let t_ms = b as f32 * IOI_BIN_MS;
            let lr = (t_ms / PRIOR_CENTER_MS).ln();
            let prior = (-0.5 * (lr / PRIOR_SIGMA) * (lr / PRIOR_SIGMA)).exp();
            let v = hist[b] * prior;
            scores[b] = v;
            if v > best_v {
                best_v = v;
                best = b;
            }
        }
        if best == 0 || best_v <= 0.0 {
            return;
        }

        // Parabolic interpolation around the winning bin for sub-bin float precision.
        let y_l = scores[best - 1];
        let y_c = scores[best];
        let y_r = scores[best + 1];
        let denom = y_l - 2.0 * y_c + y_r;
        let delta = if denom.abs() > 1e-6 {
            (0.5 * (y_l - y_r) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let cand_ms = ((best as f32 + delta) * IOI_BIN_MS).clamp(MIN_PERIOD_MS, MAX_PERIOD_MS);

        if self.period_ms == 0.0 {
            self.period_ms = cand_ms;
            self.period = (cand_ms as f64 / self.hop_ms) as f32;
            self.rival_ms = 0.0;
            self.rival_hits = 0;
            return;
        }

        let rel_err = (cand_ms - self.period_ms).abs() / self.period_ms;
        let octave_double = (cand_ms - self.period_ms * 2.0).abs() / (self.period_ms * 2.0) < 0.08;
        let octave_half = (cand_ms - self.period_ms * 0.5).abs() / (self.period_ms * 0.5) < 0.08;

        if rel_err <= 0.08 {
            self.period_ms = self.period_ms * 0.75 + cand_ms * 0.25;
            self.period = (self.period_ms as f64 / self.hop_ms) as f32;
            self.rival_ms = 0.0;
            self.rival_hits = 0;
        } else {
            let need_hits = if octave_double || octave_half { 6 } else { 5 };
            if self.rival_ms > 0.0 && (cand_ms - self.rival_ms).abs() / self.rival_ms <= 0.06 {
                self.rival_hits += 1;
                self.rival_ms = self.rival_ms * 0.5 + cand_ms * 0.5;
                if self.rival_hits >= need_hits {
                    self.period_ms = self.rival_ms;
                    self.period = (self.period_ms as f64 / self.hop_ms) as f32;
                    self.rival_ms = 0.0;
                    self.rival_hits = 0;
                }
            } else {
                self.rival_ms = cand_ms;
                self.rival_hits = 1;
            }
        }
    }

    fn push_event(&mut self, ev: AnalyzerEvent) {
        self.events.push_back(ev);
        while self.events.len() > 128 {
            self.events.pop_front();
        }
    }

    fn superflux_band(&self, lo: usize, hi: usize, lag_buf: &[f32]) -> f32 {
        let bins = self.log_mag.len();
        let lo = lo.min(bins - 1);
        let hi = hi.max(lo).min(bins - 1);
        let mut sum = 0.0_f32;
        for k in lo..=hi {
            // 3-bin frequency max-filter on the lagged frame suppresses vibrato.
            let mut m = lag_buf[k];
            if k > 0 {
                m = m.max(lag_buf[k - 1]);
            }
            if k + 1 < bins {
                m = m.max(lag_buf[k + 1]);
            }
            let diff = self.log_mag[k] - m;
            if diff > 0.0 {
                sum += diff;
            }
        }
        sum / (hi - lo + 1) as f32
    }

    fn band_rms(&self, lo: usize, hi: usize) -> f32 {
        let bins = self.mag.len();
        let lo = lo.min(bins - 1);
        let hi = hi.max(lo).min(bins - 1);
        let mut sq = 0.0_f32;
        for &m in self.mag.iter().take(hi + 1).skip(lo) {
            sq += m * m;
        }
        sq.sqrt()
    }

    fn spectral_flatness(&self, lo: usize, hi: usize) -> f32 {
        let bins = self.mag.len();
        let lo = lo.min(bins - 1);
        let hi = hi.max(lo).min(bins - 1);
        let eps = 1e-6_f32;
        let mut log_sum = 0.0_f32;
        let mut lin_sum = 0.0_f32;
        let count = (hi - lo + 1) as f32;
        for &m in self.mag.iter().take(hi + 1).skip(lo) {
            let v = m + eps;
            log_sum += v.ln();
            lin_sum += v;
        }
        let geo = (log_sum / count).exp();
        let arith = lin_sum / count;
        (geo / arith.max(eps)).clamp(0.0, 1.0)
    }

    fn analyze(&mut self, end: u64, play_at: i64) {
        let n = self.fft_n;
        let bins = n / 2;
        let mask = (self.ring.len() - 1) as u64;

        // Exact time-domain RMS of the frame (sample-rate independent, directly matches dBFS).
        let mut time_sq = 0.0_f64;
        for i in 0..n {
            let idx = ((end - n as u64 + i as u64) & mask) as usize;
            let x = self.ring[idx];
            time_sq += (x as f64) * (x as f64);
            self.re[i] = x * self.window[i];
            self.im[i] = 0.0;
        }
        let raw_rms = (time_sq / n as f64).sqrt() as f32;

        fft_inplace(&mut self.re, &mut self.im);

        let norm = self.win_norm;
        for k in 0..bins {
            let re = self.re[k];
            let im = self.im[k];
            let m = (re * re + im * im).sqrt() * norm;
            self.mag[k] = m;
            self.log_mag[k] = (1.0 + SUPERFLUX_GAMMA * m).ln();
        }

        // Compute strictly distinct triangular log-filterbank bands.
        let mut bands = [0.0f32; BANDS];
        for (b, f) in self.filters.iter().enumerate() {
            let val = if !f.weights.is_empty() {
                let mut sum = 0.0_f32;
                for (i, &w) in f.weights.iter().enumerate() {
                    sum += self.mag[f.start + i] * w;
                }
                sum * f.inv_weight_sum
            } else {
                let idx = f.center_bin_f.floor() as usize;
                let frac = f.center_bin_f - idx as f32;
                let m0 = self.mag[idx.min(bins - 1)];
                let m1 = self.mag[(idx + 1).min(bins - 1)];
                m0 + (m1 - m0) * frac
            };
            bands[b] = ((1.0 + val * 32.0).ln() / 3.5).clamp(0.0, 1.0);
        }

        // Update slow reference RMS followers (tau ~ 8 s release).
        let rms_rel = (-self.hop_ms / 8_000.0).exp() as f32;
        self.ref_rms = raw_rms.max(self.ref_rms * rms_rel).max(0.01);
        let low_rms = self.band_rms(self.kick_lo, self.kick_hi);
        self.ref_low_rms = low_rms.max(self.ref_low_rms * rms_rel).max(0.008);
        self.peak_low_e = low_rms.max(self.peak_low_e * (-self.hop_ms / 10_000.0).exp() as f32).max(0.02);

        // Fetch lagged frame for SuperFlux (vibrato-suppressed 3-bin max-filter).
        let lag_slot = (self.log_lag_idx + LAG_BUF_CAP - self.lag_hops.min(self.log_lag_count.max(1)))
            % LAG_BUF_CAP;
        let kick_low_sf = self.superflux_band(self.kick_lo, self.kick_hi, &self.log_lag[lag_slot]);
        let click_sf = self.superflux_band(self.click_lo, self.click_hi, &self.log_lag[lag_slot]);
        let kick_sf = if kick_low_sf > 0.08 {
            kick_low_sf + 0.25 * click_sf
        } else {
            kick_low_sf
        };

        // Compute snare & hat features (snare reserved internally for future UI events).
        let _snare_body_sf =
            self.superflux_band(self.snare_body_lo, self.snare_body_hi, &self.log_lag[lag_slot]);
        let _snare_crack_sf =
            self.superflux_band(self.snare_crack_lo, self.snare_crack_hi, &self.log_lag[lag_slot]);
        let hat_raw_sf = self.superflux_band(self.hat_lo, self.hat_hi, &self.log_lag[lag_slot]);

        // Store current log_mag into lag ring AFTER computing flux.
        self.log_lag[self.log_lag_idx].copy_from_slice(&self.log_mag);
        self.log_lag_idx = (self.log_lag_idx + 1) % LAG_BUF_CAP;
        if self.log_lag_count < LAG_BUF_CAP {
            self.log_lag_count += 1;
        }

        // Hat flatness / HFC / vocal-sibilance guard.
        let hat_flat = self.spectral_flatness(self.hat_lo, self.hat_hi);
        let hat_rms = self.band_rms(self.hat_lo, self.hat_hi);
        let mid_rms = self.band_rms(self.mid_lo, self.mid_hi);
        let hat_is_broadband = hat_flat >= HAT_FLATNESS_MIN && hat_rms > mid_rms * 0.06;
        let hat_sf = if hat_is_broadband { hat_raw_sf } else { hat_raw_sf * 0.2 };

        // Causal moving-median + MAD thresholds (computed BEFORE pushing current hop).
        let (k_med, k_mad) = Self::median_and_mad(&self.kick_flux_hist, &mut self.scratch_sort);
        let kick_thr = k_med + KICK_MAD_K * 1.4826 * k_mad + KICK_DELTA;

        let (h_med, h_mad) = Self::median_and_mad(&self.hat_flux_hist, &mut self.scratch_sort);
        let hat_thr = h_med + HAT_MAD_K * 1.4826 * h_mad + HAT_DELTA;

        let kick_local_min = self
            .kick_prom_hist
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let kick_prom = kick_sf - if kick_local_min.is_finite() { kick_local_min } else { 0.0 };

        let hat_local_min = self
            .hat_prom_hist
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let hat_prom = hat_sf - if hat_local_min.is_finite() { hat_local_min } else { 0.0 };

        // Update causal flux & prominence windows.
        self.kick_flux_hist.push_back(kick_sf);
        if self.kick_flux_hist.len() > self.med_win_len {
            self.kick_flux_hist.pop_front();
        }
        self.hat_flux_hist.push_back(hat_sf);
        if self.hat_flux_hist.len() > self.med_win_len {
            self.hat_flux_hist.pop_front();
        }
        self.kick_prom_hist.push_back(kick_sf);
        if self.kick_prom_hist.len() > self.prom_win_len {
            self.kick_prom_hist.pop_front();
        }
        self.hat_prom_hist.push_back(hat_sf);
        if self.hat_prom_hist.len() > self.prom_win_len {
            self.hat_prom_hist.pop_front();
        }

        // Absolute dBFS RMS noise gate + relative RMS gate + warmup guard.
        let abs_ok = raw_rms >= ABS_RMS_GATE && raw_rms >= REL_RMS_GATE_FRAC * self.ref_rms;
        let kick_gate_ok = abs_ok && low_rms >= 0.004 && low_rms >= 0.16 * self.ref_low_rms;
        let hat_gate_ok = abs_ok && hat_is_broadband && hat_rms >= 0.0015;

        let now_sample_ms = (end as f64 - (n as f64 * 0.5)) * 1000.0 / self.sample_rate as f64;
        self.hop += 1;
        let warmed_up = self.hop > WARMUP_HOPS;

        // 1-hop lookahead local-maximum peak picking for KICK.
        if self.pend_kick.valid {
            let pk = &self.pend_kick;
            let is_local_max = pk.sf > self.prev2_kick_sf && pk.sf >= kick_sf;
            let passes = pk.gate_ok
                && pk.sf > pk.thr
                && pk.prom >= KICK_PROM_MIN
                && (pk.time_ms - self.last_kick_ms) >= KICK_REFRACTORY_MS;
            if warmed_up && is_local_max && passes {
                let onset_ms = pk.time_ms;
                let onset_at = pk.at;
                let onset_power = pk.power;
                self.last_kick_ms = onset_ms;
                self.onsets_ms.push_back(onset_ms);
                while let Some(&front) = self.onsets_ms.front() {
                    if onset_ms - front > IOI_WINDOW_MS {
                        self.onsets_ms.pop_front();
                    } else {
                        break;
                    }
                }
                self.estimate_period();
                self.last_estimate_ms = onset_ms;

                // Damped PLL phase update on confirmed onset only (never emits synthetic kicks).
                if self.period_ms > 0.0 {
                    let p = self.period_ms as f64;
                    if self.phase_ms <= 0.0 {
                        self.phase_ms = onset_ms;
                        self.confidence = (self.confidence + 0.18).min(1.0);
                    } else {
                        let k = ((onset_ms - self.phase_ms) / p).round();
                        let pred = self.phase_ms + k * p;
                        let err = onset_ms - pred;
                        if err.abs() < 0.25 * p {
                            self.phase_ms = pred + PLL_ALPHA * err;
                            let next_p = (p + PLL_BETA * err)
                                .clamp(MIN_PERIOD_MS as f64, MAX_PERIOD_MS as f64);
                            self.period_ms = next_p as f32;
                            self.period = (next_p / self.hop_ms) as f32;
                            self.confidence = (self.confidence + 0.18).min(1.0);
                        } else if err.abs() > 0.40 * p && self.confidence < 0.5 {
                            self.phase_ms = onset_ms;
                            self.confidence = (self.confidence + 0.08).min(1.0);
                        }
                    }
                } else {
                    self.phase_ms = onset_ms;
                }

                self.push_event(AnalyzerEvent::Kick {
                    at: onset_at,
                    power: onset_power,
                });
            }
        }

        // Advance internal PLL tracker silently on missed beats (NO backdated synthetic kick!).
        if self.period_ms > 0.0 && self.phase_ms > 0.0 {
            let p = self.period_ms as f64;
            while now_sample_ms > self.phase_ms + p * 1.25 {
                self.phase_ms += p;
                self.confidence = (self.confidence - 0.06).max(0.0);
            }
        }
        if warmed_up && (now_sample_ms - self.last_estimate_ms) >= 350.0 {
            self.estimate_period();
            self.last_estimate_ms = now_sample_ms;
        }

        // 1-hop lookahead local-maximum peak picking for HAT.
        if self.pend_hat.valid {
            let ph = &self.pend_hat;
            let is_local_max = ph.sf > self.prev2_hat_sf && ph.sf >= hat_sf;
            let passes = ph.gate_ok
                && ph.sf > ph.thr
                && ph.prom >= HAT_PROM_MIN
                && (ph.time_ms - self.last_hat_ms) >= HAT_REFRACTORY_MS;
            if warmed_up && is_local_max && passes {
                let hat_at = ph.at;
                let hat_power = ph.power;
                self.last_hat_ms = ph.time_ms;
                self.push_event(AnalyzerEvent::Hat {
                    at: hat_at,
                    power: hat_power,
                });
            }
        }

        // Slide 1-hop lookahead state.
        self.prev2_kick_sf = self.pend_kick.sf;
        let kick_power = ((low_rms / self.peak_low_e.max(0.02)) * 1.15 - 0.15).clamp(0.25, 1.0);
        self.pend_kick = PendingPeak {
            valid: true,
            sf: kick_sf,
            thr: kick_thr,
            prom: kick_prom,
            at: play_at,
            time_ms: now_sample_ms,
            power: kick_power,
            gate_ok: kick_gate_ok,
        };

        self.prev2_hat_sf = self.pend_hat.sf;
        let hat_power = (hat_sf / (h_med + HAT_DELTA).max(0.05) * 0.45).clamp(0.2, 1.0);
        self.pend_hat = PendingPeak {
            valid: true,
            sf: hat_sf,
            thr: hat_thr,
            prom: hat_prom,
            at: play_at,
            time_ms: now_sample_ms,
            power: hat_power,
            gate_ok: hat_gate_ok,
        };

        // Sample-rate-independent energy history & drop detection.
        let e = raw_rms * 0.65 + (low_rms / self.peak_low_e.max(0.05)).clamp(0.0, 1.0) * 0.35;
        if self.e_count == self.ehist_len {
            self.e_sum -= self.energy[self.e_idx] as f64;
        } else {
            self.e_count += 1;
        }
        self.energy[self.e_idx] = e;
        self.e_sum += e as f64;
        self.e_idx = (self.e_idx + 1) % self.ehist_len;

        let mut intensity = 0.0_f32;
        let base_end = ((DROP_BASE_END_MS / self.hop_ms).round() as usize).min(self.ehist_len);
        if self.e_count >= base_end && warmed_up {
            let recent_n = ((DROP_RECENT_MS / self.hop_ms).round() as usize).max(1);
            let base_start = ((DROP_BASE_START_MS / self.hop_ms).round() as usize).max(recent_n);
            let mean_back = |energy: &[f32], e_idx: usize, from: usize, to: usize| -> f32 {
                let len = energy.len();
                let mut s = 0.0_f32;
                let mut idx = (e_idx + len - 1 - from) % len;
                for _ in from..to {
                    s += energy[idx];
                    idx = (idx + len - 1) % len;
                }
                s / (to - from).max(1) as f32
            };
            let recent = mean_back(&self.energy, self.e_idx, 0, recent_n);
            let before = mean_back(&self.energy, self.e_idx, base_start, base_end);
            let all = (self.e_sum / self.e_count.max(1) as f64) as f32;
            intensity = ((recent / all.max(0.02) - 1.0) / 0.35).clamp(0.0, 1.0);
            if raw_rms >= ABS_RMS_GATE * 4.0
                && recent > before * DROP_JUMP_RATIO
                && recent > 0.25
                && low_rms > self.peak_low_e * 0.65
                && (now_sample_ms - self.last_drop_ms) >= DROP_REFRACTORY_MS
            {
                self.last_drop_ms = now_sample_ms;
                let dp = (recent / before.max(0.02) - 1.0).clamp(0.3, 1.0);
                self.push_event(AnalyzerEvent::Drop {
                    at: play_at,
                    power: dp,
                });
            }
        }

        let treble: f32 = bands[(BANDS - 8)..BANDS].iter().sum::<f32>() / 8.0;
        let bass = (bands[0] + bands[1] + bands[2] + bands[3]) * 0.25;
        let mut low_e = 0.0_f32;
        for &m in self.mag.iter().take(self.kick_hi.min(bins - 1) + 1).skip(self.kick_lo) {
            low_e += m * m;
        }
        self.frames.push_back(AnalyzerFrame {
            at: play_at,
            bands,
            level: raw_rms.clamp(0.0, 1.0),
            bass,
            treble,
            intensity,
            low_energy: low_e,
        });
        while self.frames.len() > 128 {
            self.frames.pop_front();
        }
    }
}

pub struct Analyzer {
    inner: Mutex<Inner>,
    epoch: Instant,
    last_push_mono_ms: AtomicI64,
    tap_cons: Mutex<Option<HeapCons<f32>>>,
    tap_buf: Mutex<Vec<f32>>,
    tap_cb_ms: AtomicI64,
    tap_cb_mono_ms: AtomicI64,
    tap_hw_lat_ms: AtomicI64,
    tap_flush: AtomicBool,
}

impl Analyzer {
    fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::new()),
            epoch: Instant::now(),
            last_push_mono_ms: AtomicI64::new(-10_000),
            tap_cons: Mutex::new(None),
            tap_buf: Mutex::new(Vec::with_capacity(8192)),
            tap_cb_ms: AtomicI64::new(0),
            tap_cb_mono_ms: AtomicI64::new(-1),
            tap_hw_lat_ms: AtomicI64::new(0),
            tap_flush: AtomicBool::new(false),
        }
    }

    #[inline]
    fn mono_ms(&self) -> i64 {
        self.epoch.elapsed().as_millis() as i64
    }

    /// Creates a lock-free channel from the cpal audio callback straight into the analyzer.
    pub fn attach_tap(&self) -> HeapProd<f32> {
        let rb = HeapRb::<f32>::new(32_768);
        let (prod, cons) = rb.split();
        *self.tap_cons.lock() = Some(cons);
        self.tap_cb_ms.store(0, Ordering::Relaxed);
        self.tap_cb_mono_ms.store(-1, Ordering::Relaxed);
        prod
    }

    #[inline]
    pub fn notify_tap_play_end(&self, play_end_ms: i64) {
        self.tap_cb_ms.store(play_end_ms, Ordering::Relaxed);
        self.tap_cb_mono_ms.store(self.mono_ms(), Ordering::Relaxed);
    }

    /// Clears pending tap ringbuf samples & play-end anchor on pause while
    /// **preserving** `EHIST`, median/MAD baseline, `period`, and `confidence`
    /// so resume has zero 4–8 s cold start.
    pub fn clear_tap_buffer(&self) {
        self.last_push_mono_ms.store(-10_000, Ordering::Relaxed);
        self.tap_cb_ms.store(0, Ordering::Relaxed);
        self.tap_cb_mono_ms.store(-1, Ordering::Relaxed);
        self.tap_flush.store(false, Ordering::Release);
        if let Some(cons) = self.tap_cons.lock().as_mut() {
            while cons.try_pop().is_some() {}
        }
        self.tap_buf.lock().clear();
    }

    /// Pulls fresh mono samples handed to CoreAudio/WASAPI and runs them through FFT.
    pub fn pump_tap(&self) {
        let mut scratch = [0.0f32; 4096];
        let mut total_buf = self.tap_buf.lock();
        total_buf.clear();
        let mono_now = self.mono_ms();
        {
            let mut cons_g = self.tap_cons.lock();
            let Some(cons) = cons_g.as_mut() else { return };
            if self.tap_flush.swap(false, Ordering::AcqRel) {
                while cons.try_pop().is_some() {}
                self.tap_cb_ms.store(0, Ordering::Relaxed);
                self.tap_cb_mono_ms.store(-1, Ordering::Relaxed);
                return;
            }
            // If UI stalled or tap went silent for a gap, discard stale buffered samples.
            let last_mono = self.last_push_mono_ms.load(Ordering::Relaxed);
            if last_mono >= 0 && mono_now - last_mono > TAP_GAP_RESET_MS {
                while cons.try_pop().is_some() {}
                self.tap_cb_ms.store(0, Ordering::Relaxed);
                self.tap_cb_mono_ms.store(-1, Ordering::Relaxed);
                self.last_push_mono_ms.store(mono_now, Ordering::Relaxed);
                return;
            }
            // If UI slept briefly (e.g. minimized window), skip old backlog.
            let occ = cons.occupied_len();
            if occ > 8192 {
                let skip = occ - 4096;
                for _ in 0..skip {
                    if cons.try_pop().is_none() {
                        break;
                    }
                }
            }
            loop {
                let n = cons.pop_slice(&mut scratch);
                if n == 0 {
                    break;
                }
                total_buf.extend_from_slice(&scratch[..n]);
                if total_buf.len() >= 8192 {
                    break;
                }
            }
        }
        if total_buf.is_empty() {
            return;
        }
        let now = now_ms();
        let end_play_ms = self.tap_cb_ms.load(Ordering::Relaxed);
        let notify_mono = self.tap_cb_mono_ms.load(Ordering::Relaxed);
        let sr = self.inner.lock().sample_rate.max(8_000);
        let chunk_ms = (total_buf.len() as i64 * 1000) / sr;
        let mono_elapsed = if notify_mono >= 0 {
            (mono_now - notify_mono).max(0)
        } else {
            i64::MAX
        };

        // Use exact end_play_ms when valid and close to wall-clock `now`.
        // On NTP jumps / outliers (|now - end_play_ms| >= 300), retain the last
        // smoothed hw_lat_ms instead of silently dropping it to 0.
        let start_play_ms = if end_play_ms > 0 && mono_elapsed < 300 && (now - end_play_ms).abs() < 300 {
            let obs_lat = (end_play_ms - now - chunk_ms).clamp(-150, 250);
            let prev_lat = self.tap_hw_lat_ms.load(Ordering::Relaxed);
            let smoothed = if prev_lat == 0 {
                obs_lat
            } else {
                (prev_lat * 7 + obs_lat) / 8
            };
            self.tap_hw_lat_ms.store(smoothed, Ordering::Relaxed);
            end_play_ms - chunk_ms
        } else {
            let last_hw_lat = self.tap_hw_lat_ms.load(Ordering::Relaxed);
            now + last_hw_lat - chunk_ms
        };
        self.push_mono_at(&total_buf, start_play_ms);
    }

    pub fn set_sample_rate(&self, rate: u32) {
        let target = rate.max(8_000);
        let mut g = self.inner.lock();
        if g.sample_rate != target as i64 {
            g.configure(target);
        }
    }

    pub fn push_mono_at(&self, mono: &[f32], start_ms: i64) {
        if mono.is_empty() {
            return;
        }
        self.last_push_mono_ms.store(self.mono_ms(), Ordering::Relaxed);
        let mut g = self.inner.lock();
        let sr = g.sample_rate.max(8_000);
        let fft_n = g.fft_n;
        let hop_size = g.hop_size;
        let start_pos = g.written;
        let mask = (g.ring.len() - 1) as u64;
        for &s in mono {
            let idx = (g.written & mask) as usize;
            g.ring[idx] = if s.is_finite() { s } else { 0.0 };
            g.written += 1;
            while g.written >= g.next_hop {
                // Center of Hann window [next_hop - fft_n, next_hop) sits at next_hop - fft_n / 2.
                let center_off = g.next_hop as i64 - (fft_n as i64 / 2) - start_pos as i64;
                let play_at = start_ms + g.output_latency_ms + (center_off * 1000 / sr);
                let hop = g.next_hop;
                g.analyze(hop, play_at);
                g.next_hop += hop_size as u64;
            }
        }
    }

    pub fn flush(&self) {
        self.last_push_mono_ms.store(-10_000, Ordering::Relaxed);
        self.tap_cb_ms.store(0, Ordering::Relaxed);
        self.tap_cb_mono_ms.store(-1, Ordering::Relaxed);
        self.tap_flush.store(true, Ordering::Release);
        if let Some(cons) = self.tap_cons.lock().as_mut() {
            while cons.try_pop().is_some() {}
        }
        self.tap_buf.lock().clear();
        self.inner.lock().flush();
    }

    pub fn is_live(&self) -> bool {
        let last = self.last_push_mono_ms.load(Ordering::Relaxed);
        last >= 0 && (self.mono_ms() - last) < 400
    }

    pub fn bpm(&self) -> f32 {
        let g = self.inner.lock();
        if g.period > 0.0 && g.confidence > 0.3 {
            60_000.0 / (g.period as f64 * g.hop_ms) as f32
        } else {
            0.0
        }
    }

    pub fn current(&self, now: i64) -> Option<AnalyzerFrame> {
        let mut g = self.inner.lock();
        let mut last = None;
        while let Some(front) = g.frames.front() {
            if front.at > now {
                break;
            }
            last = g.frames.pop_front();
        }
        last
    }

    pub fn drain_events(&self, now: i64, mut sink: impl FnMut(AnalyzerEvent)) {
        let mut g = self.inner.lock();
        while let Some(front) = g.events.front() {
            if front.at() > now {
                break;
            }
            let ev = g.events.pop_front().unwrap();
            if now - ev.at() < 250 {
                sink(ev);
            }
        }
    }
}

pub static ANALYZER: Lazy<Analyzer> = Lazy::new(Analyzer::new);

/// Fast radix-2 Cooley-Tukey in-place FFT (1-to-1 with Kotlin `Analyzer.fft`).
pub fn fft_inplace(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / len as f64;
        let wr = ang.cos() as f32;
        let wi = ang.sin() as f32;
        let half = len / 2;
        let mut i = 0;
        while i < n {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * cr - im[i + k + half] * ci;
                let v_im = re[i + k + half] * ci + im[i + k + half] * cr;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
            i += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_analyzer(sr: u32) -> Analyzer {
        let a = Analyzer::new();
        a.inner.lock().output_latency_ms = 0;
        a.set_sample_rate(sr);
        a
    }

    /// Deterministic xorshift PRNG for noise-burst hi-hats & noise floor tests.
    fn next_noise(state: &mut u64) -> f32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        ((x as f64 / u64::MAX as f64) * 2.0 - 1.0) as f32
    }

    /// Generates a synthetic 120 BPM track with punchy pitch-swept kicks on every beat
    /// and filtered noise-burst hi-hats on every off-beat eighth note.
    fn synth_kick_hat_track(sr: u32, duration_s: f64) -> Vec<f32> {
        let total = (sr as f64 * duration_s) as usize;
        let mut out = vec![0.0_f32; total];
        let beat_s = 0.5_f64; // 120 BPM
        let mut rng = 0x1234_5678_9abc_def0_u64;
        let mut prev_x1 = 0.0_f32;
        let mut prev_y1 = 0.0_f32;
        let mut prev_x2 = 0.0_f32;
        let mut prev_y2 = 0.0_f32;
        // Sample-rate-invariant cascaded 1-pole highpass (fc = 7000 Hz) so 44.1 / 48 / 96 kHz
        // produce identical hi-hat energy in the 6–14 kHz band.
        let alpha = (1.0 / (1.0 + 2.0 * PI * 7000.0 / sr as f64)) as f32;
        // Normalize passband gain at 10 kHz so 44.1 / 48 / 96 kHz have equal hi-hat loudness.
        let norm_10k = {
            let w = 2.0 * PI * 10_000.0 / sr as f64;
            let a = alpha as f64;
            let nr = 1.0 - w.cos();
            let ni = w.sin();
            let dr = 1.0 - a * w.cos();
            let di = a * w.sin();
            let h1 = a * (nr * nr + ni * ni).sqrt() / (dr * dr + di * di).sqrt();
            (1.0 / (h1 * h1).max(0.05)) as f32
        };

        for (i, sample) in out.iter_mut().enumerate() {
            let t = i as f64 / sr as f64;
            let pos = t % beat_s;
            let mut v = 0.0_f32;

            // Kick drum: exponential pitch sweep 130 Hz -> 52 Hz with snappy decay.
            if pos < 0.18 {
                let env = (-pos / 0.055).exp() as f32;
                let phase = 2.0 * PI * (52.0 * pos + (78.0 * 0.025) * (1.0 - (-pos / 0.025).exp()));
                v += env * 0.72 * (phase.sin() as f32);
            }

            // Off-beat hi-hat at 0.25 s: high-passed white noise burst.
            let hat_pos = (t + beat_s * 0.5) % beat_s;
            let n = next_noise(&mut rng);
            let y1 = alpha * (prev_y1 + n - prev_x1);
            prev_x1 = n;
            prev_y1 = y1;
            let hp = alpha * (prev_y2 + y1 - prev_x2);
            prev_x2 = y1;
            prev_y2 = hp;
            if hat_pos < 0.045 {
                let env = (-hat_pos / 0.012).exp() as f32;
                v += env * 0.35 * hp * norm_10k;
            }
            *sample = v.clamp(-0.98, 0.98);
        }
        out
    }

    fn run_offline(a: &Analyzer, sr: u32, pcm: &[f32]) -> (Vec<i64>, Vec<i64>) {
        let base_t = 1_000_000_i64;
        let chunk = 1024_usize;
        let mut kicks = Vec::new();
        let mut hats = Vec::new();
        let mut offset = 0_usize;
        while offset < pcm.len() {
            let end = (offset + chunk).min(pcm.len());
            let start_ms = base_t + (offset as i64 * 1000) / sr as i64;
            a.push_mono_at(&pcm[offset..end], start_ms);
            let drain_now = base_t + (end as i64 * 1000) / sr as i64 + 60;
            a.drain_events(drain_now, |ev| match ev {
                AnalyzerEvent::Kick { at, .. } => kicks.push(at - base_t),
                AnalyzerEvent::Hat { at, .. } => hats.push(at - base_t),
                AnalyzerEvent::Drop { .. } => {}
            });
            offset = end;
        }
        (kicks, hats)
    }

    #[test]
    fn tap_frames_have_no_artificial_future_holdback() {
        let a = make_analyzer(44_100);
        let now = 1_000_000_i64;
        let samples = vec![0.1f32; 2048];
        // Chunk ending right around playback time now -> center of window is ~23 ms in the past.
        a.push_mono_at(&samples, now - 24);
        let f = a.current(now);
        assert!(f.is_some(), "expected frame ready immediately at now");
        assert!(f.unwrap().at <= now);
    }

    #[test]
    fn synthetic_120bpm_kick_hat_accurate_across_sample_rates() {
        for &sr in &[44_100_u32, 48_000, 96_000] {
            let a = make_analyzer(sr);
            let pcm = synth_kick_hat_track(sr, 12.0);
            let (kicks, hats) = run_offline(&a, sr, &pcm);
            let bpm = a.bpm();

            assert!(
                (bpm - 120.0).abs() <= 2.0,
                "sr={sr}: expected BPM ~120±2, got {bpm:.2} (kicks={}, hats={})",
                kicks.len(),
                hats.len()
            );
            // Warmup skips ~0.7 s (~2 beats); out of ~22 remaining beats expect high hit recall.
            assert!(
                kicks.len() >= 16 && kicks.len() <= 24,
                "sr={sr}: unexpected kick count {}",
                kicks.len()
            );
            assert!(
                hats.len() >= 14,
                "sr={sr}: expected crisp off-beat hats, got {}",
                hats.len()
            );
            // Verify zero double-triggers (refractory >= 190 ms kick, >= 95 ms hat).
            for w in kicks.windows(2) {
                assert!(
                    w[1] - w[0] >= 180,
                    "sr={sr}: double kick trigger at {} -> {}",
                    w[0],
                    w[1]
                );
            }
            for w in hats.windows(2) {
                assert!(
                    w[1] - w[0] >= 85,
                    "sr={sr}: double hat trigger at {} -> {}",
                    w[0],
                    w[1]
                );
            }
        }
    }

    #[test]
    fn sustained_vibrato_sine_and_quiet_noise_floor_produce_no_false_triggers() {
        let sr = 48_000_u32;
        let a = make_analyzer(sr);

        // 6 seconds of sustained vibrato sine (80 Hz ± 3 Hz vibrato at 5.5 Hz).
        let n = (sr as f64 * 6.0) as usize;
        let mut vib = vec![0.0_f32; n];
        let mut phase = 0.0_f64;
        for (i, s) in vib.iter_mut().enumerate() {
            let t = i as f64 / sr as f64;
            let f = 80.0 + 3.0 * (2.0 * PI * 5.5 * t).sin();
            phase += 2.0 * PI * f / sr as f64;
            *s = 0.35 * (phase.sin() as f32);
        }
        let (kicks_vib, hats_vib) = run_offline(&a, sr, &vib);
        assert!(
            kicks_vib.is_empty() && hats_vib.is_empty(),
            "vibrato sine must not trigger false onsets: kicks={}, hats={}",
            kicks_vib.len(),
            hats_vib.len()
        );

        // 6 seconds of quiet noise floor (-52 dBFS ≈ 0.0025 RMS).
        a.flush();
        let mut rng = 0xfeed_face_cafe_babe_u64;
        let noise: Vec<f32> = (0..n).map(|_| next_noise(&mut rng) * 0.004).collect();
        let (kicks_n, hats_n) = run_offline(&a, sr, &noise);
        assert_eq!(kicks_n.len(), 0, "quiet noise floor must not trigger kicks");
        assert_eq!(hats_n.len(), 0, "quiet noise floor must not trigger hats");
    }

    #[test]
    fn clear_tap_buffer_preserves_bpm_and_confidence() {
        let sr = 44_100_u32;
        let a = make_analyzer(sr);
        let pcm = synth_kick_hat_track(sr, 10.0);
        let _ = run_offline(&a, sr, &pcm);
        let bpm_before = a.bpm();
        let conf_before = a.inner.lock().confidence;
        assert!(
            (bpm_before - 120.0).abs() <= 2.5 && conf_before > 0.3,
            "expected locked BPM before pause, got bpm={bpm_before} conf={conf_before}"
        );

        a.notify_tap_play_end(now_ms() + 40);
        a.clear_tap_buffer();

        assert_eq!(a.tap_cb_ms.load(Ordering::Relaxed), 0);
        assert!(!a.is_live());
        assert!((a.bpm() - bpm_before).abs() < 1e-4, "clear_tap_buffer must preserve BPM");
        assert!(
            (a.inner.lock().confidence - conf_before).abs() < 1e-4,
            "clear_tap_buffer must preserve confidence"
        );
    }

    #[test]
    fn low_bands_are_distinct() {
        let sr = 44_100_u32;
        let a = make_analyzer(sr);
        // Feed a pure 60 Hz tone and confirm bands[0..4] are not identical copies of bin 1.
        let n = 4096;
        let tone: Vec<f32> = (0..n)
            .map(|i| 0.5 * (2.0 * PI * 60.0 * i as f64 / sr as f64).sin() as f32)
            .collect();
        let now = 1_000_000_i64;
        a.push_mono_at(&tone, now - 100);
        let f = a.current(now).expect("expected frame");
        assert!(
            (f.bands[0] - f.bands[2]).abs() > 0.05 || (f.bands[1] - f.bands[3]).abs() > 0.05,
            "low bands must not duplicate bin 1: {:?}",
            &f.bands[0..4]
        );
    }
}
