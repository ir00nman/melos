use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, NamedPath, NodeItem, NodeKind, StreamContainer,
    Track,
};
use crate::core::{now_sec, JsonStore, HTTP_STATELESS};
use crate::services::{
    j_bool, j_i64, j_objs, j_str, j_str_any, prefs_for, BoxFut, CredentialField, CredentialVariant,
    DeviceAuthPoll, DeviceAuthPrompt, LoginDescriptor, LoginStep, MusicService,
};
use base64::Engine as _;
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

const API: &str = "https://api.vk.ru/method/";
const OAUTH_TOKEN_URL: &str = "https://oauth.vk.ru/token";
const OAUTH_TOKEN_FALLBACK_URL: &str = "https://oauth.vk.com/token";
const VERSION: &str = "5.131";
const AUTH_VERSION: &str = "5.207";
const ID_API_VERSION: &str = "5.258";
const WEB_VERSION: &str = "5.289";
const WEB_APP_ID: &str = "6287487";
const WEB_APP_SECRET: &str = "QbYic1K3lEV5kTGiqlq2";
const CLIENT_ID: &str = "2274003";
const CLIENT_SECRET: &str = "hHbZxrka2uZ6jB1inYsH";
const BROWSER_OAUTH_URL: &str = "https://oauth.vk.ru/authorize?client_id=6287487&display=page&redirect_uri=https://oauth.vk.ru/blank.html&scope=audio,offline&response_type=token&v=5.131";
const ANDROID_UA: &str =
    "VKAndroidApp/8.99-23423 (Android 13; SDK 33; arm64-v8a; Pixel 7; ru; 1080x2400)";
const LEGACY_ANDROID_UA: &str =
    "VKAndroidApp/5.52-4543 (Android 5.1.1; SDK 22; x86_64; unknown Android SDK built for x86_64; en; 320x240)";
const KATE_UA: &str =
    "KateMobileAndroid/56 lite-460 (Android 4.4.2; SDK 19; x86; unknown Android SDK built for x86; en)";
const PAGE: usize = 50;
const MAX_MEASURED: usize = 512;

#[cfg(target_os = "windows")]
const WEB_BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

#[cfg(target_os = "linux")]
const WEB_BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
const WEB_BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// HTTP-клиент без авто-редиректов, чтобы собирать Set-Cookie на каждом шаге VK ID.
static HTTP_NO_REDIRECT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(WEB_BROWSER_UA)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(12))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("reqwest no-redirect client")
});

