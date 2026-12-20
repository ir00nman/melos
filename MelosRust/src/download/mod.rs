use crate::core::model::{Snap, StreamContainer, Track};
use crate::core::{atomic_write_text, toast_error, toast_short, HTTP, PATHS, RUNTIME, SETTINGS};
use futures_util::StreamExt;
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag};
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP3};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

// ── DownloadIndex (compatible with Kotlin download-index.json) ──

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEntry {
    pub path: String,
    pub snap: Snap,
    #[serde(default)]
    pub at: i64,
}

pub struct DownloadIndex {
    file: PathBuf,
    map: RwLock<HashMap<String, DownloadEntry>>,
}

impl DownloadIndex {
    fn open() -> Self {
        let file = PATHS.file("download-index.json");
        let mut map: HashMap<String, DownloadEntry> = fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let before = map.len();
        map.retain(|_, e| Path::new(&e.path).is_file());
        let pruned = map.len() != before;
        let idx = Self {
            file: file.clone(),
            map: RwLock::new(map),
        };
        if pruned {
            let snapshot = idx.map.read().clone();
            std::thread::spawn(move || {
                let _guard = DOWNLOAD_INDEX_IO.lock();
                if let Ok(text) = serde_json::to_string(&snapshot) {
                    let _ = atomic_write_text(&file, &text);
                }
            });
        }
        idx
    }

    fn save_async() {
        std::thread::spawn(|| {
            let _guard = DOWNLOAD_INDEX_IO.lock();
            let text = {
                let m = DOWNLOAD_INDEX.map.read();
                serde_json::to_string(&*m).unwrap_or_else(|_| "{}".into())
            };
            let _ = atomic_write_text(&DOWNLOAD_INDEX.file, &text);
        });
    }

    pub fn get(&self, media_id: &str) -> Option<DownloadEntry> {
        let entry = self.map.read().get(media_id).cloned()?;
        if Path::new(&entry.path).is_file() {
            Some(entry)
        } else {
            self.remove(media_id);
            None
        }
    }

    /// Быстрая проверка в памяти без системных вызовов stat() на каждом кадре UI.
    pub fn has(&self, media_id: &str) -> bool {
        self.map.read().contains_key(media_id)
    }

    pub fn owner_of(&self, path: &str) -> Option<String> {
        self.map
            .read()
            .iter()
            .find(|(_, e)| e.path == path)
            .map(|(k, _)| k.clone())
    }

    /// Быстрый снимок индекса без stat()-шторма на UI-потоке.
    pub fn all(&self) -> Vec<DownloadEntry> {
        self.map.read().values().cloned().collect()
    }

    pub fn add(&self, media_id: String, path: &Path, snap: Snap) {
        {
            let mut m = self.map.write();
            m.insert(
                media_id,
                DownloadEntry {
                    path: path.to_string_lossy().to_string(),
                    snap,
                    at: crate::core::now_ms(),
                },
            );
        }
        Self::save_async();
    }

    pub fn remove(&self, media_id: &str) {
        let removed = self.map.write().remove(media_id).is_some();
        if removed {
            Self::save_async();
        }
    }

    pub fn flush(&self) {
        let _guard = DOWNLOAD_INDEX_IO.lock();
        let text = {
            let m = self.map.read();
            serde_json::to_string(&*m).unwrap_or_else(|_| "{}".into())
        };
        let _ = atomic_write_text(&self.file, &text);
    }
}

static DOWNLOAD_INDEX_IO: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
static DL_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub static DOWNLOAD_INDEX: Lazy<DownloadIndex> = Lazy::new(DownloadIndex::open);

// ── Downloads manager ──

#[derive(Clone, Debug)]
pub enum DownloadState {
    Running {
        progress: f32,
        title: String,
    },
    Done {
        #[allow(dead_code)]
        path: PathBuf,
        name: String,
    },
    Failed {
        reason: String,
        title: String,
    },
}

fn select_download_folder(
    settings: &crate::core::JsonStore,
    default: &Path,
    pick: impl FnOnce(&Path) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(saved) = settings.string("downloads.folder").filter(|s| !s.trim().is_empty()) {
        return Some(PathBuf::from(saved));
    }
    let selected = pick(default)?;
    settings.put_str("downloads.folder", selected.to_string_lossy().to_string());
    settings.flush();
    Some(selected)
}

