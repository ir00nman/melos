use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, NamedPath, NodeItem, NodeKind, StreamContainer,
    Track,
};
use crate::core::{now_sec, JsonStore, HTTP};
use crate::services::{
    j_i64, j_objs, j_str, j_str_any, prefs_for, BoxFut, CredentialField, CredentialVariant,
    LoginDescriptor, LoginStep, MusicService,
};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

const API: &str = "https://api.vk.com/method/";
const VERSION: &str = "5.131";
const WEB_VERSION: &str = "5.289";
const CLIENT_ID: &str = "2274003";
const CLIENT_SECRET: &str = "hHbZxrka2uZ6jB1inYsH";
const UA: &str = "VKAndroidApp/5.52-4543 (Android 5.1.1; SDK 22; x86_64; unknown Android SDK built for x86_64; en; 320x240)";
const PAGE: usize = 50;

static TRACK_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"vk\.(?:com|ru)/audio(-?\d+_\d+(?:_[0-9a-f]+)?)").unwrap());
static PL_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"vk\.(?:com|ru)/(?:music/(?:playlist|album)/|audio_playlist)(-?\d+_\d+(?:_[0-9a-f]+)?)")
        .unwrap()
});

pub struct VkService {
    prefs: Arc<JsonStore>,
    cursors: RwLock<HashMap<String, (String, String)>>,
    measured: RwLock<HashMap<String, u32>>,
}