static TRACK_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"vk\.(?:com|ru)/audio(-?\d+_\d+(?:_[0-9a-f]+)?)").unwrap());
static PL_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"vk\.(?:com|ru)/(?:music/(?:playlist|album)/|audio_playlist)(-?\d+_\d+(?:_[0-9a-f]+)?)")
        .unwrap()
});
static ARTIST_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"vk\.(?:com|ru)/artist/([^/?#\s]+)").unwrap());
static HLS_BANDWIDTH_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"BANDWIDTH=(\d+)").unwrap());
static HLS_EXTINF_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"#EXTINF:([0-9.]+)").unwrap());
static VK_CURL_COOKIE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(?:(?:-H\s+'cookie:\s*|-b\s+')([^'\r\n]+)'|(?:-H\s+"cookie:\s*|-b\s+")([^"\r\n]+)"|cookie:\s*([^\r\n]+))"#).unwrap()
});

pub struct VkService {
    prefs: Arc<JsonStore>,
    cursors: RwLock<HashMap<String, (String, String)>>,
    measured: RwLock<HashMap<String, u32>>,
    qr_cookies: RwLock<HashMap<String, String>>,
    cookie_lock: parking_lot::Mutex<()>,
    refresh_lock: AsyncMutex<()>,
    audio_get_blocked: AtomicBool,
}

impl VkService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("vk"),
            cursors: RwLock::new(HashMap::new()),
            measured: RwLock::new(HashMap::new()),
            qr_cookies: RwLock::new(HashMap::new()),
            cookie_lock: parking_lot::Mutex::new(()),
            refresh_lock: AsyncMutex::new(()),
            audio_get_blocked: AtomicBool::new(false),
        }
    }

    fn token(&self) -> Option<String> {
        self.prefs.string("auth.token").filter(|s| !s.is_empty())
    }
    fn uid(&self) -> Option<String> {
        self.prefs.string("auth.uid").filter(|s| !s.is_empty())
    }
    fn is_web(&self) -> bool {
        self.prefs.string("auth.web").as_deref() == Some("1")
    }
    fn has_cookie(&self) -> bool {
        self.prefs
            .string("auth.cookie")
            .is_some_and(|s| !s.trim().is_empty())
    }
    fn domain(&self) -> String {
        self.prefs
            .string("auth.domain")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "vk.ru".into())
    }
    fn client_ua(&self) -> String {
        self.prefs
            .string("auth.ua")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| LEGACY_ANDROID_UA.to_string())
    }
    fn expired(&self) -> bool {
        self.prefs
            .i64("auth.expires")
            .map(|e| e > 0 && e < now_sec() + 60)
            .unwrap_or(false)
    }

    pub fn measured_kbps(&self, track_id: &str) -> Option<u32> {
        self.measured.read().get(track_id).copied()
    }

    fn cache_measured(&self, track_id: &str, kbps: u32) {
        let mut m = self.measured.write();
        if m.len() >= MAX_MEASURED && !m.contains_key(track_id) {
            // Удаляем четверть записей при переполнении кэша
            let drop_keys: Vec<String> = m.keys().take(MAX_MEASURED / 4).cloned().collect();
            for k in drop_keys {
                m.remove(&k);
            }
        }
        m.insert(track_id.to_string(), kbps);
    }

    pub async fn measure(&self, track: &Track) -> Option<u32> {
        if let Some(k) = self.measured_kbps(&track.id) {
            return Some(k);
        }
        let url = track.sources.first()?.url.as_deref()?;
        if url.contains(".m3u8") {
            let kbps = self.measure_hls(url).await?;
            self.cache_measured(&track.id, kbps);
            return Some(kbps);
        }
        let mut req = HTTP_STATELESS.get(url).header("Range", "bytes=0-32767");
        if self.is_web() {
            let d = self.domain();
            req = req.header("Referer", format!("https://{d}/"));
        } else {
            req = req.header("User-Agent", self.client_ua());
        }
        let resp = req
            .timeout(std::time::Duration::from_secs(6))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let total: Option<u64> = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit('/').next())
            .and_then(|n| n.parse().ok())
            .or_else(|| {
                if resp.status().as_u16() == 200 {
                    resp.content_length()
                } else {
                    None
                }
            });
        // Читаем максимум 32 КБ даже если сервер проигнорировал Range и вернул 200 OK
        let mut bytes = Vec::with_capacity(32768);
        let mut stream = resp.bytes_stream();
        while let Some(Ok(chunk)) = stream.next().await {
            let need = 32768usize.saturating_sub(bytes.len());
            if need == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..chunk.len().min(need)]);
            if bytes.len() >= 32768 {
                break;
            }
        }
        let id3_len = id3v2_size(&bytes) as u64;
        let avg = total
            .filter(|&t| track.duration_ms > 0 && t > id3_len)
            .map(|t| ((t - id3_len) * 8 / track.duration_ms as u64) as u32)
            .filter(|&k| (32..=400).contains(&k));
        // Для VBR MP3 средний битрейт по Content-Length точнее первого кадра тишины
        let kbps = avg.or_else(|| frame_kbps(&bytes))?;
        self.cache_measured(&track.id, kbps);
        Some(kbps)
    }

    async fn measure_hls(&self, url: &str) -> Option<u32> {
        let mut req = HTTP_STATELESS.get(url);
        if self.is_web() {
            let d = self.domain();
            req = req.header("Referer", format!("https://{d}/"));
        } else {
            req = req.header("User-Agent", self.client_ua());
        }
        let text = req
            .timeout(std::time::Duration::from_secs(6))
            .send()
            .await
            .ok()?
            .text()
            .await
            .ok()?;
        if let Some(bw) = HLS_BANDWIDTH_RE
            .captures_iter(&text)
            .filter_map(|c| c[1].parse::<u32>().ok())
            .max()
        {
            let kbps = (bw / 1000).clamp(32, 400);
            return Some(kbps);
        }
        // Если это медиа-плейлист, оцениваем битрейт по первому сегменту (HEAD Content-Length / EXTINF)
        let base = url::Url::parse(url).ok()?;
        let mut seg_dur = 0.0f64;
        let mut seg_url = None;
        for line in text.lines().map(str::trim) {
            if let Some(c) = HLS_EXTINF_RE.captures(line) {
                seg_dur = c[1].parse().unwrap_or(0.0);
            } else if !line.is_empty() && !line.starts_with('#') && seg_dur > 0.5 {
                seg_url = base.join(line).ok().map(|u| u.to_string());
                break;
            }
        }
        let seg_u = seg_url?;
        let mut head_req = HTTP_STATELESS
            .head(&seg_u)
            .timeout(std::time::Duration::from_secs(5));
        if self.is_web() {
            let d = self.domain();
            head_req = head_req.header("Referer", format!("https://{d}/"));
        } else {
            head_req = head_req.header("User-Agent", self.client_ua());
        }
        let head = head_req.send().await.ok()?;
        let len = head.content_length()? as f64;
        // Учитываем ~5% накладных расходов MPEG-TS
        let kbps = ((len * 0.95 * 8.0) / (seg_dur * 1000.0)).round() as u32;
        (32..=400).contains(&kbps).then_some(kbps)
    }

    async fn raw_with_opts(
        &self,
        url: &str,
        params: &[(&str, String)],
        post: bool,
        web: bool,
        ua_override: Option<&str>,
        cookie_override: Option<(&str, &str)>, // Some((domain, cookie)) — явные без чтения/записи prefs
    ) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..2 {
            let mut req = if post {
                HTTP_STATELESS.post(url)
            } else {
                HTTP_STATELESS.get(url)
            };
            if web {
                let d = cookie_override
                    .map(|(dom, _)| dom.to_string())
                    .unwrap_or_else(|| self.domain());
                req = req
                    .header("Origin", format!("https://{d}"))
                    .header("Referer", format!("https://{d}/"));
                let cookie_opt = match cookie_override {
                    Some((_, c)) => (!c.is_empty()).then(|| c.to_string()),
                    None => self.prefs.string("auth.cookie").filter(|s| !s.is_empty()),
                };
                if let Some(cookie) = cookie_opt {
                    req = req.header("Cookie", cookie);
                }
            } else {
                let ua = ua_override
                    .map(str::to_string)
                    .unwrap_or_else(|| self.client_ua());
                req = req.header("User-Agent", ua);
            }
            req = if post {
                req.form(params)
            } else {
                req.query(params)
            };
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if web && cookie_override.is_none() {
                        let set_cookies: Vec<String> = resp
                            .headers()
                            .get_all(reqwest::header::SET_COOKIE)
                            .iter()
                            .filter_map(|h| h.to_str().ok().map(str::to_string))
                            .collect();
                        if !set_cookies.is_empty() {
                            let _cg = self.cookie_lock.lock();
                            let cur = self.prefs.string("auth.cookie").unwrap_or_default();
                            if !cur.is_empty() {
                                let merged = merge_set_cookies(&cur, &set_cookies);
                                if merged != cur && !merged.is_empty() {
                                    self.prefs.put_str("auth.cookie", merged);
                                }
                            }
                        }
                    }
                    let code = status.as_u16();
                    let text = resp.text().await?;
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    let trimmed = text.trim_start();
                    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
                        if code == 401 || code == 403 {
                            anyhow::bail!("VK: сессия недействительна — войдите заново");
                        }
                        anyhow::bail!("VK вернул неожиданный ответ (HTTP {code})");
                    }
                    let val: Value = serde_json::from_str(&text)
                        .map_err(|_| anyhow::anyhow!("VK: некорректный JSON (HTTP {code})"))?;
                    return Ok(val);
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
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("VK: ошибка сети")))
    }

    async fn raw_with_ua(
        &self,
        url: &str,
        params: &[(&str, String)],
        post: bool,
        web: bool,
        ua_override: Option<&str>,
    ) -> anyhow::Result<Value> {
        self.raw_with_opts(url, params, post, web, ua_override, None).await
    }

    async fn raw(
        &self,
        url: &str,
        params: &[(&str, String)],
        post: bool,
        web: bool,
    ) -> anyhow::Result<Value> {
        self.raw_with_opts(url, params, post, web, None, None).await
    }

    /// Запрашивает веб-токен VK по переданным `(domain, cookie)` без побочного изменения `prefs`.
    async fn fetch_web_token_for(
        &self,
        domain: &str,
        cookie: &str,
    ) -> anyhow::Result<(String, Option<i64>)> {
        let r = self
            .raw_with_opts(
                &format!("https://login.{domain}/?act=web_token"),
                &[("version", "1".into()), ("app_id", WEB_APP_ID.into())],
                true,
                true,
                None,
                Some((domain, cookie)),
            )
            .await?;
        let data = &r["data"];
        let Some(token) = j_str(data, "access_token").filter(|s| !s.is_empty()) else {
            let info = j_str(&r, "error_info").unwrap_or("ошибка авторизации");
            if info == "unauthorized" {
                anyhow::bail!("VK: сессия сайта закончилась — войдите заново");
            }
            anyhow::bail!("VK не выдал веб-токен: {info}");
        };
        Ok((token.to_string(), j_i64(data, "expires")))
    }

    /// Обновляет краткоживущий веб-токен VK по сохранённым кукам сессии (с singleflight-блокировкой).
    async fn refresh_web(&self, force: bool, failed_token: Option<&str>) -> anyhow::Result<()> {
        let _guard = self.refresh_lock.lock().await;
        // Если параллельный запрос уже успел обновить токен — не дёргаем act=web_token повторно
        if let Some(ft) = failed_token {
            if self.token().as_deref() != Some(ft) && self.token().is_some() && !self.expired() {
                return Ok(());
            }
        }
        if !force && !self.expired() && self.token().is_some() {
            return Ok(());
        }
        if self
            .prefs
            .string("auth.cookie")
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            anyhow::bail!("VK: сессия сайта закончилась — войдите заново");
        }
        let domain = self.domain();
        let r = self
            .raw(
                &format!("https://login.{domain}/?act=web_token"),
                &[("version", "1".into()), ("app_id", WEB_APP_ID.into())],
                true,
                true,
            )
            .await?;
        let data = &r["data"];
        let Some(token) = j_str(data, "access_token").filter(|s| !s.is_empty()) else {
            let info = j_str(&r, "error_info").unwrap_or("ошибка авторизации");
            if info == "unauthorized" {
                anyhow::bail!("VK: сессия сайта закончилась — войдите заново");
            }
            anyhow::bail!("VK не выдал веб-токен: {info}");
        };
        self.prefs.put_str("auth.web", "1");
        self.prefs.put_str("auth.token", token);
        if let Some(expires) = j_i64(data, "expires") {
            self.prefs.put_i64("auth.expires", expires);
        }
        Ok(())
    }

    async fn api(&self, method: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        let web = self.is_web();
        let host = if web {
            format!("https://web.api.{}/method/", self.domain())
        } else {
            API.to_string()
        };
        for attempt in 0..2 {
            if web && self.has_cookie() && self.expired() {
                self.refresh_web(false, None).await?;
            }
            let token = self
                .token()
                .ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
            let mut full = params.to_vec();
            full.push(("access_token", token.clone()));
            full.push(("v", if web { WEB_VERSION } else { VERSION }.into()));
            full.push(("lang", "ru".into()));
            full.push(("https", "1".into()));
            let r = self
                .raw(&format!("{host}{method}"), &full, true, web)
                .await?;
            if let Some(e) = r.get("error") {
                let code = j_i64(e, "error_code").unwrap_or(0);
                if code == 5
                    && attempt == 0
                    && web
                    && self.has_cookie()
                    && self.refresh_web(true, Some(&token)).await.is_ok()
                {
                    continue;
                }
                if code == 6 && attempt == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                    continue;
                }
                if code == 5 {
                    anyhow::bail!("VK: вход устарел — войдите заново");
                }
                if code == 15 {
                    anyhow::bail!(
                        "VK: нет доступа к разделу ({})",
                        j_str(e, "error_msg").unwrap_or("Access denied")
                    );
                }
                anyhow::bail!(
                    "VK: {}",
                    j_str(e, "error_msg").unwrap_or("ошибка запроса")
                );
            }
            return r
                .get("response")
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("VK: пустой ответ"));
        }
        anyhow::bail!("VK: вход устарел — войдите заново")
    }

    fn thumb(o: Option<&Value>, size: usize) -> Option<String> {
        let o = o?;
        for s in [size, 600, 300, 270, 135] {
            if let Some(u) = j_str(o, &format!("photo_{s}")) {
                return Some(u.to_string());
            }
        }
        None
    }

    fn parse_track(&self, o: &Value) -> Option<Track> {
        let owner = j_i64(o, "owner_id")?;
        let aid = j_i64(o, "id")?;
        let key = j_str(o, "access_key").filter(|s| !s.is_empty());
        let id = match key {
            Some(k) => format!("{owner}_{aid}_{k}"),
            None => format!("{owner}_{aid}"),
        };
        let url = j_str(o, "url")
            .filter(|u| u.starts_with("http") && !u.contains("audio_api_unavailable"))
            .map(str::to_string);
        let artists = j_objs(o.get("main_artists"));
        let mut artist_names: Vec<String> = artists
            .iter()
            .filter_map(|a| j_str(a, "name").map(str::to_string))
            .collect();
        if artist_names.is_empty() {
            if let Some(a) = j_str(o, "artist") {
                artist_names.push(a.to_string());
            }
        }
        let album = o.get("album");
        let thumbs = album.and_then(|a| a.get("thumb"));
        let ua = if self.is_web() {
            None
        } else {
            Some(self.client_ua())
        };
        let sources: Vec<AudioSource> = url
            .into_iter()
            .map(|u| {
                let c = if u.contains(".m3u8") {
                    StreamContainer::Hls
                } else {
                    StreamContainer::Progressive
                };
                let mut src = AudioSource::new("mp3", Some(u), "mp3", 320, c);
                if let Some(ref ua_s) = ua {
                    src = src.with_user_agent(ua_s.clone());
                }
                src
            })
            .collect();
        let mut extra = HashMap::new();
        if sources.is_empty() {
            extra.insert("partial".into(), "1".into());
        }
        let album_id = album.and_then(|a| {
            let ao = j_i64(a, "owner_id")?;
            let ai = j_i64(a, "id")?;
            let ak = j_str(a, "access_key").filter(|s| !s.is_empty());
            Some(match ak {
                Some(k) => format!("{ao}_{ai}_{k}"),
                None => format!("{ao}_{ai}"),
            })
        });
        let subtitle = j_str(o, "subtitle")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                if sources.is_empty() {
                    Some("недоступен в VK".into())
                } else {
                    None
                }
            });
        let year = j_i64(o, "date")
            .filter(|&ts| ts > 946_684_800)
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .and_then(|dt| dt.format("%Y").to_string().parse::<i32>().ok());
        Some(Track {
            id: id.clone(),
            service_id: "vk".into(),
            media_id: build_media_id("vk", &id),
            node_path: format!("vk/track-{id}"),
            title: j_str(o, "title")?.to_string(),
            subtitle,
            artist_ids: artists.iter().filter_map(|a| j_str_any(a, "id")).collect(),
            artist_names,
            duration_ms: j_i64(o, "duration").unwrap_or(0) * 1000,
            sources,
            album_id,
            album_name: album.and_then(|a| j_str(a, "title").map(str::to_string)),
            small_cover_url: Self::thumb(thumbs, 300),
            big_cover_url: Self::thumb(thumbs, 1200),
            service_url: Some(format!("https://vk.com/audio{owner}_{aid}")),
            genre: None,
            explicit: j_bool(o, "is_explicit"),
            index_in_album: None,
            year,
            gain_db: None,
            peak: None,
            extra,
        })
    }

    fn parse_playlist_node(&self, o: &Value) -> Option<NodeItem> {
        let owner = j_i64(o, "owner_id")?;
        let pid = j_i64(o, "id")?;
        let key = j_str(o, "access_key").filter(|s| !s.is_empty());
        let id = match key {
            Some(k) => format!("{owner}_{pid}_{k}"),
            None => format!("{owner}_{pid}"),
        };
        let photo = o
            .get("photo")
            .or_else(|| j_objs(o.get("thumbs")).into_iter().next());
        let artists = j_objs(o.get("main_artists"));
        let is_album = !artists.is_empty();
        let kind = if is_album {
            NodeKind::Album
        } else {
            NodeKind::Playlist
        };
        let url = if is_album {
            format!("https://vk.com/music/album/{id}")
        } else {
            format!("https://vk.com/music/playlist/{id}")
        };
        let summary = if is_album {
            let names: Vec<&str> = artists.iter().filter_map(|a| j_str(a, "name")).collect();
            Some(names.join(", "))
        } else {
            j_str(o, "description")
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let cursor = artists
            .first()
            .and_then(|a| {
                let aid = j_str_any(a, "id")?;
                let aname = j_str(a, "name").unwrap_or("Исполнитель");
                Some(format!("{aid}|{aname}"))
            });
        Some(NodeItem {
            id: id.clone(),
            service_id: "vk".into(),
            path: format!("vk/{}-{id}", if is_album { "album" } else { "playlist" }),
            name: j_str(o, "title").unwrap_or("?").to_string(),
            summary,
            kind,
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: Self::thumb(photo, 300),
            big_cover_url: Self::thumb(photo, 1200),
            service_url: Some(url),
            cursor,
            track: None,
        })
    }

    fn parse_artist(&self, o: &Value) -> Option<NodeItem> {
        let id = j_str_any(o, "id")?;
        let mut photos = j_objs(o.get("photo"));
        photos.sort_by_key(|p| j_i64(p, "width").unwrap_or(0));
        let small = photos
            .iter()
            .find(|p| j_i64(p, "width").unwrap_or(0) >= 300)
            .or_else(|| photos.last())
            .and_then(|p| j_str(p, "url"))
            .map(str::to_string);
        let big = photos
            .last()
            .and_then(|p| j_str(p, "url"))
            .map(str::to_string);
        Some(NodeItem {
            id: id.clone(),
            service_id: "vk".into(),
            path: format!("vk/artist-{id}"),
            name: j_str(o, "name").unwrap_or("?").to_string(),
            summary: None,
            kind: NodeKind::Artist,
            content_kind: NodeKind::Directory,
            pageable: false,
            searchable: false,
            small_cover_url: small,
            big_cover_url: big,
            service_url: j_str(o, "domain").map(|d| format!("https://vk.com/artist/{d}")),
            cursor: None,
            track: None,
        })
    }

    fn split_id(id: &str) -> (String, String, Option<String>) {
        let parts: Vec<&str> = id.split('_').collect();
        (
            parts.first().copied().unwrap_or("").to_string(),
            parts.get(1).copied().unwrap_or("").to_string(),
            parts.get(2).map(|s| s.to_string()),
        )
    }

    async fn section(&self, kind: &str) -> anyhow::Result<Value> {
        let me = self
            .uid()
            .ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
        let cat = self
            .api("catalog.getAudio", &[("owner_id", me), ("need_blocks", "0".into())])
            .await?;
        let sections = j_objs(cat.get("catalog").and_then(|c| c.get("sections")));
        let sid = sections
            .iter()
            .find(|s| {
                j_str(s, "url")
                    .map(|u| u.contains(&format!("section={kind}")))
                    .unwrap_or(false)
            })
            .or_else(|| {
                // Фолбэк по заголовку, если VK поменял query-параметр URL
                sections.iter().find(|s| {
                    let t = j_str(s, "title").unwrap_or("").to_lowercase();
                    match kind {
                        "all" => t.contains("моя") || t.contains("треки") || t.contains("музыка"),
                        "general" => t.contains("главн") || t.contains("рекоменд") || t.contains("для вас"),
                        _ => false,
                    }
                })
            })
            .and_then(|s| j_str(s, "id"))
            .ok_or_else(|| anyhow::anyhow!("VK: нет раздела {kind}"))?;
        self.api("catalog.getSection", &[("section_id", sid.to_string())])
            .await
    }

    async fn catalog_tracks_from(&self, key: &str, page: usize, r: Value) -> Vec<Track> {
        let blocks: Vec<&Value> = if page == 0 {
            let sec_blocks = j_objs(r.get("section").and_then(|s| s.get("blocks")));
            if !sec_blocks.is_empty() {
                sec_blocks
            } else {
                j_objs(
                    j_objs(r.get("catalog").and_then(|c| c.get("sections")))
                        .first()
                        .and_then(|s| s.get("blocks")),
                )
            }
        } else {
            r.get("block").into_iter().collect()
        };
        let lists: Vec<&Value> = blocks
            .into_iter()
            .filter(|b| j_str(b, "data_type") == Some("music_audios"))
            .collect();
        let next_key = format!("{key}:{}", page + 1);
        {
            let mut cur_map = self.cursors.write();
            if page == 0 {
                let pref = format!("{key}:");
                cur_map.retain(|k, _| !k.starts_with(&pref));
            }
            if cur_map.len() > 64 {
                cur_map.clear();
            }
            if let Some(b) = lists
                .iter()
                .find(|b| j_str(b, "next_from").map(|s| !s.is_empty()).unwrap_or(false))
            {
                if let (Some(bid), Some(nf)) = (j_str(b, "id"), j_str(b, "next_from")) {
                    cur_map.insert(next_key, (bid.to_string(), nf.to_string()));
                }
            } else {
                cur_map.remove(&next_key);
            }
        }
        let raw_audios = j_objs(r.get("audios"));
        let mut by_id: HashMap<String, &Value> = HashMap::new();
        for a in &raw_audios {
            if let (Some(o), Some(id)) = (j_i64(a, "owner_id"), j_i64(a, "id")) {
                by_id.insert(format!("{o}_{id}"), a);
            }
        }
        let mut order: Vec<String> = Vec::new();
        for b in lists {
            if let Some(arr) = b.get("audios_ids").and_then(|v| v.as_array()) {
                for e in arr {
                    if let Some(s) = e.as_str() {
                        let k: String = s.split('_').take(2).collect::<Vec<_>>().join("_");
                        if !order.contains(&k) {
                            order.push(k);
                        }
                    }
                }
            }
        }
        if order.is_empty() {
            raw_audios
                .into_iter()
                .filter_map(|o| self.parse_track(o))
                .collect()
        } else {
            order
                .iter()
                .filter_map(|k| by_id.get(k).and_then(|o| self.parse_track(o)))
                .collect()
        }
    }

    /// Возвращает `(tracks, has_more)` — учитывает реальный курсор каталога, даже если блок вернул < 50 треков.
    async fn my_tracks_page(&self, cursor_ns: &str, p: usize) -> anyhow::Result<(Vec<Track>, bool)> {
        let me = self
            .uid()
            .ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
        let offset = (p * PAGE).to_string();
        let count = PAGE.to_string();
        if !self.audio_get_blocked.load(Ordering::Relaxed) {
            match self
                .api(
                    "audio.get",
                    &[("owner_id", me), ("count", count), ("offset", offset)],
                )
                .await
            {
                Ok(r) => {
                    let list = j_objs(r.get("items").or(Some(&r)));
                    let raw_len = list.len();
                    let tracks: Vec<Track> = list
                        .into_iter()
                        .filter_map(|o| self.parse_track(o))
                        .collect();
                    return Ok((tracks, raw_len >= PAGE));
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("войдите заново") {
                        return Err(e);
                    }
                    if msg.contains("нет доступа") || msg.contains("Access denied") {
                        self.audio_get_blocked.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        let r = if p == 0 {
            self.section("all").await?
        } else {
            let Some((bid, from)) = self.cursors.read().get(&format!("{cursor_ns}:{p}")).cloned()
            else {
                return Ok((Vec::new(), false));
            };
            self.api(
                "catalog.getBlockItems",
                &[("block_id", bid), ("start_from", from)],
            )
            .await?
        };
        let tracks = self.catalog_tracks_from(cursor_ns, p, r).await;
        let has_more = self
            .cursors
            .read()
            .contains_key(&format!("{cursor_ns}:{}", p + 1));
        Ok((tracks, has_more))
    }

    async fn probe_audio_access(
        &self,
        token: &str,
        web: bool,
        ua: Option<&str>,
        cookie_override: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let dom = cookie_override
            .map(|(d, _)| d.to_string())
            .unwrap_or_else(|| self.domain());
        let host = if web {
            format!("https://web.api.{dom}/method/")
        } else {
            API.to_string()
        };
        let v = if web { WEB_VERSION } else { VERSION };
        let mut last_err = String::new();
        let mut saw_unavailable = false;

        match self
            .raw_with_opts(
                &format!("{host}audio.get"),
                &[
                    ("count", "5".into()),
                    ("access_token", token.to_string()),
                    ("v", v.into()),
                    ("lang", "ru".into()),
                    ("https", "1".into()),
                ],
                true,
                web,
                ua,
                cookie_override,
            )
            .await
        {
            Ok(r) => {
                if let Some(resp) = r.get("response") {
                    let items = j_objs(resp.get("items").or(Some(resp)));
                    if !items.is_empty() {
                        if response_has_playable_audio(resp) {
                            return Ok(());
                        }
                        saw_unavailable = true;
                    }
                } else if let Some(e) = r.get("error") {
                    last_err = j_str(e, "error_msg")
                        .unwrap_or("Access denied")
                        .to_string();
                }
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }

        // Один вызов catalog.getAudio (если audio.get пуст, заблокирован или скрыл ссылки)
        match self
            .raw_with_opts(
                &format!("{host}catalog.getAudio"),
                &[
                    ("need_blocks", "1".into()),
                    ("access_token", token.to_string()),
                    ("v", v.into()),
                    ("lang", "ru".into()),
                    ("https", "1".into()),
                ],
                true,
                web,
                ua,
                cookie_override,
            )
            .await
        {
            Ok(r) => {
                if let Some(resp) = r.get("response") {
                    let audios = j_objs(resp.get("audios"));
                    let sections = j_objs(resp.get("catalog").and_then(|c| c.get("sections")));
                    if response_has_playable_audio(resp)
                        || (audios.is_empty() && !sections.is_empty())
                    {
                        return Ok(());
                    }
                    if !audios.is_empty() {
                        saw_unavailable = true;
                    }
                } else if let Some(e) = r.get("error") {
                    last_err = j_str(e, "error_msg")
                        .unwrap_or("Access denied")
                        .to_string();
                }
            }
            Err(e) => {
                if last_err.is_empty() {
                    last_err = e.to_string();
                }
            }
        }

        if saw_unavailable {
            Err("VK скрыл ссылки на треки для этого типа токена (audio_api_unavailable)".into())
        } else if !last_err.is_empty() {
            Err(last_err)
        } else {
            Err("нет доступа к VK Музыке".into())
        }
    }

    async fn save_token(
        &self,
        token: &str,
        web_session: Option<(&str, &str, Option<i64>)>, // Some((domain, cookie, expires))
        ua_hint: Option<&str>,
    ) -> anyhow::Result<LoginStep> {
        let web_cookie_session = web_session.is_some();
        let cookie_ov = web_session.map(|(d, c, _)| (d, c));
        let host = if let Some((d, _, _)) = web_session {
            format!("https://api.{d}/method/")
        } else {
            API.to_string()
        };
        let r = self
            .raw_with_opts(
                &format!("{host}users.get"),
                &[
                    ("access_token", token.to_string()),
                    ("v", VERSION.into()),
                    ("lang", "ru".into()),
                ],
                false,
                web_cookie_session,
                ua_hint,
                cookie_ov,
            )
            .await?;
        if let Some(e) = r.get("error") {
            anyhow::bail!(
                "VK: {}",
                j_str(e, "error_msg").unwrap_or("токен не подошёл")
            );
        }
        let u = j_objs(r.get("response"))
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("VK: токен не подошёл"))?;
        let uid = j_i64(u, "id")
            .map(|x| x.to_string())
            .ok_or_else(|| anyhow::anyhow!("VK: нет id"))?;
        let name = format!(
            "{} {}",
            j_str(u, "first_name").unwrap_or(""),
            j_str(u, "last_name").unwrap_or("")
        )
        .trim()
        .to_string();

        // Подбираем рабочий режим (web.api.vk.ru или мобильный User-Agent) БЕЗ мутации prefs до успеха
        let mut final_web = web_cookie_session;
        let mut chosen_ua: Option<String> = None;

        if web_cookie_session {
            if let Err(reason) = self.probe_audio_access(token, true, None, cookie_ov).await {
                anyhow::bail!(
                    "Веб-сессия VK не получила доступ к разделу Музыки ({reason}). Попробуйте вход по QR-коду или через браузер"
                );
            }
        } else {
            let mut probes: Vec<(bool, Option<&str>)> = Vec::new();
            if let Some(h) = ua_hint {
                probes.push((false, Some(h)));
            }
            // При проверке standalone OAuth-токена передаём пустую куку, чтобы не подмешать старую сессию из prefs
            probes.push((true, None));
            for c in [ANDROID_UA, LEGACY_ANDROID_UA, KATE_UA] {
                if ua_hint != Some(c) {
                    probes.push((false, Some(c)));
                }
            }
            let mut last_reason = String::new();
            let mut matched = false;
            for (as_web, ua) in probes {
                let ov = if as_web { Some(("vk.ru", "")) } else { None };
                match self.probe_audio_access(token, as_web, ua, ov).await {
                    Ok(()) => {
                        final_web = as_web;
                        chosen_ua = ua.map(str::to_string);
                        matched = true;
                        break;
                    }
                    Err(reason) => {
                        last_reason = reason;
                    }
                }
            }
            if !matched {
                anyhow::bail!(
                    "Этот токен не даёт доступ к трекам VK Музыки ({last_reason}). Войдите по QR-коду или нажмите «Войти через браузер»"
                );
            }
        }

        // Только после полной верификации записываем новую сессию в prefs
        self.audio_get_blocked.store(false, Ordering::Relaxed);
        self.prefs.put_str("auth.token", token);
        self.prefs.put_str("auth.uid", uid);
        self.prefs.put_str("auth.name", name);
        if final_web {
            self.prefs.put_str("auth.web", "1");
            self.prefs.remove("auth.ua");
            if let Some((dom, cookie, expires)) = web_session {
                self.prefs.put_str("auth.domain", dom);
                self.prefs.put_str("auth.cookie", cookie);
                if let Some(exp) = expires {
                    self.prefs.put_i64("auth.expires", exp);
                } else {
                    self.prefs.remove("auth.expires");
                }
            } else {
                self.prefs.put_str("auth.domain", "vk.ru");
                self.prefs.remove("auth.cookie");
                self.prefs.remove("auth.expires");
            }
        } else {
            self.prefs.remove("auth.web");
            self.prefs.remove("auth.expires");
            self.prefs.remove("auth.cookie");
            if let Some(ua) = chosen_ua {
                self.prefs.put_str("auth.ua", ua);
            }
        }
        Ok(LoginStep::Success)
    }

    async fn vk_id_api_post(
        &self,
        api_host: &str,
        id_host: &str,
        method: &str,
        app_id: &str,
        cookies: &str,
        params: &[(&str, String)],
    ) -> anyhow::Result<(Value, String)> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let url = format!("https://{api_host}/method/{method}?v={ID_API_VERSION}&client_id={app_id}");
        let mut req = HTTP_STATELESS
            .post(&url)
            .header("Origin", format!("https://{id_host}"))
            .header("Referer", format!("https://{id_host}/"))
            .header("Accept-Language", "ru-RU,ru;q=0.9")
            .form(params);
        if !cookies.is_empty() {
            req = req.header("Cookie", cookies);
        }
        let resp = req.send().await?;
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok().map(str::to_string))
            .collect();
        let merged = merge_set_cookies(cookies, &set_cookies);
        let code = resp.status().as_u16();
        let text = resp.text().await?;
        let val: Value = serde_json::from_str(&text)
            .map_err(|_| anyhow::anyhow!("VK ID: некорректный ответ (HTTP {code})"))?;
        Ok((val, merged))
    }

    /// Завершает QR-вход по официальному протоколу VK ID:
    /// `super_app_token` → `login.vk.ru/?act=connect_code_auth` → куки `remixnsid`/`remixsid` → `act=web_token`.
    async fn complete_qr_web_login(
        &self,
        resp: &Value,
        state: &HashMap<String, String>,
    ) -> anyhow::Result<()> {
        let super_app_token = j_str(resp, "super_app_token")
            .or_else(|| j_str(resp, "access_token"))
            .filter(|s| !s.is_empty());
        if j_bool(resp, "need_password") && super_app_token.is_none() {
            anyhow::bail!(
                "В аккаунте VK требуется ввод пароля — воспользуйтесь кнопкой «Войти через браузер» или вкладкой «Пароль»"
            );
        }
        let super_app_token = super_app_token
            .ok_or_else(|| anyhow::anyhow!("VK подтвердил QR-код, но не вернул super_app_token"))?;

        let domain = state
            .get("domain")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "vk.ru".into());
        let login_host = state
            .get("login_host")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("login.{domain}"));
        let id_host = state
            .get("id_host")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("id.{domain}"));
        let app_id = state
            .get("app_id")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| WEB_APP_ID.into());
        let uuid = state
            .get("uuid")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(random_hex_16);
        let redirect_uri = state
            .get("redirect_uri")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("https://{domain}/"));
        let mut cookies = state.get("cookies").cloned().unwrap_or_default();

        let to_b64 = base64::engine::general_purpose::STANDARD.encode(redirect_uri.as_bytes());
        let form: Vec<(&str, String)> = vec![
            ("token", super_app_token.to_string()),
            ("uuid", uuid),
            ("app_id", app_id),
            ("version", "1".into()),
            ("oauth_force_hash", "0".into()),
            ("is_registration", "0".into()),
            ("oauth_response_type", String::new()),
            ("is_oauth_migrated_flow", "0".into()),
            ("to", to_b64),
        ];

        let mut req = HTTP_NO_REDIRECT
            .post(format!("https://{login_host}/?act=connect_code_auth"))
            .header("Origin", format!("https://{id_host}"))
            .header("Referer", format!("https://{id_host}/"))
            .header("Accept-Language", "ru-RU,ru;q=0.9")
            .form(&form);
        if !cookies.is_empty() {
            req = req.header("Cookie", &cookies);
        }
        let login_resp = req.send().await?;
        let set_cookies: Vec<String> = login_resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok().map(str::to_string))
            .collect();
        cookies = merge_set_cookies(&cookies, &set_cookies);
        let body = login_resp.text().await.unwrap_or_default();
        let val: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

        if j_str(&val, "type") == Some("error") {
            let info = j_str(&val, "error_info")
                .or_else(|| j_str(&val, "error_code"))
                .unwrap_or("ошибка connect_code_auth");
            anyhow::bail!("VK QR: {info}");
        }

        let data = val.get("data").unwrap_or(&val);
        let direct_token = j_str(data, "access_token")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let next_step_url = j_str(data, "next_step_url")
            .or_else(|| data.get("auth_info").and_then(|a| j_str(a, "next_step_url")))
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Если connect_code_auth вернул next_step_url (POST-редирект), проходим по цепочке и собираем куки сессии
        if !has_vk_session_cookie(&cookies) {
            if let Some(mut next_url) = next_step_url {
                let mut use_post = true;
                for _ in 0..6 {
                    let Ok(parsed) = url::Url::parse(&next_url) else {
                        break;
                    };
                    if parsed.scheme() != "https"
                        || !parsed.host_str().is_some_and(is_vk_host)
                    {
                        break;
                    }
                    let mut hop = if use_post {
                        HTTP_NO_REDIRECT.post(next_url.clone())
                    } else {
                        HTTP_NO_REDIRECT.get(next_url.clone())
                    };
                    hop = hop
                        .header("Referer", format!("https://{id_host}/"))
                        .header("Accept-Language", "ru-RU,ru;q=0.9");
                    if !cookies.is_empty() {
                        hop = hop.header("Cookie", &cookies);
                    }
                    let Ok(r) = hop.send().await else { break };
                    let sc: Vec<String> = r
                        .headers()
                        .get_all(reqwest::header::SET_COOKIE)
                        .iter()
                        .filter_map(|h| h.to_str().ok().map(str::to_string))
                        .collect();
                    cookies = merge_set_cookies(&cookies, &sc);
                    if has_vk_session_cookie(&cookies) {
                        break;
                    }
                    if r.status().is_redirection() {
                        let Some(loc) = r
                            .headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|v| v.to_str().ok())
                        else {
                            break;
                        };
                        let Ok(resolved) = parsed.join(loc) else {
                            break;
                        };
                        next_url = resolved.to_string();
                        use_post = false;
                    } else {
                        break;
                    }
                }
            }
        }

        // Получаем полноценный веб-токен VK Музыки (app_id=6287487) по полученным кукам БЕЗ порчи текущей сессии до успеха
        let alt_domain = if domain == "vk.ru" { "vk.com" } else { "vk.ru" };
        let mut last_web_err: Option<anyhow::Error> = None;
        if !cookies.is_empty() {
            for d in [domain.as_str(), alt_domain] {
                match self.fetch_web_token_for(d, &cookies).await {
                    Ok((tok, expires)) => {
                        match self.save_token(&tok, Some((d, &cookies, expires)), None).await {
                            Ok(_) => return Ok(()),
                            Err(e) => last_web_err = Some(e),
                        }
                    }
                    Err(e) => last_web_err = Some(e),
                }
            }
        }

        // Запасной путь, если connect_code_auth вернул access_token без веб-кук
        if let Some(tok) = direct_token {
            if self.save_token(&tok, None, None).await.is_ok() {
                return Ok(());
            }
        }

        if let Some(e) = last_web_err {
            anyhow::bail!("{e}. Попробуйте кнопку «Войти через браузер»");
        }
        anyhow::bail!(
            "VK подтвердил QR-код, но не выдал веб-сессию — попробуйте кнопку «Войти через браузер»"
        )
    }
}

