mod vlc;
pub(crate) use vlc::configure_vlc_plugins;

pub fn vlc_available() -> bool {
    vlc::available()
}

use crate::audio::analyzer::ANALYZER;
use crate::audio::eq::{PcmEqualizer, VLC_UNITY_PREAMP};
use crate::audio::limiter::Limiter;
use crate::core::{now_ms, HTTP, RUNTIME};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

static MONO_EPOCH: once_cell::sync::Lazy<Instant> = once_cell::sync::Lazy::new(Instant::now);

#[inline]
fn mono_us() -> i64 {
    MONO_EPOCH.elapsed().as_micros() as i64
}
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckStatus {
    Idle,
    Opening,
    Buffering,
    Playing,
    Paused,
    Stopped,
    Error,
}

#[derive(Clone, Copy, Debug)]
pub struct EqParams {
    pub enabled: bool,
    pub vlc_preamp: f32,
    pub amps: [f32; 10],
}

impl Default for EqParams {
    fn default() -> Self {
        Self {
            enabled: false,
            vlc_preamp: VLC_UNITY_PREAMP,
            amps: [0.0; 10],
        }
    }
}

const MAX_STREAM_MEM_BYTES: usize = 96 * 1024 * 1024;

/// Progressive HTTP + Seekable Reader backed by a background download buffer so seeking works smoothly.
struct StreamingBuffer {
    data: Arc<Mutex<Vec<u8>>>,
    done: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    allow_seek: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    total_len: Arc<AtomicU64>,
    abort_handle: tokio::task::AbortHandle,
    defer_seek: bool,
    pos: u64,
}

impl Drop for StreamingBuffer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.abort_handle.abort();
    }
}

impl StreamingBuffer {
    fn from_http(
        url: String,
        ext_hint: &str,
        user_agent: Option<String>,
        cancel: Arc<AtomicBool>,
        allow_seek: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let defer_seek = matches!(
            ext_hint.to_ascii_lowercase().as_str(),
            "m4a" | "mp4" | "mkv" | "webm"
        );
        let data = Arc::new(Mutex::new(Vec::with_capacity(256 * 1024)));
        let done = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let err_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let total_len = Arc::new(AtomicU64::new(0));

        let d2 = data.clone();
        let dn2 = done.clone();
        let fl2 = failed.clone();
        let em2 = err_msg.clone();
        let tl2 = total_len.clone();
        let c2 = cancel.clone();

        let join = RUNTIME.spawn(async move {
            use futures_util::StreamExt;
            let mut resp_opt = None;
            for attempt in 0..2 {
                if c2.load(Ordering::Relaxed) {
                    break;
                }
                let mut req = HTTP
                    .get(&url)
                    .timeout(std::time::Duration::from_secs(600));
                if let Some(ref ua) = user_agent {
                    req = req.header("User-Agent", ua);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        resp_opt = Some(resp);
                        break;
                    }
                    Ok(resp) => {
                        let code = resp.status().as_u16();
                        *em2.lock() = Some(format!("HTTP {code}"));
                        if attempt == 0 && (code == 429 || code >= 500) {
                            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                            continue;
                        }
                        break;
                    }
                    Err(e) => {
                        *em2.lock() = Some(format!("Сетевая ошибка: {e}"));
                        if attempt == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                            continue;
                        }
                        break;
                    }
                }
            }
            let Some(resp) = resp_opt else {
                fl2.store(true, Ordering::Release);
                dn2.store(true, Ordering::Release);
                return;
            };
            if let Some(len) = resp.content_length() {
                if len as usize > MAX_STREAM_MEM_BYTES {
                    *em2.lock() = Some("Поток слишком велик для встроенного буфера".to_string());
                    fl2.store(true, Ordering::Release);
                    dn2.store(true, Ordering::Release);
                    return;
                }
                tl2.store(len, Ordering::Release);
            }
            let mut stream = resp.bytes_stream();
            loop {
                if c2.load(Ordering::Relaxed) {
                    *d2.lock() = Vec::new();
                    break;
                }
                let next_chunk =
                    tokio::time::timeout(std::time::Duration::from_secs(15), stream.next()).await;
                match next_chunk {
                    Ok(Some(Ok(bytes))) => {
                        let mut g = d2.lock();
                        if g.len().saturating_add(bytes.len()) > MAX_STREAM_MEM_BYTES {
                            *em2.lock() =
                                Some("Превышен лимит буфера потока (96 МБ)".to_string());
                            fl2.store(true, Ordering::Release);
                            break;
                        }
                        g.extend_from_slice(&bytes);
                    }
                    Ok(Some(Err(e))) => {
                        *em2.lock() = Some(format!("Обрыв потока: {e}"));
                        fl2.store(true, Ordering::Release);
                        break;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        *em2.lock() = Some("Таймаут ожидания данных потока".to_string());
                        fl2.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            if c2.load(Ordering::Relaxed) {
                *d2.lock() = Vec::new();
            }
            let final_len = d2.lock().len() as u64;
            tl2.store(final_len, Ordering::Release);
            dn2.store(true, Ordering::Release);
        });
        let abort_handle = join.abort_handle();

        // Wait for initial header bytes (~16 KB or done) so symphonia probe succeeds immediately
        let start = now_ms();
        while !done.load(Ordering::Acquire) && data.lock().len() < 16384 {
            if cancel.load(Ordering::Relaxed) {
                abort_handle.abort();
                anyhow::bail!("cancelled");
            }
            if now_ms() - start > 15_000 {
                cancel.store(true, Ordering::Release);
                abort_handle.abort();
                anyhow::bail!("Таймаут загрузки потока");
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        if failed.load(Ordering::Acquire) && data.lock().is_empty() {
            abort_handle.abort();
            let reason = err_msg
                .lock()
                .clone()
                .unwrap_or_else(|| "Ошибка HTTP-потока".to_string());
            anyhow::bail!("{reason}");
        }
        Ok(Self {
            data,
            done,
            failed,
            allow_seek,
            cancel,
            total_len,
            abort_handle,
            defer_seek,
            pos: 0,
        })
    }

    fn from_hls(
        url: String,
        user_agent: Option<String>,
        cancel: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let data = Arc::new(Mutex::new(Vec::with_capacity(256 * 1024)));
        let done = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let err_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let total_len = Arc::new(AtomicU64::new(0));

        let d2 = data.clone();
        let dn2 = done.clone();
        let fl2 = failed.clone();
        let em2 = err_msg.clone();
        let tl2 = total_len.clone();
        let c2 = cancel.clone();

        let join = RUNTIME.spawn(async move {
            if let Err(e) = download_hls_segments(
                &url,
                user_agent.as_deref(),
                &d2,
                &c2,
                Some(MAX_STREAM_MEM_BYTES),
            )
            .await
            {
                *em2.lock() = Some(e.to_string());
                fl2.store(true, Ordering::Release);
            }
            if c2.load(Ordering::Relaxed) {
                *d2.lock() = Vec::new();
            }
            let len = d2.lock().len() as u64;
            tl2.store(len, Ordering::Release);
            dn2.store(true, Ordering::Release);
        });
        let abort_handle = join.abort_handle();

        let start = now_ms();
        while !done.load(Ordering::Acquire) && data.lock().len() < 16384 {
            if cancel.load(Ordering::Relaxed) {
                abort_handle.abort();
                anyhow::bail!("cancelled");
            }
            if now_ms() - start > 15_000 {
                cancel.store(true, Ordering::Release);
                abort_handle.abort();
                anyhow::bail!("Таймаут HLS-потока");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if failed.load(Ordering::Acquire) && data.lock().is_empty() {
            abort_handle.abort();
            let reason = err_msg
                .lock()
                .clone()
                .unwrap_or_else(|| "Ошибка HLS-потока".to_string());
            anyhow::bail!("{reason}");
        }
        Ok(Self {
            data,
            done,
            failed,
            allow_seek: Arc::new(AtomicBool::new(false)),
            cancel,
            total_len,
            abort_handle,
            defer_seek: true,
            pos: 0,
        })
    }
}

impl Read for StreamingBuffer {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "cancelled",
                ));
            }
            {
                let g = self.data.lock();
                let pos = self.pos as usize;
                if pos < g.len() {
                    let n = (g.len() - pos).min(buf.len());
                    buf[..n].copy_from_slice(&g[pos..pos + n]);
                    self.pos += n as u64;
                    return Ok(n);
                }
            }
            if self.done.load(Ordering::Acquire) {
                if self.failed.load(Ordering::Acquire) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "stream failed",
                    ));
                }
                return Ok(0);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl Seek for StreamingBuffer {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let len = {
            let tl = self.total_len.load(Ordering::Acquire);
            if tl > 0 { tl } else { self.data.lock().len() as u64 }
        };
        let next = match pos {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => len.checked_add_signed(d),
        };
        let Some(target) = next else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid seek",
            ));
        };
        self.pos = target;
        Ok(self.pos)
    }
}

impl MediaSource for StreamingBuffer {
    fn is_seekable(&self) -> bool {
        // Во время probe возвращаем false, чтобы Symphonia не зависал на seek(End(-128)) до конца 40 МБ FLAC
        self.done.load(Ordering::Acquire)
            || (self.allow_seek.load(Ordering::Acquire)
                && self.total_len.load(Ordering::Acquire) > 0
                && !self.defer_seek)
    }
    fn byte_len(&self) -> Option<u64> {
        let tl = self.total_len.load(Ordering::Acquire);
        if tl > 0 { Some(tl) } else { None }
    }
}

/// Скачивает и распаковывает HLS (.m3u8) в буфер аудио (для скачивания).
pub async fn fetch_hls_audio(
    m3u8_url: &str,
    user_agent: Option<&str>,
    cancel: &Arc<AtomicBool>,
) -> anyhow::Result<Vec<u8>> {
    fetch_hls_audio_capped(m3u8_url, user_agent, cancel, None).await
}

/// Скачивает HLS (.m3u8) с опциональным лимитом размера (для фонового анализа треков).
pub async fn fetch_hls_audio_capped(
    m3u8_url: &str,
    user_agent: Option<&str>,
    cancel: &Arc<AtomicBool>,
    max_bytes: Option<usize>,
) -> anyhow::Result<Vec<u8>> {
    let buf = Arc::new(Mutex::new(Vec::with_capacity(256 * 1024)));
    download_hls_segments(m3u8_url, user_agent, &buf, cancel, max_bytes).await?;
    let out = std::mem::take(&mut *buf.lock());
    Ok(out)
}

/// Извлекает значение атрибута в кавычках (например `URI="..."`, `BYTERANGE="..."`) из HLS-тега.
fn hls_quoted_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn parse_hls_byterange(spec: &str, default_offset: u64) -> Option<(u64, u64)> {
    let spec = spec.trim();
    if let Some((len_s, off_s)) = spec.split_once('@') {
        let len = len_s.trim().parse::<u64>().ok()?;
        let off = off_s.trim().parse::<u64>().ok()?;
        Some((off, len))
    } else {
        let len = spec.parse::<u64>().ok()?;
        Some((default_offset, len))
    }
}

