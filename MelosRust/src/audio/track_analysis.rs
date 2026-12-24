use crate::audio::analyzer::fft_inplace;
use crate::audio::drop_detector::{detect as detect_drops, LyricTiming};
use crate::core::{atomic_write_text, sha_hex, HTTP, PATHS, RUNTIME};
use base64::Engine;
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const SPEC_BANDS: usize = 24;
pub const SPEC_MS: f32 = 4.0 * 256.0 * 1000.0 / 22050.0; // ~46.44 ms

const SR: u32 = 22050;
const SPEC_HOPS: usize = 4;
const N: usize = 1024;
const HOP: usize = 256;
const HOP_MS: f64 = HOP as f64 * 1000.0 / SR as f64;
// SuperFlux onset peak hits on the leading Hann slope (~WINDOW_CENTER_MS + 0.5*HOP_MS)
const WINDOW_CENTER_MS: f64 = (N as f64 * 0.5) * 1000.0 / SR as f64; // ~23.22 ms
const ONSET_TIME_OFFSET_MS: f64 = WINDOW_CENTER_MS + HOP_MS * 0.90; // ~33.67 ms (SuperFlux peak on leading Hann slope)
/// Timestamp offset (ms) of pooled spectrum/level/feature entry 0 (center of hops 0..4).
pub const SPEC_OFFSET_MS: f32 = (WINDOW_CENTER_MS + 1.5 * HOP_MS) as f32;

const CACHE_VERSION: &str = "v10";
const RESAMPLE_CUTOFF_HZ: f64 = 9500.0;
const RESAMPLE_BASE_TAPS: usize = 49;

// SuperFlux & band definitions at SR = 22050, N = 1024 (~21.533 Hz/bin)
const SUPERFLUX_GAMMA: f32 = 100.0;
const KICK_LO: usize = 2; // 43.1 Hz
const KICK_HI: usize = 6; // 129.2 Hz
const KICK_CLICK_LO: usize = 93; // 2002.6 Hz
const KICK_CLICK_HI: usize = 195; // 4199.0 Hz
const SNARE_BODY_LO: usize = 7; // 150.7 Hz
const SNARE_BODY_HI: usize = 14; // 301.5 Hz
const SNARE_CRACK_LO: usize = 84; // 1808.8 Hz
const SNARE_CRACK_HI: usize = 255; // 5491.0 Hz
const HAT_LO: usize = 279; // 6007.8 Hz
const HAT_HI: usize = 492; // 10594.3 Hz (strictly below 11025 Hz Nyquist)

const SIG_N: usize = 13;
const SIG_RANGES: [(usize, usize); SIG_N] = [
    (1, 3),
    (3, 5),
    (5, 8),
    (8, 12),
    (12, 24),
    (24, 52),
    (52, 110),
    (110, 230),
    (230, 279),
    (279, 330),
    (330, 385),
    (385, 440),
    (440, 493),
];

/// Unnormalized band power ratio threshold (`E_low / E_snare_crack`) to mask kick bleed on snares.
const SNARE_MASK_RATIO: f32 = 4.0;
const SNARE_MASK_MS: f64 = 25.0;

#[inline]
fn frame_ms(frame: usize) -> f64 {
    frame as f64 * HOP_MS + ONSET_TIME_OFFSET_MS
}

#[inline]
fn frame_ms_i64(frame: usize) -> i64 {
    frame_ms(frame).round() as i64
}

/// Computes strictly monotonic, non-overlapping log-spaced FFT bin edges for `SPEC_BANDS`.
fn compute_spec_edges() -> ([usize; SPEC_BANDS], [usize; SPEC_BANDS]) {
    let total_bins = N / 2; // 512 (exclusive upper bound)
    let mut edges = [0usize; SPEC_BANDS + 1];
    edges[0] = 1;
    for b in 1..=SPEC_BANDS {
        let frac = b as f64 / SPEC_BANDS as f64;
        let raw = (total_bins as f64).powf(frac).round() as usize;
        let min_edge = edges[b - 1] + 1;
        let max_edge = total_bins - (SPEC_BANDS - b);
        edges[b] = raw.clamp(min_edge, max_edge);
    }
    edges[SPEC_BANDS] = total_bins;
    let mut lo = [1usize; SPEC_BANDS];
    let mut hi = [2usize; SPEC_BANDS];
    lo[..SPEC_BANDS].copy_from_slice(&edges[..SPEC_BANDS]);
    hi[..SPEC_BANDS].copy_from_slice(&edges[1..=SPEC_BANDS]);
    (lo, hi)
}

/// Linear-phase Blackman-windowed sinc anti-aliasing resampler to `SR` (22050 Hz).
struct Resampler {
    src_sr: f64,
    step: f64,
    kernel: Vec<f32>,
    half: usize,
    buf: Vec<f32>,
    pos: f64,
}

impl Resampler {
    fn new(src_sr: u32) -> Self {
        let sr = src_sr.max(8000) as f64;
        let target = SR as f64;
        let step = sr / target;
        let (kernel, half) = if sr > target {
            let taps = if sr <= 50_000.0 {
                RESAMPLE_BASE_TAPS
            } else {
                (((RESAMPLE_BASE_TAPS as f64 * sr / 48_000.0).round() as usize) | 1).min(193)
            };
            let half = taps / 2;
            let norm_fc = (RESAMPLE_CUTOFF_HZ / sr).min(0.45);
            let mut k = vec![0.0f64; taps];
            let mut sum = 0.0f64;
            for (n, slot) in k.iter_mut().enumerate() {
                let x = n as f64 - half as f64;
                let sinc = if x.abs() < 1e-12 {
                    2.0 * norm_fc
                } else {
                    (2.0 * PI * norm_fc * x).sin() / (PI * x)
                };
                let w = 0.42
                    - 0.5 * (2.0 * PI * n as f64 / (taps - 1) as f64).cos()
                    + 0.08 * (4.0 * PI * n as f64 / (taps - 1) as f64).cos();
                let v = sinc * w;
                *slot = v;
                sum += v;
            }
            let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
            let kf: Vec<f32> = k.into_iter().map(|v| (v * inv) as f32).collect();
            (kf, half)
        } else {
            (Vec::new(), 0)
        };
        let buf = if half > 0 { vec![0.0f32; half] } else { Vec::new() };
        Self {
            src_sr: sr,
            step,
            kernel,
            half,
            buf,
            pos: half as f64,
        }
    }

    #[inline]
    fn filter_at(&self, center: usize) -> f32 {
        let start = center - self.half;
        let mut acc = 0.0f32;
        for (j, &c) in self.kernel.iter().enumerate() {
            acc += self.buf[start + j] * c;
        }
        acc
    }

    fn drain_available(&mut self, out: &mut Vec<f32>, max_samples: usize) {
        if self.kernel.is_empty() {
            while (self.pos as usize) + 1 < self.buf.len() && out.len() < max_samples {
                let i0 = self.pos as usize;
                let frac = (self.pos - i0 as f64) as f32;
                let s = self.buf[i0] + (self.buf[i0 + 1] - self.buf[i0]) * frac;
                out.push(s);
                self.pos += self.step;
            }
            let consume = self.pos as usize;
            if consume >= 1024 {
                self.buf.drain(0..consume);
                self.pos -= consume as f64;
            }
        } else {
            while (self.pos as usize) + 1 + self.half < self.buf.len() && out.len() < max_samples {
                let i0 = self.pos as usize;
                let frac = (self.pos - i0 as f64) as f32;
                let y0 = self.filter_at(i0);
                let y1 = self.filter_at(i0 + 1);
                out.push(y0 + (y1 - y0) * frac);
                self.pos += self.step;
            }
            let consume = (self.pos as usize).saturating_sub(self.half);
            if consume >= 1024 {
                self.buf.drain(0..consume);
                self.pos -= consume as f64;
            }
        }
    }

    fn push_interleaved(
        &mut self,
        samples: &[f32],
        frames: usize,
        chs: usize,
        out: &mut Vec<f32>,
        max_samples: usize,
    ) {
        let exact = (self.src_sr - SR as f64).abs() < 1e-6;
        if exact {
            let rem = max_samples.saturating_sub(out.len());
            for f in 0..frames.min(rem) {
                let mut mono = 0.0f32;
                for c in 0..chs {
                    let s = samples[f * chs + c];
                    if s.is_finite() {
                        mono += s;
                    }
                }
                out.push(mono / chs as f32);
            }
            return;
        }
        self.buf.reserve(frames);
        for f in 0..frames {
            let mut mono = 0.0f32;
            for c in 0..chs {
                let s = samples[f * chs + c];
                if s.is_finite() {
                    mono += s;
                }
            }
            self.buf.push(mono / chs as f32);
        }
        self.drain_available(out, max_samples);
    }

    fn flush(&mut self, out: &mut Vec<f32>, max_samples: usize) {
        if (self.src_sr - SR as f64).abs() < 1e-6 {
            return;
        }
        let pad = self.half + 2;
        self.buf.extend(std::iter::repeat_n(0.0f32, pad));
        self.drain_available(out, max_samples);
    }
}

/// 1-to-1 compatible JSON schema with Kotlin `TrackMap` (`cache/analysis/<sha>.v10.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMap {
    pub duration_ms: i64,
    pub bpm: f32,
    pub beats: Vec<i64>,
    pub strength: Vec<f32>,
    pub downbeat: Vec<bool>,
    pub energy: Vec<f32>,
    pub drops: Vec<i64>,
    pub drop_ends: Vec<i64>,
    pub builds: Vec<i64>,
    #[serde(default)]
    pub spectrum: String,
    #[serde(default)]
    pub levels: String,
    #[serde(default)]
    pub sections: Vec<i64>,
    #[serde(default)]
    pub section_energy: Vec<f32>,
    #[serde(default)]
    pub drop_strength: Vec<f32>,
    #[serde(default)]
    pub features: String,
    #[serde(default)]
    pub kicks: Vec<i64>,
    #[serde(default)]
    pub kick_power: Vec<f32>,
    #[serde(default)]
    pub snares: Vec<i64>,
    #[serde(default)]
    pub snare_power: Vec<f32>,
    #[serde(default)]
    pub hats: Vec<i64>,
    #[serde(default)]
    pub hat_power: Vec<f32>,

    #[serde(skip)]
    spec_bytes: Vec<u8>,
    #[serde(skip)]
    level_bytes: Vec<u8>,
    #[serde(skip)]
    feat_bytes: Vec<u8>,
}

