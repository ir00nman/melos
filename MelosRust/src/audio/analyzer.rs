use crate::core::now_ms;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

pub const FFT_N: usize = 1024;
const HOP: usize = 512;
pub const BANDS: usize = 24;
const HIST: usize = 60;
const EHIST: usize = 690;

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

struct Inner {
    ring: Vec<f32>,
    written: u64,
    next_hop: u64,
    window: [f32; FFT_N],
    re: [f32; FFT_N],
    im: [f32; FFT_N],
    mag: [f32; FFT_N / 2],
    band_lo: [usize; BANDS],
    band_hi: [usize; BANDS],
    low_flux: [f32; HIST],
    hi_flux: [f32; HIST],
    h_idx: usize,
    prev_low: f32,
    prev_hi: f32,
    hops_since_kick: u32,
    hops_since_hat: u32,
    energy: Vec<f32>,
    e_idx: usize,
    e_count: usize,
    e_sum: f64,
    hops_since_drop: u32,
    peak_low: f32,
    hop: u64,
    onsets: VecDeque<u64>,
    period: u64,
    last_beat: u64,
    confidence: f32,
    rival: u64,
    rival_hits: u32,
    last_power: f32,
    events: VecDeque<AnalyzerEvent>,
    frames: VecDeque<AnalyzerFrame>,
    output_latency_ms: i64,
    sample_rate: i64,
}

impl Inner {
    fn new() -> Self {
        let mut window = [0.0f32; FFT_N];
        for (i, w) in window.iter_mut().enumerate() {
            *w = (0.5 - 0.5 * (2.0 * PI * i as f64 / (FFT_N - 1) as f64).cos()) as f32;
        }
        let mut band_lo = [1usize; BANDS];
        let mut band_hi = [2usize; BANDS];
        for b in 0..BANDS {
            let lo = ((FFT_N / 2) as f64 * 2.0f64.powf((b as f64 / BANDS as f64) * 9.0 - 9.0))
                .floor() as usize;
            band_lo[b] = lo.max(1);
            let hi = ((FFT_N / 2) as f64 * 2.0f64.powf(((b + 1) as f64 / BANDS as f64) * 9.0 - 9.0))
                .floor() as usize;
            band_hi[b] = hi.max(band_lo[b] + 1).min(FFT_N / 2);
        }
        let output_latency_ms = std::env::var("MELOS_LATENCY_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Self {
            ring: vec![0.0; 1 << 14],
            written: 0,
            next_hop: FFT_N as u64,
            window,
            re: [0.0; FFT_N],
            im: [0.0; FFT_N],
            mag: [0.0; FFT_N / 2],
            band_lo,
            band_hi,
            low_flux: [0.0; HIST],
            hi_flux: [0.0; HIST],
            h_idx: 0,
            prev_low: 0.0,
            prev_hi: 0.0,
            hops_since_kick: 1000,
            hops_since_hat: 1000,
            energy: vec![0.0; EHIST],
            e_idx: 0,
            e_count: 0,
            e_sum: 0.0,
            hops_since_drop: 100_000,
            peak_low: 0.2,
            hop: 0,
            onsets: VecDeque::new(),
            period: 0,
            last_beat: 0,
            confidence: 0.0,
            rival: 0,
            rival_hits: 0,
            last_power: 0.5,
            events: VecDeque::with_capacity(64),
            frames: VecDeque::with_capacity(64),
            output_latency_ms,
            sample_rate: 44100,
        }
    }

    fn flush(&mut self) {
        self.events.clear();
        self.frames.clear();
        self.ring.fill(0.0);
        self.written = 0;
        self.next_hop = FFT_N as u64;
        self.prev_low = 0.0;
        self.prev_hi = 0.0;
        self.low_flux.fill(0.0);
        self.hi_flux.fill(0.0);
        self.h_idx = 0;
        self.energy.fill(0.0);
        self.e_idx = 0;
        self.e_count = 0;
        self.e_sum = 0.0;
        self.hops_since_kick = 1000;
        self.hops_since_hat = 1000;
        self.hops_since_drop = 100_000;
        self.peak_low = 0.2;
        self.hop = 0;
        self.onsets.clear();
        self.period = 0;
        self.last_beat = 0;
        self.confidence = 0.0;
        self.rival = 0;
        self.rival_hits = 0;
        self.last_power = 0.5;
    }