pub struct Downloads {
    states: RwLock<Vec<(String, DownloadState)>>,
    in_flight: Mutex<HashSet<String>>,
    gate: Arc<Semaphore>,
}

impl Downloads {
    pub fn folder() -> PathBuf {
        SETTINGS
            .string("downloads.folder")
            .map(PathBuf::from)
            .unwrap_or_else(|| PATHS.default_downloads.clone())
    }

    pub fn choose_folder_for_download() -> Option<PathBuf> {
        let was_unset = SETTINGS.string("downloads.folder").map_or(true, |s| s.trim().is_empty());
        let dir = select_download_folder(&SETTINGS, &PATHS.default_downloads, crate::platform::pick_folder);
        if was_unset && dir.is_some() {
            crate::services::local::invalidate_local_index();
        }
        dir
    }

    pub fn set_folder(p: PathBuf) {
        SETTINGS.put_str("downloads.folder", p.to_string_lossy().to_string());
        crate::services::local::invalidate_local_index();
    }

    pub fn snapshot(&self) -> Vec<(String, DownloadState)> {
        self.states.read().clone()
    }

    pub fn state_of(&self, media_id: &str) -> Option<DownloadState> {
        self.states
            .read()
            .iter()
            .find(|(id, _)| id == media_id)
            .map(|(_, s)| s.clone())
    }

