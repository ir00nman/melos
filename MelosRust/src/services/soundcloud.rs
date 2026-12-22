use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, NamedPath, NodeItem, NodeKind, StreamContainer,
    Track,
};
use crate::core::{JsonStore, HTTP_STATELESS};
use crate::services::{
    j_bool, j_i64, j_objs, j_str, prefs_for, BoxFut, CredentialField, CredentialVariant,
    LoginDescriptor, LoginStep, MusicService, RadioUpdate,
};
use base64::Engine;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use rand::{Rng, RngCore};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

const API: &str = "https://api-v2.soundcloud.com";
const SECURE: &str = "https://secure.soundcloud.com";
const REDIRECT: &str = "https://soundcloud.com/signin/callback";
const APP_ID: u32 = 46941;
const PAGE: usize = 30;

static API_CLIENT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#""apiClient":\{"id":"([a-zA-Z0-9]{32})""#).unwrap());
static SCRIPT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"<script[^>]+src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)""#).unwrap()
});
static JS_CID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"client_id\s*[:=]\s*"([a-zA-Z0-9]{32})""#).unwrap());
static PRESET_KBPS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"_(\d+)k").unwrap());
static CODE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[?&]code=([^&#\s]+)").unwrap());
static OAUTH_COOKIE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?:^|[;\s'"])oauth_token=([^;\s'"&]+)"#).unwrap());

pub struct SoundCloudService {
    prefs: Arc<JsonStore>,
    cached_client: RwLock<Option<String>>,
    radio_seen: RwLock<HashMap<String, HashSet<String>>>,
    next_hrefs: RwLock<HashMap<String, String>>,
    client_lock: AsyncMutex<()>,
    refresh_lock: AsyncMutex<()>,
}

impl SoundCloudService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("sc"),
            cached_client: RwLock::new(None),
            radio_seen: RwLock::new(HashMap::new()),
            next_hrefs: RwLock::new(HashMap::new()),
            client_lock: AsyncMutex::new(()),
            refresh_lock: AsyncMutex::new(()),
        }
    }

    fn token(&self) -> Option<String> {
        self.prefs.string("auth.token").filter(|s| !s.is_empty())
    }
    fn uid(&self) -> Option<String> {
        self.prefs.string("auth.uid").filter(|s| !s.is_empty())
    }

    async fn client_id(&self, force: bool) -> anyhow::Result<String> {
        if !force {
            if let Some(c) = self.cached_client.read().clone() {
                return Ok(c);
            }
            if let Some(c) = self
                .prefs
                .string("client_id.v2")
                .filter(|s| !s.is_empty())
            {
                *self.cached_client.write() = Some(c.clone());
                return Ok(c);
            }
        }
        let _guard = self.client_lock.lock().await;
        if !force {
            if let Some(c) = self.cached_client.read().clone() {
                return Ok(c);
            }
        }
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let resp = HTTP_STATELESS
            .get("https://soundcloud.com/")
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("SoundCloud HTTP {}", resp.status().as_u16());
        }
        let home = resp.text().await?;
        if let Some(c) = API_CLIENT_RE.captures(&home) {
            let cid = c[1].to_string();
            self.prefs.put_str("client_id.v2", cid.clone());
            *self.cached_client.write() = Some(cid.clone());
            return Ok(cid);
        }
        // Берём последние 10 JS-бандлов (обычно client_id в одном из последних) и сканируем параллельно батчами по 4 с таймаутом 6 с
        let all_scripts: Vec<String> = SCRIPT_RE
            .captures_iter(&home)
            .map(|c| c[1].to_string())
            .collect();
        let scripts: Vec<String> = all_scripts.into_iter().rev().take(10).collect();
        for batch in scripts.chunks(4) {
            let futs = batch.iter().map(|src| async move {
                let resp = HTTP_STATELESS
                    .get(src)
                    .timeout(std::time::Duration::from_secs(6))
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let js = resp.text().await.ok()?;
                JS_CID_RE.captures(&js).map(|c| c[1].to_string())
            });
            let results = futures_util::future::join_all(futs).await;
            if let Some(cid) = results.into_iter().flatten().next() {
                self.prefs.put_str("client_id.v2", cid.clone());
                *self.cached_client.write() = Some(cid.clone());
                return Ok(cid);
            }
        }
        anyhow::bail!("Не удалось получить client_id SoundCloud")
    }

    async fn auth_url(&self) -> anyhow::Result<String> {
        let (ver_bytes, nonce_bytes, device) = {
            let mut rng = rand::thread_rng();
            let mut vb = [0u8; 48];
            let mut nb = [0u8; 24];
            rng.fill_bytes(&mut vb);
            rng.fill_bytes(&mut nb);
            let dev = self.prefs.string("device_id").unwrap_or_else(|| {
                let d = (0..4)
                    .map(|_| format!("{:06}", rng.gen_range(0..1_000_000)))
                    .collect::<Vec<_>>()
                    .join("-");
                self.prefs.put_str("device_id", d.clone());
                d
            });
            (vb, nb, dev)
        };
        let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(ver_bytes);
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(nonce_bytes);
        let cid = self.client_id(true).await?;
        let state = base64::engine::general_purpose::STANDARD
            .encode(format!(r#"{{"client_id":"{cid}","nonce":"{nonce}"}}"#));
        self.prefs.put_str("auth.pkce", verifier);
        Ok(format!(
            "{SECURE}/web-auth?client_id={cid}&device_id={device}&theme=dark&ui_evo=true&app_id={APP_ID}&tracking=local&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
            urlencoding::encode(REDIRECT),
            urlencoding::encode(&state),
            urlencoding::encode(&challenge),
        ))
    }

    async fn exchange_code(&self, code: &str) -> anyhow::Result<String> {
        let verifier = self
            .prefs
            .string("auth.pkce")
            .ok_or_else(|| anyhow::anyhow!("Сначала нажмите «Открыть вход в браузере»"))?;
        for attempt in 0..2 {
            let cid = self.client_id(attempt > 0).await?;
            let resp = HTTP_STATELESS
                .post(format!("{SECURE}/oauth/token?grant_type=authorization_code"))
                .form(&[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("code_verifier", verifier.as_str()),
                    ("redirect_uri", REDIRECT),
                    ("client_id", cid.as_str()),
                ])
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                if attempt == 0 && (status.as_u16() == 401 || status.as_u16() == 403) {
                    continue;
                }
                anyhow::bail!("SoundCloud отклонил код входа (HTTP {})", status.as_u16());
            }
            let val: Value = serde_json::from_str(&text)
                .map_err(|_| anyhow::anyhow!("SoundCloud вернул некорректный ответ при входе"))?;
            if let Some(rt) = j_str(&val, "refresh_token") {
                self.prefs.put_str("auth.refresh", rt);
            }
            self.prefs.remove("auth.pkce");
            return j_str(&val, "access_token")
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("SoundCloud не выдал токен"));
        }
        anyhow::bail!("SoundCloud не выдал токен")
    }

    async fn refresh_token(&self, expected_old_token: Option<&str>) -> bool {
        let _guard = self.refresh_lock.lock().await;
        // Если другой запрос уже успел обновить токен пока мы ждали мьютекс — сразу возвращаем true
        if let Some(old) = expected_old_token {
            if self.token().as_deref() != Some(old) && self.token().is_some() {
                return true;
            }
        }
        let Some(rt) = self.prefs.string("auth.refresh") else {
            return false;
        };
        for attempt in 0..2 {
            let Ok(cid) = self.client_id(attempt > 0).await else {
                return false;
            };
            let Ok(resp) = HTTP_STATELESS
                .post(format!("{SECURE}/oauth/token?grant_type=refresh_token"))
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", rt.as_str()),
                    ("client_id", cid.as_str()),
                ])
                .send()
                .await
            else {
                return false;
            };
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                if status.as_u16() == 400 && text.contains("invalid_grant") {
                    self.prefs.remove("auth.refresh");
                    return false;
                }
                if attempt == 0 && status.as_u16() == 403 {
                    continue;
                }
                return false;
            }
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                return false;
            };
            if let Some(t) = j_str(&val, "access_token") {
                self.prefs.put_str("auth.token", t);
                if let Some(nrt) = j_str(&val, "refresh_token") {
                    self.prefs.put_str("auth.refresh", nrt);
                }
                return true;
            }
        }
        false
    }

    fn replace_client_id_param(raw_url: &str, cid: &str) -> String {
        let Ok(mut parsed) = url::Url::parse(raw_url) else {
            return raw_url.to_string();
        };
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != "client_id")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        {
            let mut q = parsed.query_pairs_mut();
            q.clear();
            for (k, v) in pairs {
                q.append_pair(&k, &v);
            }
            q.append_pair("client_id", cid);
        }
        parsed.into()
    }

    async fn api(&self, path: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let base_url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{API}{path}")
        };
        let mut force_cid = false;
        let mut tried_refresh = false;
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..3 {
            let cid = self.client_id(force_cid).await?;
            force_cid = false;
            let req_url = Self::replace_client_id_param(&base_url, &cid);
            let tok = self.token();
            let mut req = HTTP_STATELESS.get(&req_url).query(params);
            if let Some(ref t) = tok {
                req = req.header("Authorization", format!("OAuth {t}"));
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = Some(e.into());
                    if attempt < 2 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                    break;
                }
            };
            let code = resp.status().as_u16();
            if resp.status().is_success() {
                return Ok(resp.json().await?);
            }
            if attempt < 2 && (code == 429 || code >= 500) {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                continue;
            }
            if attempt < 2 && code == 401 {
                if self.is_logged() && !tried_refresh {
                    tried_refresh = true;
                    if self.refresh_token(tok.as_deref()).await {
                        continue;
                    }
                    // Если refresh не удался — возможно устарел client_id (или сама сессия)
                    force_cid = true;
                    continue;
                }
                if !self.is_logged() {
                    force_cid = true;
                    continue;
                }
                anyhow::bail!("SoundCloud: сессия устарела — войдите заново");
            }
            if attempt < 2 && code == 403 {
                force_cid = true;
                continue;
            }
            anyhow::bail!("SoundCloud HTTP {code}");
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("SoundCloud request failed")))
    }

    async fn resolve_from_sources(
        &self,
        sources: &[AudioSource],
        for_download: bool,
        prefer_alternate: bool,
    ) -> anyhow::Result<AudioSource> {
        let allow_opus = !for_download && crate::audio::engine::vlc_available();
        let max_kbps = if for_download {
            100_000
        } else {
            crate::audio::player::PLAYER.quality().max_kbps()
        };
        let mut cands: Vec<AudioSource> = sources
            .iter()
            .filter(|s| s.url.as_deref().is_some_and(|u| !u.is_empty()))
            .filter(|s| allow_opus || s.ext != "opus")
            .cloned()
            .collect();
        if cands.is_empty() && !for_download {
            cands = sources
                .iter()
                .filter(|s| s.url.as_deref().is_some_and(|u| !u.is_empty()))
                .cloned()
                .collect();
        }
        cands.sort_by_key(|s| {
            let over = if s.bitrate_kbps <= max_kbps { 0 } else { 1 };
            let p_ord = if s.container == StreamContainer::Progressive {
                0
            } else {
                1
            };
            let abr_ord = if s.id.contains("abr") { 2 } else { 0 };
            let e_ord = match s.ext.as_str() {
                "mp3" => 0,
                "m4a" | "aac" => 1,
                _ => 2,
            };
            (abr_ord, over, p_ord, std::cmp::Reverse(s.bitrate_kbps), e_ord)
        });
        if prefer_alternate && cands.len() > 1 {
            cands.rotate_left(1);
        }
        let mut last_err: Option<anyhow::Error> = None;
        for src in cands {
            let Some(url) = src.url.clone() else {
                continue;
            };
            match self.api(&url, &[]).await {
                Ok(r) => {
                    if let Some(stream) = j_str(&r, "url").filter(|s| !s.trim().is_empty()) {
                        return Ok(src.with_url(stream.to_string()));
                    }
                    last_err = Some(anyhow::anyhow!("SoundCloud не отдал поток"));
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Нет ссылки на поток SoundCloud")))
    }

    async fn fetch_fresh_track_sources(&self, track_id: &str) -> anyhow::Result<Vec<AudioSource>> {
        let val = self.api(&format!("/tracks/{track_id}"), &[]).await?;
        let fresh = self
            .parse_track(&val)
            .ok_or_else(|| anyhow::anyhow!("Трек SoundCloud недоступен"))?;
        Ok(fresh.sources)
    }

    fn art(url: Option<&str>, size: &str) -> Option<String> {
        url.map(|u| u.replace("-large.", &format!("-{size}.")))
    }

    fn save_next_href(&self, ns: &str, page: usize, r: &Value) {
        let mut map = self.next_hrefs.write();
        if page == 0 {
            let pref = format!("{ns}:");
            map.retain(|k, _| !k.starts_with(&pref));
        }
        if map.len() > 64 {
            map.clear();
        }
        if let Some(nh) = j_str(r, "next_href").filter(|s| !s.trim().is_empty()) {
            map.insert(format!("{ns}:{}", page + 1), nh.to_string());
        }
    }

    fn parse_track(&self, o: &Value) -> Option<Track> {
        let id = j_i64(o, "id")?.to_string();
        let mut title = j_str(o, "title")?.to_string();
        let user = o.get("user");
        let uploader = user.and_then(|u| j_str(u, "username")).unwrap_or("");
        let mut artist = o
            .get("publisher_metadata")
            .and_then(|m| j_str(m, "artist"))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        if artist.is_none() {
            if let Some((left, right)) = title.split_once(" - ") {
                let left = left.trim().to_string();
                let right = right.trim().to_string();
                if !uploader.is_empty() && right.eq_ignore_ascii_case(uploader) {
                    artist = Some(right);
                    title = left;
                } else {
                    artist = Some(left);
                    title = right;
                }
            }
        }
        let artist = artist.unwrap_or_else(|| {
            if uploader.is_empty() {
                "?".into()
            } else {
                uploader.to_string()
            }
        });
        let auth = j_str(o, "track_authorization");
        let plain: Vec<&Value> = j_objs(o.get("media").and_then(|m| m.get("transcodings")))
            .into_iter()
            .filter(|t| {
                t.get("format")
                    .and_then(|f| j_str(f, "protocol"))
                    .map(|p| !p.contains("encrypted"))
                    .unwrap_or(false)
            })
            .collect();
        let full: Vec<&Value> = plain
            .iter()
            .copied()
            .filter(|t| !j_bool(t, "snipped"))
            .collect();
        let preview = full.is_empty();
        let list = if preview { plain } else { full };
        let mut sources: Vec<AudioSource> = list
            .into_iter()
            .filter_map(|t| parse_transcoding(t, auth))
            .collect();
        sources.sort_by_key(|s| {
            let abr_ord = if s.id.contains("abr") { 2 } else { 0 };
            let p_ord = if s.container == StreamContainer::Progressive {
                0
            } else {
                1
            };
            let e_ord = match s.ext.as_str() {
                "mp3" => 0,
                "m4a" | "aac" => 1,
                _ => 2,
            };
            (abr_ord, p_ord, std::cmp::Reverse(s.bitrate_kbps), e_ord)
        });
        let artwork = j_str(o, "artwork_url").or_else(|| user.and_then(|u| j_str(u, "avatar_url")));
        let snipped = j_str(o, "policy") == Some("SNIP") || (preview && !sources.is_empty());
        let mut extra = HashMap::new();
        if sources.is_empty() || snipped {
            extra.insert("partial".into(), "1".into());
        }
        let subtitle = if sources.is_empty() {
            Some("защищён DRM — не играет".into())
        } else if snipped {
            Some("отрывок 30 с — целиком по подписке Go+".into())
        } else {
            None
        };
        let dur = if snipped {
            j_i64(o, "full_duration")
                .filter(|&d| d > 0)
                .or_else(|| j_i64(o, "duration").filter(|&d| d > 0))
                .unwrap_or(0)
        } else {
            j_i64(o, "duration")
                .filter(|&d| d > 0)
                .or_else(|| j_i64(o, "full_duration"))
                .unwrap_or(0)
        };
        Some(Track {
            id: id.clone(),
            service_id: "sc".into(),
            media_id: build_media_id("sc", &id),
            node_path: format!("sc/track-{id}"),
            title,
            subtitle,
            artist_ids: user
                .and_then(|u| j_i64(u, "id"))
                .map(|x| vec![x.to_string()])
                .unwrap_or_default(),
            artist_names: vec![artist],
            duration_ms: dur,
            sources,
            album_id: None,
            album_name: None,
            small_cover_url: Self::art(artwork, "t200x200"),
            big_cover_url: Self::art(artwork, "t500x500"),
            service_url: j_str(o, "permalink_url").map(str::to_string),
            genre: j_str(o, "genre")
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            explicit: false,
            index_in_album: None,
            year: j_str(o, "release_date")
                .or_else(|| j_str(o, "created_at"))
                .and_then(|s| s.get(..4)?.parse().ok()),
            gain_db: None,
            peak: None,
            extra,
        })
    }

    fn parse_playlist_node(&self, o: &Value) -> Option<NodeItem> {
        let id = j_i64(o, "id")?.to_string();
        let user = o.get("user");
        let artwork = j_str(o, "artwork_url")
            .or_else(|| {
                j_objs(o.get("tracks"))
                    .first()
                    .and_then(|t| j_str(t, "artwork_url"))
            })
            .or_else(|| user.and_then(|u| j_str(u, "avatar_url")));
        let is_album = j_bool(o, "is_album");
        let secret = j_str(o, "secret_token").filter(|s| !s.is_empty());
        let path_id = match secret {
            Some(sec) => format!("{id}~{sec}"),
            None => id.clone(),
        };
        let permalink = j_str(o, "permalink_url").map(|base| {
            if let Some(sec) = secret.filter(|s| !base.contains(*s)) {
                format!("{}/{sec}", base.trim_end_matches('/'))
            } else {
                base.to_string()
            }
        });
        Some(NodeItem {
            id,
            service_id: "sc".into(),
            path: format!(
                "sc/{}-{path_id}",
                if is_album { "album" } else { "playlist" }
            ),
            name: j_str(o, "title").unwrap_or("?").to_string(),
            summary: user
                .and_then(|u| j_str(u, "username"))
                .map(str::to_string),
            kind: if is_album {
                NodeKind::Album
            } else {
                NodeKind::Playlist
            },
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: Self::art(artwork, "t200x200"),
            big_cover_url: Self::art(artwork, "t500x500"),
            service_url: permalink,
            cursor: None,
            track: None,
        })
    }

    fn parse_artist(&self, o: &Value) -> Option<NodeItem> {
        let id = j_i64(o, "id")?.to_string();
        let avatar = j_str(o, "avatar_url");
        Some(NodeItem {
            id: id.clone(),
            service_id: "sc".into(),
            path: format!("sc/artist-{id}"),
            name: j_str(o, "username").unwrap_or("?").to_string(),
            summary: None,
            kind: NodeKind::Artist,
            content_kind: NodeKind::Directory,
            pageable: false,
            searchable: false,
            small_cover_url: Self::art(avatar, "t200x200"),
            big_cover_url: Self::art(avatar, "t500x500"),
            service_url: j_str(o, "permalink_url").map(str::to_string),
            cursor: None,
            track: None,
        })
    }

    async fn get_tracks(&self, ids: &[String]) -> anyhow::Result<Vec<Track>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(50) {
            let r = self.api("/tracks", &[("ids", chunk.join(","))]).await?;
            let by_id: HashMap<String, Track> = j_objs(Some(&r))
                .into_iter()
                .filter_map(|o| self.parse_track(o))
                .map(|t| (t.id.clone(), t))
                .collect();
            for id in chunk {
                if let Some(t) = by_id.get(id) {
                    out.push(t.clone());
                }
            }
        }
        Ok(out)
    }

    fn split_playlist_id(raw: &str) -> (&str, Option<&str>) {
        match raw.split_once('~') {
            Some((id, sec)) if !sec.is_empty() => (id, Some(sec)),
            _ => (raw, None),
        }
    }
}

/// Разбирает один объект transcoding из SoundCloud API (отделяя `audio/mpegurl` от `audio/mpeg`).
fn parse_transcoding(t: &Value, auth: Option<&str>) -> Option<AudioSource> {
    let url = j_str(t, "url")?;
    let fmt = t.get("format")?;
    let proto = j_str(fmt, "protocol")?;
    let mime = j_str(fmt, "mime_type").unwrap_or("");
    let preset = j_str(t, "preset").unwrap_or("");
    let is_abr_playlist = mime.contains("mpegurl") || preset.starts_with("abr");
    let ext = if is_abr_playlist || mime.contains("mp4") || mime.contains("aac") {
        "m4a"
    } else if mime.contains("opus") || mime.contains("ogg") {
        "opus"
    } else {
        "mp3"
    };
    let kbps = PRESET_KBPS_RE
        .captures(preset)
        .and_then(|c| c[1].parse::<u32>().ok())
        .unwrap_or(if ext == "opus" {
            64
        } else if is_abr_playlist {
            160
        } else {
            128
        });
    let container = if proto.contains("hls") || is_abr_playlist {
        StreamContainer::Hls
    } else {
        StreamContainer::Progressive
    };
    let full_url = match auth {
        Some(a) => {
            let sep = if url.contains('?') { '&' } else { '?' };
            format!("{url}{sep}track_authorization={a}")
        }
        None => url.to_string(),
    };
    let id = if is_abr_playlist {
        format!("{proto}_abr_{ext}")
    } else {
        format!("{proto}_{ext}")
    };
    Some(AudioSource::new(id, Some(full_url), ext, kbps, container))
}

fn extract_sc_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(c) = OAUTH_COOKIE_RE.captures(trimmed) {
        let v = c[1].trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    let clean = trimmed
        .strip_prefix("Authorization:")
        .or_else(|| trimmed.strip_prefix("authorization:"))
        .unwrap_or(trimmed)
        .trim()
        .trim_start_matches("OAuth ")
        .trim()
        .to_string();
    (!clean.is_empty()).then_some(clean)
}

impl MusicService for SoundCloudService {
    fn id(&self) -> &'static str {
        "sc"
    }
    fn name(&self) -> &'static str {
        "SoundCloud"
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
            web_label: Some("Открыть вход в браузере"),
            secondary_web_label: None,
            uses_device_auth: false,
            help_text: "Поиск и воспроизведение работают без входа. Для лайков и ленты войдите в браузере и вставьте ссылку после редиректа или значение cookie oauth_token.",
            variants: vec![CredentialVariant {
                id: "token",
                label: "Токен / ссылка",
                fields: vec![CredentialField {
                    id: "token",
                    label: "Ссылка callback?code=..., oauth_token или токен",
                    secure: true,
                }],
            }],
        })
    }

    fn external_login_url(&self) -> BoxFut<'_, anyhow::Result<String>> {
        Box::pin(async move { self.auth_url().await })
    }

    fn credentials_login(
        &self,
        _variant_id: &str,
        args: HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<LoginStep>> {
        Box::pin(async move {
            let raw = args.get("token").cloned().unwrap_or_default();
            let tok = if let Some(c) = CODE_RE.captures(&raw) {
                let code = urlencoding::decode(&c[1]).unwrap_or_default().to_string();
                self.exchange_code(&code).await?
            } else {
                extract_sc_token(&raw).ok_or_else(|| anyhow::anyhow!("Пустой токен"))?
            };
            for attempt in 0..2 {
                let cid = self.client_id(attempt > 0).await?;
                let resp = HTTP_STATELESS
                    .get(format!("{API}/me"))
                    .query(&[("client_id", cid.as_str())])
                    .header("Authorization", format!("OAuth {tok}"))
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    if attempt == 0 && resp.status().as_u16() == 403 {
                        continue;
                    }
                    anyhow::bail!(
                        "Токен SoundCloud не подошёл (HTTP {})",
                        resp.status().as_u16()
                    );
                }
                let me: Value = resp.json().await?;
                let uid = j_i64(&me, "id")
                    .map(|x| x.to_string())
                    .ok_or_else(|| anyhow::anyhow!("Токен не подошёл"))?;
                let name = j_str(&me, "username").unwrap_or("").to_string();
                self.prefs.put_str("auth.token", tok);
                self.prefs.put_str("auth.uid", uid);
                self.prefs.put_str("auth.name", name);
                return Ok(LoginStep::Success);
            }
            anyhow::bail!("Токен SoundCloud не подошёл")
        })
    }

    fn logout(&self) {
        self.radio_seen.write().clear();
        self.next_hrefs.write().clear();
        for k in [
            "auth.token",
            "auth.uid",
            "auth.name",
            "auth.refresh",
            "auth.pkce",
        ] {
            self.prefs.remove(k);
        }
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        let mut out = Vec::new();
        if self.is_logged() {
            out.extend([
                NodeItem::root("sc", "stream", "Лента", NodeKind::Directory, NodeKind::Track, true, false),
                NodeItem::root("sc", "myTracks", "Лайки", NodeKind::Directory, NodeKind::Track, true, false),
                NodeItem::root("sc", "myPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, false, false),
            ]);
        }
        out.extend([
            NodeItem::root("sc", "searchTracks", "Треки", NodeKind::Directory, NodeKind::Track, true, true),
            NodeItem::root("sc", "searchAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, true, true),
            NodeItem::root("sc", "searchArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, true, true),
            NodeItem::root("sc", "searchPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, true, true),
        ]);
        out
    }

    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("sc/").unwrap_or(&path);
            if let Some(raw_id) = rest
                .strip_prefix("album-")
                .or_else(|| rest.strip_prefix("playlist-"))
            {
                let (id, secret) = Self::split_playlist_id(raw_id);
                let mut params = vec![("representation", "full".into())];
                if let Some(sec) = secret {
                    params.push(("secret_token", sec.to_string()));
                }
                let r = self.api(&format!("/playlists/{id}"), &params).await?;
                return self
                    .parse_playlist_node(&r)
                    .ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                if let Some(id) = aid.strip_suffix("/popular") {
                    return Ok(NodeItem::root("sc", &format!("artist-{id}/popular"), "Популярные треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                if let Some(id) = aid.strip_suffix("/tracks") {
                    return Ok(NodeItem::root("sc", &format!("artist-{id}/tracks"), "Треки", NodeKind::Directory, NodeKind::Track, true, false));
                }
                if let Some(id) = aid.strip_suffix("/albums") {
                    return Ok(NodeItem::root("sc", &format!("artist-{id}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false));
                }
                if let Some(id) = aid.strip_suffix("/playlists") {
                    return Ok(NodeItem::root("sc", &format!("artist-{id}/playlists"), "Плейлисты", NodeKind::Directory, NodeKind::Playlist, false, false));
                }
                let r = self.api(&format!("/users/{aid}"), &[]).await?;
                return self
                    .parse_artist(&r)
                    .ok_or_else(|| anyhow::anyhow!("Нет исполнителя"));
            }
            if let Some(tid) = rest.strip_prefix("radio-") {
                let r = self.api(&format!("/tracks/{tid}"), &[]).await?;
                let seed = self
                    .parse_track(&r)
                    .ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
                return Ok(NodeItem {
                    id: seed.id.clone(),
                    service_id: "sc".into(),
                    path: format!("sc/radio-{}", seed.id),
                    name: format!("Волна: {}", seed.title),
                    summary: Some(seed.artists_str()),
                    kind: NodeKind::Radio,
                    content_kind: NodeKind::Track,
                    pageable: true,
                    searchable: false,
                    small_cover_url: seed.small_cover_url,
                    big_cover_url: seed.big_cover_url,
                    service_url: seed.service_url,
                    cursor: None,
                    track: None,
                });
            }
            if let Some(tid) = rest.strip_prefix("track-") {
                if let Some(id) = tid.strip_suffix("/similar") {
                    return Ok(NodeItem::root("sc", &format!("track-{id}/similar"), "Похожие треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                let r = self.api(&format!("/tracks/{tid}"), &[]).await?;
                let t = self
                    .parse_track(&r)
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
            let rest = path.strip_prefix("sc/").unwrap_or(&path);
            let p = page.unwrap_or(0);

            if rest == "stream" {
                let r = if p == 0 {
                    self.api("/stream", &[("limit", "50".into())]).await?
                } else {
                    let Some(nh) = self.next_hrefs.read().get(&format!("stream:{p}")).cloned()
                    else {
                        return Ok(Vec::new());
                    };
                    self.api(&nh, &[]).await?
                };
                self.save_next_href("stream", p, &r);
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if rest == "myTracks" {
                let uid = self
                    .uid()
                    .ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
                let r = if p == 0 {
                    self.api(
                        &format!("/users/{uid}/track_likes"),
                        &[("limit", "100".into()), ("linked_partitioning", "1".into())],
                    )
                    .await?
                } else {
                    let Some(nh) = self.next_hrefs.read().get(&format!("myTracks:{p}")).cloned()
                    else {
                        return Ok(Vec::new());
                    };
                    self.api(&nh, &[]).await?
                };
                self.save_next_href("myTracks", p, &r);
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if rest == "myPlaylists" {
                let uid = self
                    .uid()
                    .ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                // Сначала собственные плейлисты пользователя
                if let Ok(own) = self
                    .api(
                        &format!("/users/{uid}/playlists"),
                        &[("limit", "200".into())],
                    )
                    .await
                {
                    for o in j_objs(own.get("collection")) {
                        if let Some(pl) = self.parse_playlist_node(o) {
                            if seen.insert(pl.id.clone()) {
                                out.push(pl);
                            }
                        }
                    }
                }
                // Затем лайкнутые плейлисты
                let liked = self
                    .api(
                        &format!("/users/{uid}/playlist_likes"),
                        &[("limit", "200".into())],
                    )
                    .await?;
                for o in j_objs(liked.get("collection")) {
                    if let Some(pl) = o
                        .get("playlist")
                        .and_then(|p| self.parse_playlist_node(p))
                    {
                        if seen.insert(pl.id.clone()) {
                            out.push(pl);
                        }
                    }
                }
                return Ok(out);
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                let ns = format!("s:{kind_key}:{q}");
                let endpoint = match kind_key {
                    "searchTracks" => "/search/tracks",
                    "searchAlbums" => "/search/albums",
                    "searchArtists" => "/search/users",
                    "searchPlaylists" => "/search/playlists_without_albums",
                    _ => return Ok(Vec::new()),
                };
                let r = if p == 0 {
                    self.api(
                        endpoint,
                        &[
                            ("q", q),
                            ("limit", PAGE.to_string()),
                            ("linked_partitioning", "1".into()),
                        ],
                    )
                    .await?
                } else {
                    let Some(nh) = self.next_hrefs.read().get(&format!("{ns}:{p}")).cloned() else {
                        return Ok(Vec::new());
                    };
                    self.api(&nh, &[]).await?
                };
                self.save_next_href(&ns, p, &r);
                return Ok(match kind_key {
                    "searchTracks" => {
                        let parsed: Vec<Track> = j_objs(r.get("collection"))
                            .into_iter()
                            .filter_map(|o| self.parse_track(o))
                            .collect();
                        let full: Vec<NodeItem> = parsed
                            .iter()
                            .filter(|t| !t.is_partial())
                            .cloned()
                            .map(NodeItem::from_track)
                            .collect();
                        // Если вся страница из Go+-отрывков — показываем их с подписью, а не обрываем пагинацию
                        if full.is_empty() && !parsed.is_empty() {
                            parsed.into_iter().map(NodeItem::from_track).collect()
                        } else {
                            full
                        }
                    }
                    "searchAlbums" => j_objs(r.get("collection"))
                        .into_iter()
                        .filter_map(|o| self.parse_playlist_node(o))
                        .filter(|n| n.kind == NodeKind::Album)
                        .collect(),
                    "searchPlaylists" => j_objs(r.get("collection"))
                        .into_iter()
                        .filter_map(|o| self.parse_playlist_node(o))
                        .filter(|n| n.kind == NodeKind::Playlist)
                        .collect(),
                    "searchArtists" => j_objs(r.get("collection"))
                        .into_iter()
                        .filter_map(|o| self.parse_artist(o))
                        .collect(),
                    _ => Vec::new(),
                });
            }
            if let Some(raw_id) = rest
                .strip_prefix("album-")
                .or_else(|| rest.strip_prefix("playlist-"))
            {
                let (id, secret) = Self::split_playlist_id(raw_id);
                let mut params = vec![("representation", "full".into())];
                if let Some(sec) = secret {
                    params.push(("secret_token", sec.to_string()));
                }
                let r = self.api(&format!("/playlists/{id}"), &params).await?;
                let raw = j_objs(r.get("tracks"));
                let mut full: HashMap<String, Track> = HashMap::new();
                let mut missing = Vec::new();
                for o in &raw {
                    if let Some(t) = self.parse_track(o) {
                        full.insert(t.id.clone(), t);
                    } else if let Some(tid) = j_i64(o, "id") {
                        missing.push(tid.to_string());
                    }
                }
                if !missing.is_empty() {
                    match self.get_tracks(&missing).await {
                        Ok(loaded) => {
                            for t in loaded {
                                full.insert(t.id.clone(), t);
                            }
                        }
                        Err(e) if full.is_empty() => return Err(e),
                        Err(_) => {}
                    }
                }
                return Ok(raw
                    .iter()
                    .filter_map(|o| {
                        j_i64(o, "id").and_then(|x| full.get(&x.to_string()).cloned())
                    })
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(tid) = rest
                .strip_prefix("track-")
                .and_then(|s| s.strip_suffix("/similar"))
            {
                let r = self
                    .api(&format!("/tracks/{tid}/related"), &[("limit", "25".into())])
                    .await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| self.parse_track(o))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/popular"))
            {
                let r = self
                    .api(&format!("/users/{aid}/toptracks"), &[("limit", "50".into())])
                    .await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| self.parse_track(o))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/tracks"))
            {
                let ns = format!("artist_tracks:{aid}");
                let r = if p == 0 {
                    self.api(
                        &format!("/users/{aid}/tracks"),
                        &[
                            ("limit", PAGE.to_string()),
                            ("linked_partitioning", "1".into()),
                        ],
                    )
                    .await?
                } else {
                    let Some(nh) = self.next_hrefs.read().get(&format!("{ns}:{p}")).cloned() else {
                        return Ok(Vec::new());
                    };
                    self.api(&nh, &[]).await?
                };
                self.save_next_href(&ns, p, &r);
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| self.parse_track(o))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/albums"))
            {
                let r = self
                    .api(&format!("/users/{aid}/albums"), &[("limit", "50".into())])
                    .await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| self.parse_playlist_node(o))
                    .collect());
            }
            if let Some(aid) = rest
                .strip_prefix("artist-")
                .and_then(|s| s.strip_suffix("/playlists"))
            {
                let r = self
                    .api(
                        &format!("/users/{aid}/playlists_without_albums"),
                        &[("limit", "50".into())],
                    )
                    .await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| self.parse_playlist_node(o))
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(vec![
                    NodeItem::root("sc", &format!("artist-{aid}/popular"), "Популярные треки", NodeKind::Directory, NodeKind::Track, false, false),
                    NodeItem::root("sc", &format!("artist-{aid}/tracks"), "Треки", NodeKind::Directory, NodeKind::Track, true, false),
                    NodeItem::root("sc", &format!("artist-{aid}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
                    NodeItem::root("sc", &format!("artist-{aid}/playlists"), "Плейлисты", NodeKind::Directory, NodeKind::Playlist, false, false),
                ]);
            }
            Ok(Vec::new())
        })
    }

    fn get_radio_next(
        &self,
        path: &str,
        cursor: Option<&str>,
    ) -> BoxFut<'_, anyhow::Result<RadioUpdate>> {
        let seed = path.strip_prefix("sc/radio-").unwrap_or("").to_string();
        let fresh_start = cursor.is_none();
        let cur = cursor.unwrap_or(&seed).to_string();
        Box::pin(async move {
            let r = self
                .api(&format!("/tracks/{cur}/related"), &[("limit", "25".into())])
                .await?;
            let tracks_raw: Vec<Track> = j_objs(r.get("collection"))
                .into_iter()
                .filter_map(|o| self.parse_track(o))
                .filter(|t| !t.is_partial())
                .collect();
            let mut map = self.radio_seen.write();
            if fresh_start {
                map.remove(&seed);
                if map.len() >= 16 {
                    if let Some(k) = map.keys().next().cloned() {
                        map.remove(&k);
                    }
                }
            }
            let seen = map.entry(seed.clone()).or_insert_with(|| {
                let mut h = HashSet::new();
                h.insert(seed.clone());
                h
            });
            if seen.len() > 1000 {
                seen.clear();
                seen.insert(seed.clone());
            }
            let next: Vec<Track> = tracks_raw
                .into_iter()
                .filter(|t| seen.insert(t.id.clone()))
                .take(10)
                .collect();
            let next_cur = next.last().map(|t| t.id.clone());
            Ok(RadioUpdate {
                cursor: next_cur,
                tracks: next,
            })
        })
    }

    fn related_paths(&self, node: &NodeItem) -> Vec<NamedPath> {
        let mut out = Vec::new();
        if let Some(t) = &node.track {
            out.push(NamedPath {
                name: "Волна по треку".into(),
                kind: NodeKind::Radio,
                service_id: "sc".into(),
                path: format!("sc/radio-{}", t.id),
            });
            if let Some(aid) = t.artist_ids.first() {
                out.push(NamedPath {
                    name: t
                        .artist_names
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "Исполнитель".into()),
                    kind: NodeKind::Artist,
                    service_id: "sc".into(),
                    path: format!("sc/artist-{aid}"),
                });
            }
            out.push(NamedPath {
                name: "Похожие треки".into(),
                kind: NodeKind::Track,
                service_id: "sc".into(),
                path: format!("sc/track-{}/similar", t.id),
            });
        }
        out
    }

    fn can_handle_url(&self, url: &str) -> bool {
        url::Url::parse(url.trim()).ok().is_some_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.host_str().is_some_and(|h| {
                    let h = h.to_ascii_lowercase();
                    h == "soundcloud.com" || h.ends_with(".soundcloud.com")
                })
        })
    }

    fn get_node_from_url(&self, url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let raw_url = url.trim().to_string();
        Box::pin(async move {
            // Разрешаем короткие ссылки on.soundcloud.com через HTTP-редирект
            let resolved_url = if raw_url.contains("on.soundcloud.com/") {
                match HTTP_STATELESS.get(&raw_url).send().await {
                    Ok(resp) => resp.url().to_string(),
                    Err(_) => raw_url.clone(),
                }
            } else {
                raw_url
            };
            // Сохраняем secret_token для приватных ссылок, отрезая лишние UTM-параметры
            let clean = if let Ok(mut parsed) = url::Url::parse(&resolved_url) {
                let secret = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "secret_token")
                    .map(|(_, v)| v.into_owned());
                parsed.set_fragment(None);
                match secret {
                    Some(sec) => parsed.set_query(Some(&format!("secret_token={sec}"))),
                    None => parsed.set_query(None),
                }
                parsed.to_string()
            } else {
                resolved_url
            };
            let o = self.api("/resolve", &[("url", clean)]).await?;
            match j_str(&o, "kind") {
                Some("track") => self
                    .parse_track(&o)
                    .map(NodeItem::from_track)
                    .ok_or_else(|| anyhow::anyhow!("Трек недоступен")),
                Some("playlist") => self
                    .parse_playlist_node(&o)
                    .ok_or_else(|| anyhow::anyhow!("Плейлист недоступен")),
                Some("user") => self
                    .parse_artist(&o)
                    .ok_or_else(|| anyhow::anyhow!("Нет исполнителя")),
                _ => anyhow::bail!("Ссылка SoundCloud не поддерживается"),
            }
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
        Box::pin(async move { self.get_tracks(&ids).await })
    }

    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async move {
            let uid = self
                .uid()
                .ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
            let mut out = Vec::new();
            let mut next_url: Option<String> = None;
            for page in 0..15 {
                let r = if page == 0 {
                    self.api(
                        &format!("/users/{uid}/track_likes"),
                        &[("limit", "100".into()), ("linked_partitioning", "1".into())],
                    )
                    .await?
                } else if let Some(ref nh) = next_url {
                    self.api(nh, &[]).await?
                } else {
                    break;
                };
                let batch: Vec<Track> = j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .collect();
                let empty = batch.is_empty();
                out.extend(batch);
                next_url = j_str(&r, "next_href")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string);
                if empty || next_url.is_none() {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn set_like(&self, track: &Track, like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        let tid = track.id.clone();
        Box::pin(async move {
            if crate::core::NetStatus::manual_offline() {
                anyhow::bail!("Включён офлайн-режим");
            }
            let uid = self
                .uid()
                .ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
            let url = format!("{API}/users/{uid}/track_likes/{tid}");
            let mut force_cid = false;
            let mut tried_refresh = false;
            let mut last_err: Option<anyhow::Error> = None;
            for attempt in 0..3 {
                let cid = self.client_id(force_cid).await?;
                force_cid = false;
                let tok = self.token();
                let mut req = if like {
                    HTTP_STATELESS.put(&url)
                } else {
                    HTTP_STATELESS.delete(&url)
                }
                .query(&[("client_id", cid.as_str())]);
                if let Some(ref t) = tok {
                    req = req.header("Authorization", format!("OAuth {t}"));
                }
                let resp = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        last_err = Some(e.into());
                        if attempt < 2 {
                            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            continue;
                        }
                        break;
                    }
                };
                let code = resp.status().as_u16();
                if resp.status().is_success() {
                    return Ok(());
                }
                if attempt < 2 && (code == 429 || code >= 500) {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    continue;
                }
                if attempt < 2 && code == 401 {
                    if self.is_logged() && !tried_refresh {
                        tried_refresh = true;
                        if self.refresh_token(tok.as_deref()).await {
                            continue;
                        }
                    }
                    force_cid = true;
                    continue;
                }
                if attempt < 2 && code == 403 {
                    force_cid = true;
                    continue;
                }
                anyhow::bail!("SoundCloud HTTP {code}");
            }
            Err(last_err.unwrap_or_else(|| anyhow::anyhow!("SoundCloud request failed")))
        })
    }

    fn resolve_best_source(
        &self,
        track: &Track,
        for_download: bool,
    ) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            if !track.sources.is_empty() {
                if let Ok(src) = self
                    .resolve_from_sources(&track.sources, for_download, false)
                    .await
                {
                    return Ok(src);
                }
            }
            let fresh_sources = self.fetch_fresh_track_sources(&track.id).await?;
            self.resolve_from_sources(&fresh_sources, for_download, false)
                .await
        })
    }

    fn resolve_fallback_source(
        &self,
        track: &Track,
    ) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            let fresh_sources = self.fetch_fresh_track_sources(&track.id).await?;
            Ok(Some(
                self.resolve_from_sources(&fresh_sources, false, true).await?,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mpegurl_abr_is_not_classified_as_mp3() {
        let abr = json!({
            "url": "https://api-v2.soundcloud.com/media/1/stream/hls",
            "preset": "abr_sq",
            "format": {"protocol": "hls", "mime_type": "audio/mpegurl"}
        });
        let aac = json!({
            "url": "https://api-v2.soundcloud.com/media/2/stream/hls",
            "preset": "aac_96k",
            "format": {"protocol": "hls", "mime_type": "audio/mp4; codecs=\"mp4a.40.2\""}
        });
        let s_abr = parse_transcoding(&abr, None).unwrap();
        let s_aac = parse_transcoding(&aac, None).unwrap();
        assert_eq!(s_abr.ext, "m4a");
        assert!(s_abr.id.contains("abr"));
        assert_eq!(s_aac.ext, "m4a");
        assert_eq!(s_aac.bitrate_kbps, 96);
    }

    #[test]
    fn extract_sc_token_supports_cookie_and_raw() {
        assert_eq!(
            extract_sc_token("sc_anonymous_id=1; oauth_token=2-123456-789-abc; foo=bar").as_deref(),
            Some("2-123456-789-abc")
        );
        assert_eq!(
            extract_sc_token("OAuth 2-123456-789-abc").as_deref(),
            Some("2-123456-789-abc")
        );
    }
}