impl TrackMap {
    pub fn hydrate(mut self) -> Self {
        let dec = base64::engine::general_purpose::STANDARD;
        self.spec_bytes = dec.decode(&self.spectrum).unwrap_or_default();
        self.level_bytes = dec.decode(&self.levels).unwrap_or_default();
        self.feat_bytes = dec.decode(&self.features).unwrap_or_default();
        self
    }

    pub fn has_spectrum(&self) -> bool {
        !self.spec_bytes.is_empty()
    }

    pub fn with_lyrics(&self, lines: &[LyricTiming]) -> Self {
        if self.feat_bytes.is_empty() || self.beats.is_empty() {
            return self.clone();
        }
        let bars: Vec<i64> = self
            .beats
            .iter()
            .enumerate()
            .filter(|(i, _)| self.downbeat.get(*i).copied().unwrap_or(false))
            .map(|(_, &b)| b)
            .collect();
        let det = detect_drops(&bars, &self.feat_bytes, Some(lines), Some(&self.beats));
        let mut out = self.clone();
        out.drops = det.drops;
        out.drop_ends = det.drop_ends;
        out.builds = det.builds;
        out.drop_strength = det.strength;
        out
    }

    pub fn spectrum_at(&self, ms: i64, out: &mut [f32]) {
        let frames = self.spec_bytes.len() / SPEC_BANDS;
        if frames == 0 {
            out.fill(0.0);
            return;
        }
        let f = ((ms as f32 - SPEC_OFFSET_MS) / SPEC_MS).clamp(0.0, (frames - 1) as f32);
        let i0 = f as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let t = f - i0 as f32;
        for b in 0..out.len().min(SPEC_BANDS) {
            let a = self.spec_bytes[i0 * SPEC_BANDS + b] as f32 / 255.0;
            let c = self.spec_bytes[i1 * SPEC_BANDS + b] as f32 / 255.0;
            out[b] = a + (c - a) * t;
        }
    }

    pub fn level_at(&self, ms: i64) -> f32 {
        let frames = self.level_bytes.len();
        if frames == 0 {
            return 0.0;
        }
        let f = ((ms as f32 - SPEC_OFFSET_MS) / SPEC_MS).clamp(0.0, (frames - 1) as f32);
        let i0 = f as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let t = f - i0 as f32;
        let a = self.level_bytes[i0] as f32 / 255.0;
        let c = self.level_bytes[i1] as f32 / 255.0;
        a + (c - a) * t
    }

    pub fn energy_at(&self, ms: i64) -> f32 {
        if self.energy.is_empty() {
            return 0.0;
        }
        let i = ((ms / 100) as isize).clamp(0, self.energy.len() as isize - 1) as usize;
        self.energy[i]
    }

    pub fn tension_at(&self, ms: i64) -> f32 {
        for k in 0..self.drops.len().min(self.builds.len()) {
            let b = self.builds[k];
            let d = self.drops[k];
            if ms >= b && ms < d {
                let u = (ms - b) as f32 / (d - b).max(1) as f32;
                return u * u;
            }
        }
        0.0
    }

    pub fn section_at(&self, ms: i64) -> isize {
        if self.sections.is_empty() {
            return -1;
        }
        let mut lo = 0usize;
        let mut hi = self.sections.len() - 1;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.sections[mid] <= ms {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo as isize
    }

    pub fn next_section(&self, ms: i64) -> Option<i64> {
        let s = self.section_at(ms);
        if s < 0 {
            None
        } else {
            self.sections.get((s + 1) as usize).copied()
        }
    }

    pub fn bar_ms(&self, ms: i64) -> i64 {
        let mut lo = 0usize;
        let mut hi = self.beats.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.beats[mid] <= ms {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let a = (0..lo).rev().find(|&i| self.downbeat.get(i).copied().unwrap_or(false));
        let b = (lo..self.beats.len()).find(|&i| self.downbeat.get(i).copied().unwrap_or(false));
        match (a, b) {
            (Some(ia), Some(ib)) if ib > ia => self.beats[ib] - self.beats[ia],
            _ if self.bpm.is_finite() && self.bpm > 0.0 => {
                (240_000.0 / self.bpm.clamp(20.0, 300.0)) as i64
            }
            _ => 2000,
        }
    }

    pub fn drop_at(&self, ms: i64) -> f32 {
        for k in 0..self.drops.len().min(self.drop_ends.len()) {
            if ms >= self.drops[k] && ms < self.drop_ends[k] {
                return (0.6 + 0.4 * self.energy_at(ms)).clamp(0.0, 1.0);
            }
        }
        0.0
    }
}

pub struct TrackAnalysis {
    current: RwLock<Option<(String, Arc<TrackMap>)>>,
    lyrics_for: Mutex<Option<(String, Vec<LyricTiming>)>>,
    pending_id: Mutex<Option<String>>,
}

impl TrackAnalysis {
    pub fn map_for(&self, media_id: Option<&str>) -> Option<Arc<TrackMap>> {
        let id = media_id?;
        let g = self.current.read();
        g.as_ref().filter(|(k, _)| k == id).map(|(_, m)| m.clone())
    }

    fn publish(&self, media_id: &str, raw: TrackMap) {
        let lines = {
            let g = self.lyrics_for.lock();
            g.as_ref().filter(|(k, _)| k == media_id).map(|(_, v)| v.clone())
        };
        let final_map = match lines {
            Some(l) => raw.with_lyrics(&l),
            None => raw,
        };
        *self.current.write() = Some((media_id.to_string(), Arc::new(final_map)));
    }

    pub fn apply_lyrics(&self, media_id: &str, lines: Vec<LyricTiming>) {
        *self.lyrics_for.lock() = Some((media_id.to_string(), lines.clone()));
        let cur = self.map_for(Some(media_id));
        if let Some(m) = cur {
            let id = media_id.to_string();
            RUNTIME.spawn_blocking(move || {
                let updated = m.with_lyrics(&lines);
                let mut w = TRACK_ANALYSIS.current.write();
                if w.as_ref().map(|(k, _)| k.as_str()) == Some(&id) {
                    *w = Some((id, Arc::new(updated)));
                }
            });
        }
    }

    /// Analyze track in pure Rust via `symphonia` (reads existing `.v10.json` cache first!).
    /// Не более 1 анализа одновременно + немедленная отмена устаревших задач при переключении треков.
    pub fn request(&self, media_id: &str, url: &str, is_hls: bool, user_agent: Option<&str>) {
        if self.map_for(Some(media_id)).is_some() {
            return;
        }
        {
            let mut pend = self.pending_id.lock();
            if pend.as_deref() == Some(media_id) {
                return;
            }
            *pend = Some(media_id.to_string());
        }
        let gen = ANALYSIS_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let id = media_id.to_string();
        let url = url.to_string();
        let ua = user_agent.map(str::to_string);
        RUNTIME.spawn(async move {
            let is_stale = || ANALYSIS_GEN.load(Ordering::Acquire) != gen;
            let cache_path = PATHS
                .analysis_dir()
                .join(format!("{}.{}.json", sha_hex(&id), CACHE_VERSION));
            if let Ok(text) = tokio::fs::read_to_string(&cache_path).await {
                if let Ok(map) = serde_json::from_str::<TrackMap>(&text) {
                    if !is_stale() {
                        TRACK_ANALYSIS.publish(&id, map.hydrate());
                    }
                    return;
                }
            }
            // Даём VLC/декодеру первым захватить поток: двойное одновременное скачивание signed CDN URL провоцирует 403 и лаги
            if url.starts_with("http://") || url.starts_with("https://") {
                for _ in 0..15 {
                    if is_stale() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            let Ok(_permit) = ANALYSIS_SEM.acquire().await else {
                return;
            };
            if is_stale() {
                return;
            }
            let ext_hint = url
                .split('?')
                .next()
                .and_then(|s| s.rsplit('.').next())
                .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or("")
                .to_lowercase();
            // Symphonia не декодирует opus/wma — не скачиваем зря
            if matches!(ext_hint.as_str(), "opus" | "wma") {
                if !is_stale() {
                    let mut pend = TRACK_ANALYSIS.pending_id.lock();
                    if pend.as_deref() == Some(id.as_str()) {
                        *pend = None;
                    }
                }
                return;
            }
            enum AnalysisInput {
                File(std::path::PathBuf),
                Bytes(Vec<u8>),
            }
            // Fetch input (stream local files directly without reading 100 MB into RAM on Tokio workers)
            let input: Option<AnalysisInput> = if is_hls || url.contains(".m3u8") {
                if crate::core::NetStatus::is_offline() {
                    None
                } else {
                    let cancel = Arc::new(AtomicBool::new(false));
                    let cancel_w = cancel.clone();
                    let watcher = RUNTIME.spawn(async move {
                        while !cancel_w.load(Ordering::Relaxed) {
                            if ANALYSIS_GEN.load(Ordering::Acquire) != gen {
                                cancel_w.store(true, Ordering::Release);
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        }
                    });
                    let out = crate::audio::engine::fetch_hls_audio_capped(
                        &url,
                        ua.as_deref(),
                        &cancel,
                        Some(36 * 1024 * 1024),
                    )
                    .await
                    .ok();
                    cancel.store(true, Ordering::Release);
                    watcher.abort();
                    if is_stale() {
                        None
                    } else {
                        out.map(AnalysisInput::Bytes)
                    }
                }
            } else if let Ok(u) = url::Url::parse(&url) {
                if u.scheme() == "file" {
                    u.to_file_path().ok().map(AnalysisInput::File)
                } else if crate::core::NetStatus::is_offline() {
                    None
                } else {
                    use futures_util::StreamExt;
                    let mut req = HTTP.get(&url).timeout(std::time::Duration::from_secs(45));
                    if let Some(ref u_agent) = ua {
                        req = req.header("User-Agent", u_agent);
                    }
                    match req.send().await {
                        Ok(r) if r.status().is_success() => {
                            if r.content_length().is_some_and(|n| n > 36 * 1024 * 1024) {
                                None
                            } else {
                                let cap = r.content_length().unwrap_or(0).min(24 * 1024 * 1024) as usize;
                                let mut buf = Vec::with_capacity(cap);
                                let mut stream = r.bytes_stream();
                                let mut ok = true;
                                while let Some(chunk) = stream.next().await {
                                    if is_stale() || buf.len() > 36 * 1024 * 1024 {
                                        ok = false;
                                        break;
                                    }
                                    match chunk {
                                        Ok(b) => buf.extend_from_slice(&b),
                                        Err(_) => {
                                            ok = false;
                                            break;
                                        }
                                    }
                                }
                                if ok && !buf.is_empty() {
                                    Some(AnalysisInput::Bytes(buf))
                                } else {
                                    None
                                }
                            }
                        }
                        _ => None,
                    }
                }
            } else {
                None
            };
            let Some(input) = input else {
                if !is_stale() {
                    let mut pend = TRACK_ANALYSIS.pending_id.lock();
                    if pend.as_deref() == Some(id.as_str()) {
                        *pend = None;
                    }
                }
                return;
            };
            if is_stale() {
                drop(input);
                return;
            }
            let id_clone = id.clone();
            let analyzed = tokio::task::spawn_blocking(move || {
                let pcm = match input {
                    AnalysisInput::File(path) => decode_mono_22k_file(&path, &ext_hint, gen)?,
                    AnalysisInput::Bytes(bytes) => decode_mono_22k(bytes, &ext_hint, gen)?,
                };
                if ANALYSIS_GEN.load(Ordering::Acquire) != gen {
                    return None;
                }
                Some(analyze_mono_22k(&pcm))
            })
            .await
            .ok()
            .flatten();

            if let Some(map) = analyzed {
                if !is_stale() {
                    TRACK_ANALYSIS.publish(&id_clone, map.clone());
                }
                if let Ok(s) = serde_json::to_string(&map) {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = atomic_write_text(&cache_path, &s);
                    })
                    .await;
                }
            } else if !is_stale() {
                let mut pend = TRACK_ANALYSIS.pending_id.lock();
                if pend.as_deref() == Some(id_clone.as_str()) {
                    *pend = None;
                }
            }
        });
    }
}

static ANALYSIS_GEN: AtomicU64 = AtomicU64::new(0);
static ANALYSIS_SEM: Lazy<tokio::sync::Semaphore> = Lazy::new(|| tokio::sync::Semaphore::new(1));

pub static TRACK_ANALYSIS: Lazy<TrackAnalysis> = Lazy::new(|| TrackAnalysis {
    current: RwLock::new(None),
    lyrics_for: Mutex::new(None),
    pending_id: Mutex::new(None),
});

fn decode_mono_22k_file(path: &std::path::Path, ext_hint: &str, gen: u64) -> Option<Vec<f32>> {
    let fmt_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut hint = Hint::new();
    let ext = if !ext_hint.is_empty() && ext_hint != "m3u8" {
        ext_hint.to_string()
    } else {
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    if !ext.is_empty() {
        hint.with_extension(&ext);
    }
    let file = fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &fmt_opts, &MetadataOptions::default())
        .or_else(|_| {
            let f2 = fs::File::open(path).map_err(symphonia::core::errors::Error::IoError)?;
            let mss2 = MediaSourceStream::new(Box::new(f2), Default::default());
            symphonia::default::get_probe().format(&Hint::new(), mss2, &fmt_opts, &MetadataOptions::default())
        })
        .ok()?;
    decode_probed_mono_22k(probed.format, gen)
}

fn decode_mono_22k(bytes: Vec<u8>, ext_hint: &str, gen: u64) -> Option<Vec<f32>> {
    let fmt_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let probed = {
        let mut hint = Hint::new();
        if !ext_hint.is_empty() && ext_hint != "m3u8" {
            hint.with_extension(ext_hint);
        }
        let shared = Arc::new(bytes);
        struct SharedBytes(Arc<Vec<u8>>, usize);
        impl std::io::Read for SharedBytes {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let rem = &self.0[self.1.min(self.0.len())..];
                let n = rem.len().min(buf.len());
                buf[..n].copy_from_slice(&rem[..n]);
                self.1 += n;
                Ok(n)
            }
        }
        impl std::io::Seek for SharedBytes {
            fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                let len = self.0.len() as i64;
                let next = match pos {
                    std::io::SeekFrom::Start(p) => i64::try_from(p).unwrap_or(i64::MAX),
                    std::io::SeekFrom::Current(d) => (self.1 as i64).saturating_add(d),
                    std::io::SeekFrom::End(d) => len.saturating_add(d),
                };
                if next < 0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "neg seek"));
                }
                self.1 = next as usize;
                Ok(self.1 as u64)
            }
        }
        impl symphonia::core::io::MediaSource for SharedBytes {
            fn is_seekable(&self) -> bool {
                true
            }
            fn byte_len(&self) -> Option<u64> {
                Some(self.0.len() as u64)
            }
        }
        let mss = MediaSourceStream::new(Box::new(SharedBytes(shared.clone(), 0)), Default::default());
        symphonia::default::get_probe()
            .format(&hint, mss, &fmt_opts, &MetadataOptions::default())
            .or_else(|_| {
                let mss2 = MediaSourceStream::new(Box::new(SharedBytes(shared, 0)), Default::default());
                symphonia::default::get_probe().format(&Hint::new(), mss2, &fmt_opts, &MetadataOptions::default())
            })
            .ok()?
    };
    decode_probed_mono_22k(probed.format, gen)
}