    fn set_state(&self, id: &str, state: DownloadState) {
        let mut s = self.states.write();
        if let Some(pos) = s.iter().position(|(k, _)| k == id) {
            s[pos].1 = state;
        } else {
            s.push((id.to_string(), state));
        }
        // Не даём списку завершённых загрузок расти бесконечно за долгую сессию
        if s.len() > 200 {
            let mut to_drop = s.len() - 200;
            s.retain(|(_, st)| {
                if to_drop > 0 && !matches!(st, DownloadState::Running { .. }) {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn download_many(&self, tracks: Vec<Track>, to: Option<PathBuf>) {
        let dir = if let Some(d) = to {
            if Self::folder() != d { Self::set_folder(d.clone()); }
            d
        } else {
            Self::folder()
        };
        for t in tracks {
            self.download_to(t, dir.clone());
        }
    }

    /// Скачивает выбранные треки в произвольную папку (локальный плейлист), НЕ меняя глобальную папку загрузок
    /// и не перетирая глобальный DOWNLOAD_INDEX. Всю файловую работу выносим в фоновый поток.
    pub fn download_many_to_custom_folder(&self, tracks: Vec<Track>, dir: PathBuf) {
        if tracks.is_empty() {
            return;
        }
        RUNTIME.spawn(async move {
            let dir_mk = dir.clone();
            let _ = tokio::task::spawn_blocking(move || fs::create_dir_all(&dir_mk)).await;
            for t in tracks {
                if let Some(e) = DOWNLOAD_INDEX.get(&t.media_id) {
                    let src = PathBuf::from(&e.path);
                    let dir_c = dir.clone();
                    let copied = tokio::task::spawn_blocking(move || -> bool {
                        if !src.is_file() || !verify_audio_playable(&src) {
                            return false;
                        }
                        if src.parent() == Some(dir_c.as_path()) {
                            return true;
                        }
                        let Some(fname) = src.file_name() else {
                            return false;
                        };
                        let dst = dir_c.join(fname);
                        if dst.is_file() && verify_audio_playable(&dst) {
                            return true;
                        }
                        if fs::copy(&src, &dst).is_ok() {
                            // Копируем sidecar-текст из lyrics/<stem>.lrc (и legacy <stem>.lrc)
                            if let (Some(src_parent), Some(stem)) = (src.parent(), src.file_stem()) {
                                let mut lrc_name = stem.to_os_string();
                                lrc_name.push(".lrc");
                                let lrc_sub = src_parent.join("lyrics").join(&lrc_name);
                                if lrc_sub.is_file() {
                                    let dst_lrc_dir = dir_c.join("lyrics");
                                    if fs::create_dir_all(&dst_lrc_dir).is_ok() {
                                        let _ = fs::copy(&lrc_sub, dst_lrc_dir.join(&lrc_name));
                                    }
                                } else {
                                    let lrc_legacy = src.with_extension("lrc");
                                    if lrc_legacy.is_file() {
                                        let _ = fs::copy(&lrc_legacy, dst.with_extension("lrc"));
                                    }
                                }
                            }
                            return true;
                        }
                        false
                    })
                    .await
                    .unwrap_or(false);
                    if copied {
                        continue;
                    }
                }
                DOWNLOADS.download_to_inner(t, dir.clone(), false);
            }
        });
    }

    #[allow(dead_code)]
    pub fn download(&self, track: Track) {
        self.download_to(track, Self::folder());
    }

    pub fn download_to(&self, track: Track, dir: PathBuf) {
        self.download_to_inner(track, dir, true);
    }

    fn download_to_inner(&self, track: Track, dir: PathBuf, register_in_index: bool) {
        if matches!(self.state_of(&track.media_id), Some(DownloadState::Running { .. })) {
            return;
        }
        self.set_state(
            &track.media_id,
            DownloadState::Running {
                progress: 0.0,
                title: track.title.clone(),
            },
        );
        let gate = self.gate.clone();
        RUNTIME.spawn(async move {
            // Быстрая проверка уже скачанного валидного файла в фоновом потоке (не блокируем UI!)
            if register_in_index {
                if let Some(e) = DOWNLOAD_INDEX.get(&track.media_id) {
                    let p = PathBuf::from(&e.path);
                    if p.parent() == Some(dir.as_path()) {
                        let p_chk = p.clone();
                        let ok = tokio::task::spawn_blocking(move || verify_audio_playable(&p_chk))
                            .await
                            .unwrap_or(false);
                        if ok {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| track.title.clone());
                            DOWNLOADS.set_state(
                                &track.media_id,
                                DownloadState::Done { path: p, name },
                            );
                            toast_short(format!("«{}» уже скачан", track.title));
                            return;
                        }
                    }
                }
            }
            let Ok(_permit) = gate.acquire_owned().await else {
                return;
            };
            match fetch_track(&track, &dir, register_in_index).await {
                Ok(out) => {
                    let name = out
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| track.title.clone());
                    DOWNLOADS.set_state(&track.media_id, DownloadState::Done { path: out, name });
                    toast_short(format!("Скачано: {}", track.title));
                }
                Err(e) => {
                    let reason = e.to_string();
                    DOWNLOADS.set_state(
                        &track.media_id,
                        DownloadState::Failed {
                            reason: reason.clone(),
                            title: track.title.clone(),
                        },
                    );
                    toast_error(format!("Не скачалось «{}»: {reason}", track.title));
                }
            }
        });
    }
}

pub static DOWNLOADS: Lazy<Downloads> = Lazy::new(|| Downloads {
    states: RwLock::new(Vec::new()),
    in_flight: Mutex::new(HashSet::new()),
    gate: Arc::new(Semaphore::new(3)),
});

fn clean_filename(s: &str) -> String {
    let mut base = String::new();
    let mut chars = 0usize;
    for ch in s.chars() {
        if chars >= 120 {
            break;
        }
        let safe = if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || (ch as u32) < 0x20
        {
            '_'
        } else {
            ch
        };
        // Linux ext4/btrfs/tmpfs ограничивают имя файла 255 байтами (NAME_MAX); оставляем запас под суффиксы (2).flac.part
        if base.len() + safe.len_utf8() > 180 {
            break;
        }
        base.push(safe);
        chars += 1;
    }
    base = base.trim().trim_end_matches('.').to_string();
    if base.is_empty() {
        base = "_".into();
    }
    let up = base.to_uppercase();
    let reserved = matches!(
        up.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved { format!("_{base}") } else { base }
}

fn target_file(folder: &Path, base: &str, ext: &str, media_id: &str) -> PathBuf {
    let mut in_fl = DOWNLOADS.in_flight.lock();
    let mut candidate = folder.join(format!("{base}.{ext}"));
    let mut i = 2;
    loop {
        let s = candidate.to_string_lossy().to_string();
        let taken = (candidate.exists() && DOWNLOAD_INDEX.owner_of(&s).as_deref() != Some(media_id))
            || in_fl.contains(&s);
        if !taken {
            in_fl.insert(s);
            return candidate;
        }
        candidate = folder.join(format!("{base} ({i}).{ext}"));
        i += 1;
    }
}

/// Проверяет, что аудиофайл реально открывается и декодирует хотя бы один пакет в Symphonia.
pub fn verify_audio_playable(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let Ok(probed) = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        return false;
    };
    let mut format = probed.format;
    let Some(track) = format.default_track().cloned() else {
        return false;
    };
    let track_id = track.id;
    let Ok(mut decoder) =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())
    else {
        return false;
    };
    for _ in 0..8 {
        match format.next_packet() {
            Ok(pkt) => {
                if pkt.track_id() != track_id {
                    continue;
                }
                if decoder.decode(&pkt).is_ok() {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
    false
}

const ADTS_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn parse_aac_asc(extra: &[u8], fallback_rate: Option<u32>, fallback_ch: Option<usize>) -> Option<(u8, u8, u8)> {
    let (obj_type, freq_idx, chan_cfg) = if extra.len() >= 2 {
        let ot = (extra[0] >> 3) & 0x1F;
        let fi = ((extra[0] & 0x07) << 1) | ((extra[1] >> 7) & 0x01);
        let ch = (extra[1] >> 3) & 0x0F;
        (ot, fi, ch)
    } else {
        let rate = fallback_rate?;
        let fi = ADTS_SAMPLE_RATES.iter().position(|&r| r == rate)? as u8;
        let ch = fallback_ch.unwrap_or(2) as u8;
        (2, fi, ch)
    };
    if (1..=4).contains(&obj_type) && freq_idx < 13 && (1..=7).contains(&chan_cfg) {
        Some((obj_type, freq_idx, chan_cfg))
    } else {
        None
    }
}

#[inline]
fn build_adts_header(obj_type: u8, freq_idx: u8, chan_cfg: u8, frame_len: usize) -> Option<[u8; 7]> {
    let total = frame_len.checked_add(7)?;
    if total >= (1 << 13) {
        return None;
    }
    let profile = (obj_type - 1) & 0x03;
    let fi = freq_idx & 0x0F;
    let ch = chan_cfg & 0x07;
    Some([
        0xFF,
        0xF1, // MPEG-4, Layer 0, no CRC
        (profile << 6) | (fi << 2) | (ch >> 2),
        ((ch & 0x03) << 6) | (((total >> 11) & 0x03) as u8),
        ((total >> 3) & 0xFF) as u8,
        (((total & 0x07) as u8) << 5) | 0x1F,
        0xFC,
    ])
}

fn detect_native_ext(path: &Path, fallback: &str) -> String {
    let mut hdr = [0u8; 16];
    let n = fs::File::open(path)
        .ok()
        .and_then(|mut f| f.read(&mut hdr).ok())
        .unwrap_or(0);
    if n >= 4 {
        if &hdr[..4] == b"fLaC" {
            return "flac".into();
        }
        if &hdr[..4] == b"OggS" {
            return "ogg".into();
        }
        if n >= 12 && &hdr[..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
            return "wav".into();
        }
        if &hdr[..3] == b"ID3" {
            return if fallback == "aac" { "aac".into() } else { "mp3".into() };
        }
        if hdr[0] == 0xFF && (hdr[1] == 0xF1 || hdr[1] == 0xF9) {
            return "aac".into();
        }
        if hdr[0] == 0xFF && (hdr[1] & 0xE0) == 0xE0 {
            return "mp3".into();
        }
    }
    if fallback.is_empty() {
        "mp3".into()
    } else {
        fallback.to_lowercase()
    }
}

/// Разворачивает MP4-контейнер (Yandex `flac-mp4` / `aac-mp4`, YouTube Music / SoundCloud `m4a`)
/// без перекодирования и потерь в нативный `.flac`, `.aac` (ADTS) или `.mp3`.
fn unwrap_mp4_to_native(src_path: &Path, dst_path: &Path) -> Option<String> {
    let mut hdr = [0u8; 12];
    {
        let mut f = fs::File::open(src_path).ok()?;
        if f.read(&mut hdr).ok()? < 8 || &hdr[4..8] != b"ftyp" {
            return None;
        }
    }

    let file = fs::File::open(src_path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .ok()?;
    let mut format = probed.format;
    let track = format.default_track()?.clone();
    let track_id = track.id;
    let codec = track.codec_params.codec;

    if codec == CODEC_TYPE_FLAC {
        let stream_info = track.codec_params.extra_data.as_ref()?;
        if stream_info.len() != 34 {
            return None;
        }
        let out_file = fs::File::create(dst_path).ok()?;
        let mut w = BufWriter::with_capacity(128 * 1024, out_file);
        w.write_all(b"fLaC").ok()?;
        // Последний блок метаданных (0x80 | STREAMINFO=0), длина 34 байта (0x000022)
        w.write_all(&[0x80, 0x00, 0x00, 0x22]).ok()?;
        w.write_all(stream_info).ok()?;
        let mut pkt_count = 0usize;
        loop {
            match format.next_packet() {
                Ok(pkt) => {
                    if pkt.track_id() != track_id || pkt.buf().is_empty() {
                        continue;
                    }
                    w.write_all(pkt.buf()).ok()?;
                    pkt_count += 1;
                }
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(_) => return None,
            }
        }
        w.flush().ok()?;
        if pkt_count == 0 {
            return None;
        }
        return Some("flac".into());
    }

    if codec == CODEC_TYPE_AAC {
        let asc = track
            .codec_params
            .extra_data
            .as_deref()
            .unwrap_or(&[]);
        let (obj_type, freq_idx, chan_cfg) = parse_aac_asc(
            asc,
            track.codec_params.sample_rate,
            track.codec_params.channels.map(|c| c.count()),
        )?;
        let out_file = fs::File::create(dst_path).ok()?;
        let mut w = BufWriter::with_capacity(128 * 1024, out_file);
        let mut pkt_count = 0usize;
        loop {
            match format.next_packet() {
                Ok(pkt) => {
                    if pkt.track_id() != track_id || pkt.buf().is_empty() {
                        continue;
                    }
                    let adts = build_adts_header(obj_type, freq_idx, chan_cfg, pkt.buf().len())?;
                    w.write_all(&adts).ok()?;
                    w.write_all(pkt.buf()).ok()?;
                    pkt_count += 1;
                }
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(_) => return None,
            }
        }
        w.flush().ok()?;
        if pkt_count == 0 {
            return None;
        }
        return Some("aac".into());
    }

    if codec == CODEC_TYPE_MP3 {
        let out_file = fs::File::create(dst_path).ok()?;
        let mut w = BufWriter::with_capacity(128 * 1024, out_file);
        let mut pkt_count = 0usize;
        loop {
            match format.next_packet() {
                Ok(pkt) => {
                    if pkt.track_id() != track_id || pkt.buf().is_empty() {
                        continue;
                    }
                    w.write_all(pkt.buf()).ok()?;
                    pkt_count += 1;
                }
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(_) => return None,
            }
        }
        w.flush().ok()?;
        if pkt_count == 0 {
            return None;
        }
        return Some("mp3".into());
    }

    None
}

async fn fetch_track(
    track: &Track,
    folder: &Path,
    register_in_index: bool,
) -> anyhow::Result<PathBuf> {
    let svc = crate::services::SERVICES
        .by_id(&track.service_id)
        .ok_or_else(|| anyhow::anyhow!("Сервис недоступен"))?;
    let src = svc.resolve_best_source(track, true).await?;
    let url = src.url.ok_or_else(|| anyhow::anyhow!("Нет ссылки на аудио"))?;
    let is_hls = src.container == StreamContainer::Hls || url.contains(".m3u8");
    let raw_ext = if url.starts_with("file://") {
        url::Url::parse(&url)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .and_then(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()))
            .unwrap_or_else(|| src.ext.clone())
    } else if is_hls {
        if src.ext == "mp3" || src.ext == "m4a" || src.ext == "aac" {
            src.ext.clone()
        } else {
            "aac".to_string()
        }
    } else {
        src.ext.clone()
    };
    let raw_ext = if raw_ext.is_empty() { "mp3".to_string() } else { raw_ext };

    fs::create_dir_all(folder)?;
    let seq = DL_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_tmp = folder.join(format!(".melos-dl-{}-{seq}.part", std::process::id()));
    let unwrap_tmp = folder.join(format!(".melos-dl-{}-{seq}.unwrap", std::process::id()));

    let dl_ua = src.user_agent.clone();
    let download_res: anyhow::Result<()> = async {
        if is_hls {
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let audio = crate::audio::engine::fetch_hls_audio(&url, dl_ua.as_deref(), &cancel).await?;
            if audio.is_empty() {
                anyhow::bail!("Пустой HLS-поток");
            }
            tokio::fs::write(&raw_tmp, &audio).await?;
        } else if let Ok(u) = url::Url::parse(&url) {
            if u.scheme() == "file" {
                let p = u.to_file_path().map_err(|_| anyhow::anyhow!("bad file url"))?;
                tokio::fs::copy(p, &raw_tmp).await?;
            } else {
                let mut req = HTTP
                    .get(&url)
                    .timeout(std::time::Duration::from_secs(600));
                if let Some(ref ua) = dl_ua {
                    req = req.header("User-Agent", ua);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    anyhow::bail!("HTTP {}", resp.status().as_u16());
                }
                let total = resp.content_length().unwrap_or(0);
                let mut f = tokio::fs::File::create(&raw_tmp).await?;
                let mut stream = resp.bytes_stream();
                let mut done = 0u64;
                let mut last_ui = 0i64;
                while let Some(chunk) = stream.next().await {
                    let bytes = chunk?;
                    f.write_all(&bytes).await?;
                    done += bytes.len() as u64;
                    let now = crate::core::now_ms();
                    if total > 0 && now - last_ui >= 100 {
                        last_ui = now;
                        DOWNLOADS.set_state(
                            &track.media_id,
                            DownloadState::Running {
                                progress: done as f32 / total as f32,
                                title: track.title.clone(),
                            },
                        );
                    }
                }
                f.flush().await?;
                drop(f);
                if done == 0 || (total > 0 && done != total) {
                    anyhow::bail!("Загрузка оборвалась ({done}/{total} байт)");
                }
            }
        } else {
            anyhow::bail!("Некорректная ссылка на аудио");
        }
        Ok(())
    }
    .await;

    if let Err(e) = download_res {
        let _ = fs::remove_file(&raw_tmp);
        return Err(e);
    }

    // Разворачиваем MP4-обёртку (flac-mp4 -> .flac, aac-mp4/m4a -> .aac, mp3-mp4 -> .mp3) на blocking-потоке
    let raw_for_unwrap = raw_tmp.clone();
    let unwrap_dst = unwrap_tmp.clone();
    let raw_ext_c = raw_ext.clone();
    let (work_file, final_ext) = tokio::task::spawn_blocking(move || {
        if let Some(native_ext) = unwrap_mp4_to_native(&raw_for_unwrap, &unwrap_dst) {
            if verify_audio_playable(&unwrap_dst) {
                let _ = fs::remove_file(&raw_for_unwrap);
                return (unwrap_dst, native_ext);
            }
            let _ = fs::remove_file(&unwrap_dst);
        }
        let detected = detect_native_ext(&raw_for_unwrap, &raw_ext_c);
        (raw_for_unwrap, detected)
    })
    .await
    .unwrap_or_else(|_| (raw_tmp.clone(), raw_ext.clone()));

    let base_name = if track.artists_str().is_empty() {
        track.full_title()
    } else {
        format!("{} - {}", track.artists_str(), track.full_title())
    };
    let out = target_file(folder, &clean_filename(&base_name), &final_ext, &track.media_id);
    let out_str = out.to_string_lossy().to_string();

    let finish_res: anyhow::Result<()> = async {
        let wf = work_file.clone();
        let playable = tokio::task::spawn_blocking(move || verify_audio_playable(&wf))
            .await
            .unwrap_or(false);
        if !playable {
            anyhow::bail!("Повреждённый аудиофайл");
        }

        if fs::rename(&work_file, &out).is_err() {
            fs::copy(&work_file, &out)?;
            let _ = fs::remove_file(&work_file);
        }

        // Безопасная запись тегов (во временную копию с сохранением реального расширения и проверкой воспроизводимости)
        if let Err(e) = write_tags(track, &out).await {
            crate::core::log_error(&format!("write_tags ({}): {e}", out.display()));
        }
        if register_in_index {
            DOWNLOAD_INDEX.add(track.media_id.clone(), &out, track.to_snap());
        }
        crate::services::local::invalidate_local_index();
        Ok(())
    }
    .await;

    let _ = fs::remove_file(&raw_tmp);
    let _ = fs::remove_file(&unwrap_tmp);
    DOWNLOADS.in_flight.lock().remove(&out_str);
    finish_res?;
    Ok(out)
}

async fn write_tags(track: &Track, file: &Path) -> anyhow::Result<()> {
    let lyrics = crate::lyrics::find_lyrics(track).await;
    let cover_data = if let Some(u) = track.best_cover().filter(|u| u.starts_with("http")) {
        match HTTP.get(u).send().await {
            Ok(r) if r.status().is_success() => r.bytes().await.ok().map(|b| b.to_vec()),
            _ => None,
        }
    } else {
        None
    };

    // Пишем .lrc рядом в папку lyrics/
    if let Some(ref l) = lyrics {
        if l.synced.is_some() {
            if let (Some(parent), Some(stem)) = (file.parent(), file.file_stem()) {
                let lrc_dir = parent.join("lyrics");
                if fs::create_dir_all(&lrc_dir).is_ok() {
                    let mut lrc_name = stem.to_os_string();
                    lrc_name.push(".lrc");
                    let _ = fs::write(lrc_dir.join(lrc_name), l.build_lrc(true));
                }
            }
        }
    }

    // lofty 0.22 имеет баг с обновлением stco/co64 при создании udta в MP4/M4A —
    // такие файлы не трогаем, а для .flac / .mp3 / .aac / .ogg / .opus / .wav тегируем безопасно через временную копию.
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if matches!(ext.as_str(), "m4a" | "mp4") {
        return Ok(());
    }

    let file_owned = file.to_path_buf();
    let track_owned = track.clone();
    let lyrics_text = lyrics.map(|l| {
        if l.synced.is_some() {
            l.build_lrc(false)
        } else {
            l.plain
        }
    });

    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        write_tags_blocking(&file_owned, &ext, &track_owned, lyrics_text, cover_data)
    })
    .await
    .map_err(|e| anyhow::anyhow!("tag join error: {e}"))?
}

fn write_tags_blocking(
    file_owned: &Path,
    ext: &str,
    track_owned: &Track,
    lyrics_text: Option<String>,
    cover_data: Option<Vec<u8>>,
) -> anyhow::Result<()> {
    // Сохраняем реальное расширение (`.{stem}.tagtmp.{ext}`), чтобы lofty и Probe корректно распознавали формат
    let stem = file_owned
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let seq = DL_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tag_tmp = file_owned
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{stem}.tagtmp-{seq}.{ext}"));
    fs::copy(file_owned, &tag_tmp)?;
    let res = (|| -> anyhow::Result<()> {
        let mut tagged = Probe::open(&tag_tmp)?.guess_file_type()?.read()?;
        let tag_type = tagged.primary_tag_type();
        if tagged.primary_tag().is_none() {
            tagged.insert_tag(Tag::new(tag_type));
        }
        if let Some(tag) = tagged.primary_tag_mut() {
            tag.set_title(track_owned.full_title());
            if !track_owned.artists_str().is_empty() {
                tag.set_artist(track_owned.artists_str());
            }
            if let Some(alb) = &track_owned.album_name {
                tag.set_album(alb.clone());
            }
            if let Some(no) = track_owned.index_in_album {
                if no > 0 {
                    tag.set_track(no as u32);
                }
            }
            if let Some(y) = track_owned.year {
                if y > 0 {
                    tag.set_year(y as u32);
                }
            }
            if let Some(g) = &track_owned.genre {
                tag.set_genre(g.clone());
            }
            if let Some(text) = lyrics_text {
                tag.insert_text(ItemKey::Lyrics, text);
            }
            if let Some(bytes) = cover_data {
                let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
                    MimeType::Png
                } else {
                    MimeType::Jpeg
                };
                let pic = Picture::new_unchecked(PictureType::CoverFront, Some(mime), None, bytes);
                tag.remove_picture_type(PictureType::CoverFront);
                tag.push_picture(pic);
            }
            tagged.save_to_path(&tag_tmp, WriteOptions::default())?;
        }
        if !verify_audio_playable(&tag_tmp) {
            anyhow::bail!("tag verification failed");
        }
        if fs::rename(&tag_tmp, file_owned).is_err() {
            fs::copy(&tag_tmp, file_owned)?;
            let _ = fs::remove_file(&tag_tmp);
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tag_tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    #[test]
    fn folder_is_chosen_once_persisted_and_changed_from_settings() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("settings.json");
        let store = crate::core::JsonStore::open(file.clone());
        let first = temp.path().join("first");
        let selected = super::select_download_folder(&store, temp.path(), |_| Some(first.clone()));
        assert_eq!(selected, Some(first.clone()));
        let reopened = crate::core::JsonStore::open(file);
        assert_eq!(super::select_download_folder(&reopened, temp.path(), |_| panic!("must not ask again")), Some(first));
        let changed = temp.path().join("changed");
        reopened.put_str("downloads.folder", changed.to_string_lossy());
        assert_eq!(super::select_download_folder(&reopened, temp.path(), |_| panic!("settings folder must be used")), Some(changed));
    }

    #[test]
    fn cancelling_first_folder_choice_does_not_save_a_destination() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::core::JsonStore::open(temp.path().join("settings.json"));
        assert!(super::select_download_folder(&store, temp.path(), |_| None).is_none());
        assert!(store.string("downloads.folder").is_none());
        let dest = temp.path().join("music");
        assert_eq!(super::select_download_folder(&store, temp.path(), |_| Some(dest.clone())), Some(dest));
    }

    #[test]
    fn write_tags_blocking_persists_tags_on_real_wav() {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("sample.wav");
        // Собираем минимальный валидный 16-bit stereo 44.1 kHz PCM WAV (~25 мс тишины/синуса)
        let samples = 1102u32;
        let data_bytes = samples * 4;
        let riff_size = 36 + data_bytes;
        let mut buf = Vec::with_capacity((44 + data_bytes) as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&2u16.to_le_bytes()); // stereo
        buf.extend_from_slice(&44100u32.to_le_bytes());
        buf.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            let v = ((i as f32 * 0.1).sin() * 8000.0) as i16;
            buf.extend_from_slice(&v.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&wav, &buf).unwrap();

        let track = crate::core::model::Track {
            id: "42".into(),
            service_id: "ynd".into(),
            media_id: "ynd_42".into(),
            node_path: "ynd/track-42".into(),
            title: "Tagged Song".into(),
            subtitle: None,
            artist_ids: vec![],
            artist_names: vec!["Daft Punk".into()],
            duration_ms: 25,
            sources: vec![],
            album_id: None,
            album_name: Some("Discovery".into()),
            small_cover_url: None,
            big_cover_url: None,
            service_url: None,
            genre: Some("Electronic".into()),
            explicit: false,
            index_in_album: Some(3),
            year: Some(2001),
            gain_db: None,
            peak: None,
            extra: Default::default(),
        };

        super::write_tags_blocking(&wav, "wav", &track, Some("Hello world".into()), None)
            .expect("write_tags_blocking must succeed");
        assert!(super::verify_audio_playable(&wav));
        let tagged = lofty::probe::Probe::open(&wav)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        let tag = tagged.primary_tag().expect("primary tag must exist after tagging");
        assert_eq!(tag.title().as_deref(), Some("Tagged Song"));
        assert_eq!(tag.artist().as_deref(), Some("Daft Punk"));
        assert_eq!(tag.album().as_deref(), Some("Discovery"));
    }

    use super::*;

    #[test]
    fn parse_asc_and_adts_header_match_aac_lc_44100_stereo() {
        // Yandex/YTM AAC-LC 44100 Hz stereo AudioSpecificConfig = 0x12 0x10
        let (ot, fi, ch) = parse_aac_asc(&[0x12, 0x10], None, None).expect("valid ASC");
        assert_eq!((ot, fi, ch), (2, 4, 2));

        let hdr = build_adts_header(ot, fi, ch, 320).expect("valid ADTS header");
        assert_eq!(hdr[0], 0xFF);
        assert_eq!(hdr[1], 0xF1);
        // profile=1 (01), freq_idx=4 (0100), private=0, chan_hi=0 => 0101_0000 = 0x50
        assert_eq!(hdr[2], 0x50);
        // Frame length = 327 = 0b00_0010_1000_111
        let decoded_len = (((hdr[3] & 0x03) as usize) << 11)
            | ((hdr[4] as usize) << 3)
            | (((hdr[5] >> 5) & 0x07) as usize);
        assert_eq!(decoded_len, 327);
    }

    #[test]
    fn verify_audio_playable_rejects_corrupt_files() {
        let p = std::env::temp_dir().join(format!("melos-corrupt-{}.m4a", std::process::id()));
        fs::write(&p, b"not a valid audio file at all").unwrap();
        assert!(!verify_audio_playable(&p));
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn clean_filename_respects_linux_utf8_byte_limit() {
        let cyrillic = "ОченьДлинноеНазваниеТрекаНаКириллицеДляПроверкиОграниченияИмениФайла".repeat(4);
        let cleaned = clean_filename(&cyrillic);
        assert!(cleaned.len() <= 180, "UTF-8 byte length {} exceeds 180", cleaned.len());
        assert!(!cleaned.is_empty());

        let cjk = "日本語の長いトラックタイトルテスト".repeat(12);
        let cleaned_cjk = clean_filename(&cjk);
        assert!(cleaned_cjk.len() <= 180, "UTF-8 byte length {} exceeds 180", cleaned_cjk.len());
        assert!(!cleaned_cjk.is_empty());
    }
}
