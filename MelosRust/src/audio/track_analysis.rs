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

/// 1-to-1 compatible JSON schema with Kotlin `TrackMap` (`cache/analysis/<sha>.v9.json`).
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
        let f = (ms as f32 / SPEC_MS).clamp(0.0, (frames - 1) as f32);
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
        if self.level_bytes.is_empty() {
            return 0.0;
        }
        let i = ((ms as f32 / SPEC_MS) as isize).clamp(0, self.level_bytes.len() as isize - 1) as usize;
        self.level_bytes[i] as f32 / 255.0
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

    /// Analyze track in pure Rust via `symphonia` (reads existing `.v9.json` cache first!).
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
            let cache_path = PATHS.analysis_dir().join(format!("{}.v9.json", sha_hex(&id)));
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
            let f2 = fs::File::open(path)
                .map_err(symphonia::core::errors::Error::IoError)?;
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
            fn is_seekable(&self) -> bool { true }
            fn byte_len(&self) -> Option<u64> { Some(self.0.len() as u64) }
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

fn decode_probed_mono_22k(mut format: Box<dyn symphonia::core::formats::FormatReader>, gen: u64) -> Option<Vec<f32>> {
    let track = format.default_track()?.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    let mut out = Vec::with_capacity(22050 * 90);
    let mut frac = 0.0f64;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut sample_buf_spec: Option<symphonia::core::audio::SignalSpec> = None;
    let max_samples = 22050 * 60 * 15; // cap 15 min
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
        let step = (spec.rate.max(8000) as f64) / SR as f64;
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

        let mut pos = frac;
        while (pos as usize) < frames {
            let idx = pos as usize;
            let mut mono = 0.0f32;
            for c in 0..chs {
                let s = samples[idx * chs + c];
                if s.is_finite() {
                    mono += s;
                }
            }
            out.push(mono / chs as f32);
            pos += step;
        }
        frac = pos - frames as f64;
        if out.len() >= max_samples {
            break;
        }
    }
    if out.len() < N { None } else { Some(out) }
}

const SIG_N: usize = 13;
const SIG_RANGES: [(usize, usize); SIG_N] = [
    (1, 3), (3, 5), (5, 8), (8, 12),
    (12, 20), (20, 40), (40, 70), (70, 110),
    (160, 230), (230, 300), (300, 380), (380, 450), (450, 511),
];