    fn estimate_period(&mut self) {
        if self.onsets.len() < 8 {
            self.period = 0;
            return;
        }
        // Масштабируем диапазон 80–200 BPM (26–64 хопа при 44,1 кГц) под реальную частоту ЦАП (48/96 кГц)
        let scale = (self.sample_rate as f32 / 44100.0).clamp(0.5, 2.5);
        let lo_q = (26.0 * scale).round() as usize;
        let hi_q = ((64.0 * scale).round() as usize).min(158);
        let mid_q = 43.0 * scale;
        let max_d = 200.0 * scale;
        let mut hist = [0.0f32; 160];
        let list: Vec<u64> = self.onsets.iter().copied().collect();
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let d = (list[j] - list[i]) as f32;
                if d > max_d {
                    break;
                }
                for m in 1..=4 {
                    let q = d / m as f32;
                    if q < lo_q as f32 || q > hi_q as f32 {
                        continue;
                    }
                    let b = q as usize;
                    hist[b] += 1.0 / m as f32;
                    if b + 1 < hist.len() {
                        hist[b + 1] += 0.5 / m as f32;
                    }
                    if b > 0 {
                        hist[b - 1] += 0.5 / m as f32;
                    }
                }
            }
        }
        let mut best = 0usize;
        let mut best_v = 0.0f32;
        for (b, &h) in hist.iter().enumerate().take(hi_q + 1).skip(lo_q) {
            let prior = 1.0 - (b as f32 - mid_q).abs() / (60.0 * scale);
            let v = h * prior;
            if v > best_v {
                best_v = v;
                best = b;
            }
        }
        if best == 0 {
            return;
        }
        let best_u = best as u64;
        if self.period == 0 {
            self.period = best_u;
        } else if best_u.abs_diff(self.period) <= self.period / 10 {
            self.period = (self.period * 3 + best_u) / 4;
            self.rival = 0;
            self.rival_hits = 0;
        } else if best_u.abs_diff(self.rival) <= 2 {
            self.rival_hits += 1;
            if self.rival_hits >= 5 {
                self.period = best_u;
                self.rival = 0;
                self.rival_hits = 0;
            }
        } else {
            self.rival = best_u;
            self.rival_hits = 1;
        }
    }

    fn push_event(&mut self, ev: AnalyzerEvent) {
        self.events.push_back(ev);
        while self.events.len() > 128 {
            self.events.pop_front();
        }
    }

    fn analyze(&mut self, end: u64, play_at: i64) {
        let mask = (self.ring.len() - 1) as u64;
        for i in 0..FFT_N {
            let idx = ((end - FFT_N as u64 + i as u64) & mask) as usize;
            self.re[i] = self.ring[idx] * self.window[i];
            self.im[i] = 0.0;
        }
        fft_inplace(&mut self.re, &mut self.im);
        let mut total = 0.0f32;
        for k in 0..(FFT_N / 2) {
            let m = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt();
            self.mag[k] = m;
            total += m * m;
        }
        let rms = (total / (FFT_N / 2) as f32).sqrt() / 8.0;

        let mut bands = [0.0f32; BANDS];
        for b in 0..BANDS {
            let lo = self.band_lo[b];
            let hi = self.band_hi[b];
            let sum: f32 = self.mag[lo..hi].iter().sum();
            bands[b] = ((1.0 + sum / (hi - lo) as f32 * 6.0).ln() / 3.2).clamp(0.0, 1.0);
        }
        let sr = self.sample_rate.max(8000) as usize;
        let low_lo = ((43 * FFT_N) / sr).clamp(1, FFT_N / 2 - 4);
        let low_hi = ((215 * FFT_N) / sr).clamp(low_lo + 3, FFT_N / 2 - 1);
        let hi_lo = ((2600 * FFT_N) / sr).clamp(low_hi + 1, FFT_N / 2 - 2);
        let hi_hi = ((12920 * FFT_N) / sr).clamp(hi_lo + 1, FFT_N / 2 - 1);
        let low: f32 = self.mag[low_lo..=low_hi].iter().sum();
        let high: f32 = self.mag[hi_lo..=hi_hi].iter().sum();
        let low_l = (1.0 + low).ln();
        let high_l = (1.0 + high * 0.2).ln();
        let lf = (low_l - self.prev_low).max(0.0);
        let hf = (high_l - self.prev_hi).max(0.0);
        self.prev_low = low_l;
        self.prev_hi = high_l;
        self.low_flux[self.h_idx] = lf;
        self.hi_flux[self.h_idx] = hf;
        self.h_idx = (self.h_idx + 1) % HIST;
        self.hops_since_kick += 1;
        self.hops_since_hat += 1;
        self.hops_since_drop += 1;

        let mean_of = |a: &[f32; HIST]| -> f32 { a.iter().sum::<f32>() / a.len() as f32 };
        let thr = |a: &[f32; HIST], k: f32| -> f32 {
            let m = mean_of(a);
            let var: f32 = a.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / a.len() as f32;
            m + k * var.sqrt()
        };
        self.peak_low = (self.peak_low * 0.9995).max(low_l);
        self.hop += 1;
        let onset = lf > thr(&self.low_flux, 1.6) + 0.05
            && low_l > self.peak_low * 0.5
            && self.hops_since_kick > 8;
        let power = ((low_l / self.peak_low.max(0.1)) * 1.3 - 0.35).clamp(0.25, 1.0);
        if onset {
            self.hops_since_kick = 0;
            self.onsets.push_back(self.hop);
            while let Some(&first) = self.onsets.front() {
                if self.hop - first > 690 {
                    self.onsets.pop_front();
                } else {
                    break;
                }
            }
        }
        if self.hop.is_multiple_of(16) {
            self.estimate_period();
        }
        let p = self.period;
        if p > 0 {
            let pred = self.last_beat + p;
            if onset && (self.last_beat == 0 || self.hop.abs_diff(pred) <= 6 || self.hop - self.last_beat > p * 2) {
                self.last_beat = self.hop;
                self.confidence = (self.confidence + 0.2).min(1.0);
                self.last_power = power;
                self.push_event(AnalyzerEvent::Kick { at: play_at, power });
            } else if self.hop >= pred + 6 && self.confidence > 0.3 {
                self.last_beat = pred;
                self.confidence = (self.confidence - 0.08).max(0.0);
                let back_ms = 6 * HOP as i64 * 1000 / self.sample_rate.max(8000);
                self.push_event(AnalyzerEvent::Kick {
                    at: play_at - back_ms,
                    power: self.last_power * 0.85,
                });
            }
        } else if onset && self.hops_since_kick == 0 && self.hop.saturating_sub(self.last_beat) > 25 {
            self.last_beat = self.hop;
            self.push_event(AnalyzerEvent::Kick { at: play_at, power });
        }

        if hf > thr(&self.hi_flux, 1.8) + 0.04 && self.hops_since_hat > 7 {
            self.hops_since_hat = 0;
            let hp = (hf / (mean_of(&self.hi_flux) + 0.1) / 4.0).clamp(0.2, 1.0);
            self.push_event(AnalyzerEvent::Hat { at: play_at, power: hp });
        }

        let e = rms * 0.5 + (low_l / self.peak_low.max(1.0)) * 0.5;
        if self.e_count == EHIST {
            self.e_sum -= self.energy[self.e_idx] as f64;
        } else {
            self.e_count += 1;
        }
        self.energy[self.e_idx] = e;
        self.e_sum += e as f64;
        self.e_idx = (self.e_idx + 1) % EHIST;

        let mut intensity = 0.0f32;
        if self.e_count > 320 {
            let mean_back = |from: usize, to: usize| -> f32 {
                let mut s = 0.0f32;
                let mut idx = (self.e_idx + EHIST - 1 - from) % EHIST;
                for _ in from..to {
                    s += self.energy[idx];
                    idx = (idx + EHIST - 1) % EHIST;
                }
                s / (to - from) as f32
            };
            let recent = mean_back(0, 22);
            let before = mean_back(43, 300);
            let all = (self.e_sum / self.e_count as f64) as f32;
            intensity = ((recent / all.max(0.02) - 1.0) / 0.35).clamp(0.0, 1.0);
            if recent > before * 1.4 && recent > 0.25 && low_l > self.peak_low * 0.7 && self.hops_since_drop > 690 {
                self.hops_since_drop = 0;
                let dp = (recent / before.max(0.02) - 1.0).clamp(0.3, 1.0);
                self.push_event(AnalyzerEvent::Drop { at: play_at, power: dp });
            }
        }
        let treble: f32 = bands[(BANDS - 8)..BANDS].iter().sum::<f32>() / 8.0;
        let bass = (bands[0] + bands[1] + bands[2] + bands[3]) / 4.0;
        let low_e: f32 = self.mag[1..=4].iter().map(|m| m * m).sum();
        self.frames.push_back(AnalyzerFrame {
            at: play_at,
            bands,
            level: rms.clamp(0.0, 1.0),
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
    last_push_at: AtomicI64,
    tap_cons: Mutex<Option<HeapCons<f32>>>,
    tap_buf: Mutex<Vec<f32>>,
    tap_cb_ms: AtomicI64,
    tap_flush: AtomicBool,
}

impl Analyzer {
    /// Создаёт lock-free канал от аудио-колбэка cpal прямо в анализатор (0 мютексов в real-time потоке, 0 мс задержки декодера).
    pub fn attach_tap(&self) -> HeapProd<f32> {
        let rb = HeapRb::<f32>::new(32_768);
        let (prod, cons) = rb.split();
        *self.tap_cons.lock() = Some(cons);
        self.tap_cb_ms.store(0, Ordering::Relaxed);
        prod
    }

    #[inline]
    pub fn notify_tap_play_end(&self, play_end_ms: i64) {
        self.tap_cb_ms.store(play_end_ms, Ordering::Relaxed);
    }

    /// Забирает свежие моно-сэмплы, только что отданные в CoreAudio/WASAPI, и прогоняет их через FFT.
    pub fn pump_tap(&self) {
        let mut scratch = [0.0f32; 4096];
        let mut total_buf = self.tap_buf.lock();
        total_buf.clear();
        {
            let mut cons_g = self.tap_cons.lock();
            let Some(cons) = cons_g.as_mut() else { return };
            if self.tap_flush.swap(false, Ordering::AcqRel) {
                while cons.try_pop().is_some() {}
                return;
            }
            // Если UI долго спал (например, окно было свёрнуто), не перевариваем старую историю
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
        let sr = self.inner.lock().sample_rate.max(8000);
        let chunk_ms = (total_buf.len() as i64 * 1000) / sr;
        // end_play_ms — слышимое время конца последнего отданного куска; start_play_ms — момент его начала
        let start_play_ms = if end_play_ms > 0 && (now - end_play_ms).abs() < 300 {
            end_play_ms - chunk_ms
        } else {
            now - chunk_ms
        };
        self.push_mono_at(&total_buf, start_play_ms);
    }

    pub fn set_sample_rate(&self, rate: u32) {
        self.inner.lock().sample_rate = (rate as i64).max(8000);
    }

    pub fn push_mono_at(&self, mono: &[f32], start_ms: i64) {
        if mono.is_empty() {
            return;
        }
        self.last_push_at.store(now_ms(), Ordering::Relaxed);
        let mut g = self.inner.lock();
        let sr = g.sample_rate.max(8000);
        let start_pos = g.written;
        let mask = (g.ring.len() - 1) as u64;
        for &s in mono {
            let idx = (g.written & mask) as usize;
            g.ring[idx] = if s.is_finite() { s } else { 0.0 };
            g.written += 1;
            while g.written >= g.next_hop {
                // Центр окна Ханна [next_hop - FFT_N, next_hop) находится на next_hop - FFT_N/2
                let center_off = g.next_hop as i64 - (FFT_N as i64 / 2) - start_pos as i64;
                let play_at = start_ms + g.output_latency_ms + (center_off * 1000 / sr);
                let hop = g.next_hop;
                g.analyze(hop, play_at);
                g.next_hop += HOP as u64;
            }
        }
    }

    pub fn flush(&self) {
        self.last_push_at.store(0, Ordering::Relaxed);
        self.tap_cb_ms.store(0, Ordering::Relaxed);
        self.tap_flush.store(true, Ordering::Release);
        if let Some(cons) = self.tap_cons.lock().as_mut() {
            while cons.try_pop().is_some() {}
        }
        self.inner.lock().flush();
    }

    pub fn is_live(&self) -> bool {
        now_ms() - self.last_push_at.load(Ordering::Relaxed) < 400
    }

    pub fn bpm(&self) -> f32 {
        let g = self.inner.lock();
        if g.period > 0 && g.confidence > 0.3 {
            60_000.0 / (g.period as f32 * HOP as f32 * 1000.0 / g.sample_rate.max(8000) as f32)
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

pub static ANALYZER: Lazy<Analyzer> = Lazy::new(|| Analyzer {
    inner: Mutex::new(Inner::new()),
    last_push_at: AtomicI64::new(0),
    tap_cons: Mutex::new(None),
    tap_buf: Mutex::new(Vec::with_capacity(8192)),
    tap_cb_ms: AtomicI64::new(0),
    tap_flush: AtomicBool::new(false),
});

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

    #[test]
    fn tap_frames_have_no_artificial_future_holdback() {
        let a = Analyzer {
            inner: Mutex::new(Inner::new()),
            last_push_at: AtomicI64::new(0),
            tap_cons: Mutex::new(None),
            tap_buf: Mutex::new(Vec::with_capacity(8192)),
            tap_cb_ms: AtomicI64::new(0),
            tap_flush: AtomicBool::new(false),
        };
        a.inner.lock().output_latency_ms = 0;
        let now = 1_000_000_i64;
        let samples = vec![0.1f32; FFT_N];
        // Chunk ending right around playback time now -> center of window is ~11 ms in the past
        a.push_mono_at(&samples, now - 12);
        let f = a.current(now);
        assert!(f.is_some(), "expected frame ready immediately at now");
        assert!(f.unwrap().at <= now);
    }
}