fn decode_probed_mono_22k(
    mut format: Box<dyn symphonia::core::formats::FormatReader>,
    gen: u64,
) -> Option<Vec<f32>> {
    let track = format.default_track()?.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    let mut out = Vec::with_capacity(SR as usize * 90);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut sample_buf_spec: Option<symphonia::core::audio::SignalSpec> = None;
    let mut resampler: Option<Resampler> = None;
    let max_samples = SR as usize * 60 * 15; // cap 15 min
    let mut pkt_idx = 0u32;

    loop {
        pkt_idx = pkt_idx.wrapping_add(1);
        if pkt_idx.is_multiple_of(64) && ANALYSIS_GEN.load(Ordering::Acquire) != gen {
            return None;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if packet.track_id() != track.id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = *decoded.spec();
        let chs = spec.channels.count().max(1);
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }
        let rate = spec.rate.max(8000);
        if resampler
            .as_ref()
            .is_none_or(|r| (r.src_sr - rate as f64).abs() > 1e-6)
        {
            if let Some(r) = resampler.as_mut() {
                r.flush(&mut out, max_samples);
            }
            resampler = Some(Resampler::new(rate));
        }
        let need_samples = frames * chs;
        let recreate = sample_buf_spec != Some(spec)
            || sample_buf
                .as_ref()
                .is_none_or(|b| b.capacity() < need_samples);
        if recreate {
            sample_buf = Some(SampleBuffer::new(decoded.capacity().max(frames) as u64, spec));
            sample_buf_spec = Some(spec);
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(decoded);
        let samples = sb.samples();

        resampler
            .as_mut()
            .unwrap()
            .push_interleaved(samples, frames, chs, &mut out, max_samples);
        if out.len() >= max_samples {
            break;
        }
    }
    if let Some(r) = resampler.as_mut() {
        r.flush(&mut out, max_samples);
    }
    if out.len() < N {
        None
    } else {
        Some(out)
    }
}

#[inline]
fn band_spectral_flatness(mag: &[f32], lo: usize, hi: usize) -> f32 {
    let eps = 1e-9f64;
    let cnt = (hi - lo + 1) as f64;
    let mut sum_log = 0.0f64;
    let mut sum_lin = 0.0f64;
    for &m in &mag[lo..=hi] {
        let v = m as f64 + eps;
        sum_log += v.ln();
        sum_lin += v;
    }
    let geo = (sum_log / cnt).exp();
    let ari = sum_lin / cnt;
    if ari <= eps * 10.0 {
        0.0
    } else {
        (geo / ari).clamp(0.0, 1.0) as f32
    }
}

#[inline]
fn median_in_place(buf: &mut [f32]) -> f32 {
    let len = buf.len();
    if len == 0 {
        return 0.0;
    }
    let mid = len / 2;
    let (_, m, _) = buf.select_nth_unstable_by(mid, |a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    *m
}

/// Centered moving-median + MAD adaptive threshold (`median + k * MAD + abs_floor`).
fn adaptive_threshold_median_mad(env: &[f32], half_w: usize, k: f32, abs_floor: f32) -> Vec<f32> {
    let n = env.len();
    let mut thr = vec![abs_floor; n];
    let mut win = Vec::with_capacity(half_w * 2 + 1);
    let mut dev = Vec::with_capacity(half_w * 2 + 1);
    for (i, t_slot) in thr.iter_mut().enumerate() {
        let lo = i.saturating_sub(half_w);
        let hi = (i + half_w).min(n - 1);
        win.clear();
        win.extend_from_slice(&env[lo..=hi]);
        let med = median_in_place(&mut win);
        dev.clear();
        for &v in &env[lo..=hi] {
            dev.push((v - med).abs());
        }
        let mad = median_in_place(&mut dev);
        *t_slot = med + k * mad + abs_floor;
    }
    thr
}

/// Computes temporal HPSS-style percussive excess `(m - time_median).max(0) / (m + eps)`
/// using strided samples spanning roughly `±186 ms` so 120–180 BPM drum hits stand out cleanly.
fn temporal_percussiveness(series: &[f32]) -> Vec<f32> {
    const OFFSETS: [isize; 9] = [-16, -12, -8, -4, 0, 4, 8, 12, 16];
    let n = series.len();
    let mut out = vec![0.0f32; n];
    let mut tap = [0.0f32; 9];
    for i in 0..n {
        let mut cnt = 0usize;
        for &d in &OFFSETS {
            let j = i as isize + d;
            if j >= 0 && (j as usize) < n {
                tap[cnt] = series[j as usize];
                cnt += 1;
            }
        }
        let h_med = median_in_place(&mut tap[..cnt]);
        let v = series[i];
        out[i] = if v > 1e-6 {
            ((v - h_med).max(0.0) / v).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    out
}

/// Computes track-level lightweight HPSS percussive energy ratio (`sum(P^2) / sum(H^2 + P^2)`)
/// over the active frames of the `SPEC_BANDS` STFT magnitude matrix.
fn track_hpss_percussive_fraction(band_mag: &[f32], frames: usize, rms: &[f32]) -> f32 {
    const TIME_OFFS: [isize; 9] = [-16, -12, -8, -4, 0, 4, 8, 12, 16];
    let mut h_sum = 0.0f64;
    let mut p_sum = 0.0f64;
    let mut t_tap = [0.0f32; 9];
    let mut f_tap = [0.0f32; 5];
    let step = (frames / 512).max(1);
    let mut f = 0usize;
    while f < frames {
        if rms[f] > 0.005 {
            for b in 0..SPEC_BANDS {
                let mut tc = 0usize;
                for &d in &TIME_OFFS {
                    let j = f as isize + d;
                    if j >= 0 && (j as usize) < frames {
                        t_tap[tc] = band_mag[j as usize * SPEC_BANDS + b];
                        tc += 1;
                    }
                }
                let h = median_in_place(&mut t_tap[..tc]) as f64;
                let mut fc = 0usize;
                for d in -2isize..=2 {
                    let jb = b as isize + d;
                    if jb >= 0 && (jb as usize) < SPEC_BANDS {
                        f_tap[fc] = band_mag[f * SPEC_BANDS + jb as usize];
                        fc += 1;
                    }
                }
                let p = median_in_place(&mut f_tap[..fc]) as f64;
                h_sum += h * h;
                p_sum += p * p;
            }
        }
        f += step;
    }
    let denom = h_sum + p_sum;
    if denom <= 1e-12 {
        0.0
    } else {
        (p_sum / denom).clamp(0.0, 1.0) as f32
    }
}

fn excess_kurtosis(a: &[f32]) -> f32 {
    if a.len() < 4 {
        return 0.0;
    }
    let n = a.len() as f64;
    let mean = a.iter().map(|&v| v as f64).sum::<f64>() / n;
    let mut m2 = 0.0f64;
    let mut m4 = 0.0f64;
    for &v in a {
        let d = v as f64 - mean;
        let d2 = d * d;
        m2 += d2;
        m4 += d2 * d2;
    }
    let var = m2 / n;
    if var <= 1e-12 {
        0.0
    } else {
        ((m4 / n) / (var * var) - 3.0) as f32
    }
}

fn percentile_sorted(vals: &[f32], q: f64) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let mut s = vals.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((s.len() as f64 * q) as usize).min(s.len() - 1);
    s[idx]
}

fn normalize_for_beat(raw: &[f32], abs_floor: f32) -> Vec<f32> {
    let p95 = percentile_sorted(raw, 0.95).max(abs_floor);
    raw.iter().map(|&v| (v / p95).min(2.0)).collect()
}

/// Full offline DSP beat/drum/section/drop analyzer (SuperFlux + HPSS gating + Ellis DP).
pub fn analyze_mono_22k(pcm: &[f32]) -> TrackMap {
    let total = pcm.len();
    if total < N {
        return TrackMap {
            duration_ms: (total as i64 * 1000) / SR as i64,
            bpm: 120.0,
            beats: vec![],
            strength: vec![],
            downbeat: vec![],
            energy: vec![],
            drops: vec![],
            drop_ends: vec![],
            builds: vec![],
            spectrum: String::new(),
            levels: String::new(),
            sections: vec![],
            section_energy: vec![],
            drop_strength: vec![],
            features: String::new(),
            kicks: vec![],
            kick_power: vec![],
            snares: vec![],
            snare_power: vec![],
            hats: vec![],
            hat_power: vec![],
            spec_bytes: vec![],
            level_bytes: vec![],
            feat_bytes: vec![],
        };
    }

    let frames = ((total - N) / HOP).max(1);
    let mut window = [0.0f32; N];
    for (i, w) in window.iter_mut().enumerate() {
        *w = (0.5 - 0.5 * (2.0 * PI * i as f64 / (N - 1) as f64).cos()) as f32;
    }
    let (spec_lo, spec_hi) = compute_spec_edges();

    let mut sig_map = [-1isize; N / 2];
    let mut sig_cnt = [1.0f32; SIG_N];
    for (i, &(a, b)) in SIG_RANGES.iter().enumerate() {
        sig_cnt[i] = (b - a).max(1) as f32;
        for slot in &mut sig_map[a..b.min(N / 2)] {
            *slot = i as isize;
        }
    }

    let kick_bins = (KICK_HI - KICK_LO + 1) as f32;
    let kick_click_bins = (KICK_CLICK_HI - KICK_CLICK_LO + 1) as f32;
    let snare_body_bins = (SNARE_BODY_HI - SNARE_BODY_LO + 1) as f32;
    let snare_crack_bins = (SNARE_CRACK_HI - SNARE_CRACK_LO + 1) as f32;
    let hat_bins = (HAT_HI - HAT_LO + 1) as f32;

    let mut re = [0.0f32; N];
    let mut im = [0.0f32; N];
    let mut prev_log = [0.0f32; N / 2];
    let mut cur_log = [0.0f32; N / 2];
    let mut mag_buf = [0.0f32; N / 2];

    let est_pooled = frames.div_ceil(SPEC_HOPS);
    let mut spec_bytes = Vec::with_capacity(est_pooled * SPEC_BANDS);
    let mut feat_bytes = Vec::with_capacity(est_pooled * SPEC_BANDS);
    let mut lvl_bytes = Vec::with_capacity(est_pooled);

    let mut spec_pool_sum = [0.0f32; SPEC_BANDS];
    let mut spec_pool_max = [0.0f32; SPEC_BANDS];
    let mut lvl_pool_sum = 0.0f32;
    let mut pool_cnt = 0usize;

    let mut onset_raw = vec![0.0f32; frames];
    let mut kick_flux = vec![0.0f32; frames];
    let mut snare_flux = vec![0.0f32; frames];
    let mut hat_flux = vec![0.0f32; frames];

    let mut e_kick = vec![0.0f32; frames];
    let mut e_snare_crack = vec![0.0f32; frames];

    let mut kick_mag_s = vec![0.0f32; frames];
    let mut crack_mag_s = vec![0.0f32; frames];
    let mut hat_mag_s = vec![0.0f32; frames];

    let mut sfm_crack = vec![0.0f32; frames];
    let mut sfm_hat = vec![0.0f32; frames];

    let mut band_mag = vec![0.0f32; frames * SPEC_BANDS];
    let mut sig = vec![0.0f32; frames * SIG_N];
    let mut rms = vec![0.0f32; frames];

    let flush_pool = |spec_sum: &mut [f32; SPEC_BANDS],
                      spec_max: &mut [f32; SPEC_BANDS],
                      lvl_sum: &mut f32,
                      cnt: &mut usize,
                      sb: &mut Vec<u8>,
                      fb: &mut Vec<u8>,
                      lb: &mut Vec<u8>| {
        if *cnt == 0 {
            return;
        }
        let inv = 1.0 / *cnt as f32;
        for b in 0..SPEC_BANDS {
            let avg = spec_sum[b] * inv; // mean for sustained spectrum
            let peak = spec_max[b]; // max for transient features
            let s_val = (((1.0 + avg * 6.0).ln() / 3.2).clamp(0.0, 1.0) * 255.0) as u8;
            let f_val = (((20.0 * (peak as f64 + 0.03).log10() + 30.0) / 84.0).clamp(0.0, 1.0)
                * 255.0) as u8;
            sb.push(s_val);
            fb.push(f_val);
            spec_sum[b] = 0.0;
            spec_max[b] = 0.0;
        }
        let avg_lvl = *lvl_sum * inv; // mean for sustained level
        lb.push(((avg_lvl * 3.0).clamp(0.0, 1.0) * 255.0) as u8);
        *lvl_sum = 0.0;
        *cnt = 0;
    };

    for f in 0..frames {
        let off = f * HOP;
        let mut e = 0.0f32;
        for i in 0..N {
            let v = pcm[off + i];
            e += v * v;
            re[i] = v * window[i];
            im[i] = 0.0;
        }
        rms[f] = (e / N as f32).sqrt();
        fft_inplace(&mut re, &mut im);

        let sg = f * SIG_N;
        let mut tot_flux = 0.0f32;
        let mut lf = 0.0f32;
        let mut k_click_f = 0.0f32;
        let mut sb_f = 0.0f32;
        let mut sc_f = 0.0f32;
        let mut hf = 0.0f32;

        let mut ek = 0.0f32;
        let mut esc = 0.0f32;
        let mut eh = 0.0f32;

        for k in 1..(N / 2) {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            mag_buf[k] = mag;
            let m = (1.0 + SUPERFLUX_GAMMA * mag).ln();
            cur_log[k] = m;

            if f > 0 {
                // SuperFlux 3-bin frequency max-filter on previous frame (vibrato suppression)
                let p_lo = if k > 1 { prev_log[k - 1] } else { prev_log[k] };
                let p_hi = if k + 1 < N / 2 { prev_log[k + 1] } else { prev_log[k] };
                let prev_max = p_lo.max(prev_log[k]).max(p_hi);
                let d = m - prev_max;
                if d > 0.0 {
                    tot_flux += d;
                    if (KICK_LO..=KICK_HI).contains(&k) {
                        lf += d;
                    }
                    if (KICK_CLICK_LO..=KICK_CLICK_HI).contains(&k) {
                        k_click_f += d;
                    }
                    if (SNARE_BODY_LO..=SNARE_BODY_HI).contains(&k) {
                        sb_f += d;
                    }
                    if (SNARE_CRACK_LO..=SNARE_CRACK_HI).contains(&k) {
                        sc_f += d;
                    }
                    if (HAT_LO..=HAT_HI).contains(&k) {
                        hf += d;
                    }
                }
            }

            let pwr = mag * mag;
            if (KICK_LO..=KICK_HI).contains(&k) {
                ek += pwr;
            }
            if (SNARE_CRACK_LO..=SNARE_CRACK_HI).contains(&k) {
                esc += pwr;
            }
            if (HAT_LO..=HAT_HI).contains(&k) {
                eh += pwr;
            }

            let si = sig_map[k];
            if si >= 0 {
                sig[sg + si as usize] += m;
            }
        }
        prev_log = cur_log;

        for s in 0..SIG_N {
            sig[sg + s] /= sig_cnt[s];
        }

        let lf_n = lf / kick_bins;
        let kc_n = k_click_f / kick_click_bins;
        let sb_n = sb_f / snare_body_bins;
        let sc_n = sc_f / snare_crack_bins;
        let hf_n = hf / hat_bins;

        onset_raw[f] = tot_flux / (N / 2 - 1) as f32;
        // Gate beater click strictly by low-frequency rise
        kick_flux[f] = lf_n + 0.30 * if lf_n > 0.05 { kc_n.min(lf_n * 1.2) } else { 0.0 };
        snare_flux[f] = 0.45 * sb_n + 0.55 * sc_n;
        hat_flux[f] = hf_n;

        e_kick[f] = ek;
        e_snare_crack[f] = esc;

        kick_mag_s[f] = (ek / kick_bins).sqrt();
        crack_mag_s[f] = (esc / snare_crack_bins).sqrt();
        hat_mag_s[f] = (eh / hat_bins).sqrt();

        sfm_crack[f] = band_spectral_flatness(&mag_buf, SNARE_CRACK_LO, SNARE_CRACK_HI);
        sfm_hat[f] = band_spectral_flatness(&mag_buf, HAT_LO, HAT_HI);

        let bm_off = f * SPEC_BANDS;
        for b in 0..SPEC_BANDS {
            let lo = spec_lo[b];
            let hi = spec_hi[b];
            let sum: f32 = mag_buf[lo..hi].iter().sum();
            let avg = sum / (hi - lo) as f32;
            band_mag[bm_off + b] = avg;
            spec_pool_sum[b] += avg;
            if avg > spec_pool_max[b] {
                spec_pool_max[b] = avg;
            }
        }
        lvl_pool_sum += rms[f];
        pool_cnt += 1;
        if pool_cnt == SPEC_HOPS {
            flush_pool(
                &mut spec_pool_sum,
                &mut spec_pool_max,
                &mut lvl_pool_sum,
                &mut pool_cnt,
                &mut spec_bytes,
                &mut feat_bytes,
                &mut lvl_bytes,
            );
        }
    }
    flush_pool(
        &mut spec_pool_sum,
        &mut spec_pool_max,
        &mut lvl_pool_sum,
        &mut pool_cnt,
        &mut spec_bytes,
        &mut feat_bytes,
        &mut lvl_bytes,
    );

    // Lightweight HPSS percussiveness & spectral-flatness gating
    let kick_perc = temporal_percussiveness(&kick_mag_s);
    let crack_perc = temporal_percussiveness(&crack_mag_s);
    let hat_perc = temporal_percussiveness(&hat_mag_s);
    let track_perc = track_hpss_percussive_fraction(&band_mag, frames, &rms);

    let kick_kurt = excess_kurtosis(&kick_flux);
    let snare_kurt = excess_kurtosis(&snare_flux);
    let hat_kurt = excess_kurtosis(&hat_flux);

    // Centered moving-median + MAD adaptive threshold (±250 ms)
    let med_half = (250.0 / HOP_MS).round() as usize;
    let kick_thr = adaptive_threshold_median_mad(&kick_flux, med_half, 3.0, 0.45);
    let snare_thr = adaptive_threshold_median_mad(&snare_flux, med_half, 3.2, 0.45);
    let hat_thr = adaptive_threshold_median_mad(&hat_flux, med_half, 3.2, 0.35);

    let max_kick_perc = kick_perc.iter().copied().fold(0.0f32, f32::max);
    let max_crack_perc = crack_perc.iter().copied().fold(0.0f32, f32::max);
    let max_hat_perc = hat_perc.iter().copied().fold(0.0f32, f32::max);

    let kick_present = track_perc >= 0.12 || (max_kick_perc >= 0.60 && kick_kurt >= 3.5);
    let snare_present = track_perc >= 0.12 || (max_crack_perc >= 0.60 && snare_kurt >= 3.5);
    let hat_present = track_perc >= 0.12 || (max_hat_perc >= 0.60 && hat_kurt >= 3.5);

    let kick_pick = if kick_present {
        pick_drum(&DrumPickParams {
            flux: &kick_flux,
            thr: &kick_thr,
            perc: &kick_perc,
            sfm: None,
            band_rms: &kick_mag_s,
            sig: &sig,
            sig_off: 0,
            sig_n: 4,
            min_prom: 0.30,
            min_perc: 0.45,
            min_sfm: 0.0,
            min_rms: 0.6,
            sim_min: 0.70,
            refr: ((90.0 / HOP_MS) as usize).max(2),
            peak_half: 2,
        })
    } else {
        (vec![], vec![])
    };

    let snare_pick0 = if snare_present {
        pick_drum(&DrumPickParams {
            flux: &snare_flux,
            thr: &snare_thr,
            perc: &crack_perc,
            sfm: Some(&sfm_crack),
            band_rms: &crack_mag_s,
            sig: &sig,
            sig_off: 4,
            sig_n: 4,
            min_prom: 0.28,
            min_perc: 0.40,
            min_sfm: 0.25,
            min_rms: 0.25,
            sim_min: 0.65,
            refr: ((110.0 / HOP_MS) as usize).max(2),
            peak_half: 2,
        })
    } else {
        (vec![], vec![])
    };

    let hat_pick = if hat_present {
        pick_drum(&DrumPickParams {
            flux: &hat_flux,
            thr: &hat_thr,
            perc: &hat_perc,
            sfm: Some(&sfm_hat),
            band_rms: &hat_mag_s,
            sig: &sig,
            sig_off: 8,
            sig_n: 5,
            min_prom: 0.22,
            min_perc: 0.38,
            min_sfm: 0.28,
            min_rms: 0.15,
            sim_min: 0.75,
            refr: ((55.0 / HOP_MS) as usize).max(2),
            peak_half: 2,
        })
    } else {
        (vec![], vec![])
    };

    // Mask snares against kicks using unnormalized band power ratio (E_low / E_snare_crack) within ±25 ms
    let mut snares = Vec::new();
    let mut snare_power = Vec::new();
    for s in 0..snare_pick0.0.len() {
        let sf = snare_pick0.0[s];
        let es = (sf.saturating_sub(1)..=(sf + 2).min(frames - 1))
            .map(|i| e_snare_crack[i])
            .fold(0.0f32, f32::max);
        let masked = kick_pick.0.iter().any(|&kf| {
            let dt_ms = (kf as f64 - sf as f64).abs() * HOP_MS;
            if dt_ms > SNARE_MASK_MS {
                return false;
            }
            let el = (kf.saturating_sub(1)..=(kf + 2).min(frames - 1))
                .map(|i| e_kick[i])
                .fold(0.0f32, f32::max);
            el / (es + 1e-12) > SNARE_MASK_RATIO
        });
        if !masked {
            snares.push(frame_ms_i64(sf));
            snare_power.push(snare_pick0.1[s]);
        }
    }

    // Beat tracking: normalize onset & kick flux with floor so silence stays near 0
    let env = normalize_for_beat(&onset_raw, 0.25);
    let low_env = normalize_for_beat(&kick_flux, 0.45);

    let min_lag = ((60_000.0 / 180.0 / HOP_MS) as usize).max(2);
    let max_lag = (60_000.0 / 70.0 / HOP_MS) as usize;
    let acf_max_lag = (max_lag * 2 + 2).min(frames.saturating_sub(1));

    let (low_w, period): (f32, f32) = if frames <= max_lag + 4 {
        (0.6, (60_000.0 / 120.0 / HOP_MS) as f32)
    } else {
        // Mean-subtract before autocorrelation to remove DC bias
        let mean_env = env.iter().sum::<f32>() / frames as f32;
        let mean_low = low_env.iter().sum::<f32>() / frames as f32;
        let env_zm: Vec<f32> = env.iter().map(|&v| v - mean_env).collect();
        let low_zm: Vec<f32> = low_env.iter().map(|&v| v - mean_low).collect();

        let var_env: f32 = env_zm.iter().map(|&v| v * v).sum::<f32>() / frames as f32;
        let var_low: f32 = low_zm.iter().map(|&v| v * v).sum::<f32>() / frames as f32;

        let mut acf_env = vec![0.0f32; acf_max_lag + 1];
        let mut acf_low = vec![0.0f32; acf_max_lag + 1];
        for lag in 1..=acf_max_lag {
            let len = frames - lag;
            if len == 0 {
                break;
            }
            let (mut se, mut sl) = (0.0f32, 0.0f32);
            for i in lag..frames {
                se += env_zm[i] * env_zm[i - lag];
                sl += low_zm[i] * low_zm[i - lag];
            }
            let d = len as f32;
            acf_env[lag] = if var_env > 1e-8 { se / (d * var_env) } else { 0.0 };
            acf_low[lag] = if var_low > 1e-8 { sl / (d * var_low) } else { 0.0 };
        }

        let peakiness = |a: &[f32]| -> f32 {
            let mut mx = 0.0f32;
            let mut sum = 0.0f32;
            let mut cnt = 0usize;
            for &val in &a[min_lag..=max_lag] {
                let v = val.max(0.0);
                mx = mx.max(v);
                sum += v;
                cnt += 1;
            }
            let mean = sum / cnt.max(1) as f32;
            if mean > 1e-6 { mx / mean } else { 1.0 }
        };
        let lw = (0.8 * (peakiness(&acf_low) / peakiness(&acf_env).max(1e-6)).clamp(0.5, 1.0))
            .clamp(0.4, 0.8);

        let mut acf = vec![0.0f32; acf_max_lag + 1];
        for lag in 1..=acf_max_lag {
            acf[lag] = acf_env[lag] * (1.0 - lw) + acf_low[lag] * lw;
        }
        let acf_at = |f: f32| -> f32 {
            if f < 1.0 || f as usize + 1 > acf_max_lag {
                return 0.0;
            }
            let i0 = f as usize;
            let t = f - i0 as f32;
            acf[i0] + (acf[i0 + 1] - acf[i0]) * t
        };

        // Harmonic comb (0.5T, T, 2T) to prevent octave errors
        let mut comb = vec![0.0f32; max_lag + 2];
        let comb_hi = (max_lag + 1).min(acf_max_lag);
        for (lag, slot) in comb.iter_mut().enumerate().take(comb_hi + 1).skip(min_lag - 1) {
            let lf = lag as f32;
            *slot = acf_at(lf) + 0.45 * acf_at(lf * 0.5).max(0.0) + 0.45 * acf_at(lf * 2.0).max(0.0);
        }

        let mut best_lag = min_lag;
        let mut best_score = f32::NEG_INFINITY;
        for (lag, &val) in comb.iter().enumerate().take(max_lag + 1).skip(min_lag) {
            let bpm_cand = 60_000.0 / (lag as f64 * HOP_MS);
            let x = (bpm_cand / 120.0).ln() / 2.0f64.ln() / 0.9;
            let w = (-0.5 * x * x).exp() as f32;
            let sc = val.max(0.0) * w;
            if sc > best_score {
                best_score = sc;
                best_lag = lag;
            }
        }
        if best_score <= 1e-5 {
            (lw, (60_000.0 / 120.0 / HOP_MS) as f32)
        } else {
            let (y0, y1, y2) = (comb[best_lag - 1], comb[best_lag], comb[best_lag + 1]);
            let denom = 2.0 * (y0 - 2.0 * y1 + y2);
            let shift = if denom.abs() > 1e-9 {
                ((y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            (lw, best_lag as f32 + shift)
        }
    };
    let bpm = (60_000.0 / (period as f64 * HOP_MS)) as f32;

    // Ellis 2007 dynamic programming beat grid with softened alpha for modest live tempo drift
    let mut score = vec![0.0f32; frames];
    let mut back = vec![-1isize; frames];
    let alpha = 160.0f32;
    let max_span = ((period * 2.0) as usize).max(1);
    let min_span = ((period / 2.0) as usize).max(1);
    let pen: Vec<f32> = (0..=max_span)
        .map(|d| {
            if d == 0 {
                0.0
            } else {
                let r = (d as f32 / period).ln();
                alpha * r * r
            }
        })
        .collect();
    for t in 0..frames {
        let mut best = 0.0f32;
        let mut arg = -1isize;
        let from = t.saturating_sub(max_span);
        if t >= min_span {
            let to = t - min_span;
            for p_idx in from..=to {
                let v = score[p_idx] - pen[t - p_idx];
                if arg < 0 || v > best {
                    best = v;
                    arg = p_idx as isize;
                }
            }
        }
        score[t] = low_env[t] * (2.0 * low_w)
            + env[t] * (2.0 * (1.0 - low_w))
            + if arg >= 0 { best.max(0.0) } else { 0.0 };
        back[t] = if arg >= 0 && best > 0.0 { arg } else { -1 };
    }
    let tail = (period * 1.5) as usize;
    let mut end = frames - 1;
    for t in frames.saturating_sub(tail)..frames {
        if score[t] > score[end] {
            end = t;
        }
    }
    let mut beat_frames = Vec::new();
    let mut cur = end as isize;
    while cur >= 0 {
        beat_frames.push(cur as usize);
        cur = back[cur as usize];
    }
    beat_frames.reverse();

    // Beat strength without unconditional 0.2 floor so silent breakdown beats drop cleanly toward 0.0
    let strength_raw: Vec<f32> = beat_frames
        .iter()
        .map(|&b| {
            let mut m = 0.0f32;
            for k in b.saturating_sub(2)..=(b + 2).min(frames - 1) {
                m = m.max(low_env[k] * low_w + env[k] * (1.0 - low_w));
            }
            m
        })
        .collect();
    let max_s = strength_raw.iter().copied().fold(1e-6f32, f32::max);
    let strength: Vec<f32> = strength_raw.iter().map(|&v| (v / max_s).clamp(0.0, 1.0)).collect();

    // Spectral change per beat for downbeat meter (3/4 vs 4/4) evaluation
    let spec_frames_n = spec_bytes.len() / SPEC_BANDS;
    let mut change = vec![0.0f32; beat_frames.len()];
    let mut prev_v = [0.0f32; SPEC_BANDS];
    let mut cur_v = [0.0f32; SPEC_BANDS];
    for i in 0..beat_frames.len() {
        let a = (beat_frames[i] / SPEC_HOPS).min(spec_frames_n);
        let b_end = beat_frames.get(i + 1).copied().unwrap_or(beat_frames[i] + period as usize);
        let e = (b_end / SPEC_HOPS).clamp(a, spec_frames_n);
        cur_v.fill(0.0);
        let mut n = 0usize;
        for fr in a..e {
            for k in 0..SPEC_BANDS {
                cur_v[k] += spec_bytes[fr * SPEC_BANDS + k] as f32 / 255.0;
            }
            n += 1;
        }
        if n > 0 {
            for val in &mut cur_v {
                *val /= n as f32;
            }
            if i > 0 {
                change[i] = (0..SPEC_BANDS).map(|k| (cur_v[k] - prev_v[k]).abs()).sum();
            }
            prev_v = cur_v;
        }
    }
    let ch_ref = if change.is_empty() {
        1.0
    } else {
        percentile_sorted(&change, 0.95).max(1e-6)
    };
    let beat_accent: Vec<f32> = (0..strength.len())
        .map(|i| strength[i] + 0.6 * (change[i] / ch_ref).min(1.0))
        .collect();

    // Evaluate 3/4 vs 4/4 using mean accent contrast (downbeat mean - non-downbeat mean)
    let best_for_meter = |meter: usize| -> (usize, f32) {
        let mut best_ph = 0usize;
        let mut best_contrast = f32::NEG_INFINITY;
        for ph in 0..meter {
            let (mut d_sum, mut d_cnt, mut o_sum, mut o_cnt) = (0.0f32, 0usize, 0.0f32, 0usize);
            for (i, &acc) in beat_accent.iter().enumerate() {
                if i % meter == ph {
                    d_sum += acc;
                    d_cnt += 1;
                } else {
                    o_sum += acc;
                    o_cnt += 1;
                }
            }
            let d_mean = if d_cnt > 0 { d_sum / d_cnt as f32 } else { 0.0 };
            let o_mean = if o_cnt > 0 { o_sum / o_cnt as f32 } else { 0.0 };
            let contrast = d_mean - o_mean;
            if contrast > best_contrast {
                best_contrast = contrast;
                best_ph = ph;
            }
        }
        (best_ph, best_contrast)
    };

    let (ph4, c4) = best_for_meter(4);
    let (ph3, c3) = best_for_meter(3);
    // Favor 4/4 on ties / near-flat accents
    let (meter, phase) = if beat_accent.len() >= 12 && c3 > c4 * 1.12 && c3 > 0.08 {
        (3usize, ph3)
    } else {
        (4usize, ph4)
    };
    let downbeat: Vec<bool> = (0..beat_frames.len()).map(|i| i % meter == phase).collect();

    let step = 100.0 / HOP_MS;
    let samples = (frames as f64 / step) as usize + 1;
    let w_e = (500.0 / HOP_MS) as usize;
    let energy_raw: Vec<f32> = (0..samples)
        .map(|i| {
            let c = (i as f64 * step) as usize;
            let lo = c.saturating_sub(w_e);
            let hi = (c + w_e).min(frames - 1);
            let s: f32 = rms[lo..=hi].iter().sum();
            s / (hi - lo + 1) as f32
        })
        .collect();
    let p95_e = percentile_sorted(&energy_raw, 0.95).max(1e-6);
    let energy: Vec<f32> = energy_raw.iter().map(|&v| (v / p95_e).clamp(0.0, 1.0)).collect();

    let beats_ms: Vec<i64> = beat_frames.iter().map(|&f| frame_ms_i64(f)).collect();
    let bars: Vec<i64> = beats_ms
        .iter()
        .enumerate()
        .filter(|(i, _)| downbeat[*i])
        .map(|(_, &b)| b)
        .collect();
    let det = detect_drops(&bars, &feat_bytes, None, Some(&beats_ms));

    let e_at = |ms: i64| -> f32 {
        let i = ((ms / 100) as isize).clamp(0, energy.len() as isize - 1) as usize;
        energy[i]
    };
    let mean_e = |a: i64, b: i64| -> f32 {
        let (mut s, mut n, mut m) = (0.0f32, 0usize, a);
        while m < b {
            s += e_at(m);
            n += 1;
            m += 100;
        }
        if n > 0 { s / n as f32 } else { 0.0 }
    };
    let spec_mean = |a: i64, b: i64| -> [f32; SPEC_BANDS] {
        let mut v = [0.0f32; SPEC_BANDS];
        let mut n = 0usize;
        let fa = (((a as f32 - SPEC_OFFSET_MS) / SPEC_MS) as isize).max(0) as usize;
        let fe = (((b as f32 - SPEC_OFFSET_MS) / SPEC_MS) as isize).clamp(0, spec_frames_n as isize) as usize;
        for f in fa..fe {
            for k in 0..SPEC_BANDS {
                v[k] += spec_bytes[f * SPEC_BANDS + k] as f32 / 255.0;
            }
            n += 1;
        }
        if n > 0 {
            for val in &mut v {
                *val /= n as f32;
            }
        }
        v
    };
    let cos_dist = |x: &[f32; SPEC_BANDS], y: &[f32; SPEC_BANDS]| -> f32 {
        let (mut d, mut nx, mut ny) = (0.0f32, 0.0f32, 0.0f32);
        for k in 0..SPEC_BANDS {
            d += x[k] * y[k];
            nx += x[k] * x[k];
            ny += y[k] * y[k];
        }
        if nx <= 0.0 || ny <= 0.0 {
            0.0
        } else {
            1.0 - d / (nx * ny).sqrt()
        }
    };

    let mut novelty = vec![0.0f32; bars.len()];
    if bars.len() > 8 {
        for b in 4..(bars.len() - 4) {
            let tim = cos_dist(&spec_mean(bars[b - 4], bars[b]), &spec_mean(bars[b], bars[b + 4]));
            let en = (mean_e(bars[b], bars[b + 4]) - mean_e(bars[b - 4], bars[b])).abs();
            novelty[b] = tim * 4.0 + en;
        }
    }
    let nz: Vec<f32> = novelty.iter().copied().filter(|&v| v > 0.0).collect();
    let n_mean = if nz.is_empty() {
        0.0
    } else {
        nz.iter().sum::<f32>() / nz.len() as f32
    };
    let n_std = if nz.is_empty() {
        0.0
    } else {
        (nz.iter().map(|&v| (v - n_mean) * (v - n_mean)).sum::<f32>() / nz.len() as f32).sqrt()
    };
    let mut cand_b: Vec<usize> = (0..bars.len())
        .filter(|&b| {
            novelty[b] > n_mean + 0.8 * n_std
                && (b.saturating_sub(2)..=(b + 2).min(bars.len() - 1)).all(|j| novelty[j] <= novelty[b])
        })
        .collect();
    cand_b.sort_by(|&a, &b| novelty[b].partial_cmp(&novelty[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut cuts = BTreeSet::new();
    for b in cand_b {
        if cuts.iter().all(|&c: &usize| c.abs_diff(b) >= 8) {
            cuts.insert(b);
        }
    }
    for &d in &det.drops {
        if let Some((b, _)) = bars.iter().enumerate().min_by_key(|(_, &bm)| (bm - d).abs()) {
            if b > 0 {
                cuts.retain(|&c| c.abs_diff(b) >= 4);
                cuts.insert(b);
            }
        }
    }
    let mut sections = vec![0i64];
    for c in cuts {
        sections.push(bars[c]);
    }
    let end_ms = energy.len() as i64 * 100;
    let section_energy: Vec<f32> = (0..sections.len())
        .map(|k| mean_e(sections[k], sections.get(k + 1).copied().unwrap_or(end_ms)))
        .collect();

    let enc = base64::engine::general_purpose::STANDARD;
    TrackMap {
        duration_ms: (total as i64 * 1000) / SR as i64,
        bpm,
        beats: beats_ms,
        strength,
        downbeat,
        energy,
        drops: det.drops,
        drop_ends: det.drop_ends,
        builds: det.builds,
        spectrum: enc.encode(&spec_bytes),
        levels: enc.encode(&lvl_bytes),
        sections,
        section_energy,
        drop_strength: det.strength,
        features: enc.encode(&feat_bytes),
        kicks: kick_pick.0.iter().map(|&f| frame_ms_i64(f)).collect(),
        kick_power: kick_pick.1,
        snares,
        snare_power,
        hats: hat_pick.0.iter().map(|&f| frame_ms_i64(f)).collect(),
        hat_power: hat_pick.1,
        spec_bytes,
        level_bytes: lvl_bytes,
        feat_bytes,
    }
}

struct DrumPickParams<'a> {
    flux: &'a [f32],
    thr: &'a [f32],
    perc: &'a [f32],
    sfm: Option<&'a [f32]>,
    band_rms: &'a [f32],
    sig: &'a [f32],
    sig_off: usize,
    sig_n: usize,
    min_prom: f32,
    min_perc: f32,
    min_sfm: f32,
    min_rms: f32,
    sim_min: f32,
    refr: usize,
    peak_half: usize,
}

fn pick_drum(p: &DrumPickParams<'_>) -> (Vec<usize>, Vec<f32>) {
    let frames = p.flux.len();
    if frames <= p.peak_half * 2 {
        return (vec![], vec![]);
    }
    let prom_half = p.refr.max(6);
    let mut cand = Vec::new();
    for i in p.peak_half..(frames - p.peak_half) {
        let v = p.flux[i];
        if v < p.thr[i] {
            continue;
        }
        let mut is_max = true;
        for j in 1..=p.peak_half {
            if p.flux[i - j] > v || p.flux[i + j] >= v {
                is_max = false;
                break;
            }
        }
        if !is_max {
            continue;
        }
        // Prominence check relative to surrounding local minima
        let l_start = i.saturating_sub(prom_half);
        let r_end = (i + prom_half).min(frames - 1);
        let left_min = p.flux[l_start..i].iter().copied().fold(v, f32::min);
        let right_min = p.flux[(i + 1)..=r_end].iter().copied().fold(v, f32::min);
        let prominence = v - left_min.max(right_min);
        if prominence < p.min_prom {
            continue;
        }
        // Percussiveness & spectral-flatness & amplitude floor checks (use short peak window)
        let peak_end = (i + 1).min(frames - 1);
        let local_perc = p.perc[i].max(p.perc[peak_end]);
        if local_perc < p.min_perc {
            continue;
        }
        let local_rms = p.band_rms[i].max(p.band_rms[peak_end]);
        if local_rms < p.min_rms {
            continue;
        }
        if let Some(sfm) = p.sfm {
            let local_sfm = sfm[i].max(sfm[peak_end]);
            if local_sfm < p.min_sfm {
                continue;
            }
        }
        cand.push(i);
    }
    if cand.is_empty() {
        return (vec![], vec![]);
    }

    // Template similarity filtering (NO loud-energy bypass!)
    let mut surviving = if cand.len() >= 8 {
        let vec_of = |i: usize| -> Vec<f32> {
            let a = (i + 1).min(frames - 1);
            let mut v: Vec<f32> = (0..p.sig_n)
                .map(|k| (p.sig[i * SIG_N + p.sig_off + k] + p.sig[a * SIG_N + p.sig_off + k]) * 0.5)
                .collect();
            let mean = v.iter().sum::<f32>() / p.sig_n as f32;
            let mut norm = 0.0f32;
            for x in &mut v {
                *x -= mean;
                norm += *x * *x;
            }
            norm = norm.sqrt();
            if norm > 1e-6 {
                for x in &mut v {
                    *x /= norm;
                }
            }
            v
        };
        let vecs: Vec<Vec<f32>> = cand.iter().map(|&i| vec_of(i)).collect();
        let lvls: Vec<f32> = cand
            .iter()
            .map(|&i| {
                let a = (i + 1).min(frames - 1);
                let mut s = 0.0f32;
                for b in 0..p.sig_n {
                    s += p.sig[i * SIG_N + p.sig_off + b] + p.sig[a * SIG_N + p.sig_off + b];
                }
                s / (2 * p.sig_n) as f32
            })
            .collect();
        let mut top: Vec<usize> = (0..cand.len()).collect();
        top.sort_by(|&a, &b| {
            p.flux[cand[b]]
                .partial_cmp(&p.flux[cand[a]])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        top.truncate((cand.len() / 2).max(4));
        let mut tpl = vec![0.0f32; p.sig_n];
        for (b, t_slot) in tpl.iter_mut().enumerate() {
            let mut col: Vec<f32> = top.iter().map(|&idx| vecs[idx][b]).collect();
            col.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
            *t_slot = col[col.len() / 2];
        }
        let mut top_lvls: Vec<f32> = top.iter().map(|&idx| lvls[idx]).collect();
        top_lvls.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let med_lvl = top_lvls[top_lvls.len() / 2];
        let tn: f32 = tpl.iter().map(|x| x * x).sum::<f32>().sqrt();
        if tn > 1e-6 {
            let mut kept = Vec::with_capacity(cand.len());
            for c in 0..cand.len() {
                let d: f32 = (0..p.sig_n).map(|b| vecs[c][b] * tpl[b]).sum();
                if d / tn >= p.sim_min && lvls[c] >= med_lvl - 1.1 {
                    kept.push(cand[c]);
                }
            }
            kept
        } else {
            cand
        }
    } else {
        cand
    };

    if surviving.is_empty() {
        return (vec![], vec![]);
    }

    // Strength-priority NMS: strongest peak wins within refractory window
    surviving.sort_by(|&a, &b| {
        p.flux[b]
            .partial_cmp(&p.flux[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut accepted: Vec<usize> = Vec::new();
    for i in surviving {
        if accepted.iter().all(|&j| i.abs_diff(j) >= p.refr) {
            accepted.push(i);
        }
    }
    accepted.sort_unstable();

    let vals: Vec<f32> = accepted.iter().map(|&i| p.flux[i]).collect();
    let p_ref = percentile_sorted(&vals, 0.95).max(1.0);
    let pw = vals.into_iter().map(|v| (v / p_ref).clamp(0.0, 1.0)).collect();
    (accepted, pw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best_f1(detected: &[i64], truth: &[i64], tol_ms: i64) -> (f64, usize, usize) {
        let mut used = vec![false; truth.len()];
        let mut tp = 0usize;
        for &d in detected {
            if let Some((idx, _)) = truth
                .iter()
                .enumerate()
                .filter(|(i, _)| !used[*i])
                .map(|(i, &t)| (i, (d - t).abs()))
                .filter(|&(_, err)| err <= tol_ms)
                .min_by_key(|&(_, err)| err)
            {
                used[idx] = true;
                tp += 1;
            }
        }
        let fp = detected.len().saturating_sub(tp);
        let fn_ = truth.len().saturating_sub(tp);
        let denom = 2 * tp + fp + fn_;
        let f1 = if denom == 0 { 1.0 } else { 2.0 * tp as f64 / denom as f64 };
        (f1, tp, fp)
    }

    #[test]
    fn spec_edges_are_strictly_monotonic_without_duplicate_low_bins() {
        let (lo, hi) = compute_spec_edges();
        for b in 0..SPEC_BANDS {
            assert!(lo[b] < hi[b], "empty band {b}: {}..{}", lo[b], hi[b]);
            if b > 0 {
                assert_eq!(lo[b], hi[b - 1], "overlap or gap at band {b}");
            }
        }
        assert_eq!(lo[0], 1);
        assert_eq!(hi[SPEC_BANDS - 1], N / 2);
    }

    #[test]
    fn anti_aliasing_rejects_folded_16khz_from_6khz_band() {
        let src_sr = 44_100u32;
        let len = src_sr as usize * 2;
        let input: Vec<f32> = (0..len)
            .map(|i| (2.0 * PI * 16_000.0 * i as f64 / src_sr as f64).sin() as f32)
            .collect();
        let mut r = Resampler::new(src_sr);
        let mut out = Vec::new();
        r.push_interleaved(&input, input.len(), 1, &mut out, SR as usize * 10);
        r.flush(&mut out, SR as usize * 10);

        let rms = (out.iter().map(|&v| v * v).sum::<f32>() / out.len().max(1) as f32).sqrt();
        assert!(
            rms < 0.01,
            "16 kHz stopband leaked through anti-alias filter: rms={rms}"
        );

        let map = analyze_mono_22k(&out);
        let (lo, hi) = compute_spec_edges();
        let bin_6k = (6050.0 / (SR as f64 / N as f64)).round() as usize;
        let band_6k = (0..SPEC_BANDS)
            .find(|&b| lo[b] <= bin_6k && bin_6k < hi[b])
            .unwrap();
        let mut max_6k = 0u8;
        let frames = map.spec_bytes.len() / SPEC_BANDS;
        for f in 0..frames {
            max_6k = max_6k.max(map.spec_bytes[f * SPEC_BANDS + band_6k]);
        }
        assert!(
            max_6k < 15,
            "aliased 16 kHz energy appeared in 6 kHz band: max={max_6k}"
        );

        // Passband check: 1 kHz sine should be preserved near 0.707 RMS
        let pass_in: Vec<f32> = (0..len)
            .map(|i| (2.0 * PI * 1_000.0 * i as f64 / src_sr as f64).sin() as f32)
            .collect();
        let mut rp = Resampler::new(src_sr);
        let mut pass_out = Vec::new();
        rp.push_interleaved(&pass_in, pass_in.len(), 1, &mut pass_out, SR as usize * 10);
        rp.flush(&mut pass_out, SR as usize * 10);
        let pass_rms =
            (pass_out.iter().map(|&v| v * v).sum::<f32>() / pass_out.len().max(1) as f32).sqrt();
        assert!(
            (0.65..=0.75).contains(&pass_rms),
            "1 kHz passband distorted: rms={pass_rms}"
        );
    }

    #[test]
    fn click_track_120bpm_accurate_beats_and_kicks() {
        let dur_s = 10;
        let len = SR as usize * dur_s;
        let mut pcm = vec![0.0f32; len];
        let mut truth_ms = Vec::new();

        // Synthetic kick/click every 500 ms (120 BPM) starting at 500 ms
        let mut t_ms = 500i64;
        while t_ms < (dur_s as i64 - 1) * 1000 + 600 {
            let start = (t_ms as f64 * SR as f64 / 1000.0).round() as usize;
            if start + 2200 >= len {
                break;
            }
            truth_ms.push(t_ms);
            let mut phase = 0.0f64;
            for k in 0..2200 {
                let ts = k as f64 / SR as f64;
                let freq = 52.0 + 95.0 * (-ts / 0.025).exp();
                phase += 2.0 * PI * freq / SR as f64;
                let body = 0.85 * (-ts / 0.038).exp() * phase.sin();
                // Deterministic pseudo-noise beater click
                let noise = (((k * 1103515245 + 12345) & 0x7fff) as f64 / 16384.0) - 1.0;
                let click = 0.18 * (-ts / 0.004).exp() * noise;
                pcm[start + k] += (body + click) as f32;
            }
            t_ms += 500;
        }

        let map = analyze_mono_22k(&pcm);
        assert!(
            (map.bpm - 120.0).abs() <= 2.0,
            "expected ~120 BPM, got {}",
            map.bpm
        );

        let (kick_f1, kick_tp, kick_fp) = best_f1(&map.kicks, &truth_ms, 15);
        assert!(
            kick_f1 >= 0.90,
            "kick F1 too low: f1={kick_f1:.3}, tp={kick_tp}, fp={kick_fp}, truth={}, det={:?}",
            truth_ms.len(),
            map.kicks
        );
        // Zero double-triggers within 150 ms
        for w in map.kicks.windows(2) {
            assert!(
                w[1] - w[0] >= 150,
                "false kick double-trigger: {} -> {}",
                w[0],
                w[1]
            );
        }

        let (beat_f1, beat_tp, beat_fp) = best_f1(&map.beats, &truth_ms, 15);
        assert!(
            beat_f1 >= 0.90,
            "beat F1 too low: f1={beat_f1:.3}, tp={beat_tp}, fp={beat_fp}, truth={}, det={:?}",
            truth_ms.len(),
            map.beats
        );
    }

    #[test]
    fn vibrato_sine_and_harmonic_vocal_yield_no_fake_drums() {
        let len = SR as usize * 8;
        // Pure vibrato sine (440 Hz +/- 15 Hz at 5.5 Hz)
        let mut phase = 0.0f64;
        let vibrato: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f64 / SR as f64;
                let f = 440.0 + 15.0 * (2.0 * PI * 5.5 * t).sin();
                phase += 2.0 * PI * f / SR as f64;
                (0.6 * phase.sin()) as f32
            })
            .collect();
        let m1 = analyze_mono_22k(&vibrato);
        assert_eq!(m1.kicks.len(), 0, "fake kicks on vibrato sine: {:?}", m1.kicks);
        assert_eq!(m1.snares.len(), 0, "fake snares on vibrato sine: {:?}", m1.snares);
        assert_eq!(m1.hats.len(), 0, "fake hats on vibrato sine: {:?}", m1.hats);

        // Sustained vocal-like harmonic tone (220 Hz + harmonics 2..16 + vibrato + slow swell)
        let mut vphase = 0.0f64;
        let vocal: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f64 / SR as f64;
                let f = 220.0 + 12.0 * (2.0 * PI * 5.5 * t).sin();
                vphase += 2.0 * PI * f / SR as f64;
                let env = 0.45 + 0.15 * (2.0 * PI * 0.5 * t).sin();
                let mut s = 0.0f64;
                for h in 1..=16 {
                    s += (vphase * h as f64).sin() / (h as f64 * 1.1);
                }
                (env * 0.35 * s) as f32
            })
            .collect();
        let m2 = analyze_mono_22k(&vocal);
        assert!(
            m2.kicks.len() <= 1 && m2.snares.len() <= 1 && m2.hats.len() <= 1,
            "fake drums on harmonic vocal: k={}, s={}, h={}",
            m2.kicks.len(),
            m2.snares.len(),
            m2.hats.len()
        );
    }

    #[test]
    fn level_at_interpolates_smoothly() {
        let map = TrackMap {
            duration_ms: 1000,
            bpm: 120.0,
            beats: vec![],
            strength: vec![],
            downbeat: vec![],
            energy: vec![],
            drops: vec![],
            drop_ends: vec![],
            builds: vec![],
            spectrum: String::new(),
            levels: String::new(),
            sections: vec![],
            section_energy: vec![],
            drop_strength: vec![],
            features: String::new(),
            kicks: vec![],
            kick_power: vec![],
            snares: vec![],
            snare_power: vec![],
            hats: vec![],
            hat_power: vec![],
            spec_bytes: vec![],
            level_bytes: vec![0, 128, 255, 64],
            feat_bytes: vec![],
        };
        let t0 = SPEC_OFFSET_MS as f64;
        let step = SPEC_MS as f64;
        let l0 = map.level_at(t0.round() as i64);
        let l25 = map.level_at((t0 + step * 0.25).round() as i64);
        let l50 = map.level_at((t0 + step * 0.50).round() as i64);
        let l75 = map.level_at((t0 + step * 0.75).round() as i64);
        let l100 = map.level_at((t0 + step).round() as i64);
        assert!(l0 < l25 && l25 < l50 && l50 < l75 && l75 < l100);
        let expected_mid = (128.0 / 255.0) * 0.5;
        assert!(
            (l50 - expected_mid).abs() < 0.03,
            "expected ~{expected_mid}, got {l50}"
        );
    }
}