/// Full 1-to-1 offline DSP beat/drum/section/drop analyzer.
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
    let mut spec_lo = [1usize; SPEC_BANDS];
    let mut spec_hi = [2usize; SPEC_BANDS];
    for b in 0..SPEC_BANDS {
        let lo = ((N / 2) as f64 * 2.0f64.powf((b as f64 / SPEC_BANDS as f64) * 8.4 - 8.4)) as usize;
        spec_lo[b] = lo.max(1);
        let hi = ((N / 2) as f64 * 2.0f64.powf(((b + 1) as f64 / SPEC_BANDS as f64) * 8.4 - 8.4)) as usize;
        spec_hi[b] = hi.max(spec_lo[b] + 1).min(N / 2);
    }
    let mut sig_map = [-1isize; N / 2];
    let mut sig_cnt = [1.0f32; SIG_N];
    for (i, &(a, b)) in SIG_RANGES.iter().enumerate() {
        sig_cnt[i] = (b - a).max(1) as f32;
        for slot in &mut sig_map[a..b.min(N / 2)] {
            *slot = i as isize;
        }
    }

    let mut re = [0.0f32; N];
    let mut im = [0.0f32; N];
    let mut prev = [0.0f32; N / 2];
    let mut mag_buf = [0.0f32; N / 2];
    let mut spec_bytes = Vec::with_capacity((frames / SPEC_HOPS + 1) * SPEC_BANDS);
    let mut feat_bytes = Vec::with_capacity((frames / SPEC_HOPS + 1) * SPEC_BANDS);
    let mut lvl_bytes = Vec::with_capacity(frames / SPEC_HOPS + 1);
    let mut onset = vec![0.0f32; frames];
    let mut low = vec![0.0f32; frames];
    let mut mid_flux = vec![0.0f32; frames];
    let mut hi_flux = vec![0.0f32; frames];
    let mut sig = vec![0.0f32; frames * SIG_N];
    let mut rms = vec![0.0f32; frames];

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
        let (mut flux, mut lf, mut mf, mut hf) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let keep = f % SPEC_HOPS == 0;
        let sg = f * SIG_N;
        for k in 1..(N / 2) {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            if keep {
                mag_buf[k] = mag;
            }
            let m = (1.0 + 100.0 * mag).ln();
            let d = m - prev[k];
            if d > 0.0 {
                flux += d;
                if (2..=8).contains(&k) { lf += d; }
                if (12..=110).contains(&k) { mf += d; }
                if k >= 230 { hf += d; }
            }
            prev[k] = m;
            let si = sig_map[k];
            if si >= 0 {
                sig[sg + si as usize] += m;
            }
        }
        for s in 0..SIG_N {
            sig[sg + s] /= sig_cnt[s];
        }
        onset[f] = flux;
        low[f] = lf;
        mid_flux[f] = mf;
        hi_flux[f] = hf;
        if keep {
            for b in 0..SPEC_BANDS {
                let lo = spec_lo[b];
                let hi = spec_hi[b];
                let sum: f32 = mag_buf[lo..hi].iter().sum();
                let avg = sum / (hi - lo) as f32;
                let s_val = (((1.0 + avg * 6.0).ln() / 3.2).clamp(0.0, 1.0) * 255.0) as u8;
                let f_val = (((20.0 * (avg as f64 + 0.03).log10() + 30.0) / 84.0).clamp(0.0, 1.0) * 255.0) as u8;
                spec_bytes.push(s_val);
                feat_bytes.push(f_val);
            }
            lvl_bytes.push(((rms[f] * 3.0).clamp(0.0, 1.0) * 255.0) as u8);
        }
    }

    let detrend = |a: &[f32]| -> Vec<f32> {
        let w = (500.0 / HOP_MS) as usize;
        let mut out = vec![0.0f32; a.len()];
        let mut sum = 0.0f32;
        for i in 0..a.len() {
            sum += a[i];
            if i > w {
                sum -= a[i - w - 1];
            }
            out[i] = (a[i] - sum / (i + 1).min(w + 1) as f32).max(0.0);
        }
        let mut sorted = out.clone();
        sorted.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let p95 = sorted[((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1)].max(1e-6);
        for v in &mut out {
            *v = (*v / p95).min(2.0);
        }
        out
    };

    let env = detrend(&onset);
    let low_env = detrend(&low);
    let kick_pick = pick_drum(&low_env, &sig, 0, 4, 0.35, 0.70, ((90.0 / HOP_MS) as usize).max(2), 3);
    let snare_pick0 = pick_drum(&detrend(&mid_flux), &sig, 4, 4, 0.38, 0.65, ((110.0 / HOP_MS) as usize).max(2), 3);
    let hat_pick = pick_drum(&detrend(&hi_flux), &sig, 8, 5, 0.36, 0.80, ((55.0 / HOP_MS) as usize).max(2), 2);

    let mut snares = Vec::new();
    let mut snare_power = Vec::new();
    for s in 0..snare_pick0.0.len() {
        let masked = kick_pick.0.iter().enumerate().any(|(k, &kf)| {
            kf.abs_diff(snare_pick0.0[s]) <= 2 && kick_pick.1[k] >= snare_pick0.1[s] * 1.1
        });
        if !masked {
            snares.push((snare_pick0.0[s] as f64 * HOP_MS).round() as i64);
            snare_power.push(snare_pick0.1[s]);
        }
    }

    let min_lag = ((60_000.0 / 180.0 / HOP_MS) as usize).max(2);
    let max_lag = (60_000.0 / 70.0 / HOP_MS) as usize;
    let (low_w, period): (f32, f32) = if frames <= max_lag + 2 {
        (0.6, (60_000.0 / 120.0 / HOP_MS) as f32)
    } else {
        let mut acf = vec![0.0f32; max_lag + 2];
        let mut acf_low = vec![0.0f32; max_lag + 2];
        let mut acf_env = vec![0.0f32; max_lag + 2];
        for lag in (min_lag - 1)..=(max_lag + 1) {
            let (mut se, mut sl) = (0.0f32, 0.0f32);
            for i in lag..frames {
                se += env[i] * env[i - lag];
                sl += low_env[i] * low_env[i - lag];
            }
            let d = (frames - lag) as f32;
            acf_env[lag] = se / d;
            acf_low[lag] = sl / d;
        }
        let peakiness = |a: &[f32]| -> f32 {
            let mut mx = 0.0f32;
            let mut sum = 0.0f32;
            let mut cnt = 0usize;
            for &val in &a[min_lag..=max_lag] {
                mx = mx.max(val);
                sum += val;
                cnt += 1;
            }
            let mean = sum / cnt.max(1) as f32;
            if mean > 1e-9 { mx / mean } else { 1.0 }
        };
        let lw = (0.8 * (peakiness(&acf_low) / peakiness(&acf_env).max(1e-6)).clamp(0.5, 1.0)).clamp(0.4, 0.8);
        for lag in (min_lag - 1)..=(max_lag + 1) {
            acf[lag] = acf_env[lag] * (1.0 - lw) + acf_low[lag] * lw;
        }
        let mut best_lag = min_lag;
        let mut best_score = -1.0f32;
        for (lag, &val) in acf.iter().enumerate().take(max_lag + 1).skip(min_lag) {
            let bpm = 60_000.0 / (lag as f64 * HOP_MS);
            let x = (bpm / 120.0).ln() / 2.0f64.ln() / 0.9;
            let w = (-0.5 * x * x).exp() as f32;
            let sc = val * w;
            if sc > best_score {
                best_score = sc;
                best_lag = lag;
            }
        }
        let (y0, y1, y2) = (acf[best_lag - 1], acf[best_lag], acf[best_lag + 1]);
        let denom = 2.0 * (y0 - 2.0 * y1 + y2);
        let shift = if denom.abs() > 1e-9 { ((y0 - y2) / denom).clamp(-0.5, 0.5) } else { 0.0 };
        (lw, best_lag as f32 + shift)
    };
    let bpm = (60_000.0 / (period as f64 * HOP_MS)) as f32;

    // Ellis 2007 dynamic programming beat grid
    let mut score = vec![0.0f32; frames];
    let mut back = vec![-1isize; frames];
    let alpha = 260.0f32;
    let max_span = ((period * 2.0) as usize).max(1);
    let min_span = ((period / 2.0) as usize).max(1);
    let pen: Vec<f32> = (0..=max_span)
        .map(|d| if d == 0 { 0.0 } else { let r = (d as f32 / period).ln(); alpha * r * r })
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
    let strength: Vec<f32> = strength_raw.iter().map(|&v| (v / max_s).clamp(0.2, 1.0)).collect();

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
        let mut sc = change.clone();
        sc.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        sc[((sc.len() as f64 * 0.95) as usize).min(sc.len() - 1)].max(1e-6)
    };
    let mut phase = 0usize;
    let mut phase_best = -1.0f32;
    for ph in 0..4 {
        let mut s = 0.0f32;
        for i in (ph..strength.len()).step_by(4) {
            s += strength[i] + 0.6 * (change[i] / ch_ref).min(1.0);
        }
        if s > phase_best {
            phase_best = s;
            phase = ph;
        }
    }
    let downbeat: Vec<bool> = (0..beat_frames.len()).map(|i| i % 4 == phase).collect();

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
    let mut er_sorted = energy_raw.clone();
    er_sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p95_e = er_sorted[((samples as f64 * 0.95) as usize).min(samples - 1)].max(1e-6);
    let energy: Vec<f32> = energy_raw.iter().map(|&v| (v / p95_e).clamp(0.0, 1.0)).collect();

    let beats_ms: Vec<i64> = beat_frames.iter().map(|&f| (f as f64 * HOP_MS).round() as i64).collect();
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
        let fa = ((a as f32 / SPEC_MS) as isize).max(0) as usize;
        let fe = ((b as f32 / SPEC_MS) as isize).clamp(0, spec_frames_n as isize) as usize;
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
        if nx <= 0.0 || ny <= 0.0 { 0.0 } else { 1.0 - d / (nx * ny).sqrt() }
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
    let n_mean = if nz.is_empty() { 0.0 } else { nz.iter().sum::<f32>() / nz.len() as f32 };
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
        kicks: kick_pick.0.iter().map(|&f| (f as f64 * HOP_MS).round() as i64).collect(),
        kick_power: kick_pick.1,
        snares,
        snare_power,
        hats: hat_pick.0.iter().map(|&f| (f as f64 * HOP_MS).round() as i64).collect(),
        hat_power: hat_pick.1,
        spec_bytes,
        level_bytes: lvl_bytes,
        feat_bytes,
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_drum(
    env: &[f32],
    sig: &[f32],
    off: usize,
    n: usize,
    thr: f32,
    sim_min: f32,
    refr: usize,
    half: usize,
) -> (Vec<usize>, Vec<f32>) {
    let frames = env.len();
    if frames <= half * 2 {
        return (vec![], vec![]);
    }
    let mut cand = Vec::new();
    for i in half..(frames - half) {
        let v = env[i];
        if v < thr {
            continue;
        }
        let mut is_max = true;
        for j in 1..=half {
            if env[i - j] > v || env[i + j] >= v {
                is_max = false;
                break;
            }
        }
        if is_max {
            cand.push(i);
        }
    }
    if cand.is_empty() {
        return (vec![], vec![]);
    }
    let vec_of = |i: usize| -> Vec<f32> {
        let a = (i + 1).min(frames - 1);
        let mut v: Vec<f32> = (0..n)
            .map(|k| (sig[i * SIG_N + off + k] + sig[a * SIG_N + off + k]) * 0.5)
            .collect();
        let mean = v.iter().sum::<f32>() / n as f32;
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
            for b in 0..n {
                s += sig[i * SIG_N + off + b] + sig[a * SIG_N + off + b];
            }
            s / (2 * n) as f32
        })
        .collect();
    let mut keep = vec![true; cand.len()];
    if cand.len() >= 8 {
        let mut top: Vec<usize> = (0..cand.len()).collect();
        top.sort_by(|&a, &b| env[cand[b]].partial_cmp(&env[cand[a]]).unwrap_or(std::cmp::Ordering::Equal));
        top.truncate((cand.len() / 2).max(4));
        let mut tpl = vec![0.0f32; n];
        for b in 0..n {
            let mut col: Vec<f32> = top.iter().map(|&idx| vecs[idx][b]).collect();
            col.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
            tpl[b] = col[col.len() / 2];
        }
        let mut top_lvls: Vec<f32> = top.iter().map(|&idx| lvls[idx]).collect();
        top_lvls.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let med_lvl = top_lvls[top_lvls.len() / 2];
        let tn: f32 = tpl.iter().map(|x| x * x).sum::<f32>().sqrt();
        if tn > 1e-6 {
            for c in 0..cand.len() {
                let d: f32 = (0..n).map(|b| vecs[c][b] * tpl[b]).sum();
                let shape_ok = d / tn >= sim_min || env[cand[c]] >= 1.3;
                keep[c] = shape_ok && lvls[c] >= med_lvl - 0.9;
            }
        }
    }
    let mut fr = Vec::new();
    let mut pw = Vec::new();
    for c in 0..cand.len() {
        if !keep[c] {
            continue;
        }
        let i = cand[c];
        let p = env[i].clamp(0.25, 1.0);
        if let Some(&last) = fr.last() {
            if i - last < refr {
                if p > *pw.last().unwrap() {
                    *fr.last_mut().unwrap() = i;
                    *pw.last_mut().unwrap() = p;
                }
                continue;
            }
        }
        fr.push(i);
        pw.push(p);
    }
    (fr, pw)
}