impl VkService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("vk"),
            cursors: RwLock::new(HashMap::new()),
            measured: RwLock::new(HashMap::new()),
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
    fn domain(&self) -> String {
        self.prefs.string("auth.domain").unwrap_or_else(|| "vk.ru".into())
    }
    fn expired(&self) -> bool {
        self.prefs
            .i64("auth.expires")
            .map(|e| e < now_sec() + 60)
            .unwrap_or(false)
    }

    pub fn measured_kbps(&self, track_id: &str) -> Option<u32> {
        self.measured.read().get(track_id).copied()
    }

    pub async fn measure(&self, track: &Track) -> Option<u32> {
        if let Some(k) = self.measured_kbps(&track.id) {
            return Some(k);
        }
        let url = track
            .sources
            .first()?
            .url
            .as_deref()
            .filter(|u| !u.contains(".m3u8"))?;
        let resp = HTTP
            .get(url)
            .header("Range", "bytes=0-16383")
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
            .and_then(|n| n.parse().ok());
        let bytes = resp.bytes().await.ok()?;
        let avg = total
            .filter(|_| track.duration_ms > 0)
            .map(|t| (t * 8 / track.duration_ms as u64) as u32)
            .filter(|&k| (32..=400).contains(&k));
        let kbps = avg.or_else(|| frame_kbps(&bytes))?;
        self.measured.write().insert(track.id.clone(), kbps);
        Some(kbps)
    }

    async fn raw(&self, url: &str, params: &[(&str, String)], post: bool, web: bool) -> anyhow::Result<Value> {
        let mut req = if post { HTTP.post(url) } else { HTTP.get(url) };
        if web {
            let d = self.domain();
            req = req
                .header("Origin", format!("https://{d}"))
                .header("Referer", format!("https://{d}/"));
            if let Some(cookie) = self.prefs.string("auth.cookie") {
                req = req.header("Cookie", cookie);
            }
        } else {
            req = req.header("User-Agent", UA);
        }
        req = if post { req.form(params) } else { req.query(params) };
        let text = req.send().await?.text().await?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Обновляет краткоживущий веб-токен VK по сохранённым кукам сессии (как в Kotlin VkMurglar).
    async fn refresh_web(&self) -> anyhow::Result<()> {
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
                &[("version", "1".into()), ("app_id", "6287487".into())],
                true,
                true,
            )
            .await?;
        let data = &r["data"];
        let Some(token) = j_str(data, "access_token").filter(|s| !s.is_empty()) else {
            if j_str(&r, "error_info") == Some("unauthorized") {
                anyhow::bail!("VK: сессия сайта закончилась — войдите заново");
            }
            anyhow::bail!(
                "VK не выдал токен: {}",
                j_str(&r, "error_info").unwrap_or("ошибка авторизации")
            );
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
            if web && self.expired() {
                self.refresh_web().await?;
            }
            let token = self.token().ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
            let mut full = params.to_vec();
            full.push(("access_token", token));
            full.push(("v", if web { WEB_VERSION } else { VERSION }.into()));
            full.push(("lang", "ru".into()));
            full.push(("https", "1".into()));
            let r = self.raw(&format!("{host}{method}"), &full, true, web).await?;
            if let Some(e) = r.get("error") {
                let code = j_i64(e, "error_code").unwrap_or(0);
                // Веб-токен истёк раньше срока — обновляем по кукам и повторяем запрос
                if code == 5 && attempt == 0 && web && self.refresh_web().await.is_ok() {
                    continue;
                }
                if code == 5 {
                    anyhow::bail!("VK: вход устарел — войдите заново");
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
        let sources: Vec<AudioSource> = url
            .into_iter()
            .map(|u| {
                let c = if u.contains(".m3u8") {
                    StreamContainer::Hls
                } else {
                    StreamContainer::Progressive
                };
                AudioSource::new("mp3", Some(u), "mp3", 320, c)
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
            .or_else(|| if sources.is_empty() { Some("недоступен в VK".into()) } else { None });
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
            explicit: o.get("is_explicit").and_then(|v| v.as_bool()).unwrap_or(false),
            index_in_album: None,
            year: None,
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
        let photo = o.get("photo").or_else(|| j_objs(o.get("thumbs")).into_iter().next());
        let artists = j_objs(o.get("main_artists"));
        let is_album = !artists.is_empty();
        let kind = if is_album { NodeKind::Album } else { NodeKind::Playlist };
        let url = if is_album {
            format!("https://vk.com/music/album/{id}")
        } else {
            format!("https://vk.com/music/playlist/{id}")
        };
        let summary = if is_album {
            let names: Vec<&str> = artists.iter().filter_map(|a| j_str(a, "name")).collect();
            Some(names.join(", "))
        } else {
            j_str(o, "description").filter(|s| !s.is_empty()).map(str::to_string)
        };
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
            cursor: None,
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
        let big = photos.last().and_then(|p| j_str(p, "url")).map(str::to_string);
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
        let me = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
        let cat = self
            .api("catalog.getAudio", &[("owner_id", me), ("need_blocks", "0".into())])
            .await?;
        let sections = j_objs(cat.get("catalog").and_then(|c| c.get("sections")));
        let sid = sections
            .into_iter()
            .find(|s| j_str(s, "url").map(|u| u.contains(&format!("section={kind}"))).unwrap_or(false))
            .and_then(|s| j_str(s, "id"))
            .ok_or_else(|| anyhow::anyhow!("VK: нет раздела {kind}"))?;
        self.api("catalog.getSection", &[("section_id", sid.to_string())]).await
    }

    async fn catalog_tracks_from(&self, key: &str, page: Option<usize>, r: Value) -> Vec<Track> {
        let blocks: Vec<&Value> = if page.unwrap_or(0) == 0 {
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
        if let Some(b) = lists.iter().find(|b| j_str(b, "next_from").map(|s| !s.is_empty()).unwrap_or(false)) {
            if let (Some(bid), Some(nf)) = (j_str(b, "id"), j_str(b, "next_from")) {
                self.cursors.write().insert(key.to_string(), (bid.to_string(), nf.to_string()));
            }
        } else {
            self.cursors.write().remove(key);
        }
        let mut by_id: HashMap<String, &Value> = HashMap::new();
        for a in j_objs(r.get("audios")) {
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
            by_id.values().filter_map(|o| self.parse_track(o)).collect()
        } else {
            order
                .iter()
                .filter_map(|k| by_id.get(k).and_then(|o| self.parse_track(o)))
                .collect()
        }
    }

    async fn save_token(&self, token: &str, web: bool) -> anyhow::Result<LoginStep> {
        let host = if web {
            format!("https://api.{}/method/", self.domain())
        } else {
            API.to_string()
        };
        let r = self
            .raw(
                &format!("{host}users.get"),
                &[
                    ("access_token", token.to_string()),
                    ("v", VERSION.into()),
                    ("lang", "ru".into()),
                ],
                false,
                web,
            )
            .await?;
        if let Some(e) = r.get("error") {
            anyhow::bail!("VK: {}", j_str(e, "error_msg").unwrap_or("токен не подошёл"));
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
        self.prefs.put_str("auth.token", token);
        self.prefs.put_str("auth.uid", uid);
        self.prefs.put_str("auth.name", name);
        if web {
            self.prefs.put_str("auth.web", "1");
        } else {
            self.prefs.remove("auth.web");
            self.prefs.remove("auth.expires");
        }
        Ok(LoginStep::Success)
    }
}

fn frame_kbps(b: &[u8]) -> Option<u32> {
    let mut i = 0usize;
    if b.len() > 10 && &b[0..3] == b"ID3" {
        i = 10
            + (((b[6] as usize & 0x7f) << 21)
                | ((b[7] as usize & 0x7f) << 14)
                | ((b[8] as usize & 0x7f) << 7)
                | (b[9] as usize & 0x7f));
    }
    const TABLE: [u32; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    while i + 3 < b.len() {
        if b[i] == 0xff && (b[i + 1] & 0xe0) == 0xe0 {
            let idx = (b[i + 2] >> 4) as usize;
            if TABLE[idx] > 0 {
                return Some(TABLE[idx]);
            }
        }
        i += 1;
    }
    None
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

    fn login_descriptor(&self) -> Option<LoginDescriptor> {
        Some(LoginDescriptor {
            web_label: Some("Войти через Chromium"),
            web_url_hint: Some("https://vk.com/".into()),
            help_text: "Войдите в VK в отдельном окне Chromium. Melos подключит аккаунт автоматически.",
            variants: vec![
                CredentialVariant {
                    id: "password",
                    label: "Пароль",
                    fields: vec![
                        CredentialField { id: "login", label: "Телефон или почта", secure: false },
                        CredentialField { id: "password", label: "Пароль", secure: true },
                    ],
                },
                CredentialVariant {
                    id: "token",
                    label: "Токен",
                    fields: vec![CredentialField {
                        id: "token",
                        label: "Токен VK (официального приложения)",
                        secure: true,
                    }],
                },
            ],
        })
    }

    fn start_web_login(&self) -> BoxFut<'_, anyhow::Result<Option<String>>> {
        Box::pin(async move {
            let raw = crate::platform::chromium::login("https://vk.com/", crate::platform::chromium::Capture::Vk).await?;
            let session: Value = serde_json::from_str(&raw)?;
            let domain = session["domain"].as_str().ok_or_else(|| anyhow::anyhow!("VK не выдал сессию"))?;
            let cookie = session["cookie"].as_str().ok_or_else(|| anyhow::anyhow!("VK не выдал Cookie"))?;
            self.prefs.put_str("auth.domain", domain);
            self.prefs.put_str("auth.cookie", cookie);
            let result = async {
                let r = self.raw(&format!("https://login.{domain}/?act=web_token"),
                    &[("version", "1".into()), ("app_id", "6287487".into())], true, true).await?;
                let data = &r["data"];
                let token = j_str(data, "access_token").ok_or_else(|| anyhow::anyhow!("VK не выдал токен. Попробуйте войти заново"))?;
                self.save_token(token, true).await?;
                if let Some(expires) = j_i64(data, "expires") { self.prefs.put_i64("auth.expires", expires); }
                Ok(None)
            }.await;
            if result.is_err() { self.logout(); }
            result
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
                // Поддерживаем как голый токен, так и полную redirect-ссылку #access_token=...&...
                let tok = if let Some(idx) = raw.find("access_token=") {
                    let rest = &raw[idx + "access_token=".len()..];
                    rest.split('&').next().unwrap_or("").trim()
                } else {
                    raw.trim()
                };
                if tok.is_empty() {
                    anyhow::bail!("Пустой токен");
                }
                return self.save_token(tok, false).await;
            }
            let login = args.get("login").cloned().unwrap_or_default().trim().to_string();
            let password = args.get("password").cloned().unwrap_or_default();
            if login.is_empty() || password.is_empty() {
                anyhow::bail!("Введите телефон или почту и пароль");
            }
            let device = self.prefs.string("auth.device").unwrap_or_else(|| {
                let d: String = (0..16)
                    .map(|_| format!("{:x}", rand::thread_rng().gen_range(0..16)))
                    .collect();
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
            let r = self.raw("https://oauth.vk.com/token", &params, false, false).await?;
            if let Some(tok) = j_str(&r, "access_token") {
                return self.save_token(tok, false).await;
            }
            let mut keep = HashMap::new();
            keep.insert("login".into(), login);
            keep.insert("password".into(), password);
            match j_str(&r, "error") {
                Some("need_validation") => {
                    let sms = j_str(&r, "validation_type") == Some("2fa_sms");
                    if sms {
                        if let Some(sid) = j_str(&r, "validation_sid") {
                            let _ = self
                                .raw(
                                    &format!("{API}auth.validatePhone"),
                                    &[
                                        ("sid", sid.to_string()),
                                        ("api_id", CLIENT_ID.into()),
                                        ("v", VERSION.into()),
                                    ],
                                    false,
                                    false,
                                )
                                .await;
                        }
                    }
                    let label = if sms {
                        format!("Код из SMS на {}", j_str(&r, "phone_mask").unwrap_or("телефон"))
                    } else {
                        "Код из приложения-генератора или сообщения VK".into()
                    };
                    Ok(LoginStep::TwoFa { label, state: keep })
                }
                Some("need_captcha") => {
                    let img = j_str(&r, "captcha_img")
                        .ok_or_else(|| anyhow::anyhow!("VK просит капчу"))?
                        .to_string();
                    keep.insert("captcha_sid".into(), j_str_any(&r, "captcha_sid").unwrap_or_default());
                    Ok(LoginStep::Captcha { image_url: img, state: keep })
                }
                _ => anyhow::bail!(
                    "{}",
                    j_str(&r, "error_description")
                        .or_else(|| j_str(&r, "error"))
                        .unwrap_or("VK не пустил")
                ),
            }
        })
    }

    fn logout(&self) {
        for k in ["auth.token", "auth.uid", "auth.name", "auth.web", "auth.expires", "auth.domain", "auth.cookie"] {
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
            if let Some(id) = rest.strip_prefix("album-").or_else(|| rest.strip_prefix("playlist-")) {
                let (owner, pid, key) = Self::split_id(id);
                let mut params = vec![("owner_id", owner), ("playlist_id", pid)];
                if let Some(k) = key {
                    params.push(("access_key", k));
                }
                let r = self.api("audio.getPlaylistById", &params).await?;
                return self.parse_playlist_node(&r).ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                if let Some(id) = aid.strip_suffix("/tracks") {
                    return Ok(NodeItem::root("vk", &format!("artist-{id}/tracks"), "Треки", NodeKind::Directory, NodeKind::Track, true, false));
                }
                if let Some(id) = aid.strip_suffix("/albums") {
                    return Ok(NodeItem::root("vk", &format!("artist-{id}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false));
                }
                let r = self.api("catalog.getAudioArtist", &[("artist_id", aid.to_string()), ("need_blocks", "1".into())]).await?;
                return j_objs(r.get("artists")).into_iter().next().and_then(|o| self.parse_artist(o))
                    .ok_or_else(|| anyhow::anyhow!("Нет исполнителя"));
            }
            if let Some(tid) = rest.strip_prefix("track-") {
                if let Some(id) = tid.strip_suffix("/similar") {
                    return Ok(NodeItem::root("vk", &format!("track-{id}/similar"), "Похожие треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                let t = self.get_tracks_by_media_ids(&[build_media_id("vk", tid)]).await?.into_iter().next()
                    .ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
                return Ok(NodeItem::from_track(t));
            }
            if let Some(n) = self.root_nodes().into_iter().find(|n| n.path == path || n.id == rest) {
                return Ok(n);
            }
            anyhow::bail!("Раздел {path} не найден")
        })
    }

    fn get_node_content(&self, path: &str, page: Option<usize>) -> BoxFut<'_, anyhow::Result<Vec<NodeItem>>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("vk/").unwrap_or(&path);
            let p = page.unwrap_or(0);
            let offset = (p * PAGE).to_string();
            let count = PAGE.to_string();

            if rest == "myTracks" {
                let me = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в VK"))?;
                if let Ok(r) = self.api("audio.get", &[("owner_id", me), ("count", count), ("offset", offset)]).await {
                    let list = j_objs(r.get("items").or(Some(&r)));
                    return Ok(list.into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
                }
                let r = if p == 0 {
                    self.section("all").await?
                } else {
                    let Some((bid, from)) = self.cursors.read().get("my").cloned() else { return Ok(Vec::new()); };
                    self.api("catalog.getBlockItems", &[("block_id", bid), ("start_from", from)]).await?
                };
                return Ok(self.catalog_tracks_from("my", page, r).await.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "recommendations" {
                let r = if p == 0 {
                    self.section("general").await?
                } else {
                    let Some((bid, from)) = self.cursors.read().get("general").cloned() else { return Ok(Vec::new()); };
                    self.api("catalog.getBlockItems", &[("block_id", bid), ("start_from", from)]).await?
                };
                return Ok(self.catalog_tracks_from("general", page, r).await.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "myPlaylists" {
                let sec = self.section("all").await?;
                return Ok(j_objs(sec.get("playlists")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect());
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                return match kind_key {
                    "searchTracks" => {
                        let key = format!("search:{q}");
                        let r = if p == 0 {
                            self.api("catalog.getAudioSearch", &[("query", q), ("need_blocks", "1".into())]).await?
                        } else {
                            let Some((bid, from)) = self.cursors.read().get(&key).cloned() else { return Ok(Vec::new()); };
                            self.api("catalog.getBlockItems", &[("block_id", bid), ("start_from", from)]).await?
                        };
                        Ok(self
                            .catalog_tracks_from(&key, page, r)
                            .await
                            .into_iter()
                            .filter(|t| !t.is_partial())
                            .map(NodeItem::from_track)
                            .collect())
                    }
                    "searchAlbums" => {
                        let r = self.api("audio.searchAlbums", &[("q", q), ("count", count), ("offset", offset)]).await?;
                        Ok(j_objs(r.get("items").or(Some(&r))).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect())
                    }
                    "searchPlaylists" => {
                        let r = self.api("audio.searchPlaylists", &[("q", q), ("count", count), ("offset", offset)]).await?;
                        Ok(j_objs(r.get("items").or(Some(&r))).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect())
                    }
                    "searchArtists" => {
                        let r = self.api("audio.searchArtists", &[("q", q), ("count", count), ("offset", offset)]).await?;
                        Ok(j_objs(r.get("items")).into_iter().filter_map(|o| self.parse_artist(o)).collect())
                    }
                    _ => Ok(Vec::new()),
                };
            }
            if let Some(id) = rest.strip_prefix("album-").or_else(|| rest.strip_prefix("playlist-")) {
                let (owner, pid, key) = Self::split_id(id);
                let mut params = vec![("owner_id", owner), ("playlist_id", pid), ("count", "500".into())];
                if let Some(k) = key {
                    params.push(("access_key", k));
                }
                let r = self.api("audio.get", &params).await?;
                return Ok(j_objs(r.get("items").or(Some(&r))).into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
            }
            if let Some(tid) = rest.strip_prefix("track-").and_then(|s| s.strip_suffix("/similar")) {
                let (o, a, _) = Self::split_id(tid);
                let r = self.api("audio.getRecommendations", &[("target_audio", format!("{o}_{a}")), ("count", "50".into())]).await?;
                return Ok(j_objs(r.get("items").or(Some(&r))).into_iter().filter_map(|x| self.parse_track(x)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/tracks")) {
                let r = self.api("audio.getAudiosByArtist", &[("artist_id", aid.to_string()), ("count", count), ("offset", offset)]).await?;
                return Ok(j_objs(r.get("items").or(Some(&r))).into_iter().filter_map(|x| self.parse_track(x)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/albums")) {
                let r = self.api("catalog.getAudioArtist", &[("artist_id", aid.to_string()), ("need_blocks", "1".into())]).await?;
                return Ok(j_objs(r.get("playlists")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(vec![
                    NodeItem::root("vk", &format!("artist-{aid}/tracks"), "Треки", NodeKind::Directory, NodeKind::Track, true, false),
                    NodeItem::root("vk", &format!("artist-{aid}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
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
        }
        out
    }

    fn can_handle_url(&self, url: &str) -> bool {
        TRACK_URL_RE.is_match(url) || PL_URL_RE.is_match(url)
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
            anyhow::bail!("Ссылка VK не распознана")
        })
    }

    fn get_tracks_by_media_ids(&self, media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: Vec<String> = media_ids.iter().map(|m| parse_media_id(m).1.to_string()).collect();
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
                let r = self.api("audio.getById", &[("audios", chunk.join(","))]).await?;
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
            for p in 0..10 {
                let items = self.get_node_content("vk/myTracks", Some(p)).await?;
                if items.is_empty() {
                    break;
                }
                for it in items {
                    if let Some(t) = it.track {
                        all.push(t);
                    }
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
                self.api("audio.delete", &[("owner_id", owner), ("audio_id", aid)]).await?;
            }
            Ok(())
        })
    }

    fn resolve_best_source(&self, track: &Track, _for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            let mut api_err: Option<anyhow::Error> = None;
            // Обновляем ссылку через audio.getById (ссылки VK CDN протухают через несколько часов / при смене IP)
            if self.is_logged() {
                match self.get_tracks_by_media_ids(&[track.media_id.clone()]).await {
                    Ok(fresh) => {
                        if let Some(src) = fresh
                            .into_iter()
                            .next()
                            .and_then(|t| t.sources.into_iter().next())
                        {
                            if src.url.as_deref().map_or(false, |u| !u.is_empty()) {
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
                .filter(|s| s.url.as_deref().map_or(false, |u| !u.is_empty()))
                .cloned()
            {
                let auth_expired = api_err
                    .as_ref()
                    .map_or(false, |e| e.to_string().contains("войдите заново"));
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

    fn resolve_fallback_source(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            if !self.is_logged() {
                return Ok(None);
            }
            if self.is_web() {
                let _ = self.refresh_web().await;
            }
            let fresh = self.get_tracks_by_media_ids(&[track.media_id.clone()]).await?;
            Ok(fresh
                .into_iter()
                .next()
                .and_then(|t| t.sources.into_iter().next())
                .filter(|s| s.url.as_deref().map_or(false, |u| !u.is_empty())))
        })
    }
}