fn random_hex_16() -> String {
    let mut rng = rand::thread_rng();
    (0..16).map(|_| format!("{:x}", rng.gen_range(0..16))).collect()
}

fn is_vk_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "vk.ru" || h.ends_with(".vk.ru") || h == "vk.com" || h.ends_with(".vk.com")
}

fn has_vk_session_cookie(cookies: &str) -> bool {
    cookies.split(';').any(|pair| {
        let Some((k, v)) = pair.trim().split_once('=') else {
            return false;
        };
        let k = k.trim();
        let v = v.trim();
        (k == "remixnsid" || k == "remixsid")
            && !v.is_empty()
            && !v.eq_ignore_ascii_case("deleted")
    })
}

fn response_has_playable_audio(resp: &Value) -> bool {
    let items = j_objs(resp.get("items").or_else(|| resp.get("audios")).or(Some(resp)));
    items.iter().any(|o| {
        j_str(o, "url")
            .is_some_and(|u| u.starts_with("http") && !u.contains("audio_api_unavailable"))
    })
}

/// Извлекает JSON-объект `window.init = {...};` из HTML-страницы `id.vk.ru/auth`.
fn extract_window_init(html: &str) -> Option<Value> {
    let marker = html.find("window.init")?;
    let after = &html[marker + "window.init".len()..];
    let eq = after.find('=')?;
    let rest = after[eq + 1..].trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    let mut end_idx = None;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end_idx = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let json_slice = &rest[..end_idx?];
    serde_json::from_str(json_slice).ok()
}

