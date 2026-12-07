use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, NamedPath, NodeItem, NodeKind, StreamContainer,
    Track,
};
use crate::core::{JsonStore, HTTP};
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

const API: &str = "https://api-v2.soundcloud.com";
const SECURE: &str = "https://secure.soundcloud.com";
const REDIRECT: &str = "https://soundcloud.com/signin/callback";
const APP_ID: u32 = 46941;
const PAGE: usize = 30;

static API_CLIENT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#""apiClient":\{"id":"([a-zA-Z0-9]{32})""#).unwrap());
static SCRIPT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"<script[^>]+src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)""#).unwrap());
static JS_CID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"client_id\s*[:=]\s*"([a-zA-Z0-9]{32})""#).unwrap());
static PRESET_KBPS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"_(\d+)k").unwrap());
static CODE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[?&]code=([^&#\s]+)").unwrap());

pub struct SoundCloudService {
    prefs: Arc<JsonStore>,
    cached_client: RwLock<Option<String>>,
    radio_seen: RwLock<HashMap<String, HashSet<String>>>,
}

impl SoundCloudService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("sc"),
            cached_client: RwLock::new(None),
            radio_seen: RwLock::new(HashMap::new()),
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
            if let Some(c) = self.prefs.string("client_id.v2").filter(|s| !s.is_empty()) {
                *self.cached_client.write() = Some(c.clone());
                return Ok(c);
            }
        }
        let home = HTTP.get("https://soundcloud.com/").send().await?.text().await?;
        if let Some(c) = API_CLIENT_RE.captures(&home) {
            let cid = c[1].to_string();
            self.prefs.put_str("client_id.v2", cid.clone());
            *self.cached_client.write() = Some(cid.clone());
            return Ok(cid);
        }
        let scripts: Vec<String> = SCRIPT_RE
            .captures_iter(&home)
            .map(|c| c[1].to_string())
            .collect();
        for src in scripts.into_iter().rev() {
            if let Ok(resp) = HTTP.get(&src).send().await {
                if let Ok(js) = resp.text().await {
                    if let Some(c) = JS_CID_RE.captures(&js) {
                        let cid = c[1].to_string();
                        self.prefs.put_str("client_id.v2", cid.clone());
                        *self.cached_client.write() = Some(cid.clone());
                        return Ok(cid);
                    }
                }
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
        let cid = self.client_id(false).await?;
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
            .ok_or_else(|| anyhow::anyhow!("Начните вход заново: нажмите «Войти»"))?;
        let cid = self.client_id(false).await?;
        let resp = HTTP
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
        let val: Value = resp.json().await?;
        if let Some(rt) = j_str(&val, "refresh_token") {
            self.prefs.put_str("auth.refresh", rt);
        }
        self.prefs.remove("auth.pkce");
        j_str(&val, "access_token")
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("SoundCloud не выдал токен"))
    }

    async fn refresh_token(&self) -> bool {
        let Some(rt) = self.prefs.string("auth.refresh") else {
            return false;
        };
        let Ok(cid) = self.client_id(false).await else {
            return false;
        };
        let Ok(resp) = HTTP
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
        let Ok(val) = resp.json::<Value>().await else {
            return false;
        };
        if let Some(t) = j_str(&val, "access_token") {
            self.prefs.put_str("auth.token", t);
            if let Some(nrt) = j_str(&val, "refresh_token") {
                self.prefs.put_str("auth.refresh", nrt);
            }
            return true;
        }
        false
    }

    async fn api(&self, path: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{API}{path}")
        };
        for attempt in 0..2 {
            let cid = self.client_id(attempt > 0).await?;
            let mut full = params.to_vec();
            full.push(("client_id", cid));
            let mut req = HTTP.get(&url).query(&full);
            if let Some(tok) = self.token() {
                req = req.header("Authorization", format!("OAuth {tok}"));
            }
            let resp = req.send().await?;
            let code = resp.status().as_u16();
            if resp.status().is_success() {
                return Ok(resp.json().await?);
            }
            if attempt == 0 && (code == 401 || code == 403) {
                if code == 401 && self.is_logged() && self.refresh_token().await {
                    continue;
                }
                continue;
            }
            anyhow::bail!("SoundCloud HTTP {code}");
        }
        anyhow::bail!("SoundCloud request failed")
    }

    async fn resolve_from_sources(
        &self,
        sources: &[AudioSource],
        prefer_alternate: bool,
    ) -> anyhow::Result<AudioSource> {
        let vlc_ok = crate::audio::engine::vlc_available();
        let mut cands: Vec<AudioSource> = sources
            .iter()
            .filter(|s| s.url.as_deref().map_or(false, |u| !u.is_empty()))
            .filter(|s| vlc_ok || s.ext != "opus")
            .cloned()
            .collect();
        if cands.is_empty() {
            cands = sources
                .iter()
                .filter(|s| s.url.as_deref().map_or(false, |u| !u.is_empty()))
                .cloned()
                .collect();
        }
        if prefer_alternate && cands.len() > 1 {
            // При повторной попытке ставим альтернативный транскодинг первым (напр. HLS вместо progressive)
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
            if uploader.is_empty() { "?".into() } else { uploader.to_string() }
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
        let full: Vec<&Value> = plain.iter().copied().filter(|t| !j_bool(t, "snipped")).collect();
        let preview = full.is_empty();
        let list = if preview { plain } else { full };
        let mut sources: Vec<AudioSource> = list
            .into_iter()
            .filter_map(|t| {
                let url = j_str(t, "url")?;
                let fmt = t.get("format")?;
                let proto = j_str(fmt, "protocol")?;
                let mime = j_str(fmt, "mime_type").unwrap_or("");
                let ext = if mime.contains("mpeg") {
                    "mp3"
                } else if mime.contains("mp4") || mime.contains("aac") {
                    "m4a"
                } else if mime.contains("opus") {
                    "opus"
                } else {
                    "mp3"
                };
                let kbps = PRESET_KBPS_RE
                    .captures(j_str(t, "preset").unwrap_or(""))
                    .and_then(|c| c[1].parse::<u32>().ok())
                    .unwrap_or(if ext == "opus" { 64 } else { 128 });
                let container = if proto == "hls" {
                    StreamContainer::Hls
                } else {
                    StreamContainer::Progressive
                };
                let full_url = match auth {
                    Some(a) => format!("{url}?track_authorization={a}"),
                    None => url.to_string(),
                };
                Some(AudioSource::new(
                    format!("{proto}_{ext}"),
                    Some(full_url),
                    ext,
                    kbps,
                    container,
                ))
            })
            .collect();
        sources.sort_by_key(|s| {
            let p_ord = if s.container == StreamContainer::Progressive { 0 } else { 1 };
            let e_ord = match s.ext.as_str() {
                "mp3" => 0,
                "m4a" | "aac" => 1,
                _ => 2,
            };
            (p_ord, e_ord)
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
            j_i64(o, "full_duration").unwrap_or(0)
        } else {
            j_i64(o, "duration").unwrap_or(0)
        };
        Some(Track {
            id: id.clone(),
            service_id: "sc".into(),
            media_id: build_media_id("sc", &id),
            node_path: format!("sc/track-{id}"),
            title,
            subtitle,
            artist_ids: user.and_then(|u| j_i64(u, "id")).map(|x| vec![x.to_string()]).unwrap_or_default(),
            artist_names: vec![artist],
            duration_ms: dur,
            sources,
            album_id: None,
            album_name: None,
            small_cover_url: Self::art(artwork, "t200x200"),
            big_cover_url: Self::art(artwork, "t500x500"),
            service_url: j_str(o, "permalink_url").map(str::to_string),
            genre: j_str(o, "genre").filter(|s| !s.is_empty()).map(str::to_string),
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
            .or_else(|| j_objs(o.get("tracks")).first().and_then(|t| j_str(t, "artwork_url")))
            .or_else(|| user.and_then(|u| j_str(u, "avatar_url")));
        let is_album = j_bool(o, "is_album");
        let permalink = j_str(o, "permalink_url").map(|base| {
            if let Some(secret) = j_str(o, "secret_token").filter(|s| !s.is_empty() && !base.contains(s)) {
                format!("{}/{secret}", base.trim_end_matches('/'))
            } else {
                base.to_string()
            }
        });
        Some(NodeItem {
            id: id.clone(),
            service_id: "sc".into(),
            path: format!("sc/{}-{id}", if is_album { "album" } else { "playlist" }),
            name: j_str(o, "title").unwrap_or("?").to_string(),
            summary: user.and_then(|u| j_str(u, "username")).map(str::to_string),
            kind: if is_album { NodeKind::Album } else { NodeKind::Playlist },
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
            web_label: Some("Войти через Chromium"),
            web_url_hint: None,
            help_text: "Поиск работает без входа. Для лайков и ленты войдите в отдельном окне Chromium.",
            variants: vec![CredentialVariant {
                id: "token",
                label: "Адрес / Токен",
                fields: vec![CredentialField {
                    id: "token",
                    label: "Адрес страницы из браузера (или токен)",
                    secure: true,
                }],
            }],
        })
    }

    fn start_web_login(&self) -> BoxFut<'_, anyhow::Result<Option<String>>> {
        Box::pin(async move {
            let url = self.auth_url().await?;
            let callback = crate::platform::chromium::login(&url, crate::platform::chromium::Capture::SoundCloud).await?;
            self.credentials_login("token", HashMap::from([("token".into(), callback)])).await?;
            Ok(None)
        })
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
                raw.trim().trim_start_matches("OAuth ").trim().to_string()
            };
            if tok.is_empty() {
                anyhow::bail!("Пустой токен");
            }
            let cid = self.client_id(false).await?;
            let resp = HTTP
                .get(format!("{API}/me"))
                .query(&[("client_id", cid.as_str())])
                .header("Authorization", format!("OAuth {tok}"))
                .send()
                .await?;
            if !resp.status().is_success() {
                anyhow::bail!("Токен SoundCloud не подошёл");
            }
            let me: Value = resp.json().await?;
            let uid = j_i64(&me, "id")
                .map(|x| x.to_string())
                .ok_or_else(|| anyhow::anyhow!("Токен не подошёл"))?;
            let name = j_str(&me, "username").unwrap_or("").to_string();
            self.prefs.put_str("auth.token", tok);
            self.prefs.put_str("auth.uid", uid);
            self.prefs.put_str("auth.name", name);
            Ok(LoginStep::Success)
        })
    }

    fn logout(&self) {
        for k in ["auth.token", "auth.uid", "auth.name", "auth.refresh", "auth.pkce"] {
            self.prefs.remove(k);
        }
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        let mut out = Vec::new();
        if self.is_logged() {
            out.extend([
                NodeItem::root("sc", "stream", "Лента", NodeKind::Directory, NodeKind::Track, false, false),
                NodeItem::root("sc", "myTracks", "Лайки", NodeKind::Directory, NodeKind::Track, false, false),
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
            if let Some(id) = rest.strip_prefix("album-").or_else(|| rest.strip_prefix("playlist-")) {
                let r = self.api(&format!("/playlists/{id}"), &[("representation", "full".into())]).await?;
                return self.parse_playlist_node(&r).ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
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
                return self.parse_artist(&r).ok_or_else(|| anyhow::anyhow!("Нет исполнителя"));
            }
            if let Some(tid) = rest.strip_prefix("radio-") {
                let r = self.api(&format!("/tracks/{tid}"), &[]).await?;
                let seed = self.parse_track(&r).ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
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
                    cursor: Some(seed.id),
                    track: None,
                });
            }
            if let Some(tid) = rest.strip_prefix("track-") {
                if let Some(id) = tid.strip_suffix("/similar") {
                    return Ok(NodeItem::root("sc", &format!("track-{id}/similar"), "Похожие треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                let r = self.api(&format!("/tracks/{tid}"), &[]).await?;
                let t = self.parse_track(&r).ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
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
            let rest = path.strip_prefix("sc/").unwrap_or(&path);
            let p = page.unwrap_or(0);
            let pg = [
                ("limit", PAGE.to_string()),
                ("offset", (p * PAGE).to_string()),
                ("linked_partitioning", "1".into()),
            ];

            if rest == "stream" {
                let r = self.api("/stream", &[("limit", "50".into())]).await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if rest == "myTracks" {
                return Ok(self.get_liked_tracks().await?.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "myPlaylists" {
                let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
                let r = self.api(&format!("/users/{uid}/playlist_likes"), &[("limit", "200".into())]).await?;
                return Ok(j_objs(r.get("collection"))
                    .into_iter()
                    .filter_map(|o| o.get("playlist").and_then(|p| self.parse_playlist_node(p)))
                    .collect());
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                let mut params = vec![("q", q)];
                params.extend(pg);
                return match kind_key {
                    "searchTracks" => {
                        let r = self.api("/search/tracks", &params).await?;
                        Ok(j_objs(r.get("collection"))
                            .into_iter()
                            .filter_map(|o| self.parse_track(o))
                            .filter(|t| !t.is_partial())
                            .map(NodeItem::from_track)
                            .collect())
                    }
                    "searchAlbums" => {
                        let r = self.api("/search/albums", &params).await?;
                        Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect())
                    }
                    "searchArtists" => {
                        let r = self.api("/search/users", &params).await?;
                        Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_artist(o)).collect())
                    }
                    "searchPlaylists" => {
                        let r = self.api("/search/playlists_without_albums", &params).await?;
                        Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect())
                    }
                    _ => Ok(Vec::new()),
                };
            }
            if let Some(id) = rest.strip_prefix("album-").or_else(|| rest.strip_prefix("playlist-")) {
                let r = self.api(&format!("/playlists/{id}"), &[("representation", "full".into())]).await?;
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
                    if let Ok(loaded) = self.get_tracks(&missing).await {
                        for t in loaded {
                            full.insert(t.id.clone(), t);
                        }
                    }
                }
                return Ok(raw
                    .iter()
                    .filter_map(|o| j_i64(o, "id").and_then(|x| full.get(&x.to_string()).cloned()))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(tid) = rest.strip_prefix("track-").and_then(|s| s.strip_suffix("/similar")) {
                let r = self.api(&format!("/tracks/{tid}/related"), &[("limit", "25".into())]).await?;
                return Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/popular")) {
                let r = self.api(&format!("/users/{aid}/toptracks"), &[("limit", "50".into())]).await?;
                return Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/tracks")) {
                let r = self.api(&format!("/users/{aid}/tracks"), &pg).await?;
                return Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/albums")) {
                let r = self.api(&format!("/users/{aid}/albums"), &[("limit", "50".into())]).await?;
                return Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/playlists")) {
                let r = self.api(&format!("/users/{aid}/playlists_without_albums"), &[("limit", "50".into())]).await?;
                return Ok(j_objs(r.get("collection")).into_iter().filter_map(|o| self.parse_playlist_node(o)).collect());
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

    fn get_radio_next(&self, path: &str, cursor: Option<&str>) -> BoxFut<'_, anyhow::Result<RadioUpdate>> {
        let seed = path.strip_prefix("sc/radio-").unwrap_or("").to_string();
        let fresh_start = cursor.is_none();
        let cur = cursor.unwrap_or(&seed).to_string();
        Box::pin(async move {
            let r = self.api(&format!("/tracks/{cur}/related"), &[("limit", "25".into())]).await?;
            let tracks_raw: Vec<Track> = j_objs(r.get("collection"))
                .into_iter()
                .filter_map(|o| self.parse_track(o))
                .filter(|t| !t.is_partial())
                .collect();
            let mut map = self.radio_seen.write();
            if fresh_start {
                map.remove(&seed);
            }
            let seen = map.entry(seed.clone()).or_insert_with(|| {
                let mut h = HashSet::new();
                h.insert(seed.clone());
                h
            });
            let next: Vec<Track> = tracks_raw
                .into_iter()
                .filter(|t| seen.insert(t.id.clone()))
                .take(10)
                .collect();
            let next_cur = next.last().map(|t| t.id.clone()).or(Some(cur));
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
                    name: t.artist_names.first().cloned().unwrap_or_else(|| "Исполнитель".into()),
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
        url.contains("soundcloud.com/")
    }

    fn get_node_from_url(&self, url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let clean = url.split('?').next().unwrap_or(url).to_string();
        Box::pin(async move {
            let o = self.api("/resolve", &[("url", clean)]).await?;
            match j_str(&o, "kind") {
                Some("track") => self.parse_track(&o).map(NodeItem::from_track).ok_or_else(|| anyhow::anyhow!("Трек недоступен")),
                Some("playlist") => self.parse_playlist_node(&o).ok_or_else(|| anyhow::anyhow!("Плейлист недоступен")),
                Some("user") => self.parse_artist(&o).ok_or_else(|| anyhow::anyhow!("Нет исполнителя")),
                _ => anyhow::bail!("Ссылка SoundCloud не поддерживается"),
            }
        })
    }

    fn get_tracks_by_media_ids(&self, media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: Vec<String> = media_ids.iter().map(|m| parse_media_id(m).1.to_string()).collect();
        Box::pin(async move { self.get_tracks(&ids).await })
    }

    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
            let r = self.api(&format!("/users/{uid}/track_likes"), &[("limit", "200".into())]).await?;
            Ok(j_objs(r.get("collection"))
                .into_iter()
                .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                .collect())
        })
    }

    fn set_like(&self, track: &Track, like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        let tid = track.id.clone();
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в SoundCloud"))?;
            let url = format!("{API}/users/{uid}/track_likes/{tid}");
            for attempt in 0..2 {
                let cid = self.client_id(attempt > 0).await?;
                let mut req = if like { HTTP.put(&url) } else { HTTP.delete(&url) }
                    .query(&[("client_id", cid.as_str())]);
                if let Some(tok) = self.token() {
                    req = req.header("Authorization", format!("OAuth {tok}"));
                }
                let resp = req.send().await?;
                let code = resp.status().as_u16();
                if resp.status().is_success() {
                    return Ok(());
                }
                if attempt == 0 && (code == 401 || code == 403) {
                    if code == 401 && self.is_logged() && self.refresh_token().await {
                        continue;
                    }
                    continue;
                }
                anyhow::bail!("SoundCloud HTTP {code}");
            }
            anyhow::bail!("SoundCloud request failed")
        })
    }

    fn resolve_best_source(&self, track: &Track, _for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            if !track.sources.is_empty() {
                if let Ok(src) = self.resolve_from_sources(&track.sources, false).await {
                    return Ok(src);
                }
            }
            // track_authorization в кэше/избранном устаревает — запрашиваем свежие метаданные трека
            let fresh_sources = self.fetch_fresh_track_sources(&track.id).await?;
            self.resolve_from_sources(&fresh_sources, false).await
        })
    }

    fn resolve_fallback_source(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            let fresh_sources = self.fetch_fresh_track_sources(&track.id).await?;
            Ok(Some(self.resolve_from_sources(&fresh_sources, true).await?))
        })
    }
}