async fn hls_get_retry(
    url: &str,
    user_agent: Option<&str>,
    range: Option<(u64, u64)>,
    label: &str,
) -> anyhow::Result<reqwest::Response> {
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        let mut req = HTTP.get(url);
        if let Some(ua) = user_agent {
            req = req.header("User-Agent", ua);
        }
        if let Some((off, len)) = range {
            if let Some(end) = off.checked_add(len).and_then(|v| v.checked_sub(1)) {
                if len > 0 {
                    req = req.header("Range", format!("bytes={off}-{end}"));
                }
            }
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => return Ok(resp),
            Ok(resp) => {
                let code = resp.status().as_u16();
                last_err = Some(anyhow::anyhow!("{label} HTTP {code}"));
                if attempt == 0 && (code == 429 || code >= 500) {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                break;
            }
            Err(e) => {
                last_err = Some(e.into());
                if attempt == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    continue;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("{label} failed")))
}

fn mpeg_ts_offset(seg: &[u8]) -> Option<usize> {
    let mut off = 0usize;
    if seg.len() > 10 && &seg[..3] == b"ID3" {
        let sz = ((seg[6] as usize & 0x7f) << 21)
            | ((seg[7] as usize & 0x7f) << 14)
            | ((seg[8] as usize & 0x7f) << 7)
            | (seg[9] as usize & 0x7f);
        off = 10 + sz;
    }
    if off + 188 <= seg.len()
        && seg[off] == 0x47
        && (off + 376 > seg.len() || seg[off + 188] == 0x47)
    {
        Some(off)
    } else {
        None
    }
}

fn strip_leading_id3(seg: &[u8]) -> &[u8] {
    if seg.len() > 10 && &seg[..3] == b"ID3" {
        let sz = ((seg[6] as usize & 0x7f) << 21)
            | ((seg[7] as usize & 0x7f) << 14)
            | ((seg[8] as usize & 0x7f) << 7)
            | (seg[9] as usize & 0x7f);
        let end = 10usize.saturating_add(sz);
        if end < seg.len() {
            return &seg[end..];
        }
    }
    seg
}

fn parse_hls_iv(line: &str) -> Option<[u8; 16]> {
    let lower = line.to_ascii_lowercase();
    let pos = lower.find("iv=0x")?;
    let h = &line[pos + 5..];
    let end = h.find(',').unwrap_or(h.len());
    let hex_str = h[..end].trim();
    // RFC 8216: IV=0x... может быть короче 32 hex-символов — дополняем нулями слева до 16 байт
    if hex_str.is_empty() || hex_str.len() > 32 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let padded = format!("{hex_str:0>32}");
    let decoded = hex::decode(padded).ok()?;
    if decoded.len() == 16 {
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&decoded);
        Some(iv)
    } else {
        None
    }
}

fn pick_hls_master_uri(playlist_text: &str) -> Option<String> {
    let lines: Vec<&str> = playlist_text.lines().map(str::trim).collect();
    // Собираем все аудио-дорожки #EXT-X-MEDIA:TYPE=AUDIO с (group_id, default, uri)
    let mut audio_tracks: Vec<(Option<String>, bool, String)> = Vec::new();
    for &line in &lines {
        if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            if let Some(uri) = hls_quoted_attr(line, "URI") {
                let gid = hls_quoted_attr(line, "GROUP-ID").map(str::to_string);
                let is_def = line.contains("DEFAULT=YES");
                audio_tracks.push((gid, is_def, uri.to_string()));
            }
        }
    }
    // 1. Выбираем #EXT-X-STREAM-INF с максимальным BANDWIDTH; если он ссылается на AUDIO="<group>",
    // берём соответствующую аудиодорожку из этой группы (а не слепо первую DEFAULT=YES с низким битрейтом)
    if playlist_text.contains("#EXT-X-STREAM-INF") {
        let mut best_bw: u64 = 0;
        let mut best_uri: Option<String> = None;
        let mut best_audio_group: Option<String> = None;
        let mut i = 0;
        while i < lines.len() {
            if lines[i].starts_with("#EXT-X-STREAM-INF:") {
                let attrs = &lines[i]["#EXT-X-STREAM-INF:".len()..];
                let bw = attrs
                    .split(',')
                    .find_map(|kv| kv.trim().strip_prefix("BANDWIDTH="))
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let audio_grp = hls_quoted_attr(lines[i], "AUDIO").map(str::to_string);
                let mut j = i + 1;
                while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                    j += 1;
                }
                if j < lines.len() && (best_uri.is_none() || bw >= best_bw) {
                    best_bw = bw;
                    best_uri = Some(lines[j].to_string());
                    best_audio_group = audio_grp;
                }
                i = j + 1;
            } else {
                i += 1;
            }
        }
        if let Some(ref grp) = best_audio_group {
            if let Some((_, _, u)) = audio_tracks
                .iter()
                .find(|(g, def, _)| g.as_deref() == Some(grp.as_str()) && *def)
                .or_else(|| {
                    audio_tracks
                        .iter()
                        .find(|(g, _, _)| g.as_deref() == Some(grp.as_str()))
                })
            {
                return Some(u.clone());
            }
        }
        if best_uri.is_some() {
            return best_uri;
        }
    }
    // 2. Фолбэк: одиночный #EXT-X-MEDIA:TYPE=AUDIO без STREAM-INF
    audio_tracks
        .iter()
        .find(|(_, def, _)| *def)
        .or_else(|| audio_tracks.first())
        .map(|(_, _, u)| u.clone())
}

/// Pure-Rust HLS (.m3u8) fetcher: master audio/bandwidth selection, AES-128 CBC, fMP4 `#EXT-X-MAP`,
/// `#EXT-X-BYTERANGE`, и точный MPEG-TS audio PID demuxer.
async fn download_hls_segments(
    m3u8_url: &str,
    user_agent: Option<&str>,
    out: &Arc<Mutex<Vec<u8>>>,
    cancel: &Arc<AtomicBool>,
    max_bytes: Option<usize>,
) -> anyhow::Result<()> {
    let base = url::Url::parse(m3u8_url)?;
    let resp = hls_get_retry(m3u8_url, user_agent, None, "HLS playlist").await?;
    let mut playlist_text = resp.text().await?;
    let mut base_url = base.clone();

    if playlist_text.contains("#EXT-X-STREAM-INF") || playlist_text.contains("#EXT-X-MEDIA:") {
        if let Some(sub) = pick_hls_master_uri(&playlist_text) {
            let sub_url = base_url.join(&sub)?;
            let sr = hls_get_retry(sub_url.as_str(), user_agent, None, "HLS variant").await?;
            playlist_text = sr.text().await?;
            base_url = sub_url;
        }
    }

    let mut key_bytes: Option<[u8; 16]> = None;
    let mut explicit_iv: Option<[u8; 16]> = None;
    let mut media_seq: u64 = 0;
    let mut seg_idx: usize = 0;
    let mut pending_byterange: Option<(u64, u64)> = None;
    let mut last_br_end: u64 = 0;
    let mut last_map_key: Option<(String, Option<(u64, u64)>)> = None;

    for line in playlist_text.lines().map(str::trim) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_seq = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            if let Some((off, len)) = parse_hls_byterange(rest, last_br_end) {
                pending_byterange = Some((off, len));
                last_br_end = off.saturating_add(len);
            }
        } else if line.starts_with("#EXT-X-MAP:") {
            // fMP4 init-сегмент (SoundCloud AAC HLS / YTM HLS): не дублируем одинаковый init в середине потока
            if let Some(uri) = hls_quoted_attr(line, "URI") {
                let init_url = base_url.join(uri)?;
                let br = hls_quoted_attr(line, "BYTERANGE")
                    .and_then(|s| parse_hls_byterange(s, 0));
                let map_key = (init_url.to_string(), br);
                if last_map_key.as_ref() != Some(&map_key) {
                    let ir = hls_get_retry(init_url.as_str(), user_agent, br, "HLS init").await?;
                    let init_bytes = ir.bytes().await?;
                    if init_bytes.is_empty() {
                        anyhow::bail!("HLS empty init segment");
                    }
                    out.lock().extend_from_slice(&init_bytes);
                    last_map_key = Some(map_key);
                }
            }
        } else if line.starts_with("#EXT-X-KEY:") {
            if line.contains("METHOD=NONE") {
                key_bytes = None;
                explicit_iv = None;
            } else if line.contains("METHOD=SAMPLE-AES") {
                anyhow::bail!("HLS SAMPLE-AES DRM не поддерживается встроенным декодером");
            } else if line.contains("METHOD=AES-128") {
                if let Some(uri) = hls_quoted_attr(line, "URI") {
                    let key_url = base_url.join(uri)?;
                    let kr = hls_get_retry(key_url.as_str(), user_agent, None, "HLS key").await?;
                    let kb = kr.bytes().await?;
                    if kb.len() != 16 {
                        anyhow::bail!("HLS invalid AES-128 key length: {}", kb.len());
                    }
                    let mut k = [0u8; 16];
                    k.copy_from_slice(&kb);
                    key_bytes = Some(k);
                }
                explicit_iv = parse_hls_iv(line);
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            let seg_url = base_url.join(line)?;
            let br = pending_byterange.take();
            let sr = hls_get_retry(seg_url.as_str(), user_agent, br, "HLS segment").await?;
            let mut seg = sr.bytes().await?.to_vec();
            if let Some(key) = key_bytes {
                let iv = explicit_iv.unwrap_or_else(|| {
                    let mut b = [0u8; 16];
                    b[8..16].copy_from_slice(&media_seq.to_be_bytes());
                    b
                });
                let dec = Aes128CbcDec::new(&key.into(), &iv.into())
                    .decrypt_padded_mut::<Pkcs7>(&mut seg)
                    .map_err(|_| anyhow::anyhow!("HLS AES-128 decrypt failed"))?;
                let n = dec.len();
                seg.truncate(n);
            }
            media_seq += 1;
            let audio: Vec<u8> = if let Some(ts_off) = mpeg_ts_offset(&seg) {
                extract_ts_audio(&seg[ts_off..])
            } else if seg_idx > 0 {
                strip_leading_id3(&seg).to_vec()
            } else {
                seg
            };
            seg_idx += 1;
            if !audio.is_empty() {
                let mut g = out.lock();
                if let Some(lim) = max_bytes {
                    if g.len().saturating_add(audio.len()) > lim {
                        anyhow::bail!("HLS превысил лимит буфера");
                    }
                }
                g.extend_from_slice(&audio);
            }
        }
    }
    Ok(())
}

fn extract_ts_audio(ts: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ts.len());
    let mut audio_pid: Option<u16> = None;
    let mut i = 0;
    while i + 188 <= ts.len() {
        if ts[i] != 0x47 {
            i += 1;
            continue;
        }
        let pkt = &ts[i..i + 188];
        i += 188;
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1f) as u16) << 8) | (pkt[2] as u16);
        if pid < 0x0020 || pid == 0x1fff {
            continue;
        }
        let afc = (pkt[3] >> 4) & 0x03;
        if (afc & 0x01) == 0 {
            continue;
        }
        let mut off = 4usize;
        if (afc & 0x02) != 0 {
            if off >= 188 { continue; }
            off += 1 + pkt[off] as usize;
        }
        if off >= 188 {
            continue;
        }
        if pusi {
            if off + 9 <= 188 && pkt[off] == 0 && pkt[off + 1] == 0 && pkt[off + 2] == 1 {
                let sid = pkt[off + 3];
                if (0xC0..=0xDF).contains(&sid) {
                    // Фиксируем аудио-PID, чтобы игнорировать PMT/ID3/видео в продолжениях пакетов
                    if audio_pid.is_none() {
                        audio_pid = Some(pid);
                    }
                    if audio_pid == Some(pid) {
                        let hdr_len = pkt[off + 8] as usize;
                        off += 9 + hdr_len;
                        if off < 188 {
                            out.extend_from_slice(&pkt[off..188]);
                        }
                    }
                }
            }
        } else if audio_pid == Some(pid) {
            out.extend_from_slice(&pkt[off..188]);
        }
    }
    out
}

// ── Single Deck (Decoder + Resampler + EQ + Limiter + Analyzer -> RingBuf) ──

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct AudioBackendInfo {
    pub is_vlc: bool,
    pub name: String,
    pub detail: String,
    pub vlc_path: Option<String>,
    pub vlc_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub backend: String,
}