/// Извлекает access_token из ссылки `blank.html#access_token=...`, query-параметра или сырой строки.
fn extract_token_input(raw: &str) -> Option<String> {
    let cleaned = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    let candidate = if let Some(idx) = cleaned.find("access_token=") {
        let rest = &cleaned[idx + "access_token=".len()..];
        rest.split(['&', '#', ' ', '\r', '\n'])
            .next()
            .unwrap_or("")
            .trim()
    } else {
        cleaned
    };
    let decoded = urlencoding::decode(candidate)
        .map(|s| s.into_owned())
        .unwrap_or_else(|_| candidate.to_string());
    let tok = decoded.trim().to_string();
    (!tok.is_empty()).then_some(tok)
}

fn id3v2_size(b: &[u8]) -> usize {
    if b.len() > 10 && &b[0..3] == b"ID3" {
        10 + (((b[6] as usize & 0x7f) << 21)
            | ((b[7] as usize & 0x7f) << 14)
            | ((b[8] as usize & 0x7f) << 7)
            | (b[9] as usize & 0x7f))
    } else {
        0
    }
}

fn frame_kbps(b: &[u8]) -> Option<u32> {
    let mut i = id3v2_size(b);
    if i >= b.len() {
        return None;
    }
    const MPEG1_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const MPEG2_L3: [u32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const SR_MPEG1: [u32; 4] = [44100, 48000, 32000, 0];
    const SR_MPEG2: [u32; 4] = [22050, 24000, 16000, 0];
    const SR_MPEG25: [u32; 4] = [11025, 12000, 8000, 0];

    while i + 4 <= b.len() {
        if b[i] == 0xff && (b[i + 1] & 0xe0) == 0xe0 {
            let ver = (b[i + 1] >> 3) & 0x03; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
            let layer = (b[i + 1] >> 1) & 0x03; // 1 = Layer III
            let br_idx = (b[i + 2] >> 4) as usize;
            let sr_idx = ((b[i + 2] >> 2) & 0x03) as usize;
            let pad = ((b[i + 2] >> 1) & 0x01) as usize;
            if ver != 1 && layer == 1 && br_idx > 0 && br_idx < 15 && sr_idx < 3 {
                let kbps = if ver == 3 {
                    MPEG1_L3[br_idx]
                } else {
                    MPEG2_L3[br_idx]
                };
                let sr = match ver {
                    3 => SR_MPEG1[sr_idx],
                    2 => SR_MPEG2[sr_idx],
                    _ => SR_MPEG25[sr_idx],
                };
                let coeff = if ver == 3 { 144_000 } else { 72_000 };
                let frame_len = (coeff * kbps as usize) / sr as usize + pad;
                // Подтверждаем синхронизацию следующего кадра, если хватает буфера
                if frame_len >= 24 {
                    if i + frame_len + 2 <= b.len() {
                        if b[i + frame_len] == 0xff && (b[i + frame_len + 1] & 0xe0) == 0xe0 {
                            return Some(kbps);
                        }
                    } else {
                        return Some(kbps);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Сливает новые `Set-Cookie` заголовки в сохранённую строку `Cookie`.
pub fn merge_set_cookies(existing: &str, set_cookies: &[String]) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for pair in existing.split(';') {
        if let Some((k, v)) = pair.trim().split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                map.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    for sc in set_cookies {
        let first = sc.split(';').next().unwrap_or("").trim();
        let Some((k, v)) = first.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if k.is_empty() {
            continue;
        }
        let lower = sc.to_ascii_lowercase();
        let deleted = v.is_empty()
            || v.eq_ignore_ascii_case("deleted")
            || lower.contains("max-age=0")
            || lower.contains("expires=thu, 01 jan 1970");
        if deleted {
            map.remove(k);
        } else {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map.into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn extract_cookie_input(raw: &str) -> String {
    let trimmed = raw.trim();
    // Поддерживаем вставку "Copy as cURL" или заголовка "Cookie: ..."
    if let Some(c) = VK_CURL_COOKIE_RE.captures(trimmed) {
        if let Some(m) = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)) {
            return m.as_str().trim().to_string();
        }
    }
    trimmed
        .strip_prefix("Cookie:")
        .or_else(|| trimmed.strip_prefix("cookie:"))
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

impl MusicService for VkService {
    fn id(&self) -> &'static str {
        "vk"
    }
    fn name(&self) -> &'static str {
        "VK Музыка"
    }
    fn is_logged(&self) -> bool {
        self.token().is_some()
    }
    fn login_info(&self) -> String {
        if !self.is_logged() {
            return String::new();
        }
        self.prefs
            .string("auth.name")
            .filter(|s| !s.is_empty())
            .or_else(|| self.uid())
            .unwrap_or_default()
    }
    fn supports_likes(&self) -> bool {
        self.is_logged()
    }

    fn on_create(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if self.is_logged() && self.is_web() && self.has_cookie() && self.expired() {
                let _ = self.refresh_web(false, None).await;
            }
        })
    }

    fn login_descriptor(&self) -> Option<LoginDescriptor> {
        Some(LoginDescriptor {
            web_label: Some("Войти по QR-коду"),
            secondary_web_label: Some("Войти через браузер"),
            uses_device_auth: true,
            help_text: "Отсканируйте QR-код телефоном в приложении VK (вход завершится автоматически) или нажмите «Войти через браузер», разрешите доступ и вставьте ссылку blank.html#access_token=…",
            variants: vec![
                CredentialVariant {
                    id: "token",
                    label: "Токен",
                    fields: vec![CredentialField {
                        id: "token",
                        label: "Ссылка blank.html#access_token=… или токен VK",
                        secure: true,
                    }],
                },
                CredentialVariant {
                    id: "password",
                    label: "Пароль",
                    fields: vec![
                        CredentialField {
                            id: "login",
                            label: "Телефон или почта",
                            secure: false,
                        },
                        CredentialField {
                            id: "password",
                            label: "Пароль",
                            secure: true,
                        },
                    ],
                },
                CredentialVariant {
                    id: "cookie",
                    label: "Cookie",
                    fields: vec![CredentialField {
                        id: "cookie",
                        label: "Cookie с vk.ru / vk.com (или Copy as cURL)",
                        secure: true,
                    }],
                },
            ],
        })
    }

    fn external_login_url(&self) -> BoxFut<'_, anyhow::Result<String>> {
        Box::pin(async move { Ok(BROWSER_OAUTH_URL.to_string()) })
    }

    fn start_device_login(&self) -> BoxFut<'_, anyhow::Result<DeviceAuthPrompt>> {
        Box::pin(async move {
            if crate::core::NetStatus::manual_offline() {
                anyhow::bail!("Включён офлайн-режим");
            }
            let mut uuid = random_hex_16();
            let mut domain = "vk.ru".to_string();
            let mut api_host = "api.vk.ru".to_string();
            let mut login_host = "login.vk.ru".to_string();
            let mut id_host = "id.vk.ru".to_string();
            let mut app_id = WEB_APP_ID.to_string();
            let mut redirect_uri = "https://vk.ru/".to_string();
            let mut cookies = String::new();
            let mut anonym_token = String::new();

            // 1) Инициализируем официальную сессию VK ID (id.vk.ru/auth?app_id=6287487) без браузера
            let init_url = format!(
                "https://id.vk.ru/auth?app_id={WEB_APP_ID}&v=1.54.0&redirect_uri=https%3A%2F%2Fvk.ru%2F&uuid={uuid}&scheme=bright_light"
            );
            if let Ok(resp) = HTTP_STATELESS
                .get(&init_url)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .send()
                .await
            {
                let sc: Vec<String> = resp
                    .headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|h| h.to_str().ok().map(str::to_string))
                    .collect();
                cookies = merge_set_cookies("", &sc);
                if let Ok(html) = resp.text().await {
                    if let Some(init) = extract_window_init(&html) {
                        if let Some(h) = init.get("hosts") {
                            if let Some(d) = j_str(h, "domain").filter(|s| !s.is_empty()) {
                                domain = d.to_string();
                            }
                            if let Some(a) = j_str(h, "api").filter(|s| !s.is_empty()) {
                                api_host = a.to_string();
                            }
                            if let Some(l) = j_str(h, "login").filter(|s| !s.is_empty()) {
                                login_host = l.to_string();
                            }
                            if let Some(i) = j_str(h, "id").filter(|s| !s.is_empty()) {
                                id_host = i.to_string();
                            }
                        }
                        if let Some(auth) = init.get("auth") {
                            if let Some(t) =
                                j_str(auth, "anonymous_token").filter(|s| !s.is_empty())
                            {
                                anonym_token = t.to_string();
                            }
                            if let Some(aid) = j_str_any(auth, "host_app_id").filter(|s| !s.is_empty())
                            {
                                app_id = aid;
                            }
                        }
                        if let Some(data) = init.get("data") {
                            if let Some(u) = j_str(data, "uuid").filter(|s| !s.is_empty()) {
                                uuid = u.to_string();
                            }
                            if let Some(ru) = data
                                .get("settings")
                                .and_then(|s| s.get("redirect"))
                                .and_then(|r| j_str(r, "uri"))
                                .filter(|s| !s.is_empty())
                            {
                                redirect_uri = ru.to_string();
                            }
                        }
                    }
                }
            }

            // Резервный способ получить anonymous_token, если id.vk.ru не отдал window.init
            if anonym_token.is_empty() {
                let anon = self
                    .raw_with_ua(
                        "https://oauth.vk.ru/get_anonym_token",
                        &[
                            ("client_id", WEB_APP_ID.into()),
                            ("client_secret", WEB_APP_SECRET.into()),
                            ("v", AUTH_VERSION.into()),
                        ],
                        true,
                        false,
                        Some(WEB_BROWSER_UA),
                    )
                    .await?;
                anonym_token = j_str(&anon, "token")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("VK не выдал анонимный токен для QR-входа"))?
                    .to_string();
            }

            // 2) Запрашиваем настоящий десктопный QR-код (auth_code_flow = 0 = AUTH_QR)
            let (r, cookies) = self
                .vk_id_api_post(
                    &api_host,
                    &id_host,
                    "auth.getAuthCode",
                    &app_id,
                    &cookies,
                    &[
                        ("device_name", "Melos".into()),
                        ("auth_code_flow", "0".into()),
                        ("anonymous_token", anonym_token.clone()),
                        ("v", ID_API_VERSION.into()),
                        ("client_id", app_id.clone()),
                    ],
                )
                .await?;
            if let Some(e) = r.get("error") {
                anyhow::bail!(
                    "VK QR: {}",
                    j_str(e, "error_msg").unwrap_or("не удалось создать QR-код")
                );
            }
            let resp = r
                .get("response")
                .ok_or_else(|| anyhow::anyhow!("VK не вернул данные QR-кода"))?;
            let auth_url = j_str(resp, "auth_url")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("VK не вернул ссылку QR-входа"))?
                .to_string();
            let auth_hash = j_str(resp, "auth_hash")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("VK не вернул auth_hash"))?
                .to_string();
            let raw_exp = j_i64(resp, "expires_in").unwrap_or(180);
            let expires_at = if raw_exp > 1_000_000_000 {
                raw_exp
            } else {
                now_sec() + raw_exp
            };

            let mut state = HashMap::new();
            state.insert("auth_hash".into(), auth_hash.clone());
            state.insert("anonym_token".into(), anonym_token);
            state.insert("cookies".into(), cookies.clone());
            {
                let mut qc = self.qr_cookies.write();
                if qc.len() > 8 {
                    qc.clear();
                }
                qc.insert(auth_hash, cookies);
            }
            state.insert("uuid".into(), uuid);
            state.insert("domain".into(), domain);
            state.insert("api_host".into(), api_host);
            state.insert("login_host".into(), login_host);
            state.insert("id_host".into(), id_host);
            state.insert("app_id".into(), app_id);
            state.insert("redirect_uri".into(), redirect_uri);

            Ok(DeviceAuthPrompt {
                url: auth_url,
                user_code: None,
                show_qr: true,
                hint: "Отсканируйте QR-код камерой телефона или в приложении VK (Сервисы → QR-код) и подтвердите вход. Этот QR предназначен только для телефона — для входа с компьютера нажмите «Войти через браузер».".into(),
                open_label: String::new(),
                poll_interval_sec: 2,
                expires_at,
                state,
            })
        })
    }

    fn poll_device_login(
        &self,
        state: &HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<DeviceAuthPoll>> {
        let state = state.clone();
        Box::pin(async move {
            let auth_hash = state.get("auth_hash").cloned().unwrap_or_default();
            let anonym_token = state.get("anonym_token").cloned().unwrap_or_default();
            if auth_hash.is_empty() || anonym_token.is_empty() {
                return Ok(DeviceAuthPoll::Expired);
            }
            let api_host = state
                .get("api_host")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "api.vk.ru".into());
            let id_host = state
                .get("id_host")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "id.vk.ru".into());
            let app_id = state
                .get("app_id")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| WEB_APP_ID.into());
            let cookies = self
                .qr_cookies
                .read()
                .get(&auth_hash)
                .cloned()
                .or_else(|| state.get("cookies").cloned())
                .unwrap_or_default();

            let (r, merged_cookies) = self
                .vk_id_api_post(
                    &api_host,
                    &id_host,
                    "auth.checkAuthCode",
                    &app_id,
                    &cookies,
                    &[
                        ("auth_hash", auth_hash.clone()),
                        ("web_auth", "1".into()),
                        ("anonymous_token", anonym_token.clone()),
                        ("v", ID_API_VERSION.into()),
                        ("client_id", app_id.clone()),
                    ],
                )
                .await?;
            if !merged_cookies.is_empty() {
                self.qr_cookies
                    .write()
                    .insert(auth_hash.clone(), merged_cookies.clone());
            }
            if let Some(e) = r.get("error") {
                let code = j_i64(e, "error_code").unwrap_or(0);
                if code == 5 || code == 1114 || code == 1116 {
                    return Ok(DeviceAuthPoll::Expired);
                }
                anyhow::bail!(
                    "VK QR: {}",
                    j_str(e, "error_msg").unwrap_or("ошибка проверки входа")
                );
            }
            let Some(resp) = r.get("response") else {
                return Ok(DeviceAuthPoll::Pending { status: None });
            };
            let status = j_i64(resp, "status").unwrap_or(0);
            match status {
                0 => Ok(DeviceAuthPoll::Pending {
                    status: Some("Отсканируйте QR-код на телефоне…".into()),
                }),
                1 => Ok(DeviceAuthPoll::Pending {
                    status: Some("QR-код отсканирован — подтвердите вход на телефоне…".into()),
                }),
                5 => Ok(DeviceAuthPoll::NeedOtp {
                    prompt: "Введите код подтверждения из приложения VK".into(),
                }),
                2 => {
                    self.qr_cookies.write().remove(&auth_hash);
                    let mut final_state = state;
                    final_state.insert("cookies".into(), merged_cookies);
                    self.complete_qr_web_login(resp, &final_state).await?;
                    Ok(DeviceAuthPoll::Success)
                }
                3 => anyhow::bail!("Вход отменён в приложении VK"),
                _ => Ok(DeviceAuthPoll::Expired),
            }
        })
    }

    fn submit_device_code(
        &self,
        state: &HashMap<String, String>,
        code: &str,
    ) -> BoxFut<'_, anyhow::Result<()>> {
        let state = state.clone();
        let clean: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        Box::pin(async move {
            if clean.is_empty() {
                anyhow::bail!("Введите код подтверждения из приложения VK");
            }
            let auth_hash = state.get("auth_hash").cloned().unwrap_or_default();
            let anonym_token = state.get("anonym_token").cloned().unwrap_or_default();
            let api_host = state
                .get("api_host")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "api.vk.ru".into());
            let id_host = state
                .get("id_host")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "id.vk.ru".into());
            let app_id = state
                .get("app_id")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| WEB_APP_ID.into());
            let cookies = self
                .qr_cookies
                .read()
                .get(&auth_hash)
                .cloned()
                .or_else(|| state.get("cookies").cloned())
                .unwrap_or_default();

            let (r, merged_cookies) = self
                .vk_id_api_post(
                    &api_host,
                    &id_host,
                    "auth.validateAuthCode",
                    &app_id,
                    &cookies,
                    &[
                        ("auth_hash", auth_hash.clone()),
                        ("validation_code", clean),
                        ("anonymous_token", anonym_token),
                        ("v", ID_API_VERSION.into()),
                        ("client_id", app_id.clone()),
                    ],
                )
                .await?;
            if !merged_cookies.is_empty() {
                self.qr_cookies.write().insert(auth_hash, merged_cookies);
            }
            if let Some(e) = r.get("error") {
                anyhow::bail!(
                    "VK QR: {}",
                    j_str(e, "error_msg").unwrap_or("не удалось проверить код")
                );
            }
            let status = r
                .get("response")
                .and_then(|v| j_i64(v, "status"))
                .unwrap_or(0);
            match status {
                0 => Ok(()),
                1 => anyhow::bail!("Неверный код — проверьте цифры в приложении VK"),
                2 => anyhow::bail!("Срок действия QR-кода истёк — нажмите «Обновить QR»"),
                _ => anyhow::bail!("VK не принял код подтверждения (статус {status})"),
            }
        })
    }

    fn credentials_login(
        &self,
        variant_id: &str,
        args: HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<LoginStep>> {
        let variant = variant_id.to_string();
        Box::pin(async move {
            if variant == "token" {
                let raw = args.get("token").cloned().unwrap_or_default();
                let tok = extract_token_input(&raw)
                    .ok_or_else(|| anyhow::anyhow!("Вставьте ссылку blank.html#access_token=… или токен"))?;
                return self.save_token(&tok, None, None).await;
            }
            if variant == "cookie" {
                let raw = args.get("cookie").cloned().unwrap_or_default();
                let cookie = extract_cookie_input(&raw);
                if cookie.is_empty() {
                    anyhow::bail!("Вставьте строку Cookie с vk.ru или vk.com");
                }
                let mut last_err = None;
                for domain in ["vk.ru", "vk.com"] {
                    match self.fetch_web_token_for(domain, &cookie).await {
                        Ok((tok, expires)) => {
                            match self
                                .save_token(&tok, Some((domain, &cookie, expires)), None)
                                .await
                            {
                                Ok(step) => return Ok(step),
                                Err(e) => last_err = Some(e),
                            }
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                return Err(last_err
                    .unwrap_or_else(|| anyhow::anyhow!("Cookie VK не подошли — войдите по QR")));
            }
            let login = args
                .get("login")
                .cloned()
                .unwrap_or_default()
                .trim()
                .to_string();
            let password = args.get("password").cloned().unwrap_or_default();
            if login.is_empty() || password.is_empty() {
                anyhow::bail!("Введите телефон или почту и пароль");
            }
            let device = self.prefs.string("auth.device").unwrap_or_else(|| {
                let d = random_hex_16();
                self.prefs.put_str("auth.device", d.clone());
                d
            });
            let mut params = vec![
                ("grant_type", "password".into()),
                ("client_id", CLIENT_ID.into()),
                ("client_secret", CLIENT_SECRET.into()),
                ("username", login.clone()),
                ("password", password.clone()),
                ("scope", "all".into()),
                ("v", VERSION.into()),
                ("lang", "ru".into()),
                ("device_id", device),
                ("2fa_supported", "1".into()),
            ];
            if let Some(c) = args.get("code").filter(|s| !s.is_empty()) {
                params.push(("code", c.trim().to_string()));
            }
            if let Some(sid) = args.get("captcha_sid").filter(|s| !s.is_empty()) {
                params.push(("captcha_sid", sid.clone()));
            }
            if let Some(key) = args.get("captcha_key").filter(|s| !s.is_empty()) {
                params.push(("captcha_key", key.trim().to_string()));
            }
            let r = match self
                .raw_with_ua(
                    OAUTH_TOKEN_URL,
                    &params,
                    true,
                    false,
                    Some(LEGACY_ANDROID_UA),
                )
                .await
            {
                Ok(v) => v,
                Err(_) => {
                    self.raw_with_ua(
                        OAUTH_TOKEN_FALLBACK_URL,
                        &params,
                        true,
                        false,
                        Some(LEGACY_ANDROID_UA),
                    )
                    .await?
                }
            };
            if let Some(tok) = j_str(&r, "access_token") {
                return self.save_token(tok, None, Some(LEGACY_ANDROID_UA)).await;
            }
            let mut keep = HashMap::new();
            keep.insert("login".into(), login);
            keep.insert("password".into(), password);
            match j_str(&r, "error") {
                Some("need_validation") => {
                    let vtype = j_str(&r, "validation_type").unwrap_or("");
                    if vtype == "2fa_sms" || vtype == "2fa_libverify" {
                        if let Some(sid) = j_str(&r, "validation_sid") {
                            let _ = self
                                .raw_with_ua(
                                    &format!("{API}auth.validatePhone"),
                                    &[
                                        ("sid", sid.to_string()),
                                        ("api_id", CLIENT_ID.into()),
                                        ("v", VERSION.into()),
                                    ],
                                    true,
                                    false,
                                    Some(LEGACY_ANDROID_UA),
                                )
                                .await;
                        }
                    }
                    if vtype.is_empty() && j_str(&r, "redirect_uri").is_some() {
                        anyhow::bail!(
                            "VK требует подтверждение через VK ID — используйте вход по QR-коду выше"
                        );
                    }
                    let label = if vtype == "2fa_sms" || vtype == "2fa_libverify" {
                        format!(
                            "Код из SMS на {}",
                            j_str(&r, "phone_mask").unwrap_or("телефон")
                        )
                    } else {
                        "Код из приложения-генератора или сообщения VK".into()
                    };
                    Ok(LoginStep::TwoFa { label, state: keep })
                }
                Some("need_captcha") => {
                    let img = j_str(&r, "captcha_img")
                        .ok_or_else(|| anyhow::anyhow!("VK просит капчу — войдите по QR-коду"))?
                        .to_string();
                    keep.insert(
                        "captcha_sid".into(),
                        j_str_any(&r, "captcha_sid").unwrap_or_default(),
                    );
                    Ok(LoginStep::Captcha {
                        image_url: img,
                        state: keep,
                    })
                }
                _ => anyhow::bail!(
                    "{}",
                    j_str(&r, "error_description")
                        .or_else(|| j_str(&r, "error"))
                        .unwrap_or("VK не пустил — попробуйте вход по QR-коду")
                ),
            }
        })
    }

    fn logout(&self) {
        self.audio_get_blocked.store(false, Ordering::Relaxed);
        self.cursors.write().clear();
        self.measured.write().clear();
        self.qr_cookies.write().clear();
        for k in [
            "auth.token",
            "auth.uid",
            "auth.name",
            "auth.web",
            "auth.ua",
            "auth.expires",
            "auth.domain",
            "auth.cookie",
        ] {
            self.prefs.remove(k);
        }
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        if !self.is_logged() {
            return Vec::new();
        }
        vec![
            NodeItem::root("vk", "myTracks", "Моя музыка", NodeKind::Directory, NodeKind::Track, true, false),
            NodeItem::root("vk", "recommendations", "Рекомендации", NodeKind::Directory, NodeKind::Track, true, false),
            NodeItem::root("vk", "myPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, false, false),
            NodeItem::root("vk", "searchTracks", "Треки", NodeKind::Directory, NodeKind::Track, true, true),
            NodeItem::root("vk", "searchAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, true, true),
            NodeItem::root("vk", "searchArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, true, true),
            NodeItem::root("vk", "searchPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, true, true),
        ]
    }

    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("vk/").unwrap_or(&path);
            if let Some(id) = rest
                .strip_prefix("album-")
                .or_else(|| rest.strip_prefix("playlist-"))
            {
                let (owner, pid, key) = Self::split_id(id);
                let mut params = vec![("owner_id", owner), ("playlist_id", pid)];
                if let Some(k) = key {
                    params.push(("access_key", k));
                }
                let r = self.api("audio.getPlaylistById", &params).await?;
                return self
                    .parse_playlist_node(&r)
                    .ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                if let Some(id) = aid.strip_suffix("/tracks") {
                    return Ok(NodeItem::root(
                        "vk",
                        &format!("artist-{id}/tracks"),
                        "Треки",
                        NodeKind::Directory,
                        NodeKind::Track,
                        true,
                        false,
                    ));
                }
                if let Some(id) = aid.strip_suffix("/albums") {
                    return Ok(NodeItem::root(
                        "vk",
                        &format!("artist-{id}/albums"),
                        "Альбомы",
                        NodeKind::Directory,
                        NodeKind::Album,
                        false,
                        false,
                    ));
                }
                let r = self
                    .api(
                        "catalog.getAudioArtist",
                        &[("artist_id", aid.to_string()), ("need_blocks", "1".into())],
                    )
                    .await?;
                return j_objs(r.get("artists"))
                    .into_iter()
                    .next()
                    .and_then(|o| self.parse_artist(o))
                    .ok_or_else(|| anyhow::anyhow!("Нет исполнителя"));
            }
            if let Some(tid) = rest.strip_prefix("track-") {
                if let Some(id) = tid.strip_suffix("/similar") {
                    return Ok(NodeItem::root(
                        "vk",
                        &format!("track-{id}/similar"),
                        "Похожие треки",
                        NodeKind::Directory,
                        NodeKind::Track,
                        false,
                        false,
                    ));
                }
                let t = self
                    .get_tracks_by_media_ids(&[build_media_id("vk", tid)])
                    .await?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
                return Ok(NodeItem::from_track(t));
            }
            if let Some(n) = self
                .root_nodes()
                .into_iter()
                .find(|n| n.path == path || n.id == rest)
            {
                return Ok(n);
            }
            anyhow::bail!("Раздел {path} не найден")
        })
    }

    fn get_node_content(
        &self,
        path: &str,
        page: Option<usize>,
    ) -> BoxFut<'_, anyhow::Result<Vec<NodeItem>>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("vk/").unwrap_or(&path);
            let p = page.unwrap_or(0);
            let offset = (p * PAGE).to_string();
            let count = PAGE.to_string();

            if rest == "myTracks" {
                let (tracks, _) = self.my_tracks_page("my", p).await?;
                return Ok(tracks.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "recommendations" {
                let r = if p == 0 {
                    self.section("general").await?
                } else {
                    let Some((bid, from)) = self.cursors.read().get(&format!("general:{p}")).cloned()
                    else {
                        return Ok(Vec::new());
                    };
                    self.api(
                        "catalog.getBlockItems",
                        &[("block_id", bid), ("start_from", from)],
                    )
                    .await?
                };
                return Ok(self
                    .catalog_tracks_from("general", p, r)
                    .await
                    .into_iter()
                    .map(NodeItem::from_track)
                    .collect());
            }
            if rest == "myPlaylists" {
                if let Some(me) = self.uid() {
                    if let Ok(r) = self
                        .api(
                            "audio.getPlaylists",
                            &[("owner_id", me), ("count", "100".into())],
                        )
                        .await
                    {
                        let pls: Vec<NodeItem> = j_objs(r.get("items").or(Some(&r)))
                            .into_iter()
                            .filter_map(|o| self.parse_playlist_node(o))
                            .collect();
                        if !pls.is_empty() {
                            return Ok(pls);
                        }
                    }
                }
                let sec = self.section("all").await?;
                return Ok(j_objs(sec.get("playlists"))
                    .into_iter()
                    .filter_map(|o| self.parse_playlist_node(o))
                    .collect());
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                return match kind_key {
                    "searchTracks" => {
                        // Для мобильного токена audio.search надёжнее и всегда даёт прямые ссылки + честный offset
                        if !self.is_web() {
                            match self
                                .api(
                                    "audio.search",
                                    &[
                                        ("q", q.clone()),
                                        ("auto_complete", "1".into()),
                                        ("sort", "2".into()),
                                        ("count", count.clone()),
                                        ("offset", offset.clone()),
                                    ],
                                )
                                .await
                            {
                                Ok(r) => {
                                    let tracks: Vec<NodeItem> = j_objs(r.get("items").or(Some(&r)))
                                        .into_iter()
                                        .filter_map(|o| self.parse_track(o))
                                        .filter(|t| !t.is_partial())
                                        .map(NodeItem::from_track)
                                        .collect();
                                    if !tracks.is_empty() || p > 0 {
                                        return Ok(tracks);
                                    }
                                }
                                Err(e) if p > 0 => return Err(e),
                                Err(_) => {}
                            }
                        }
                        let key = format!("search:{q}");
                        let r = if p == 0 {
                            self.api(
                                "catalog.getAudioSearch",
                                &[("query", q.clone()), ("need_blocks", "1".into())],
                            )
                            .await?
                        } else {
                            let Some((bid, from)) =
                                self.cursors.read().get(&format!("{key}:{p}")).cloned()
                            else {
                                return Ok(Vec::new());
                            };
                            self.api(
                                "catalog.getBlockItems",
                                &[("block_id", bid), ("start_from", from)],
                            )
                            .await?
                        };
                        let raw_tracks = self.catalog_tracks_from(&key, p, r).await;
                        let playable: Vec<Track> = raw_tracks
                            .iter()
                            .filter(|t| !t.is_partial())
                            .cloned()
                            .collect();
                        if !playable.is_empty() {
                            return Ok(playable.into_iter().map(NodeItem::from_track).collect());
                        }
                        // Если каталог вернул треки без прямых URL, пробуем догрузить их через audio.getById
                        let mids: Vec<String> = raw_tracks
                            .iter()
                            .take(50)
                            .map(|t| t.media_id.clone())
                            .collect();
                        if !mids.is_empty() {
                            if let Ok(hydrated) = self.get_tracks_by_media_ids(&mids).await {
                                let good: Vec<NodeItem> = hydrated
                                    .into_iter()
                                    .filter(|t| !t.is_partial())
                                    .map(NodeItem::from_track)
                                    .collect();
                                if !good.is_empty() {
                                    return Ok(good);
                                }
                            }
                        }
                        Ok(raw_tracks.into_iter().map(NodeItem::from_track).collect())
                    }
                    "searchAlbums" => {
                        let r = self
                            .api(
                                "audio.searchAlbums",
                                &[("q", q), ("count", count), ("offset", offset)],
                            )
                            .await?;
                        Ok(j_objs(r.get("items").or(Some(&r)))
                            .into_iter()
                            .filter_map(|o| {
                                let mut n = self.parse_playlist_node(o)?;
                                n.kind = NodeKind::Album;
                                Some(n)
                            })
                            .collect())
                    }
                    "searchPlaylists" => {
                        let r = self
                            .api(
                                "audio.searchPlaylists",
                                &[("q", q), ("count", count), ("offset", offset)],
                            )
                            .await?;
                        Ok(j_objs(r.get("items").or(Some(&r)))
                            .into_iter()
                            .filter_map(|o| {
                                let mut n = self.parse_playlist_node(o)?;
                                n.kind = NodeKind::Playlist;
                                Some(n)
                            })
                            .collect())
                    }
                    "searchArtists" => {
                        let r = self
                            .api(
                                "audio.searchArtists",
                                &[("q", q), ("count", count), ("offset", offset)],
                            )
                            .await?;
                        Ok(j_objs(r.get("items"))
                            .into_iter()
                            .filter_map(|o| self.parse_artist(o))
                            .collect())
                    }
                    _ => Ok(Vec::new()),
                };
            }
            if let Some(id) = rest
                .strip_prefix("album-")
                .or_else(|| rest.strip_prefix("playlist-"))
            {
                let (owner, pid, key) = Self::split_id(id);
                let mut params = vec![
                    ("owner_id", owner),
                    ("playlist_id", pid),
                    ("count", "500".into()),
                ];
                if let Some(k) = key {
                    params.push(("access_key", k));
                }
                let r = self.api("audio.get", &params).await?;
                return Ok(j_objs(r.get("items").or(Some(&r)))
                    .into_iter()
                    .filter_map(|o| self.parse_track(o))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(tid) = rest
                .strip_prefix("track-")
                .and_then(|s| s.strip_suffix("/similar"))
            {
                let (o, a, _) = Self::split_id(tid);
                let r = self
                    .api(
                        "audio.getRecommendations",
                        &[("target_audio", format!("{o}_{a}")), ("count", "50".into())],
                    )
                    .await?;
                return Ok(j_objs(r.get("items").or(Some(&r)))
                    .into_iter()
                    .filter_map(|x| self.parse_track(x))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/tracks"))
            {
                let r = self
                    .api(
                        "audio.getAudiosByArtist",
                        &[
                            ("artist_id", aid.to_string()),
                            ("count", count),
                            ("offset", offset),
                        ],
                    )
                    .await?;
                return Ok(j_objs(r.get("items").or(Some(&r)))
                    .into_iter()
                    .filter_map(|x| self.parse_track(x))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/albums"))
            {
                let r = self
                    .api(
                        "catalog.getAudioArtist",
                        &[("artist_id", aid.to_string()), ("need_blocks", "1".into())],
                    )
                    .await?;
                return Ok(j_objs(r.get("playlists"))
                    .into_iter()
                    .filter_map(|o| self.parse_playlist_node(o))
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(vec![
                    NodeItem::root(
                        "vk",
                        &format!("artist-{aid}/tracks"),
                        "Треки",
                        NodeKind::Directory,
                        NodeKind::Track,
                        true,
                        false,
                    ),
                    NodeItem::root(
                        "vk",
                        &format!("artist-{aid}/albums"),
                        "Альбомы",
                        NodeKind::Directory,
                        NodeKind::Album,
                        false,
                        false,
                    ),
                ]);
            }
            Ok(Vec::new())
        })
    }

    fn related_paths(&self, node: &NodeItem) -> Vec<NamedPath> {
        let mut out = Vec::new();
        if let Some(t) = &node.track {
            if let Some(aid) = &t.album_id {
                out.push(NamedPath {
                    name: t.album_name.clone().unwrap_or_else(|| "Альбом".into()),
                    kind: NodeKind::Album,
                    service_id: "vk".into(),
                    path: format!("vk/album-{aid}"),
                });
            }
            for (aid, aname) in t.artist_ids.iter().zip(t.artist_names.iter()) {
                out.push(NamedPath {
                    name: aname.clone(),
                    kind: NodeKind::Artist,
                    service_id: "vk".into(),
                    path: format!("vk/artist-{aid}"),
                });
            }
            out.push(NamedPath {
                name: "Похожие треки".into(),
                kind: NodeKind::Track,
                service_id: "vk".into(),
                path: format!("vk/track-{}/similar", t.id),
            });
        } else if node.kind == NodeKind::Album {
            if let Some((aid, aname)) = node.cursor.as_deref().and_then(|c| c.split_once('|')) {
                out.push(NamedPath {
                    name: aname.to_string(),
                    kind: NodeKind::Artist,
                    service_id: "vk".into(),
                    path: format!("vk/artist-{aid}"),
                });
            }
        }
        out
    }

    fn can_handle_url(&self, url: &str) -> bool {
        TRACK_URL_RE.is_match(url) || PL_URL_RE.is_match(url) || ARTIST_URL_RE.is_match(url)
    }

    fn get_node_from_url(&self, url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let url = url.to_string();
        Box::pin(async move {
            if let Some(c) = PL_URL_RE.captures(&url) {
                return self.get_node(&format!("vk/playlist-{}", &c[1])).await;
            }
            if let Some(c) = TRACK_URL_RE.captures(&url) {
                return self.get_node(&format!("vk/track-{}", &c[1])).await;
            }
            if let Some(c) = ARTIST_URL_RE.captures(&url) {
                return self.get_node(&format!("vk/artist-{}", &c[1])).await;
            }
            anyhow::bail!("Ссылка VK не распознана")
        })
    }

    fn get_tracks_by_media_ids(
        &self,
        media_ids: &[String],
    ) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: Vec<String> = media_ids
            .iter()
            .map(|m| parse_media_id(m).1.to_string())
            .collect();
        let base_key = |id: &str| -> String {
            let mut it = id.split('_');
            match (it.next(), it.next()) {
                (Some(a), Some(b)) => format!("{a}_{b}"),
                _ => id.to_string(),
            }
        };
        Box::pin(async move {
            let mut out = Vec::new();
            for chunk in ids.chunks(100) {
                let r = self
                    .api("audio.getById", &[("audios", chunk.join(","))])
                    .await?;
                let mut by_id: HashMap<String, Track> = HashMap::new();
                let mut by_base: HashMap<String, Track> = HashMap::new();
                for o in j_objs(r.get("items").or(Some(&r))) {
                    if let Some(t) = self.parse_track(o) {
                        by_base.entry(base_key(&t.id)).or_insert_with(|| t.clone());
                        by_id.insert(t.id.clone(), t);
                    }
                }
                for id in chunk {
                    if let Some(t) = by_id.get(id).or_else(|| by_base.get(&base_key(id))) {
                        out.push(t.clone());
                    }
                }
            }
            Ok(out)
        })
    }

    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async move {
            let mut all = Vec::new();
            // Отдельное пространство имён курсоров + пауза 350 мс между страницами против VK error 6 (rate limit)
            for p in 0..40 {
                if p > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                }
                let (batch, has_more) = self.my_tracks_page("liked_my", p).await?;
                let empty = batch.is_empty();
                all.extend(batch);
                if empty || !has_more {
                    break;
                }
            }
            Ok(all)
        })
    }

    fn set_like(&self, track: &Track, like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        let id = track.id.clone();
        Box::pin(async move {
            let (owner, aid, key) = Self::split_id(&id);
            if like {
                let mut p = vec![("owner_id", owner), ("audio_id", aid)];
                if let Some(k) = key {
                    p.push(("access_key", k));
                }
                self.api("audio.add", &p).await?;
            } else {
                let me = self.uid().unwrap_or_default();
                if owner != me {
                    anyhow::bail!("Уберите трек в «Моей музыке» — здесь лежит чужая копия");
                }
                self.api("audio.delete", &[("owner_id", owner), ("audio_id", aid)])
                    .await?;
            }
            Ok(())
        })
    }

    fn resolve_best_source(
        &self,
        track: &Track,
        _for_download: bool,
    ) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            let mut api_err: Option<anyhow::Error> = None;
            // Обновляем ссылку через audio.getById (ссылки VK CDN протухают через несколько часов / при смене IP)
            if self.is_logged() {
                match self
                    .get_tracks_by_media_ids(std::slice::from_ref(&track.media_id))
                    .await
                {
                    Ok(fresh) => {
                        if let Some(src) = fresh
                            .into_iter()
                            .next()
                            .and_then(|t| t.sources.into_iter().next())
                        {
                            if src.url.as_deref().is_some_and(|u| !u.is_empty()) {
                                return Ok(src);
                            }
                        }
                    }
                    Err(e) => {
                        api_err = Some(e);
                    }
                }
            }
            if let Some(src) = track
                .sources
                .first()
                .filter(|s| s.url.as_deref().is_some_and(|u| !u.is_empty()))
                .cloned()
            {
                let auth_expired = api_err
                    .as_ref()
                    .is_some_and(|e| e.to_string().contains("войдите заново"));
                if !auth_expired {
                    return Ok(src);
                }
            }
            if let Some(e) = api_err {
                return Err(e);
            }
            anyhow::bail!("Трек недоступен в VK")
        })
    }

    fn resolve_fallback_source(
        &self,
        track: &Track,
    ) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            if !self.is_logged() {
                return Ok(None);
            }
            if self.is_web() && self.has_cookie() && self.expired() {
                let _ = self.refresh_web(true, None).await;
            }
            let fresh = self
                .get_tracks_by_media_ids(std::slice::from_ref(&track.media_id))
                .await?;
            Ok(fresh
                .into_iter()
                .next()
                .and_then(|t| t.sources.into_iter().next())
                .filter(|s| s.url.as_deref().is_some_and(|u| !u.is_empty())))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_set_cookies_rotates_and_removes_deleted() {
        let cur = "remixsid=old1; remixir=keep; remixlhk=abc";
        let merged = merge_set_cookies(
            cur,
            &[
                "remixsid=new2; Path=/; HttpOnly".into(),
                "remixir=DELETED; expires=Thu, 01 Jan 1970 00:00:01 GMT; path=/".into(),
                "remixnsid=ns99; Path=/; Secure".into(),
            ],
        );
        assert!(merged.contains("remixsid=new2"));
        assert!(merged.contains("remixlhk=abc"));
        assert!(merged.contains("remixnsid=ns99"));
        assert!(!merged.contains("remixir="));
    }

    #[test]
    fn frame_kbps_validates_mpeg1_layer3_frames() {
        // MPEG1 Layer III, 320 kbps (idx 14 = 0xE0), 44100 Hz (sr_idx 0), pad 0 -> frame_len = 1044
        let mut buf = vec![0u8; 2200];
        buf[0] = 0xff;
        buf[1] = 0xfb; // sync + MPEG1 + Layer III + no CRC
        buf[2] = 0xe0; // 320 kbps, 44100 Hz, no pad
        buf[3] = 0x00;
        buf[1044] = 0xff;
        buf[1045] = 0xfb;
        buf[1046] = 0xe0;
        assert_eq!(frame_kbps(&buf), Some(320));
    }

    #[test]
    fn extract_cookie_handles_curl_and_header() {
        let curl = "curl 'https://vk.ru/' -H 'Cookie: remixsid=abc123; p=xyz' -H 'Origin: https://vk.ru'";
        assert_eq!(extract_cookie_input(curl), "remixsid=abc123; p=xyz");
        assert_eq!(extract_cookie_input("Cookie: a=1; b=2"), "a=1; b=2");
    }

    #[test]
    fn extract_window_init_handles_nested_braces_and_semicolons_in_strings() {
        let html = r#"<html><script>window.init = {"hosts":{"api":"api.vk.ru","domain":"vk.ru"},"auth":{"anonymous_token":"anonym.a;b{c}","host_app_id":6287487}};</script></html>"#;
        let v = extract_window_init(html).expect("window.init json");
        assert_eq!(j_str(&v["hosts"], "api"), Some("api.vk.ru"));
        assert_eq!(j_str(&v["auth"], "anonymous_token"), Some("anonym.a;b{c}"));
        assert_eq!(j_i64(&v["auth"], "host_app_id"), Some(6287487));
    }

    #[test]
    fn extract_token_input_handles_blank_html_and_raw_tokens() {
        let url = "https://oauth.vk.ru/blank.html#access_token=vk1.a.test_tok_123&expires_in=0&user_id=42";
        assert_eq!(extract_token_input(url).as_deref(), Some("vk1.a.test_tok_123"));
        assert_eq!(extract_token_input("  vk1.a.raw_tok  ").as_deref(), Some("vk1.a.raw_tok"));
        assert_eq!(extract_token_input("   "), None);
    }

    #[test]
    fn session_cookie_and_playable_audio_helpers_validate_properly() {
        assert!(has_vk_session_cookie("remixstid=1; remixnsid=abc123"));
        assert!(!has_vk_session_cookie("remixstid=1; remixnsid=DELETED"));
        assert!(is_vk_host("vk.ru"));
        assert!(is_vk_host("login.vk.ru"));
        assert!(!is_vk_host("evil-vk.ru"));

        let unavail = serde_json::json!({
            "items": [{"id": 1, "url": "https://vk.com/mp3/audio_api_unavailable.mp3"}]
        });
        assert!(!response_has_playable_audio(&unavail));

        let ok = serde_json::json!({
            "items": [{"id": 1, "url": "https://cs1.vkuseraudio.net/p1/index.m3u8"}]
        });
        assert!(response_has_playable_audio(&ok));
    }

    #[test]
    #[ignore]
    fn live_vk_qr_and_browser_oauth_smoke() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let svc = VkService::new();
            let prompt = svc.start_device_login().await.expect("start_device_login");
            assert!(
                prompt.url.starts_with("https://qr.vk.ru/ca?q="),
                "unexpected QR URL: {}",
                prompt.url
            );
            assert!(
                !prompt.url.contains("app_id="),
                "QR URL must be desktop AUTH_QR (no app_id=): {}",
                prompt.url
            );
            assert!(
                prompt.open_label.is_empty(),
                "QR prompt must not open qr.vk.ru in desktop browser"
            );
            let poll = svc
                .poll_device_login(&prompt.state)
                .await
                .expect("poll_device_login");
            assert!(
                matches!(poll, DeviceAuthPoll::Pending { .. }),
                "expected Pending immediately after QR creation, got {poll:?}"
            );

            let oauth_url = svc.external_login_url().await.expect("external_login_url");
            assert!(oauth_url.starts_with("https://oauth.vk.ru/authorize?"));
            let resp = HTTP_STATELESS
                .get(&oauth_url)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .send()
                .await
                .expect("GET browser oauth_url");
            assert!(resp.status().is_success(), "HTTP {}", resp.status());
            let final_url = resp.url().as_str().to_string();
            assert!(
                final_url.contains("id.vk.ru/auth") || final_url.contains("id.vk.com/auth"),
                "browser OAuth must open VK ID auth, not feed: {final_url}"
            );
            let html = resp.text().await.unwrap();
            let init = extract_window_init(&html).expect("window.init on OAuth page");
            assert_eq!(
                j_str(&init["data"]["settings"]["redirect"], "uri"),
                Some("https://oauth.vk.ru/blank.html")
            );
        });
    }
}