struct DeckShared {
    status: Mutex<DeckStatus>,
    clock_seq: AtomicU64,
    vlc_clock_seq: AtomicU64,
    vlc_time_ms: AtomicI64,
    vlc_time_at_us: AtomicI64,
    vlc_seeking: AtomicBool,
    vlc_audio_delay_ms: AtomicI64,
    vlc_smooth: Mutex<(i64, i64)>,
    seek_base_ms: AtomicI64,
    buf_start_us: AtomicI64,
    last_cb_us: AtomicI64,
    hw_lat_us: AtomicI64,
    pushed_us: AtomicI64,
    limiter_delay_us: AtomicI64,
    length_ms: AtomicI64,
    paused: AtomicBool,
    cancel: Arc<AtomicBool>,
    seek_req_ms: AtomicI64, // -1 = none
    flush_req: AtomicU64,
    flush_ack: AtomicU64,
    replay_gain_bits: AtomicU32, // linear replaygain 0.25..2.0 (до Limiter в Symphonia)
    fade_gain_bits: AtomicU32,   // linear crossfade 0.0..1.0 (в cpal callback)
    smooth_gain_bits: AtomicU32, // callback-only smoothed fade gain
    last_l_bits: AtomicU32,      // callback-only de-click hold sample L
    last_r_bits: AtomicU32,      // callback-only de-click hold sample R
    eq_params: Mutex<(u64, EqParams)>,
    feed_analyzer: AtomicBool,
    ever_played: AtomicBool,
    finished: AtomicBool,
    errored: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl DeckShared {
    fn new(feed_analyzer: bool, start_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(DeckStatus::Idle),
            clock_seq: AtomicU64::new(0),
            vlc_clock_seq: AtomicU64::new(0),
            vlc_time_ms: AtomicI64::new(-1),
            vlc_time_at_us: AtomicI64::new(0),
            vlc_seeking: AtomicBool::new(false),
            vlc_audio_delay_ms: AtomicI64::new(0),
            vlc_smooth: Mutex::new((-1, 0)),
            seek_base_ms: AtomicI64::new(start_ms.max(0)),
            buf_start_us: AtomicI64::new(0),
            last_cb_us: AtomicI64::new(0),
            hw_lat_us: AtomicI64::new(0),
            pushed_us: AtomicI64::new(0),
            limiter_delay_us: AtomicI64::new(5_000),
            length_ms: AtomicI64::new(0),
            paused: AtomicBool::new(false),
            cancel: Arc::new(AtomicBool::new(false)),
            seek_req_ms: AtomicI64::new(-1),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            replay_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            fade_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            smooth_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            last_l_bits: AtomicU32::new(0.0f32.to_bits()),
            last_r_bits: AtomicU32::new(0.0f32.to_bits()),
            eq_params: Mutex::new((0, EqParams::default())),
            feed_analyzer: AtomicBool::new(feed_analyzer),
            ever_played: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            last_error: Mutex::new(None),
        })
    }

    #[inline]
    fn seqlock_try_enter(seq: &AtomicU64) -> bool {
        let mut s = seq.load(Ordering::Relaxed);
        loop {
            if s & 1 != 0 {
                return false;
            }
            match seq.compare_exchange_weak(s, s + 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return true,
                Err(cur) => s = cur,
            }
        }
    }

    #[inline]
    fn seqlock_enter(seq: &AtomicU64) {
        while !Self::seqlock_try_enter(seq) {
            std::hint::spin_loop();
        }
    }

    /// Атомарно обновляет `(vlc_time_ms, vlc_time_at_us)` через seqlock без разрыва пары.
    #[inline]
    pub(super) fn set_vlc_time(&self, time_ms: i64, at_us: i64) {
        Self::seqlock_enter(&self.vlc_clock_seq);
        self.vlc_time_ms.store(time_ms, Ordering::Relaxed);
        self.vlc_time_at_us.store(at_us, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.vlc_clock_seq.fetch_add(1, Ordering::Release);
    }

    /// Подтверждённый VLC тик после перемотки: снимает режим ожидания seek и выравнивает сглаженные часы.
    #[inline]
    pub(super) fn set_vlc_time_confirmed(&self, time_ms: i64, at_us: i64) {
        let clamped = time_ms.max(0);
        Self::seqlock_enter(&self.vlc_clock_seq);
        self.vlc_time_ms.store(clamped, Ordering::Relaxed);
        self.vlc_time_at_us.store(at_us, Ordering::Relaxed);
        self.vlc_seeking.store(false, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.vlc_clock_seq.fetch_add(1, Ordering::Release);
        *self.vlc_smooth.lock() = (-1, 0);
    }

    /// Фиксирует целевую позицию асинхронной перемотки VLC без слепой экстраполяции до подтверждения тиком.
    #[inline]
    pub(super) fn set_vlc_seek(&self, target_ms: i64, at_us: i64) {
        let clamped = target_ms.max(0);
        Self::seqlock_enter(&self.vlc_clock_seq);
        self.vlc_time_ms.store(clamped, Ordering::Relaxed);
        self.vlc_time_at_us.store(at_us, Ordering::Relaxed);
        self.vlc_seeking.store(true, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.vlc_clock_seq.fetch_add(1, Ordering::Release);
        *self.vlc_smooth.lock() = (clamped, at_us);
    }

    /// Активирует ожидание seek из `DeckHandle::seek()`, только если дека работает на libVLC.
    #[inline]
    fn begin_vlc_seek_if_active(&self, target_ms: i64, at_us: i64) {
        let clamped = target_ms.max(0);
        let mut applied = false;
        Self::seqlock_enter(&self.vlc_clock_seq);
        if self.vlc_time_ms.load(Ordering::Relaxed) >= 0 {
            self.vlc_time_ms.store(clamped, Ordering::Relaxed);
            self.vlc_time_at_us.store(at_us, Ordering::Relaxed);
            self.vlc_seeking.store(true, Ordering::Relaxed);
            applied = true;
        }
        std::sync::atomic::fence(Ordering::Release);
        self.vlc_clock_seq.fetch_add(1, Ordering::Release);
        if applied {
            *self.vlc_smooth.lock() = (clamped, at_us);
        }
    }

    #[inline]
    pub(super) fn set_vlc_audio_delay_ms(&self, delay_ms: i64) {
        self.vlc_audio_delay_ms.store(delay_ms, Ordering::Relaxed);
    }

    #[inline]
    pub(super) fn touch_vlc_time_at(&self, at_us: i64) {
        Self::seqlock_enter(&self.vlc_clock_seq);
        self.vlc_time_at_us.store(at_us, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.vlc_clock_seq.fetch_add(1, Ordering::Release);
        let mut smooth = self.vlc_smooth.lock();
        if smooth.0 >= 0 {
            smooth.1 = at_us;
        }
    }

    #[inline]
    fn read_vlc_time_state(&self) -> (i64, i64, bool, i64) {
        for _ in 0..8 {
            let s1 = self.vlc_clock_seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let t = self.vlc_time_ms.load(Ordering::Relaxed);
            let at = self.vlc_time_at_us.load(Ordering::Relaxed);
            let seeking = self.vlc_seeking.load(Ordering::Relaxed);
            let delay_ms = self.vlc_audio_delay_ms.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            if self.vlc_clock_seq.load(Ordering::Relaxed) == s1 {
                return (t, at, seeking, delay_ms);
            }
        }
        (
            self.vlc_time_ms.load(Ordering::Relaxed),
            self.vlc_time_at_us.load(Ordering::Relaxed),
            self.vlc_seeking.load(Ordering::Relaxed),
            self.vlc_audio_delay_ms.load(Ordering::Relaxed),
        )
    }

    fn vlc_audible_time_ms_at(&self, now_us: i64, playing: bool) -> i64 {
        let (vlc_time, at_us, seeking, delay_ms) = self.read_vlc_time_state();
        let len = self.length_ms.load(Ordering::Relaxed);
        let clamp_len = |ms: i64| {
            let m = ms.max(0);
            if len > 0 { m.min(len) } else { m }
        };
        if seeking {
            let target = clamp_len(vlc_time);
            *self.vlc_smooth.lock() = (target, now_us);
            return target;
        }
        let base_ms = clamp_len(vlc_time - delay_ms);
        let est_ms = if playing && at_us > 0 {
            let delta_us = (now_us - at_us).clamp(0, 350_000);
            clamp_len(base_ms + (delta_us + 500) / 1000)
        } else {
            base_ms
        };
        let mut smooth = self.vlc_smooth.lock();
        let (prev_ms, prev_at_us) = *smooth;
        let out = if prev_ms < 0 || (est_ms - prev_ms).abs() > 400 {
            est_ms
        } else if est_ms < prev_ms {
            prev_ms
        } else if playing && prev_at_us > 0 && now_us >= prev_at_us {
            let dt_us = (now_us - prev_at_us).min(1_000_000);
            let max_step_ms = (dt_us + dt_us / 4) / 1000;
            est_ms.min(prev_ms + max_step_ms)
        } else {
            est_ms
        };
        if prev_ms < 0 || !playing || out != prev_ms || est_ms <= prev_ms || now_us < prev_at_us {
            *smooth = (out, now_us);
        }
        out
    }

    /// Wait-free в RT-колбэке: если другой поток прямо сейчас сбрасывает часы, пропускаем запись этого тика.
    #[inline]
    fn clock_commit(&self, buf_start_us: i64, cb_us: i64, hw_lat_us: i64) {
        if !Self::seqlock_try_enter(&self.clock_seq) {
            return;
        }
        self.buf_start_us.store(buf_start_us, Ordering::Relaxed);
        self.last_cb_us.store(cb_us, Ordering::Relaxed);
        self.hw_lat_us.store(hw_lat_us, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.clock_seq.fetch_add(1, Ordering::Release);
    }

    #[inline]
    fn clock_resume(&self, now_us: i64) {
        Self::seqlock_enter(&self.clock_seq);
        if self.last_cb_us.load(Ordering::Relaxed) > 0 {
            self.buf_start_us
                .store(self.pushed_us.load(Ordering::Relaxed), Ordering::Relaxed);
            self.last_cb_us.store(now_us, Ordering::Relaxed);
        }
        std::sync::atomic::fence(Ordering::Release);
        self.clock_seq.fetch_add(1, Ordering::Release);
    }

    #[inline]
    fn clock_reset(&self, base_ms: i64, _cb_ms: i64) {
        Self::seqlock_enter(&self.clock_seq);
        self.seek_base_ms.store(base_ms, Ordering::Relaxed);
        self.buf_start_us.store(0, Ordering::Relaxed);
        self.last_cb_us.store(0, Ordering::Relaxed);
        self.hw_lat_us.store(0, Ordering::Relaxed);
        self.pushed_us.store(0, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.clock_seq.fetch_add(1, Ordering::Release);
    }

    #[inline]
    fn clock_snapshot(&self) -> (i64, i64, i64, i64) {
        for _ in 0..8 {
            let s1 = self.clock_seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let base = self.seek_base_ms.load(Ordering::Relaxed);
            let buf_start = self.buf_start_us.load(Ordering::Relaxed);
            let last_cb = self.last_cb_us.load(Ordering::Relaxed);
            let hw_lat = self.hw_lat_us.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            if self.clock_seq.load(Ordering::Relaxed) == s1 {
                return (base, buf_start, last_cb, hw_lat);
            }
        }
        (
            self.seek_base_ms.load(Ordering::Relaxed),
            self.buf_start_us.load(Ordering::Relaxed),
            self.last_cb_us.load(Ordering::Relaxed),
            self.hw_lat_us.load(Ordering::Relaxed),
        )
    }

    fn audible_time_ms_at(&self, now_us: i64, playing: bool) -> i64 {
        let (base_ms, buf_start_us, last_cb_us, hw_lat_us) = self.clock_snapshot();
        if last_cb_us <= 0 {
            return base_ms.max(0);
        }
        let elapsed_us = if playing {
            (now_us - last_cb_us).clamp(0, 60_000)
        } else {
            0
        };
        let track_us = base_ms * 1000
            + buf_start_us
            - self.limiter_delay_us.load(Ordering::Relaxed)
            + (elapsed_us - hw_lat_us);
        (track_us / 1000).max(0)
    }

    fn set_replay_gain(&self, g: f32) {
        let safe = if g.is_finite() { g.clamp(0.0, 2.0) } else { 1.0 };
        self.replay_gain_bits.store(safe.to_bits(), Ordering::Relaxed);
    }
    fn replay_gain(&self) -> f32 {
        f32::from_bits(self.replay_gain_bits.load(Ordering::Relaxed))
    }
    fn set_fade_gain(&self, g: f32) {
        let safe = if g.is_finite() { g.clamp(0.0, 1.0) } else { 1.0 };
        self.fade_gain_bits.store(safe.to_bits(), Ordering::Relaxed);
    }
    fn fade_gain(&self) -> f32 {
        f32::from_bits(self.fade_gain_bits.load(Ordering::Relaxed))
    }
    fn set_initial_gains(&self, rg: f32, fade: f32) {
        self.set_replay_gain(rg);
        let safe_fade = if fade.is_finite() {
            fade.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let bits = safe_fade.to_bits();
        self.fade_gain_bits.store(bits, Ordering::Relaxed);
        self.smooth_gain_bits.store(bits, Ordering::Relaxed);
    }
    fn vlc_gain(&self) -> f32 {
        (self.replay_gain() * self.fade_gain()).clamp(0.0, 2.0)
    }
}

pub struct DeckHandle {
    shared: Arc<DeckShared>,
    consumer: Arc<Mutex<ringbuf::HeapCons<f32>>>,
}

impl DeckHandle {
    pub fn status(&self) -> DeckStatus {
        *self.shared.status.lock()
    }
    pub fn time_ms(&self) -> i64 {
        self.audible_time_ms()
    }
    pub fn audible_time_ms(&self) -> i64 {
        let playing = !self.shared.paused.load(Ordering::Relaxed)
            && self.status() == DeckStatus::Playing;
        let now_u = mono_us();
        if self.shared.vlc_time_ms.load(Ordering::Relaxed) >= 0 {
            return self.shared.vlc_audible_time_ms_at(now_u, playing);
        }
        self.shared.audible_time_ms_at(now_u, playing)
    }
    pub fn length_ms(&self) -> i64 {
        self.shared.length_ms.load(Ordering::Relaxed)
    }
    pub fn set_paused(&self, p: bool) {
        if p {
            self.shared.paused.store(true, Ordering::Release);
            if self.shared.feed_analyzer.load(Ordering::Relaxed) {
                ANALYZER.clear_tap_buffer();
            }
            let mut st = self.shared.status.lock();
            if *st == DeckStatus::Playing {
                *st = DeckStatus::Paused;
            }
        } else {
            // Сначала обновляем seqlock часов, и только потом снимаем paused — исключаем гонку двух писателей с cpal callback
            let mut st = self.shared.status.lock();
            if *st == DeckStatus::Paused {
                *st = DeckStatus::Playing;
                let now_u = mono_us();
                self.shared.clock_resume(now_u);
                self.shared.touch_vlc_time_at(now_u);
            }
            drop(st);
            self.shared.paused.store(false, Ordering::Release);
        }
    }
    pub fn seek(&self, ms: i64) {
        let clamped = ms.max(0);
        self.shared.begin_vlc_seek_if_active(clamped, mono_us());
        self.shared.seek_req_ms.store(clamped, Ordering::Release);
    }
    pub fn set_replay_gain(&self, replay_gain: f32) {
        self.shared.set_replay_gain(replay_gain);
    }
    pub fn set_fade_gain(&self, fade: f32) {
        self.shared.set_fade_gain(fade);
    }
    pub fn set_eq(&self, eq: EqParams) {
        let mut g = self.shared.eq_params.lock();
        g.0 += 1;
        g.1 = eq;
    }
    pub fn set_feed_analyzer(&self, on: bool) {
        self.shared.feed_analyzer.store(on, Ordering::Relaxed);
    }
    pub fn is_finished(&self) -> bool {
        self.shared.finished.load(Ordering::Acquire)
    }
    pub fn is_errored(&self) -> bool {
        self.shared.errored.load(Ordering::Acquire)
    }
    pub fn ever_played(&self) -> bool {
        self.shared.ever_played.load(Ordering::Acquire)
    }
    pub fn error_message(&self) -> Option<String> {
        self.shared.last_error.lock().clone()
    }
    pub fn stop(&self) {
        self.shared.cancel.store(true, Ordering::Release);
        *self.shared.status.lock() = DeckStatus::Stopped;
    }
}

pub struct AudioEngine {
    use_vlc: bool,
    silent: bool,
    out_rate: Arc<AtomicU32>,
    active_decks: Arc<Mutex<Vec<Arc<DeckHandle>>>>,
    deck_threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    cpal_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    shutdown: Arc<AtomicBool>,
    cpal_connected: Arc<AtomicBool>,
    selected_device: Arc<Mutex<Option<String>>>,
    device_epoch: Arc<AtomicU64>,
}

fn build_cpal_stream(
    device: &cpal::Device,
    base_cfg: &cpal::SupportedStreamConfig,
    buffer_size: cpal::BufferSize,
    decks_cb: Arc<Mutex<Vec<Arc<DeckHandle>>>>,
    stream_lost: Arc<AtomicBool>,
    silent: bool,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    once_cell::sync::Lazy::force(&MONO_EPOCH);
    let rate = base_cfg.sample_rate().0.max(8000);
    let channels = (base_cfg.channels() as usize).max(1);
    let sample_fmt = base_cfg.sample_format();
    let config = cpal::StreamConfig {
        channels: base_cfg.channels(),
        sample_rate: base_cfg.sample_rate(),
        buffer_size,
    };
    let mut tap_prod = ANALYZER.attach_tap();
    // Фиксированный стек/замыкание без аллокаций в real-time аудиопотоке
    let mut tap_mono = [0.0f32; 2048];
    let mix_frames = move |out: &mut [f32],
                           info: &cpal::OutputCallbackInfo,
                           cb_now_base: i64,
                           cb_us_base: i64,
                           chunk_offset_frames: usize| {
        out.fill(0.0);
        let frames = out.len() / channels;
        let offset_us = (chunk_offset_frames as i64 * 1_000_000) / rate as i64;
        let cb_us = cb_us_base + offset_us;
        let ts = info.timestamp();
        let fallback_us = (frames as i64 * 1_000_000) / rate as i64;
        let hw_lat_us = ts
            .playback
            .duration_since(&ts.callback)
            .map(|d| d.as_micros() as i64)
            .filter(|&u| u > 0 && u < 500_000)
            .unwrap_or(fallback_us);
        let mut tap_len = 0usize;
        let mut total_tapped = 0usize;
        if let Some(decks) = decks_cb.try_lock() {
            for d in decks.iter() {
                if d.shared.cancel.load(Ordering::Relaxed) {
                    continue;
                }
                if let Some(mut cons) = d.consumer.try_lock() {
                    let req = d.shared.flush_req.load(Ordering::Acquire);
                    if d.shared.flush_ack.load(Ordering::Relaxed) != req {
                        while cons.try_pop().is_some() {}
                        d.shared.flush_ack.store(req, Ordering::Release);
                    }
                    if d.shared.paused.load(Ordering::Acquire) {
                        if !silent {
                            let mut cur_gain = f32::from_bits(d.shared.smooth_gain_bits.load(Ordering::Relaxed));
                            let mut ll = f32::from_bits(d.shared.last_l_bits.load(Ordering::Relaxed));
                            let mut lr = f32::from_bits(d.shared.last_r_bits.load(Ordering::Relaxed));
                            if ll.abs() > 1e-5 || lr.abs() > 1e-5 {
                                for f in 0..frames {
                                    ll *= 0.96;
                                    lr *= 0.96;
                                    cur_gain += (d.shared.fade_gain() - cur_gain) * 0.008;
                                    if channels >= 2 {
                                        out[f * channels] += ll * cur_gain;
                                        out[f * channels + 1] += lr * cur_gain;
                                    } else {
                                        out[f] += (ll + lr) * 0.5 * cur_gain;
                                    }
                                }
                                if ll.abs() <= 1e-5 { ll = 0.0; }
                                if lr.abs() <= 1e-5 { lr = 0.0; }
                                d.shared.last_l_bits.store(ll.to_bits(), Ordering::Relaxed);
                                d.shared.last_r_bits.store(lr.to_bits(), Ordering::Relaxed);
                            }
                            if ll == 0.0 && lr == 0.0 {
                                d.shared.smooth_gain_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
                            } else {
                                d.shared.smooth_gain_bits.store(cur_gain.to_bits(), Ordering::Relaxed);
                            }
                        }
                        continue;
                    }
                    let target_gain = d.shared.fade_gain();
                    let mut cur_gain = f32::from_bits(d.shared.smooth_gain_bits.load(Ordering::Relaxed));
                    let mut last_l = f32::from_bits(d.shared.last_l_bits.load(Ordering::Relaxed));
                    let mut last_r = f32::from_bits(d.shared.last_r_bits.load(Ordering::Relaxed));
                    let feed = d.shared.feed_analyzer.load(Ordering::Relaxed);
                    let mut consumed = 0usize;
                    for f in 0..frames {
                        cur_gain += (target_gain - cur_gain) * 0.008;
                        let (l, r, got_sample) = if cons.occupied_len() >= 2 {
                            let l = cons.try_pop().unwrap_or(0.0);
                            let r = cons.try_pop().unwrap_or(l);
                            consumed += 1;
                            last_l = l;
                            last_r = r;
                            (l, r, true)
                        } else {
                            last_l *= 0.96;
                            last_r *= 0.96;
                            if last_l.abs() < 1e-6 { last_l = 0.0; }
                            if last_r.abs() < 1e-6 { last_r = 0.0; }
                            (last_l, last_r, false)
                        };
                        if feed && got_sample {
                            tap_mono[tap_len] = (l + r) * 0.5;
                            tap_len += 1;
                            total_tapped += 1;
                            if tap_len == tap_mono.len() {
                                let _ = tap_prod.push_slice(&tap_mono[..tap_len]);
                                tap_len = 0;
                            }
                        }
                        if !silent {
                            if channels >= 2 {
                                out[f * channels] += l * cur_gain;
                                out[f * channels + 1] += r * cur_gain;
                            } else {
                                out[f] += (l + r) * 0.5 * cur_gain;
                            }
                        }
                    }
                    d.shared.smooth_gain_bits.store(cur_gain.to_bits(), Ordering::Relaxed);
                    d.shared.last_l_bits.store(last_l.to_bits(), Ordering::Relaxed);
                    d.shared.last_r_bits.store(last_r.to_bits(), Ordering::Relaxed);
                    if consumed > 0 {
                        let delta_us = (consumed as f64 * 1_000_000.0 / rate as f64).round() as i64;
                        let prev_pushed = d.shared.pushed_us.load(Ordering::Relaxed);
                        d.shared.pushed_us.store(prev_pushed + delta_us, Ordering::Relaxed);
                        d.shared.clock_commit(prev_pushed, cb_us, hw_lat_us);
                    }
                }
            }
        }
        if tap_len > 0 {
            let _ = tap_prod.push_slice(&tap_mono[..tap_len]);
        }
        if total_tapped > 0 {
            let chunk_us = (total_tapped as i64 * 1_000_000) / rate as i64;
            let tap_end_ms = cb_now_base + (offset_us + hw_lat_us + chunk_us + 500) / 1000;
            ANALYZER.notify_tap_play_end(tap_end_ms);
        }
        for s in out.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let ax = x.abs();
            *s = if ax <= 0.98 {
                x
            } else {
                x.signum() * (0.98 + 0.02 * ((ax - 0.98) / 0.02).tanh())
            };
        }
    };

    let chunk_samples = (2048 / channels).max(1) * channels;
    let err_flag_f32 = stream_lost.clone();
    let err_flag_f64 = stream_lost.clone();
    let err_flag_i16 = stream_lost.clone();
    let err_flag_i32 = stream_lost.clone();
    let err_flag_u16 = stream_lost;

    match sample_fmt {
        cpal::SampleFormat::F32 => {
            let mut m = mix_frames;
            device.build_output_stream(
                &config,
                move |data: &mut [f32], info| {
                    let cb_now = now_ms();
                    let cb_us = mono_us();
                    m(data, info, cb_now, cb_us, 0);
                },
                move |_| err_flag_f32.store(true, Ordering::Release),
                None,
            )
        }
        cpal::SampleFormat::F64 => {
            let mut m = mix_frames;
            let mut scratch = [0.0f32; 2048];
            device.build_output_stream(
                &config,
                move |data: &mut [f64], info| {
                    let cb_now = now_ms();
                    let cb_us = mono_us();
                    let mut off_frames = 0usize;
                    for chunk in data.chunks_mut(chunk_samples) {
                        let s = &mut scratch[..chunk.len()];
                        m(s, info, cb_now, cb_us, off_frames);
                        off_frames += chunk.len() / channels;
                        for (o, &v) in chunk.iter_mut().zip(s.iter()) {
                            *o = v as f64;
                        }
                    }
                },
                move |_| err_flag_f64.store(true, Ordering::Release),
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let mut m = mix_frames;
            let mut scratch = [0.0f32; 2048];
            device.build_output_stream(
                &config,
                move |data: &mut [i16], info| {
                    let cb_now = now_ms();
                    let cb_us = mono_us();
                    let mut off_frames = 0usize;
                    for chunk in data.chunks_mut(chunk_samples) {
                        let s = &mut scratch[..chunk.len()];
                        m(s, info, cb_now, cb_us, off_frames);
                        off_frames += chunk.len() / channels;
                        for (o, &v) in chunk.iter_mut().zip(s.iter()) {
                            *o = (v * 32767.0).round() as i16;
                        }
                    }
                },
                move |_| err_flag_i16.store(true, Ordering::Release),
                None,
            )
        }
        cpal::SampleFormat::I32 => {
            let mut m = mix_frames;
            let mut scratch = [0.0f32; 2048];
            device.build_output_stream(
                &config,
                move |data: &mut [i32], info| {
                    let cb_now = now_ms();
                    let cb_us = mono_us();
                    let mut off_frames = 0usize;
                    for chunk in data.chunks_mut(chunk_samples) {
                        let s = &mut scratch[..chunk.len()];
                        m(s, info, cb_now, cb_us, off_frames);
                        off_frames += chunk.len() / channels;
                        for (o, &v) in chunk.iter_mut().zip(s.iter()) {
                            *o = (v as f64 * 2_147_483_647.0).round() as i32;
                        }
                    }
                },
                move |_| err_flag_i32.store(true, Ordering::Release),
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let mut m = mix_frames;
            let mut scratch = [0.0f32; 2048];
            device.build_output_stream(
                &config,
                move |data: &mut [u16], info| {
                    let cb_now = now_ms();
                    let cb_us = mono_us();
                    let mut off_frames = 0usize;
                    for chunk in data.chunks_mut(chunk_samples) {
                        let s = &mut scratch[..chunk.len()];
                        m(s, info, cb_now, cb_us, off_frames);
                        off_frames += chunk.len() / channels;
                        for (o, &v) in chunk.iter_mut().zip(s.iter()) {
                            *o = ((v * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0).round() as u16;
                        }
                    }
                },
                move |_| err_flag_u16.store(true, Ordering::Release),
                None,
            )
        }
        _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
    }
}

fn open_cpal_output(
    device: &cpal::Device,
    decks_cb: Arc<Mutex<Vec<Arc<DeckHandle>>>>,
    stream_lost: Arc<AtomicBool>,
    silent: bool,
) -> Option<(u32, u16, cpal::Stream)> {
    let def_cfg = device.default_output_config().ok();
    // На Linux ALSA default-устройство (PipeWire/Pulse) иногда отдаёт 32 канала или >96 кГц; в этом случае сначала берём стерео 48/44.1 кГц
    let prefer_def = def_cfg.as_ref().is_some_and(|c| {
        !cfg!(target_os = "linux") || (c.channels() <= 2 && c.sample_rate().0 <= 96_000)
    });
    if prefer_def {
        if let Some(ref cfg) = def_cfg {
            let rate = cfg.sample_rate().0;
            let chs = cfg.channels();
            if let Ok(stream) = build_cpal_stream(
                device,
                cfg,
                cpal::BufferSize::Default,
                decks_cb.clone(),
                stream_lost.clone(),
                silent,
            ) {
                return Some((rate, chs, stream));
            }
        }
    }

    // Fallback for Bluetooth headphones (Windows WASAPI A2DP/HFP) & Linux ALSA/PipeWire virtual PCMs.
    let mut ranges: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map(|iter| iter.collect())
        .unwrap_or_default();
    ranges.sort_by_key(|r| {
        let ch_rank = match r.channels() {
            2 => 0u8,
            1 => 1,
            _ => 2,
        };
        let fmt_rank = match r.sample_format() {
            cpal::SampleFormat::F32 => 0u8,
            cpal::SampleFormat::I16 => 1,
            cpal::SampleFormat::I32 => 2,
            cpal::SampleFormat::U16 => 3,
            _ => 4,
        };
        (ch_rank, fmt_rank)
    });

    for range in ranges {
        let min_r = range.min_sample_rate().0;
        let max_r = range.max_sample_rate().0;
        let mut try_rates = Vec::with_capacity(3);
        for target in [48_000u32, 44_100u32] {
            if target >= min_r && target <= max_r && !try_rates.contains(&target) {
                try_rates.push(target);
            }
        }
        let clamped = 44_100u32.clamp(min_r, max_r);
        if !try_rates.contains(&clamped) {
            try_rates.push(clamped);
        }
        for sr in try_rates {
            let cfg = range.with_sample_rate(cpal::SampleRate(sr));
            let chs = cfg.channels();
            if let Ok(stream) = build_cpal_stream(
                device,
                &cfg,
                cpal::BufferSize::Default,
                decks_cb.clone(),
                stream_lost.clone(),
                silent,
            ) {
                return Some((sr, chs, stream));
            }
        }
    }

    if !prefer_def {
        if let Some(ref cfg) = def_cfg {
            let rate = cfg.sample_rate().0;
            let chs = cfg.channels();
            if let Ok(stream) = build_cpal_stream(
                device,
                cfg,
                cpal::BufferSize::Default,
                decks_cb,
                stream_lost,
                silent,
            ) {
                return Some((rate, chs, stream));
            }
        }
    }
    None
}

impl AudioEngine {
    pub fn new() -> Arc<Self> {
        once_cell::sync::Lazy::force(&MONO_EPOCH);
        let active_decks: Arc<Mutex<Vec<Arc<DeckHandle>>>> = Arc::new(Mutex::new(Vec::new()));
        let out_rate = Arc::new(AtomicU32::new(44100));
        let silent = std::env::var("MELOS_SILENT").ok().as_deref() == Some("1");
        let saved_dev = crate::core::SETTINGS
            .string("audio.device")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let selected_device = Arc::new(Mutex::new(saved_dev));
        let device_epoch = Arc::new(AtomicU64::new(0));
        let shutdown = Arc::new(AtomicBool::new(false));
        let cpal_connected = Arc::new(AtomicBool::new(false));
        if vlc::available() {
            return Arc::new(Self {
                use_vlc: true,
                silent,
                out_rate,
                active_decks,
                deck_threads: Mutex::new(Vec::new()),
                cpal_thread: Mutex::new(None),
                shutdown,
                cpal_connected,
                selected_device,
                device_epoch,
            });
        }
        crate::core::toast_long("VLC 3 не найден. Используется встроенный аудиовыход.");

        let (tx, rx) = std::sync::mpsc::channel::<Option<u32>>();
        let decks_cb = active_decks.clone();
        let rate_cb = out_rate.clone();
        let sel_dev_cb = selected_device.clone();
        let dev_epoch_cb = device_epoch.clone();
        let shutdown_cb = shutdown.clone();
        let connected_cb = cpal_connected.clone();

        let cpal_jh = match std::thread::Builder::new()
            .name("melos-cpal".into())
            .spawn(move || {
                let mut init_tx = Some(tx);
                let host = cpal::default_host();

                while !shutdown_cb.load(Ordering::Acquire) {
                    let cur_epoch = dev_epoch_cb.load(Ordering::Acquire);
                    let pinned_name: Option<String> = sel_dev_cb
                        .lock()
                        .as_deref()
                        .and_then(|s| s.strip_prefix("cpal:"))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let stream_lost = Arc::new(AtomicBool::new(false));
                    let mut opened = pinned_name.as_deref().and_then(|want| {
                        let devs = host.output_devices().ok()?;
                        for device in devs {
                            if device.name().ok().as_deref() == Some(want) {
                                let def_fmt = device
                                    .default_output_config()
                                    .ok()
                                    .map(|c| (c.sample_rate().0, c.channels()));
                                if let Some((rate, chs, stream)) = open_cpal_output(
                                    &device,
                                    decks_cb.clone(),
                                    stream_lost.clone(),
                                    silent,
                                ) {
                                    return Some((rate, chs, stream, device, def_fmt));
                                }
                            }
                        }
                        None
                    });
                    if opened.is_none() {
                        opened = host.default_output_device().and_then(|device| {
                            let def_fmt = device
                                .default_output_config()
                                .ok()
                                .map(|c| (c.sample_rate().0, c.channels()));
                            let (rate, chs, stream) = open_cpal_output(
                                &device,
                                decks_cb.clone(),
                                stream_lost.clone(),
                                silent,
                            )?;
                            Some((rate, chs, stream, device, def_fmt))
                        });
                    }
                    // На Linux с минимальной конфигурацией ALSA default может отсутствовать — пробуем pipewire/pulse/sysdefault
                    #[cfg(target_os = "linux")]
                    if opened.is_none() {
                        if let Ok(devs) = host.output_devices() {
                            let mut list: Vec<cpal::Device> = devs.collect();
                            list.sort_by_key(|d| {
                                let n = d.name().unwrap_or_default().to_ascii_lowercase();
                                if n == "pipewire" {
                                    0u8
                                } else if n == "pulse" {
                                    1
                                } else if n == "default" {
                                    2
                                } else if n.starts_with("sysdefault") {
                                    3
                                } else if n.starts_with("null") || n.starts_with("discard") {
                                    9
                                } else {
                                    5
                                }
                            });
                            for device in list {
                                if let Some((rate, chs, stream)) = open_cpal_output(
                                    &device,
                                    decks_cb.clone(),
                                    stream_lost.clone(),
                                    silent,
                                ) {
                                    let def_fmt = device
                                        .default_output_config()
                                        .ok()
                                        .map(|c| (c.sample_rate().0, c.channels()));
                                    opened = Some((rate, chs, stream, device, def_fmt));
                                    break;
                                }
                            }
                        }
                    }

                    match opened {
                        Some((rate, _chs, stream, _device, _def_fmt)) => {
                            rate_cb.store(rate, Ordering::Release);
                            ANALYZER.set_sample_rate(rate);
                            let playing = stream.play().is_ok();
                            connected_cb.store(playing, Ordering::Release);
                            if let Some(ch) = init_tx.take() {
                                let _ = ch.send(playing.then_some(rate));
                            }
                            if playing {
                                #[cfg(not(target_os = "windows"))]
                                let opened_dev_name = _device.name().ok();
                                let mut poll_ticks: u32 = 0;
                                while !stream_lost.load(Ordering::Acquire)
                                    && !shutdown_cb.load(Ordering::Acquire)
                                {
                                    if dev_epoch_cb.load(Ordering::Acquire) != cur_epoch {
                                        break;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(120));
                                    if dev_epoch_cb.load(Ordering::Acquire) != cur_epoch
                                        || shutdown_cb.load(Ordering::Acquire)
                                    {
                                        break;
                                    }
                                    poll_ticks = poll_ticks.wrapping_add(1);
                                    if !poll_ticks.is_multiple_of(10) {
                                        continue;
                                    }
                                    #[cfg(target_os = "windows")]
                                    if pinned_name.is_none() {
                                        use cpal::platform::DeviceInner::Wasapi;

                                        let default = host.default_output_device();
                                        let same_endpoint = matches!(
                                            (_device.as_inner(), default.as_ref().map(cpal::Device::as_inner)),
                                            (Wasapi(current), Some(Wasapi(next))) if next == current
                                        );
                                        let format_changed = match (
                                            _def_fmt,
                                            default
                                                .as_ref()
                                                .and_then(|d| d.default_output_config().ok())
                                                .map(|c| (c.sample_rate().0, c.channels())),
                                        ) {
                                            (Some(prev), Some(cur)) => cur != prev,
                                            _ => false,
                                        };
                                        if !same_endpoint || format_changed {
                                            break;
                                        }
                                    }
                                    #[cfg(not(target_os = "windows"))]
                                    if pinned_name.is_none() {
                                        let cur_def = host
                                            .default_output_device()
                                            .and_then(|d| d.name().ok());
                                        if cur_def.is_some() && cur_def != opened_dev_name {
                                            break;
                                        }
                                    }
                                }
                            }
                            connected_cb.store(false, Ordering::Release);
                            drop(stream);
                            if shutdown_cb.load(Ordering::Acquire) {
                                break;
                            }
                            let switched = dev_epoch_cb.load(Ordering::Acquire) != cur_epoch;
                            std::thread::sleep(std::time::Duration::from_millis(if switched {
                                40
                            } else {
                                350
                            }));
                        }
                        None => {
                            connected_cb.store(false, Ordering::Release);
                            if let Some(ch) = init_tx.take() {
                                let _ = ch.send(None);
                            }
                            for _ in 0..6 {
                                if shutdown_cb.load(Ordering::Acquire) {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(100));
                            }
                        }
                    }
                }
                connected_cb.store(false, Ordering::Release);
            }) {
            Ok(jh) => Some(jh),
            Err(e) => {
                crate::core::log_error(&format!("Не удалось запустить аудиопоток cpal: {e}"));
                None
            }
        };

        if cpal_jh.is_some() {
            let _ = rx.recv().ok().flatten();
        }
        Arc::new(Self {
            use_vlc: false,
            silent,
            out_rate,
            active_decks,
            deck_threads: Mutex::new(Vec::new()),
            cpal_thread: Mutex::new(cpal_jh),
            shutdown,
            cpal_connected,
            selected_device,
            device_epoch,
        })
    }

    pub fn is_output_connected(&self) -> bool {
        self.use_vlc || self.cpal_connected.load(Ordering::Acquire)
    }

    pub fn output_devices(&self) -> Vec<AudioOutputDevice> {
        if self.use_vlc {
            return vlc::list_devices();
        }
        let backend = if cfg!(target_os = "windows") {
            "WASAPI"
        } else if cfg!(target_os = "macos") {
            "CoreAudio"
        } else if cfg!(target_os = "linux") {
            vlc::linux_cpal_label()
        } else {
            "системный"
        };
        let host = cpal::default_host();
        let Ok(devs) = host.output_devices() else {
            return Vec::new();
        };
        let mut names: Vec<String> = Vec::new();
        for d in devs {
            if let Ok(name) = d.name() {
                let trimmed = name.trim();
                if !trimmed.is_empty() && !names.iter().any(|x| x == trimmed) {
                    names.push(trimmed.to_string());
                }
            }
        }
        #[cfg(target_os = "linux")]
        names.sort_by_key(|n| {
            let low = n.to_ascii_lowercase();
            let rank = if low == "pipewire" {
                0u8
            } else if low == "pulse" {
                1
            } else if low == "default" {
                2
            } else if low.starts_with("sysdefault") {
                3
            } else if low.starts_with("plughw") || low.starts_with("hw:") {
                4
            } else if low.starts_with("front") || low.starts_with("hdmi") {
                5
            } else if low.starts_with("null") || low.starts_with("discard") {
                9
            } else {
                6
            };
            (rank, low)
        });
        names
            .into_iter()
            .map(|name| AudioOutputDevice {
                id: format!("cpal:{name}"),
                name,
                backend: backend.to_string(),
            })
            .collect()
    }

    pub fn selected_device(&self) -> Option<String> {
        self.selected_device.lock().clone()
    }

    /// Сохраняет выбранное устройство вывода (`None` = системное по умолчанию).
    /// Возвращает `true`, если для применения нового модуля вывода VLC требуется мягкий перезапуск текущей деки.
    pub fn set_output_device(&self, device_id: Option<String>) -> bool {
        let norm = device_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        crate::core::SETTINGS.put_str("audio.device", norm.as_deref().unwrap_or(""));
        let prev = {
            let mut slot = self.selected_device.lock();
            std::mem::replace(&mut *slot, norm.clone())
        };
        self.device_epoch.fetch_add(1, Ordering::AcqRel);
        if !self.use_vlc || prev == norm {
            return false;
        }
        let prev_mod = prev
            .as_deref()
            .and_then(vlc::parse_device_id)
            .map(|(m, _)| m);
        let next_parsed = norm.as_deref().and_then(vlc::parse_device_id);
        let next_mod = next_parsed.map(|(m, _)| m);
        let next_empty_dev = next_parsed.is_some_and(|(_, d)| d.is_empty());
        // Смена модуля VLC (pulse ↔ alsa), выбор модуля без dev_id (`vlc:jack:`) или возврат на автовыбор требует переоткрытия aout
        prev_mod != next_mod || next_empty_dev || norm.is_none()
    }

    pub fn backend_info(&self) -> AudioBackendInfo {
        if self.use_vlc {
            if let vlc::VlcStatus::Available {
                short_version,
                path,
                aout,
            } = vlc::status()
            {
                return AudioBackendInfo {
                    is_vlc: true,
                    name: format!("VLC {short_version}"),
                    detail: format!("libVLC · вывод {aout}"),
                    vlc_path: Some(path.display().to_string()),
                    vlc_error: None,
                };
            }
        }
        let native = if cfg!(target_os = "windows") {
            "WASAPI"
        } else if cfg!(target_os = "macos") {
            "CoreAudio"
        } else if cfg!(target_os = "linux") {
            vlc::linux_cpal_label()
        } else {
            "системный"
        };
        let reason = match vlc::status() {
            vlc::VlcStatus::Unavailable { reason } => Some(reason),
            vlc::VlcStatus::Available { .. } => None,
        };
        AudioBackendInfo {
            is_vlc: false,
            name: format!("Встроенный ({native})"),
            detail: "Резервный движок (VLC 3 не активен)".to_string(),
            vlc_path: None,
            vlc_error: reason,
        }
    }

    pub fn is_vlc(&self) -> bool {
        self.use_vlc
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_deck(
        &self,
        url: String,
        ext_hint: String,
        is_hls: bool,
        user_agent: Option<String>,
        start_ms: i64,
        replay_gain: f32,
        fade_gain: f32,
        eq: EqParams,
        feed_analyzer: bool,
    ) -> Arc<DeckHandle> {
        let out_rate = self.out_rate.clone();
        let init_rate = out_rate.load(Ordering::Acquire).max(96_000);
        let rb = HeapRb::<f32>::new((init_rate as usize) * 2); // >=1.0 s capacity даже при смене устройства на 96 кГц
        let (mut prod, cons) = rb.split();
        let shared = DeckShared::new(feed_analyzer, start_ms);
        shared.set_initial_gains(replay_gain, fade_gain);
        *shared.eq_params.lock() = (1, eq);
        *shared.status.lock() = DeckStatus::Opening;

        let handle = Arc::new(DeckHandle {
            shared: shared.clone(),
            consumer: Arc::new(Mutex::new(cons)),
        });
        self.active_decks.lock().push(handle.clone());

        let use_vlc = self.use_vlc;
        let silent = self.silent;
        let decks_ref = self.active_decks.clone();
        let sel_dev = self.selected_device.clone();
        let dev_epoch = self.device_epoch.clone();
        let handle_weak = Arc::downgrade(&handle);
        let spawn_res = std::thread::Builder::new()
            .name("melos-decode".into())
            .spawn(move || {
                let res = if use_vlc {
                    shared.set_vlc_time(start_ms.max(0), mono_us());
                    vlc::play(
                        &url,
                        start_ms,
                        user_agent.as_deref(),
                        &shared,
                        silent,
                        &sel_dev,
                        &dev_epoch,
                    )
                } else {
                    run_decoder(
                        &url,
                        &ext_hint,
                        is_hls,
                        user_agent.as_deref(),
                        start_ms,
                        out_rate,
                        &shared,
                        &mut prod,
                    )
                };
                if let Err(e) = res {
                    if !shared.cancel.load(Ordering::Relaxed) {
                        *shared.last_error.lock() = Some(e.to_string());
                        shared.errored.store(true, Ordering::Release);
                        *shared.status.lock() = DeckStatus::Error;
                    }
                } else if !shared.cancel.load(Ordering::Relaxed) {
                    // Дожидаемся естественного доигрывания ring buffer (время двигается точно в аудио-колбэке cpal)
                    while !prod.is_empty() && !shared.cancel.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(12));
                    }
                    if !shared.cancel.load(Ordering::Relaxed) {
                        shared.finished.store(true, Ordering::Release);
                        *shared.status.lock() = DeckStatus::Stopped;
                    }
                }
                if let Some(h) = handle_weak.upgrade() {
                    decks_ref.lock().retain(|x| !Arc::ptr_eq(x, &h));
                }
            });
        match spawn_res {
            Ok(jh) => {
                let mut threads = self.deck_threads.lock();
                threads.retain(|t| !t.is_finished());
                threads.push(jh);
            }
            Err(e) => {
                *handle.shared.last_error.lock() = Some(format!("Не удалось запустить поток декодирования: {e}"));
                handle.shared.errored.store(true, Ordering::Release);
                *handle.shared.status.lock() = DeckStatus::Error;
                self.active_decks.lock().retain(|x| !Arc::ptr_eq(x, &handle));
            }
        }

        handle
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        self.stop_all_decks();
        let threads: Vec<_> = std::mem::take(&mut *self.deck_threads.lock());
        let cpal_jh = self.cpal_thread.lock().take();
        let deadline = Instant::now() + std::time::Duration::from_millis(500);
        for jh in threads {
            while !jh.is_finished() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if jh.is_finished() {
                let _ = jh.join();
            }
        }
        if let Some(jh) = cpal_jh {
            while !jh.is_finished() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if jh.is_finished() {
                let _ = jh.join();
            }
        }
    }

    pub fn remove_deck(&self, deck: &Arc<DeckHandle>) {
        deck.stop();
        self.active_decks.lock().retain(|x| !Arc::ptr_eq(x, deck));
    }

    /// Останавливает и удаляет абсолютно все активные деки (исключает «зомби»-воспроизведение старого трека).
    pub fn stop_all_decks(&self) {
        let mut decks = self.active_decks.lock();
        for d in decks.iter() {
            d.stop();
        }
        decks.clear();
    }

    /// Останавливает и удаляет все деки, кроме указанной (гарантирует ровно один играющий трек вне кроссфейда).
    pub fn stop_all_except(&self, keep: &Arc<DeckHandle>) {
        let mut decks = self.active_decks.lock();
        decks.retain(|x| {
            if Arc::ptr_eq(x, keep) {
                true
            } else {
                x.stop();
                false
            }
        });
    }

    /// Ставит на паузу или снимает с паузы все активные деки в микшере (не держим active_decks во время ANALYZER.flush).
    pub fn set_all_paused(&self, paused: bool) {
        let decks: Vec<Arc<DeckHandle>> = self.active_decks.lock().clone();
        for d in decks {
            d.set_paused(paused);
        }
    }
}

const RESAMP_HALF_TAPS: usize = 16;
const RESAMP_TAPS: usize = RESAMP_HALF_TAPS * 2;
const RESAMP_PHASES: usize = 128;

/// Continuous polyphase Blackman-Harris windowed-Sinc stereo resampler (with bit-exact 1:1 bypass).
struct StereoResampler {
    fifo_l: Vec<f32>,
    fifo_r: Vec<f32>,
    pos: f64,
    cutoff: f64,
    table: Vec<f32>, // (RESAMP_PHASES + 1) * RESAMP_TAPS
}

impl StereoResampler {
    fn new() -> Self {
        Self {
            fifo_l: Vec::with_capacity(8192),
            fifo_r: Vec::with_capacity(8192),
            pos: RESAMP_HALF_TAPS as f64,
            cutoff: -1.0,
            table: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.fifo_l.clear();
        self.fifo_r.clear();
        self.pos = RESAMP_HALF_TAPS as f64;
    }

    fn ensure_table(&mut self, cutoff: f64) {
        if (self.cutoff - cutoff).abs() <= 1e-4 && !self.table.is_empty() {
            return;
        }
        self.cutoff = cutoff;
        self.table.resize((RESAMP_PHASES + 1) * RESAMP_TAPS, 0.0);
        let pi = std::f64::consts::PI;
        for p in 0..=RESAMP_PHASES {
            let frac = p as f64 / RESAMP_PHASES as f64;
            let row = &mut self.table[p * RESAMP_TAPS..(p + 1) * RESAMP_TAPS];
            let mut sum = 0.0f64;
            let mut wtmp = [0.0f64; RESAMP_TAPS];
            for (k, wslot) in wtmp.iter_mut().enumerate() {
                let dx = (k as f64 - (RESAMP_HALF_TAPS as f64 - 1.0)) - frac;
                let sinc = if dx.abs() < 1e-8 {
                    cutoff
                } else {
                    (pi * cutoff * dx).sin() / (pi * dx)
                };
                let u = ((dx + RESAMP_HALF_TAPS as f64) / RESAMP_TAPS as f64).clamp(0.0, 1.0);
                let win = 0.35875
                    - 0.48829 * (2.0 * pi * u).cos()
                    + 0.14128 * (4.0 * pi * u).cos()
                    - 0.01168 * (6.0 * pi * u).cos();
                let w = sinc * win;
                *wslot = w;
                sum += w;
            }
            let inv = if sum.abs() > 1e-9 { 1.0 / sum } else { 1.0 };
            for k in 0..RESAMP_TAPS {
                row[k] = (wtmp[k] * inv) as f32;
            }
        }
    }

    fn push_and_process(
        &mut self,
        interleaved: &[f32],
        chs: usize,
        in_rate: u32,
        out_rate: u32,
        out: &mut Vec<f32>,
    ) {
        out.clear();
        let frames = interleaved.len() / chs.max(1);
        if frames == 0 || in_rate == 0 {
            return;
        }
        let step = in_rate as f64 / out_rate.max(1) as f64;
        if !step.is_finite() || step <= 0.0 {
            return;
        }
        if in_rate == out_rate && self.fifo_l.is_empty() {
            out.reserve(frames * 2);
            if chs >= 2 {
                for f in 0..frames {
                    out.push(interleaved[f * chs]);
                    out.push(interleaved[f * chs + 1]);
                }
            } else {
                for &s in &interleaved[..frames] {
                    out.push(s);
                    out.push(s);
                }
            }
            return;
        }
        if self.fifo_l.is_empty() {
            self.fifo_l.resize(RESAMP_HALF_TAPS, 0.0);
            self.fifo_r.resize(RESAMP_HALF_TAPS, 0.0);
            self.pos = RESAMP_HALF_TAPS as f64;
        }
        self.fifo_l.reserve(frames);
        self.fifo_r.reserve(frames);
        if chs >= 2 {
            for f in 0..frames {
                self.fifo_l.push(interleaved[f * chs]);
                self.fifo_r.push(interleaved[f * chs + 1]);
            }
        } else {
            for &s in &interleaved[..frames] {
                self.fifo_l.push(s);
                self.fifo_r.push(s);
            }
        }

        let cutoff = (0.92 / step.max(1.0)).min(0.95);
        self.ensure_table(cutoff);
        let len = self.fifo_l.len();
        let max_est = ((len as f64 - self.pos) / step).ceil().max(0.0) as usize + 4;
        out.reserve(max_est * 2);

        while (self.pos.floor() as usize) + RESAMP_HALF_TAPS < len {
            let center = self.pos.floor() as usize;
            let frac = (self.pos - center as f64) as f32;
            let ph_f = frac * RESAMP_PHASES as f32;
            let p0 = (ph_f as usize).min(RESAMP_PHASES - 1);
            let t = ph_f - p0 as f32;
            let r0 = &self.table[p0 * RESAMP_TAPS..(p0 + 1) * RESAMP_TAPS];
            let r1 = &self.table[(p0 + 1) * RESAMP_TAPS..(p0 + 2) * RESAMP_TAPS];
            let base = center + 1 - RESAMP_HALF_TAPS;
            let sl = &self.fifo_l[base..base + RESAMP_TAPS];
            let sr = &self.fifo_r[base..base + RESAMP_TAPS];
            let mut acc_l = 0.0f32;
            let mut acc_r = 0.0f32;
            for k in 0..RESAMP_TAPS {
                let w = r0[k] + (r1[k] - r0[k]) * t;
                acc_l += sl[k] * w;
                acc_r += sr[k] * w;
            }
            out.push(acc_l);
            out.push(acc_r);
            self.pos += step;
        }

        let drop_n = (self.pos.floor() as usize).saturating_sub(RESAMP_HALF_TAPS);
        if drop_n >= 256 {
            self.fifo_l.drain(..drop_n);
            self.fifo_r.drain(..drop_n);
            self.pos -= drop_n as f64;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_decoder(
    url: &str,
    ext_hint: &str,
    is_hls: bool,
    user_agent: Option<&str>,
    start_ms: i64,
    out_rate: Arc<AtomicU32>,
    shared: &Arc<DeckShared>,
    prod: &mut ringbuf::HeapProd<f32>,
) -> anyhow::Result<()> {
    let use_hls = is_hls || url.contains(".m3u8");
    let allow_seek = Arc::new(AtomicBool::new(false));
    type HttpBufHandles = (Arc<Mutex<Vec<u8>>>, Arc<AtomicBool>, Arc<AtomicBool>);
    let mut http_buf_handles: Option<HttpBufHandles> = None;
    let source: Box<dyn MediaSource> = if let Ok(u) = url::Url::parse(url) {
        if u.scheme() == "file" {
            let p = u.to_file_path().map_err(|_| anyhow::anyhow!("bad file path"))?;
            Box::new(File::open(p)?)
        } else if use_hls {
            Box::new(StreamingBuffer::from_hls(
                url.to_string(),
                user_agent.map(str::to_string),
                shared.cancel.clone(),
            )?)
        } else {
            let sb = StreamingBuffer::from_http(
                url.to_string(),
                ext_hint,
                user_agent.map(str::to_string),
                shared.cancel.clone(),
                allow_seek.clone(),
            )?;
            http_buf_handles = Some((sb.data.clone(), sb.done.clone(), sb.failed.clone()));
            Box::new(sb)
        }
    } else {
        Box::new(File::open(url)?)
    };

    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if !ext_hint.is_empty() && !use_hls {
        hint.with_extension(ext_hint);
    }
    let fmt_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let probed = match symphonia::default::get_probe().format(
        &hint,
        mss,
        &fmt_opts,
        &MetadataOptions::default(),
    ) {
        Ok(p) => p,
        Err(first_err) => {
            // Non-faststart MP4/M4A (moov в конце файла): дожидаемся загрузки и открываем с полным seek
            let is_mp4 = matches!(ext_hint.to_ascii_lowercase().as_str(), "m4a" | "mp4");
            if let Some((buf_data, buf_done, buf_failed)) = http_buf_handles.filter(|_| is_mp4) {
                let wait_start = now_ms();
                while !buf_done.load(Ordering::Acquire)
                    && !buf_failed.load(Ordering::Acquire)
                    && !shared.cancel.load(Ordering::Relaxed)
                    && now_ms() - wait_start < 15_000
                {
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
                if shared.cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if buf_done.load(Ordering::Acquire) && !buf_failed.load(Ordering::Acquire) {
                    let raw = std::mem::take(&mut *buf_data.lock());
                    if !raw.is_empty() {
                        let mss2 = MediaSourceStream::new(
                            Box::new(std::io::Cursor::new(raw)),
                            Default::default(),
                        );
                        symphonia::default::get_probe().format(
                            &hint,
                            mss2,
                            &fmt_opts,
                            &MetadataOptions::default(),
                        )?
                    } else {
                        return Err(first_err.into());
                    }
                } else {
                    return Err(first_err.into());
                }
            } else {
                return Err(first_err.into());
            }
        }
    };
    allow_seek.store(true, Ordering::Release);
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow::anyhow!("No audio track"))?
        .clone();
    let track_id = track.id;
    let time_base = track.codec_params.time_base;
    let src_rate = track.codec_params.sample_rate.unwrap_or(44100).max(1);
    if let Some(n_frames) = track.codec_params.n_frames {
        let len_ms = (n_frames as f64 / src_rate as f64 * 1000.0) as i64;
        shared.length_ms.store(len_ms, Ordering::Relaxed);
    }

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())?;

    let mut sync_base_on_next_pkt = start_ms > 50;
    if start_ms > 50 {
        let secs = (start_ms / 1000) as u64;
        let frac = (start_ms % 1000) as f64 / 1000.0;
        let _ = format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::new(secs, frac),
                track_id: Some(track_id),
            },
        );
    }

    let mut cur_out_rate = out_rate.load(Ordering::Acquire).max(8000);
    let mut eq = PcmEqualizer::new(cur_out_rate, 2);
    let mut last_eq_ver = 0u64;
    let mut limiter = Limiter::new(cur_out_rate, 2);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut sample_buf_spec: Option<symphonia::core::audio::SignalSpec> = None;
    let mut resampled: Vec<f32> = Vec::with_capacity(8192);
    let mut resampler = StereoResampler::new();
    let mut cur_rg = shared.replay_gain();

    shared.ever_played.store(true, Ordering::Release);
    if !shared.paused.load(Ordering::Relaxed) {
        *shared.status.lock() = DeckStatus::Playing;
    } else {
        *shared.status.lock() = DeckStatus::Paused;
    }

    loop {
        let latest_rate = out_rate.load(Ordering::Acquire).max(8000);
        if latest_rate != cur_out_rate {
            cur_out_rate = latest_rate;
            eq = PcmEqualizer::new(cur_out_rate, 2);
            last_eq_ver = 0;
            limiter = Limiter::new(cur_out_rate, 2);
        }
        // Целевой запас буфера ~400 мс (в кольце >=1.0 с): защищает от щелчков недобуферизации и не влияет на задержку анимаций
        let target_buf_samples = (cur_out_rate as usize * 2 * 2) / 5;

        if shared.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        // Handle pending seek
        let req_seek = shared.seek_req_ms.swap(-1, Ordering::AcqRel);
        if req_seek >= 0 {
            let secs = (req_seek / 1000) as u64;
            let frac = (req_seek % 1000) as f64 / 1000.0;
            match format.seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(secs, frac),
                    track_id: Some(track_id),
                },
            ) {
                Ok(_) => {
                    decoder.reset();
                    eq.reset();
                    limiter.reset();
                    resampler.reset();
                    let next_gen = shared.flush_req.fetch_add(1, Ordering::AcqRel) + 1;
                    // Ждём подтверждения сброса ring-buffer в cpal callback (до 40 мс)
                    let flush_start = now_ms();
                    while shared.flush_ack.load(Ordering::Acquire) != next_gen
                        && !shared.cancel.load(Ordering::Relaxed)
                        && now_ms() - flush_start < 40
                    {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    if shared.feed_analyzer.load(Ordering::Relaxed) {
                        ANALYZER.flush();
                    }
                    shared.clock_reset(req_seek, now_ms());
                    sync_base_on_next_pkt = true;
                }
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    // Перемотка за конец трека — корректно завершаем воспроизведение
                    break;
                }
                Err(_) => {}
            }
        }

        if shared.paused.load(Ordering::Relaxed) || prod.occupied_len() > target_buf_samples {
            std::thread::sleep(std::time::Duration::from_millis(6));
            continue;
        }

        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(symphonia::core::errors::Error::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                if shared.cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                return Err(e.into());
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        if sync_base_on_next_pkt {
            sync_base_on_next_pkt = false;
            if let Some(tb) = time_base {
                let ts = tb.calc_time(packet.ts());
                let ms = (ts.seconds as i64)
                    .saturating_mul(1000)
                    .saturating_add((ts.frac * 1000.0) as i64);
                if ms >= 0 {
                    shared.clock_reset(ms, now_ms());
                }
            }
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => {
                if shared.cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                return Err(e.into());
            }
        };
        let spec = *decoded.spec();
        let chs = spec.channels.count().max(1);
        let in_rate = spec.rate;
        let frames = decoded.frames();
        if frames == 0 || in_rate == 0 {
            continue;
        }
        let needed_samples = frames * chs;
        let recreate = sample_buf_spec != Some(spec)
            || sample_buf
                .as_ref()
                .map(|sb| sb.capacity() < needed_samples)
                .unwrap_or(true);
        if recreate {
            sample_buf = Some(SampleBuffer::new(decoded.capacity().max(frames) as u64, spec));
            sample_buf_spec = Some(spec);
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(decoded);
        let samples = sb.samples();

        // Continuous windowed-Sinc resample to cur_out_rate (zero packet-boundary clicks or aliasing hiss)
        resampler.push_and_process(samples, chs, in_rate, cur_out_rate, &mut resampled);

        // Apply EQ if version changed
        {
            let g = shared.eq_params.lock();
            if g.0 != last_eq_ver {
                last_eq_ver = g.0;
                eq.set(g.1.enabled, g.1.vlc_preamp - VLC_UNITY_PREAMP, &g.1.amps);
            }
        }
        eq.process(&mut resampled);
        // ReplayGain применяем до brickwall-лимитера, чтобы усиление > 0 дБ не клиппировало выход
        let target_rg = shared.replay_gain();
        if (cur_rg - 1.0).abs() > 1e-4 || (target_rg - 1.0).abs() > 1e-4 {
            let frames_n = resampled.len() / 2;
            for i in 0..frames_n {
                cur_rg += (target_rg - cur_rg) * 0.008;
                resampled[i * 2] *= cur_rg;
                resampled[i * 2 + 1] *= cur_rg;
            }
            if (cur_rg - target_rg).abs() < 1e-4 {
                cur_rg = target_rg;
            }
        }
        limiter.process(&mut resampled);

        // Push to lock-free ring buffer strictly in stereo pairs (even counts) so L/R never swap
        let mut pushed = 0usize;
        while pushed < resampled.len() {
            if shared.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            if shared.seek_req_ms.load(Ordering::Acquire) >= 0 {
                break;
            }
            let avail = prod.vacant_len() & !1;
            let rem = resampled.len() - pushed;
            let chunk = rem.min(avail) & !1;
            if chunk >= 2 {
                let n = prod.push_slice(&resampled[pushed..pushed + chunk]);
                pushed += n;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_continuous_across_callbacks_and_accounts_for_hw_latency() {
        let d = DeckShared::new(true, 1000);
        assert_eq!(d.audible_time_ms_at(50_000, true), 1000);

        let chunk_us = 10_000;
        let hw_lat_us = 12_000;
        let cb1 = 100_000;
        d.pushed_us.store(chunk_us, Ordering::Relaxed);
        d.clock_commit(0, cb1, hw_lat_us);

        // Before first audio reaches speaker, audible clock stays anchored at 1000 - (5ms + 12ms) = 983ms
        assert_eq!(d.audible_time_ms_at(cb1, true), 983);

        // Right at boundary cb1 + chunk_us, old snapshot and new snapshot match seamlessly
        let cb2 = cb1 + chunk_us;
        let before_commit = d.audible_time_ms_at(cb2, true);
        let prev = d.pushed_us.load(Ordering::Relaxed);
        d.pushed_us.store(prev + chunk_us, Ordering::Relaxed);
        d.clock_commit(prev, cb2, hw_lat_us);
        let after_commit = d.audible_time_ms_at(cb2, true);
        assert_eq!(before_commit, 993);
        assert_eq!(after_commit, before_commit);

        d.clock_reset(42_000, 0);
        assert_eq!(d.audible_time_ms_at(cb2 + 5000, true), 42_000);
    }

    #[test]
    fn vlc_clock_smooths_backward_jitter_clamps_async_seek_and_applies_delay() {
        let d = DeckShared::new(false, 0);
        d.length_ms.store(100_000, Ordering::Relaxed);
        d.set_vlc_time(1_000, 1_000_000);

        // Normal interpolation reaches 1260 ms at +260 ms.
        assert_eq!(d.vlc_audible_time_ms_at(1_260_000, true), 1_260);

        // Coarse VLC tick slightly behind extrapolated value (1230 ms vs 1260 ms): no backward snap!
        d.set_vlc_time(1_230, 1_260_000);
        assert_eq!(d.vlc_audible_time_ms_at(1_265_000, true), 1_260);
        // Once interpolation overtakes 1260 ms, clock resumes advancing smoothly.
        assert_eq!(d.vlc_audible_time_ms_at(1_300_000, true), 1_270);

        // Large backward discontinuity (> 400 ms) snaps immediately.
        d.set_vlc_time(500, 1_310_000);
        assert_eq!(d.vlc_audible_time_ms_at(1_310_000, true), 500);

        // Forward slew limiting caps sudden small jump to 1.25x wall-clock speed.
        d.set_vlc_time(700, 1_326_000);
        assert_eq!(d.vlc_audible_time_ms_at(1_326_000, true), 520);

        // Async seek holds target without blind +350 ms extrapolation until confirmed.
        d.set_vlc_seek(15_000, 2_000_000);
        assert_eq!(d.vlc_audible_time_ms_at(2_350_000, true), 15_000);
        d.set_vlc_time_confirmed(14_920, 2_400_000);
        assert_eq!(d.vlc_audible_time_ms_at(2_400_000, true), 14_920);
        assert_eq!(d.vlc_audible_time_ms_at(2_420_000, true), 14_940);

        // Non-zero audio delay shifts audible position accordingly.
        d.set_vlc_audio_delay_ms(50);
        d.set_vlc_time_confirmed(10_000, 3_000_000);
        assert_eq!(d.vlc_audible_time_ms_at(3_000_000, true), 9_950);
    }

    #[test]
    fn resampler_48k_to_44k1_has_no_boundary_clicks_or_aliasing() {
        let mut rs = StereoResampler::new();
        let in_rate = 48_000u32;
        let out_rate = 44_100u32;
        let freq = 1000.0f64;
        let total_in = 48_000usize;
        let mut input = Vec::with_capacity(total_in * 2);
        for n in 0..total_in {
            let v = (2.0 * std::f64::consts::PI * freq * (n as f64 / in_rate as f64)).sin() as f32;
            input.push(v);
            input.push(-v);
        }

        // Process in irregular packet chunks (576 frames) to exercise packet boundary continuity
        let mut out_all = Vec::new();
        let mut tmp = Vec::new();
        let pkt_frames = 576usize;
        let mut off = 0usize;
        while off < total_in {
            let n = pkt_frames.min(total_in - off);
            rs.push_and_process(&input[off * 2..(off + n) * 2], 2, in_rate, out_rate, &mut tmp);
            out_all.extend_from_slice(&tmp);
            off += n;
        }

        let out_frames = out_all.len() / 2;
        assert!(out_frames > 40_000, "out_frames={out_frames}");
        // Skip initial 32-tap transient; verify exact sine tracking without any boundary clicks
        let mut max_err = 0.0f64;
        for m in 40..out_frames {
            let t = m as f64 / out_rate as f64;
            let expected = (2.0 * std::f64::consts::PI * freq * t).sin();
            let err_l = (out_all[m * 2] as f64 - expected).abs();
            let err_r = (out_all[m * 2 + 1] as f64 + expected).abs();
            max_err = max_err.max(err_l).max(err_r);
        }
        assert!(max_err < 0.002, "max_err={max_err}");
    }

    #[test]
    fn resampler_same_rate_is_bit_exact() {
        let mut rs = StereoResampler::new();
        let input = vec![0.123f32, -0.456, 0.789, -0.012, 0.5, 0.25];
        let mut out = Vec::new();
        rs.push_and_process(&input, 2, 44100, 44100, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resampler_44k1_to_48k_has_no_boundary_clicks_or_aliasing() {
        let mut rs = StereoResampler::new();
        let in_rate = 44_100u32;
        let out_rate = 48_000u32;
        let freq = 1000.0f64;
        let total_in = 44_100usize;
        let mut input = Vec::with_capacity(total_in * 2);
        for n in 0..total_in {
            let v = (2.0 * std::f64::consts::PI * freq * (n as f64 / in_rate as f64)).sin() as f32;
            input.push(v);
            input.push(-v);
        }

        let mut out_all = Vec::new();
        let mut tmp = Vec::new();
        let pkt_frames = 576usize;
        let mut off = 0usize;
        while off < total_in {
            let n = pkt_frames.min(total_in - off);
            rs.push_and_process(&input[off * 2..(off + n) * 2], 2, in_rate, out_rate, &mut tmp);
            out_all.extend_from_slice(&tmp);
            off += n;
        }

        let out_frames = out_all.len() / 2;
        assert!(out_frames > 44_000, "out_frames={out_frames}");
        let mut max_err = 0.0f64;
        for m in 40..out_frames {
            let t = m as f64 / out_rate as f64;
            let expected = (2.0 * std::f64::consts::PI * freq * t).sin();
            let err_l = (out_all[m * 2] as f64 - expected).abs();
            let err_r = (out_all[m * 2 + 1] as f64 + expected).abs();
            max_err = max_err.max(err_l).max(err_r);
        }
        assert!(max_err < 0.002, "max_err={max_err}");
    }

    #[test]
    fn hls_iv_left_pads_short_hex_and_master_picks_highest_bandwidth_audio() {
        // Короткий RFC 8216 IV (IV=0x1a) должен дополняться нулями слева до 16 байт
        let iv = parse_hls_iv("#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x1a").unwrap();
        let mut expected = [0u8; 16];
        expected[15] = 0x1a;
        assert_eq!(iv, expected);

        let full_iv = parse_hls_iv(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x00112233445566778899aabbccddeeff",
        )
        .unwrap();
        assert_eq!(full_iv[0], 0x00);
        assert_eq!(full_iv[15], 0xff);
        assert!(parse_hls_iv("#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0xzz").is_none());

        // Master playlist с двумя аудиогруппами: DEFAULT=YES на низком битрейте не должен забивать высокий битрейт
        let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a-low\",NAME=\"Low\",DEFAULT=YES,URI=\"audio_64k.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a-high\",NAME=\"High\",DEFAULT=NO,URI=\"audio_256k.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=64000,AUDIO=\"a-low\"
stream_low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=256000,AUDIO=\"a-high\"
stream_high.m3u8
";
        assert_eq!(
            pick_hls_master_uri(master).as_deref(),
            Some("audio_256k.m3u8")
        );

        // Снятие ID3-заголовка в начале промежуточных сегментов
        let mut raw = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 0, 4, 1, 2, 3, 4, 0xff, 0xf1];
        assert_eq!(strip_leading_id3(&raw), &[0xff, 0xf1]);
        raw[0] = b'X';
        assert_eq!(strip_leading_id3(&raw).len(), raw.len());
    }
}
