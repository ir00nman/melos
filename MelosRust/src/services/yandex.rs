use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, Lyrics, NamedPath, NodeItem, NodeKind,
    StreamContainer, Track,
};
use crate::core::{now_sec, JsonStore, HTTP_STATELESS};
use crate::services::{
    j_bool, j_i64, j_objs, j_str, j_str_any, prefs_for, BoxFut, CredentialField,
    CredentialVariant, DeviceAuthPoll, DeviceAuthPrompt, LoginDescriptor, LoginStep, MusicService,
    RadioUpdate,
};
use base64::Engine;
use hmac::{Hmac, Mac};
use md5::{Digest as Md5Digest, Md5};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use regex::Regex;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const API: &str = "https://api.music.yandex.net";
const DOWNLOAD_SALT: &str = "XGRlBW9FXlekgbPrRHuSiA";
const LYRICS_KEY: &str = "p93jhgh689SBReK6ghtw62";
const FILE_INFO_KEY: &str = "kzqU4XhfCaY6B6JTHODeq5";
const FILE_INFO_CLIENT: &str = "YandexMusicDesktopAppWindows/5.95.0";
const FILE_INFO_CODECS: &[&str] = &["flac", "flac-mp4", "aac", "mp3"];
const FILE_INFO_CODECS_VLC: &[&str] = &["flac", "flac-mp4", "aac-mp4", "aac", "mp3"];
const OAUTH_CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";
const OAUTH_CLIENT_SECRET: &str = "53bc75238f0c4d08a118e51fe9203300";

static PLAYLIST_UUID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"music\.yandex\.[a-z.]+/playlists/([A-Za-z0-9._-]+)").unwrap());
static TRACK_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"music\.yandex\.[a-z.]+/(?:album/\d+/)?track/(\d+)").unwrap());
static ALBUM_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"music\.yandex\.[a-z.]+/album/(\d+)").unwrap());
static ARTIST_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"music\.yandex\.[a-z.]+/artist/(\d+)").unwrap());
static USER_PL_URL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"music\.yandex\.[a-z.]+/users/([^/]+)/playlists/(\d+)").unwrap());
static ACCESS_TOKEN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"access_token=([^&\s#]+)").unwrap());
static XML_PATH_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<path>([^<]*)</path>").unwrap());
static XML_S_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<s>([^<]*)</s>").unwrap());
static XML_HOST_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<host>([^<]*)</host>").unwrap());
static XML_TS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<ts>([^<]*)</ts>").unwrap());

#[derive(Clone)]
struct WaveSession {
    id: String,
    station: String,
    batch: Option<String>,
    legacy: bool,
}

pub struct YandexService {
    prefs: Arc<JsonStore>,
    has_plus: AtomicBool,
    wave_queues: RwLock<HashMap<String, Vec<String>>>,
    wave_of_track: RwLock<HashMap<String, WaveSession>>,
    active_wave: RwLock<Option<WaveSession>>,
    liked_url: RwLock<Option<(String, String)>>,
}

impl YandexService {
    pub fn new() -> Self {
        let prefs = prefs_for("ynd");
        let saved_plus = prefs.bool("auth.plus").unwrap_or(false);
        Self {
            prefs,
            has_plus: AtomicBool::new(saved_plus),
            wave_queues: RwLock::new(HashMap::new()),
            wave_of_track: RwLock::new(HashMap::new()),
            active_wave: RwLock::new(None),
            liked_url: RwLock::new(None),
        }
    }

    pub fn has_plus(&self) -> bool {
        self.has_plus.load(Ordering::Relaxed)
    }

    fn token(&self) -> Option<String> {
        self.prefs.string("auth.token").filter(|s| !s.is_empty())
    }

    fn uid(&self) -> Option<String> {
        self.prefs.string("auth.uid").filter(|s| !s.is_empty())
    }

    fn req_headers(&self, token: Option<&str>) -> reqwest::header::HeaderMap {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("X-Yandex-Music-Client", "YandexMusicAndroid/24023621".parse().unwrap());
        h.insert("Accept-Language", "ru".parse().unwrap());
        h.insert("User-Agent", "Yandex-Music-API".parse().unwrap());
        if let Some(t) = token {
            if let Ok(v) = format!("OAuth {t}").parse() {
                h.insert(reqwest::header::AUTHORIZATION, v);
            }
        }
        h
    }

    async fn api_get(&self, path: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let tok = self.token();
        let url = format!("{API}{path}");
        let mut last_err = None;
        for attempt in 0..2 {
            let res = HTTP_STATELESS
                .get(&url)
                .headers(self.req_headers(tok.as_deref()))
                .query(params)
                .send()
                .await;
            match res {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let val: Value = resp.json().await?;
                        return val
                            .get("result")
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("Пустой ответ Яндекса"));
                    }
                    let code = status.as_u16();
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    if code == 401 {
                        anyhow::bail!("Яндекс: токен устарел — войдите заново");
                    }
                    anyhow::bail!("Яндекс HTTP {code}");
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err
            .map(Into::into)
            .unwrap_or_else(|| anyhow::anyhow!("Ошибка запроса Яндекса")))
    }

    async fn api_post_form(&self, path: &str, params: &[(&str, String)]) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let tok = self.token();
        let url = format!("{API}{path}");
        let mut last_err = None;
        for attempt in 0..2 {
            match HTTP_STATELESS
                .post(&url)
                .headers(self.req_headers(tok.as_deref()))
                .form(params)
                .send()
                .await
            {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    if resp.status().is_success() {
                        let val: Value = resp.json().await?;
                        return val
                            .get("result")
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("Пустой ответ Яндекса"));
                    }
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    if code == 401 {
                        anyhow::bail!("Яндекс: токен устарел — войдите заново");
                    }
                    anyhow::bail!("Яндекс HTTP {code}");
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err
            .map(Into::into)
            .unwrap_or_else(|| anyhow::anyhow!("Ошибка запроса Яндекса")))
    }

    async fn api_post_json(&self, path: &str, body: &Value) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let tok = self.token();
        let url = format!("{API}{path}");
        let mut last_err = None;
        for attempt in 0..2 {
            match HTTP_STATELESS
                .post(&url)
                .headers(self.req_headers(tok.as_deref()))
                .json(body)
                .send()
                .await
            {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    if resp.status().is_success() {
                        let val: Value = resp.json().await?;
                        return val
                            .get("result")
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("Пустой ответ Яндекса"));
                    }
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    if code == 401 {
                        anyhow::bail!("Яндекс: токен устарел — войдите заново");
                    }
                    anyhow::bail!("Яндекс HTTP {code}");
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err
            .map(Into::into)
            .unwrap_or_else(|| anyhow::anyhow!("Ошибка запроса Яндекса")))
    }

    async fn api_post_json_ok(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: &Value,
    ) -> anyhow::Result<()> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let tok = self.token();
        let url = format!("{API}{path}");
        let mut last_err = None;
        for attempt in 0..2 {
            let mut req = HTTP_STATELESS
                .post(&url)
                .headers(self.req_headers(tok.as_deref()))
                .json(body);
            if !query.is_empty() {
                req = req.query(query);
            }
            match req.send().await {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    if resp.status().is_success() {
                        return Ok(());
                    }
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    if code == 401 {
                        anyhow::bail!("Яндекс: токен устарел — войдите заново");
                    }
                    anyhow::bail!("Яндекс HTTP {code}");
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err
            .map(Into::into)
            .unwrap_or_else(|| anyhow::anyhow!("Ошибка запроса Яндекса")))
    }

    fn cover(uri: Option<&str>, size: usize) -> Option<String> {
        uri.filter(|u| !u.is_empty()).map(|u| {
            let sized = u.replace("%%", &format!("{size}x{size}"));
            if sized.starts_with("http://") || sized.starts_with("https://") {
                sized
            } else {
                format!("https://{sized}")
            }
        })
    }

    fn parse_track(&self, o: &Value) -> Option<Track> {
        let id = j_str_any(o, "id")?;
        if o.get("available").is_some() && !j_bool(o, "available") {
            return None;
        }
        let album = j_objs(o.get("albums")).into_iter().next();
        let artists = j_objs(o.get("artists"));
        let cover_uri = j_str(o, "coverUri").or_else(|| album.and_then(|a| j_str(a, "coverUri")));
        let album_id = album.and_then(|a| j_str_any(a, "id"));
        let service_url = album_id
            .as_ref()
            .map(|aid| format!("https://music.yandex.ru/album/{aid}/track/{id}"))
            .unwrap_or_else(|| format!("https://music.yandex.ru/track/{id}"));
        let mut extra = HashMap::new();
        if let Some(li) = o.get("lyricsInfo") {
            if j_bool(li, "hasAvailableSyncLyrics") {
                extra.insert("lyrics".into(), "sync".into());
            } else if j_bool(li, "hasAvailableTextLyrics") {
                extra.insert("lyrics".into(), "text".into());
            } else if li.get("hasAvailableSyncLyrics").is_some()
                && li.get("hasAvailableTextLyrics").is_some()
            {
                extra.insert("lyrics".into(), "none".into());
            }
        }
        let (gain_db, peak) = if let Some(r128) = o.get("r128") {
            let i_lufs = r128.get("i").and_then(|v| v.as_f64());
            let tp_db = r128.get("tp").and_then(|v| v.as_f64());
            (
                i_lufs.map(|i| (-18.0 - i) as f32),
                tp_db.map(|tp| 10f32.powf(tp as f32 / 20.0)),
            )
        } else {
            (None, None)
        };
        Some(Track {
            id: id.clone(),
            service_id: "ynd".into(),
            media_id: build_media_id("ynd", &id),
            node_path: format!("ynd/track-{id}"),
            title: j_str(o, "title").unwrap_or("?").to_string(),
            subtitle: j_str(o, "version").filter(|s| !s.is_empty()).map(str::to_string),
            artist_ids: artists.iter().filter_map(|a| j_str_any(a, "id")).collect(),
            artist_names: artists
                .iter()
                .filter_map(|a| j_str(a, "name").map(str::to_string))
                .collect(),
            duration_ms: j_i64(o, "durationMs").unwrap_or(0),
            sources: vec![
                AudioSource::new("lossless", None, "flac", 1411, StreamContainer::Progressive),
                AudioSource::new("mp3-320", None, "mp3", 320, StreamContainer::Progressive),
                AudioSource::new("mp3-192", None, "mp3", 192, StreamContainer::Progressive),
            ],
            album_id,
            album_name: album.and_then(|a| j_str(a, "title").map(str::to_string)),
            small_cover_url: Self::cover(cover_uri, 200),
            big_cover_url: Self::cover(cover_uri, 1000),
            service_url: Some(service_url),
            genre: album.and_then(|a| j_str(a, "genre").map(str::to_string)),
            explicit: j_str(o, "contentWarning") == Some("explicit"),
            index_in_album: album
                .and_then(|a| a.get("trackPosition"))
                .and_then(|p| j_i64(p, "index"))
                .map(|i| i as i32),
            year: album.and_then(|a| j_i64(a, "year")).map(|y| y as i32),
            gain_db,
            peak,
            extra,
        })
    }

    fn parse_album(&self, o: &Value) -> Option<NodeItem> {
        let id = j_str_any(o, "id")?;
        let title = j_str(o, "title").unwrap_or("?").to_string();
        let raw_artists = j_objs(o.get("artists"));
        let artists: Vec<String> = raw_artists
            .iter()
            .filter_map(|a| j_str(a, "name").map(str::to_string))
            .collect();
        let artist_cursor = raw_artists.first().and_then(|a| {
            let aid = j_str_any(a, "id")?;
            let aname = j_str(a, "name").unwrap_or("Исполнитель");
            Some(format!("{aid}|{aname}"))
        });
        let year = j_i64(o, "year");
        let summary = match (artists.is_empty(), year) {
            (false, Some(y)) => Some(format!("{} · {y}", artists.join(", "))),
            (false, None) => Some(artists.join(", ")),
            (true, Some(y)) => Some(y.to_string()),
            _ => None,
        };
        let cu = j_str(o, "coverUri");
        Some(NodeItem {
            id: id.clone(),
            service_id: "ynd".into(),
            path: format!("ynd/album-{id}"),
            name: title,
            summary,
            kind: NodeKind::Album,
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: Self::cover(cu, 200),
            big_cover_url: Self::cover(cu, 1000),
            service_url: Some(format!("https://music.yandex.ru/album/{id}")),
            cursor: artist_cursor,
            track: None,
        })
    }

    fn parse_artist(&self, o: &Value) -> Option<NodeItem> {
        let id = j_str_any(o, "id")?;
        let name = j_str(o, "name").unwrap_or("?").to_string();
        let cu = o.get("cover").and_then(|c| j_str(c, "uri"));
        Some(NodeItem {
            id: id.clone(),
            service_id: "ynd".into(),
            path: format!("ynd/artist-{id}"),
            name,
            summary: None,
            kind: NodeKind::Artist,
            content_kind: NodeKind::Directory,
            pageable: false,
            searchable: false,
            small_cover_url: Self::cover(cu, 200),
            big_cover_url: Self::cover(cu, 1000),
            service_url: Some(format!("https://music.yandex.ru/artist/{id}")),
            cursor: None,
            track: None,
        })
    }

    fn parse_playlist(&self, o: &Value) -> Option<NodeItem> {
        let owner = o
            .get("owner")
            .and_then(|ow| j_str_any(ow, "uid"))
            .or_else(|| j_str_any(o, "uid"))?;
        let kind = j_str_any(o, "kind")?;
        let id = format!("{owner}_{kind}");
        let cu = o
            .get("cover")
            .and_then(|c| {
                j_str(c, "uri").or_else(|| {
                    c.get("itemsUri")
                        .and_then(|a| a.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                })
            })
            .or_else(|| j_str(o, "ogImage"));
        let share = j_str(o, "playlistUuid")
            .filter(|s| !s.is_empty())
            .map(|u| format!("https://music.yandex.ru/playlists/{u}"))
            .unwrap_or_else(|| {
                let login = o
                    .get("owner")
                    .and_then(|ow| j_str(ow, "login"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&owner);
                format!("https://music.yandex.ru/users/{login}/playlists/{kind}")
            });
        let owner_name = o.get("owner").and_then(|ow| j_str(ow, "name")).map(str::to_string);
        Some(NodeItem {
            id: id.clone(),
            service_id: "ynd".into(),
            path: format!("ynd/playlist-{id}"),
            name: j_str(o, "title").unwrap_or("?").to_string(),
            summary: owner_name,
            kind: NodeKind::Playlist,
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: Self::cover(cu, 200),
            big_cover_url: Self::cover(cu, 1000),
            service_url: Some(share),
            cursor: None,
            track: None,
        })
    }

    async fn tracks_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut last_err = None;
        for chunk in ids.chunks(200) {
            match self
                .api_post_form(
                    "/tracks",
                    &[
                        ("track-ids", chunk.join(",")),
                        ("with-positions", "true".into()),
                    ],
                )
                .await
            {
                Ok(r) => {
                    for o in j_objs(Some(&r)) {
                        if let Some(t) = self.parse_track(o) {
                            out.push(t);
                        }
                    }
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        if out.is_empty() {
            if let Some(e) = last_err {
                return Err(e);
            }
        }
        Ok(out)
    }

    async fn file_info(&self, track: &Track, allow_aac_mp4: bool) -> Option<AudioSource> {
        if crate::core::NetStatus::manual_offline() {
            return None;
        }
        let tok = self.token()?;
        let ts = now_sec().to_string();
        let quality = "lossless";
        let codecs = if allow_aac_mp4 {
            FILE_INFO_CODECS_VLC
        } else {
            FILE_INFO_CODECS
        };
        let codecs_join: String = codecs.join("");
        let msg = format!("{ts}{}{quality}{codecs_join}raw", track.id);
        let mut mac = Hmac::<Sha256>::new_from_slice(FILE_INFO_KEY.as_bytes()).ok()?;
        mac.update(msg.as_bytes());
        let mut sign = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        sign.pop();

        let mut hdrs = self.req_headers(Some(&tok));
        hdrs.insert("X-Yandex-Music-Client", FILE_INFO_CLIENT.parse().unwrap());

        let resp = HTTP_STATELESS
            .get(format!("{API}/get-file-info"))
            .headers(hdrs)
            .query(&[
                ("ts", ts.as_str()),
                ("trackId", track.id.as_str()),
                ("quality", quality),
                ("codecs", &codecs.join(",")),
                ("transports", "raw"),
                ("sign", sign.as_str()),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        let info = val.get("result")?.get("downloadInfo")?;
        let url = j_str(info, "url")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                info.get("urls")?
                    .as_array()?
                    .iter()
                    .filter_map(|v| v.as_str())
                    .find(|s| !s.trim().is_empty())
            })?
            .to_string();
        let codec = j_str(info, "codec").unwrap_or("");
        let ext = if codec.ends_with("-mp4") {
            "m4a"
        } else if codec == "flac" {
            "flac"
        } else if codec.contains("aac") {
            "aac"
        } else {
            "mp3"
        };
        let kbps = if codec.starts_with("flac") {
            1411
        } else {
            j_i64(info, "bitrate").unwrap_or(320) as u32
        };
        let src_id = if codec.starts_with("flac") {
            "lossless".to_string()
        } else {
            format!("{ext}-{kbps}")
        };
        Some(AudioSource::new(src_id, Some(url), ext, kbps, StreamContainer::Progressive))
    }

    async fn mp3_download_url(&self, track: &Track, max_kbps: u32) -> anyhow::Result<AudioSource> {
        let r = self
            .api_get(&format!("/tracks/{}/download-info", track.id), &[])
            .await?;
        let all = j_objs(Some(&r));
        if all.is_empty() {
            anyhow::bail!("Яндекс: трек недоступен для воспроизведения");
        }
        let non_preview: Vec<&Value> = all
            .iter()
            .copied()
            .filter(|o| !j_bool(o, "preview"))
            .collect();
        if non_preview.is_empty() {
            if self.is_logged() {
                anyhow::bail!(
                    "Яндекс отдал только 30-секундный отрывок — проверьте подписку Плюс или войдите заново"
                );
            } else {
                anyhow::bail!(
                    "Нужен вход в Яндекс Музыку с подпиской Плюс — без входа доступны только 30-секундные отрывки"
                );
            }
        }
        let pool = non_preview;
        let mp3s: Vec<&Value> = pool
            .iter()
            .copied()
            .filter(|o| j_str(o, "codec") == Some("mp3"))
            .collect();
        let candidates = if mp3s.is_empty() { pool } else { mp3s };
        let pick = candidates
            .iter()
            .filter(|o| j_i64(o, "bitrateInKbps").unwrap_or(0) as u32 <= max_kbps)
            .max_by_key(|o| j_i64(o, "bitrateInKbps").unwrap_or(0))
            .or_else(|| candidates.iter().max_by_key(|o| j_i64(o, "bitrateInKbps").unwrap_or(0)))
            .copied()
            .ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
        let info_url = j_str(pick, "downloadInfoUrl")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Нет downloadInfoUrl"))?;
        let mut xml_opt = None;
        let mut xml_err = None;
        for attempt in 0..2 {
            // Не отправляем OAuth-токен на внешний MDS-хост downloadInfoUrl
            match HTTP_STATELESS
                .get(info_url)
                .header("Accept-Language", "ru")
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    xml_opt = Some(resp.text().await?);
                    break;
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    xml_err = Some(anyhow::anyhow!("Яндекс download-info HTTP {code}"));
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                    break;
                }
                Err(e) => {
                    xml_err = Some(e.into());
                    if attempt == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
        }
        let xml = match xml_opt {
            Some(x) => x,
            None => return Err(xml_err.unwrap_or_else(|| anyhow::anyhow!("Ошибка download-info"))),
        };
        let extract = |re: &Regex, name: &str| -> anyhow::Result<String> {
            re.captures(&xml)
                .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                .ok_or_else(|| anyhow::anyhow!("Нет {name} в download-info"))
        };
        let path = extract(&XML_PATH_RE, "path")?;
        let s = extract(&XML_S_RE, "s")?;
        let host = extract(&XML_HOST_RE, "host")?;
        let ts = extract(&XML_TS_RE, "ts")?;
        let mut md5 = Md5::new();
        let trimmed_path = path.strip_prefix('/').unwrap_or(&path);
        md5.update(format!("{DOWNLOAD_SALT}{trimmed_path}{s}").as_bytes());
        let sign = hex::encode(md5.finalize());
        let kbps = j_i64(pick, "bitrateInKbps").unwrap_or(192) as u32;
        let codec = j_str(pick, "codec").unwrap_or("mp3");
        let ext = if codec.ends_with("-mp4") {
            "m4a"
        } else if codec.contains("aac") {
            "aac"
        } else {
            "mp3"
        };
        Ok(AudioSource::new(
            format!("{ext}-{kbps}"),
            Some(format!("https://{host}/get-mp3/{sign}/{ts}{path}")),
            ext,
            kbps,
            StreamContainer::Progressive,
        ))
    }

    fn recent_wave(&self) -> Vec<String> {
        self.prefs
            .string("wave.recent")
            .map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    }

    async fn wave_feedback(
        &self,
        session: &WaveSession,
        ev_type: &str,
        track_id: Option<&str>,
        played_sec: Option<f64>,
    ) {
        let mut ev = json!({
            "type": ev_type,
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "from": format!("melos-radio-{}", session.station.replace(':', "-")),
        });
        if let Some(tid) = track_id {
            ev["trackId"] = json!(tid);
        }
        if let Some(sec) = played_sec {
            ev["totalPlayedSeconds"] = json!(sec);
        }
        let res = if session.legacy || session.id.is_empty() {
            let mut query: Vec<(&str, &str)> = Vec::new();
            if let Some(b) = session.batch.as_deref() {
                query.push(("batch-id", b));
            }
            self.api_post_json_ok(
                &format!("/rotor/station/{}/feedback", session.station),
                &query,
                &ev,
            )
            .await
        } else {
            let mut body = json!({ "event": ev });
            if let Some(b) = &session.batch {
                body["batchId"] = json!(b);
            }
            self.api_post_json_ok(
                &format!("/rotor/session/{}/feedback", session.id),
                &[],
                &body,
            )
            .await
        };
        if let Err(e) = res {
            crate::core::log_error(&format!(
                "Яндекс ротор feedback ({ev_type}, {}): {e}",
                session.station
            ));
        }
    }

    fn remember_wave_tracks(&self, session: &WaveSession, tracks: &[Track]) {
        let mut w = self.wave_of_track.write();
        if w.len() > 512 {
            let drop_keys: Vec<String> = w.keys().take(128).cloned().collect();
            for k in drop_keys {
                w.remove(&k);
            }
        }
        for t in tracks {
            w.insert(t.id.clone(), session.clone());
        }
    }

    async fn wave_next(&self, station: &str, cursor: Option<&str>) -> anyhow::Result<RadioUpdate> {
        let has_q = cursor
            .map(|c| self.wave_queues.read().contains_key(c))
            .unwrap_or(false);
        let fresh = cursor.is_none();
        let heard = self.recent_wave();

        let session_res = if fresh {
            let mut body = json!({
                "seeds": [station],
                "includeTracksInResponse": true,
            });
            if !heard.is_empty() {
                body["queue"] = json!(heard.iter().take(30).cloned().collect::<Vec<_>>());
            }
            Some(self.api_post_json("/rotor/session/new", &body).await)
        } else if has_q {
            let sid = cursor.unwrap();
            let q = self.wave_queues.read().get(sid).cloned().unwrap_or_default();
            Some(
                self.api_post_json(
                    &format!("/rotor/session/{sid}/tracks"),
                    &json!({ "queue": q }),
                )
                .await,
            )
        } else {
            None
        };

        if let Some(res) = session_res {
            match res {
                Ok(r) => {
                    let sid = j_str(&r, "radioSessionId")
                        .map(str::to_string)
                        .or_else(|| cursor.map(str::to_string))
                        .unwrap_or_default();
                    let seq: Vec<&Value> = j_objs(r.get("sequence"))
                        .into_iter()
                        .filter_map(|o| o.get("track"))
                        .collect();
                    let mut tracks: Vec<Track> =
                        seq.iter().filter_map(|t| self.parse_track(t)).collect();
                    if !tracks.is_empty() && !sid.is_empty() {
                        if fresh {
                            tracks.sort_by_key(|t| {
                                if heard
                                    .iter()
                                    .any(|h| h.split(':').next() == Some(t.id.as_str()))
                                {
                                    1
                                } else {
                                    0
                                }
                            });
                        }
                        let q_ids: Vec<String> = seq
                            .iter()
                            .filter_map(|t| {
                                let id = j_str_any(t, "id")?;
                                let aid = j_objs(t.get("albums"))
                                    .first()
                                    .and_then(|a| j_str_any(a, "id"));
                                Some(match aid {
                                    Some(a) => format!("{id}:{a}"),
                                    None => id,
                                })
                            })
                            .collect();
                        {
                            let mut wq = self.wave_queues.write();
                            if wq.len() >= 32 && !wq.contains_key(&sid) {
                                if let Some(first_k) = wq.keys().next().cloned() {
                                    wq.remove(&first_k);
                                }
                            }
                            wq.insert(sid.clone(), q_ids);
                        }
                        let prev_batch = self
                            .active_wave
                            .read()
                            .as_ref()
                            .filter(|s| s.id == sid)
                            .and_then(|s| s.batch.clone());
                        let session = WaveSession {
                            id: sid.clone(),
                            station: station.to_string(),
                            batch: j_str(&r, "batchId")
                                .map(str::to_string)
                                .or(prev_batch),
                            legacy: false,
                        };
                        *self.active_wave.write() = Some(session.clone());
                        self.remember_wave_tracks(&session, &tracks);
                        if fresh {
                            self.wave_feedback(&session, "radioStarted", None, None)
                                .await;
                        }
                        return Ok(RadioUpdate {
                            cursor: Some(sid),
                            tracks,
                        });
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("токен устарел") || msg.contains("офлайн-режим") {
                        return Err(e);
                    }
                    // Падаем в legacy-ротор только при отказе нового session API (400/404/410)
                    let is_not_supported = msg.contains("HTTP 400")
                        || msg.contains("HTTP 404")
                        || msg.contains("HTTP 410");
                    if !is_not_supported {
                        return Err(e);
                    }
                }
            }
        }

        // Legacy rotor fallback
        let mut params = vec![("settings2", "true".to_string())];
        if let Some(c) = cursor {
            if !has_q {
                params.push(("queue", c.to_string()));
            }
        }
        let r = self
            .api_get(&format!("/rotor/station/{station}/tracks"), &params)
            .await?;
        let tracks: Vec<Track> = j_objs(r.get("sequence"))
            .into_iter()
            .filter_map(|o| o.get("track"))
            .filter_map(|t| self.parse_track(t))
            .collect();
        if !tracks.is_empty() {
            let prev_batch = self
                .active_wave
                .read()
                .as_ref()
                .filter(|s| s.legacy && s.station == station)
                .and_then(|s| s.batch.clone());
            let session = WaveSession {
                id: String::new(),
                station: station.to_string(),
                batch: j_str(&r, "batchId")
                    .map(str::to_string)
                    .or(prev_batch),
                legacy: true,
            };
            *self.active_wave.write() = Some(session.clone());
            self.remember_wave_tracks(&session, &tracks);
            if fresh {
                self.wave_feedback(&session, "radioStarted", None, None).await;
            }
        }
        let next_cur = tracks.last().map(|t| t.id.clone());
        Ok(RadioUpdate {
            cursor: next_cur,
            tracks,
        })
    }

    async fn validate_and_save_token(&self, raw: &str) -> anyhow::Result<LoginStep> {
        let mut tok = raw.trim().to_string();
        if let Some(cap) = ACCESS_TOKEN_RE.captures(&tok) {
            tok = cap[1].to_string();
        }
        tok = tok.trim_start_matches("OAuth ").trim().to_string();
        if tok.is_empty() {
            anyhow::bail!("Пустой токен");
        }
        if reqwest::header::HeaderValue::from_str(&format!("OAuth {tok}")).is_err() {
            anyhow::bail!("Токен содержит недопустимые символы");
        }
        let resp = HTTP_STATELESS
            .get(format!("{API}/account/status"))
            .headers(self.req_headers(Some(&tok)))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("Токен не подошёл (HTTP {})", resp.status().as_u16());
        }
        let val: Value = resp.json().await?;
        let res = val.get("result").ok_or_else(|| anyhow::anyhow!("Токен не подошёл"))?;
        let plus = res.get("plus").map(|p| j_bool(p, "hasPlus")).unwrap_or(false);
        self.has_plus.store(plus, Ordering::Relaxed);
        let acc = res.get("account").ok_or_else(|| anyhow::anyhow!("Нет аккаунта"))?;
        let uid = j_i64(acc, "uid")
            .map(|u| u.to_string())
            .ok_or_else(|| anyhow::anyhow!("Токен не подошёл"))?;
        let name = j_str(acc, "displayName")
            .or_else(|| j_str(acc, "login"))
            .unwrap_or("")
            .to_string();
        self.wave_queues.write().clear();
        self.wave_of_track.write().clear();
        *self.active_wave.write() = None;
        *self.liked_url.write() = None;
        self.prefs.put_str("auth.token", tok);
        self.prefs.put_str("auth.uid", uid);
        self.prefs.put_str("auth.name", name);
        self.prefs.put_bool("auth.plus", plus);
        Ok(LoginStep::Success)
    }
}

impl MusicService for YandexService {
    fn id(&self) -> &'static str {
        "ynd"
    }
    fn name(&self) -> &'static str {
        "Яндекс Музыка"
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
            web_label: Some("Войти через Яндекс"),
            secondary_web_label: None,
            uses_device_auth: true,
            help_text: "Откройте ya.ru/device в вашем браузере (или отсканируйте QR) и введите код — вход выполнится автоматически без Chromium.",
            variants: vec![CredentialVariant {
                id: "token",
                label: "OAuth-токен",
                fields: vec![CredentialField {
                    id: "token",
                    label: "OAuth-токен или ссылка #access_token=...",
                    secure: true,
                }],
            }],
        })
    }

    fn start_device_login(&self) -> BoxFut<'_, anyhow::Result<DeviceAuthPrompt>> {
        Box::pin(async move {
            let resp = HTTP_STATELESS
                .post("https://oauth.yandex.ru/device/code")
                .form(&[("client_id", OAUTH_CLIENT_ID)])
                .send()
                .await?;
            if !resp.status().is_success() {
                anyhow::bail!("Яндекс OAuth HTTP {}", resp.status().as_u16());
            }
            let val: Value = resp.json().await?;
            let device_code = j_str(&val, "device_code")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("Яндекс не выдал device_code"))?
                .to_string();
            let user_code = j_str(&val, "user_code")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("Яндекс не выдал код входа"))?
                .to_string();
            let url = j_str(&val, "verification_url")
                .filter(|s| !s.is_empty())
                .unwrap_or("https://ya.ru/device")
                .to_string();
            let interval = j_i64(&val, "interval").unwrap_or(5).clamp(3, 15) as u64;
            let expires_in = j_i64(&val, "expires_in").unwrap_or(300).max(60);
            let mut state = HashMap::new();
            state.insert("device_code".into(), device_code);
            Ok(DeviceAuthPrompt {
                url,
                user_code: Some(user_code),
                show_qr: true,
                hint: "Откройте ya.ru/device в браузере (или на телефоне по QR) и введите этот код — он скопирован в буфер.".into(),
                open_label: "Открыть ya.ru/device".into(),
                poll_interval_sec: interval,
                expires_at: now_sec() + expires_in,
                state,
            })
        })
    }

    fn poll_device_login(
        &self,
        state: &HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<DeviceAuthPoll>> {
        let code = state.get("device_code").cloned().unwrap_or_default();
        Box::pin(async move {
            if code.is_empty() {
                return Ok(DeviceAuthPoll::Expired);
            }
            let resp = HTTP_STATELESS
                .post("https://oauth.yandex.ru/token")
                .form(&[
                    ("grant_type", "device_code"),
                    ("code", code.as_str()),
                    ("client_id", OAUTH_CLIENT_ID),
                    ("client_secret", OAUTH_CLIENT_SECRET),
                ])
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                if status.is_server_error() || status.as_u16() == 429 {
                    return Ok(DeviceAuthPoll::Pending {
                        status: Some("Ожидаю ответа Яндекса…".into()),
                    });
                }
                anyhow::bail!("Яндекс OAuth HTTP {}", status.as_u16());
            };
            if let Some(tok) = j_str(&val, "access_token").filter(|s| !s.is_empty()) {
                self.validate_and_save_token(tok).await?;
                return Ok(DeviceAuthPoll::Success);
            }
            match j_str(&val, "error") {
                Some("authorization_pending" | "slow_down") => Ok(DeviceAuthPoll::Pending {
                    status: Some("Ожидаю подтверждения на ya.ru/device…".into()),
                }),
                Some("expired_token") => Ok(DeviceAuthPoll::Expired),
                Some("access_denied") => anyhow::bail!("Вход отклонён в Яндексе"),
                _ => anyhow::bail!(
                    "Яндекс: {}",
                    j_str(&val, "error_description")
                        .or_else(|| j_str(&val, "error"))
                        .unwrap_or("ошибка входа")
                ),
            }
        })
    }

    fn credentials_login(
        &self,
        _variant_id: &str,
        args: HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<LoginStep>> {
        Box::pin(async move {
            let raw = args.get("token").cloned().unwrap_or_default();
            self.validate_and_save_token(&raw).await
        })
    }

    fn logout(&self) {
        self.prefs.remove("auth.token");
        self.prefs.remove("auth.uid");
        self.prefs.remove("auth.name");
        self.prefs.remove("auth.plus");
        self.prefs.remove("wave.recent");
        self.has_plus.store(false, Ordering::Relaxed);
        self.wave_queues.write().clear();
        self.wave_of_track.write().clear();
        *self.active_wave.write() = None;
        *self.liked_url.write() = None;
    }

    fn on_create(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if self.is_logged() {
                if let Ok(r) = self.api_get("/account/status", &[]).await {
                    let plus = r.get("plus").map(|p| j_bool(p, "hasPlus")).unwrap_or(false);
                    self.has_plus.store(plus, Ordering::Relaxed);
                    self.prefs.put_bool("auth.plus", plus);
                }
            }
        })
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        let mut out = Vec::new();
        if self.is_logged() {
            out.push(NodeItem::root("ynd", "myWave", "Моя волна", NodeKind::Radio, NodeKind::Track, true, false));
        }
        out.extend([
            NodeItem::root("ynd", "chart", "Чарт", NodeKind::Directory, NodeKind::Track, false, false),
            NodeItem::root("ynd", "newReleases", "Новые релизы", NodeKind::Directory, NodeKind::Album, false, false),
        ]);
        if self.is_logged() {
            out.extend([
                NodeItem::root("ynd", "myTracks", "Мне нравится", NodeKind::Directory, NodeKind::Track, false, false),
                NodeItem::root("ynd", "myPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, false, false),
                NodeItem::root("ynd", "myAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
                NodeItem::root("ynd", "myArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, false, false),
            ]);
        }
        out.extend([
            NodeItem::root("ynd", "searchTracks", "Треки", NodeKind::Directory, NodeKind::Track, true, true),
            NodeItem::root("ynd", "searchAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, true, true),
            NodeItem::root("ynd", "searchArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, true, true),
            NodeItem::root("ynd", "searchPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, true, true),
        ]);
        out
    }

    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("ynd/").unwrap_or(&path);
            if let Some(id) = rest.strip_prefix("album-") {
                let r = self.api_get(&format!("/albums/{id}/with-tracks"), &[]).await?;
                return self.parse_album(&r).ok_or_else(|| anyhow::anyhow!("Альбом недоступен"));
            }
            if let Some(id) = rest.strip_prefix("artist-") {
                if let Some(aid) = id.strip_suffix("/tracks") {
                    return Ok(NodeItem::root("ynd", &format!("artist-{aid}/tracks"), "Популярные треки", NodeKind::Directory, NodeKind::Track, true, false));
                }
                if let Some(aid) = id.strip_suffix("/albums") {
                    return Ok(NodeItem::root("ynd", &format!("artist-{aid}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false));
                }
                if let Some(aid) = id.strip_suffix("/similar") {
                    return Ok(NodeItem::root("ynd", &format!("artist-{aid}/similar"), "Похожие исполнители", NodeKind::Directory, NodeKind::Artist, false, false));
                }
                let r = self.api_get(&format!("/artists/{id}/brief-info"), &[]).await?;
                return r
                    .get("artist")
                    .and_then(|a| self.parse_artist(a))
                    .ok_or_else(|| anyhow::anyhow!("Нет исполнителя"));
            }
            if let Some(id) = rest.strip_prefix("playlist-") {
                let (owner, kind) = id.rsplit_once('_').ok_or_else(|| anyhow::anyhow!("Плохой плейлист"))?;
                let r = self
                    .api_get(
                        &format!("/users/{owner}/playlists/{kind}"),
                        &[("rich-tracks", "false".into())],
                    )
                    .await?;
                return self.parse_playlist(&r).ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
            }
            if let Some(id) = rest.strip_prefix("station-") {
                let name = if id.starts_with("track_") {
                    "Волна по треку"
                } else {
                    "Волна исполнителя"
                };
                return Ok(NodeItem {
                    id: id.to_string(),
                    service_id: "ynd".into(),
                    path: format!("ynd/station-{id}"),
                    name: name.into(),
                    summary: None,
                    kind: NodeKind::Radio,
                    content_kind: NodeKind::Track,
                    pageable: true,
                    searchable: false,
                    small_cover_url: None,
                    big_cover_url: None,
                    service_url: None,
                    cursor: None,
                    track: None,
                });
            }
            if let Some(tid) = rest.strip_prefix("track-") {
                if let Some(id) = tid.strip_suffix("/similar") {
                    return Ok(NodeItem::root("ynd", &format!("track-{id}/similar"), "Похожие треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                let t = self.tracks_by_ids(&[tid.to_string()]).await?.into_iter().next()
                    .ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
                return Ok(NodeItem::from_track(t));
            }
            if let Some(r) = self.root_nodes().into_iter().find(|n| n.path == path || n.id == rest) {
                return Ok(r);
            }
            anyhow::bail!("Раздел {path} не найден")
        })
    }

    fn get_node_content(&self, path: &str, page: Option<usize>) -> BoxFut<'_, anyhow::Result<Vec<NodeItem>>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("ynd/").unwrap_or(&path);
            let p = page.unwrap_or(0);

            if rest == "chart" {
                let r = self.api_get("/landing3/chart", &[]).await?;
                return Ok(j_objs(r.get("chart").and_then(|c| c.get("tracks")))
                    .into_iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if rest == "newReleases" {
                let r = self.api_get("/landing3/new-releases", &[]).await?;
                let ids: Vec<String> = r
                    .get("newReleases")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_i64().map(|n| n.to_string()).or_else(|| x.as_str().map(str::to_string))).collect())
                    .unwrap_or_default();
                if ids.is_empty() {
                    return Ok(Vec::new());
                }
                let mut albums = Vec::new();
                let mut last_err = None;
                for chunk in ids.chunks(100) {
                    match self
                        .api_get("/albums", &[("album-ids", chunk.join(","))])
                        .await
                    {
                        Ok(al) => {
                            albums.extend(
                                j_objs(Some(&al))
                                    .into_iter()
                                    .filter_map(|o| self.parse_album(o)),
                            );
                        }
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }
                }
                if albums.is_empty() {
                    if let Some(e) = last_err {
                        return Err(e);
                    }
                }
                return Ok(albums);
            }
            if rest == "myTracks" {
                return Ok(self.get_liked_tracks().await?.into_iter().map(NodeItem::from_track).collect());
            }
            if rest == "myAlbums" {
                let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
                let r = self.api_get(&format!("/users/{uid}/likes/albums"), &[("rich", "true".into())]).await?;
                return Ok(j_objs(Some(&r))
                    .into_iter()
                    .filter_map(|o| self.parse_album(o.get("album").unwrap_or(o)))
                    .collect());
            }
            if rest == "myArtists" {
                let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
                let r = self.api_get(&format!("/users/{uid}/likes/artists"), &[("with-timestamps", "false".into())]).await?;
                return Ok(j_objs(Some(&r))
                    .into_iter()
                    .filter_map(|o| self.parse_artist(o.get("artist").unwrap_or(o)))
                    .collect());
            }
            if rest == "myPlaylists" {
                let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
                let own = self.api_get(&format!("/users/{uid}/playlists/list"), &[]).await?;
                let mut out: Vec<NodeItem> = j_objs(Some(&own)).into_iter().filter_map(|o| self.parse_playlist(o)).collect();
                if let Ok(liked) = self.api_get(&format!("/users/{uid}/likes/playlists"), &[]).await {
                    for o in j_objs(Some(&liked)) {
                        if let Some(pl) = o.get("playlist").and_then(|x| self.parse_playlist(x)) {
                            out.push(pl);
                        }
                    }
                }
                return Ok(out);
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                let stype = match kind_key {
                    "searchTracks" => "track",
                    "searchAlbums" => "album",
                    "searchArtists" => "artist",
                    "searchPlaylists" => "playlist",
                    _ => "track",
                };
                let r = self
                    .api_get(
                        "/search",
                        &[
                            ("text", q),
                            ("type", stype.into()),
                            ("page", p.to_string()),
                            ("nocorrect", "false".into()),
                        ],
                    )
                    .await?;
                let results = j_objs(r.get(format!("{stype}s")).and_then(|x| x.get("results")));
                return Ok(match stype {
                    "track" => results.into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect(),
                    "album" => results.into_iter().filter_map(|o| self.parse_album(o)).collect(),
                    "artist" => results.into_iter().filter_map(|o| self.parse_artist(o)).collect(),
                    _ => results.into_iter().filter_map(|o| self.parse_playlist(o)).collect(),
                });
            }
            if let Some(id) = rest.strip_prefix("album-") {
                let r = self.api_get(&format!("/albums/{id}/with-tracks"), &[]).await?;
                let mut out = Vec::new();
                if let Some(vols) = r.get("volumes").and_then(|v| v.as_array()) {
                    for v in vols {
                        for o in j_objs(Some(v)) {
                            if let Some(t) = self.parse_track(o) {
                                out.push(NodeItem::from_track(t));
                            }
                        }
                    }
                }
                return Ok(out);
            }
            if let Some(id) = rest.strip_prefix("playlist-") {
                let (owner, kind) = id.rsplit_once('_').ok_or_else(|| anyhow::anyhow!("Плохой плейлист"))?;
                let r = self.api_get(&format!("/users/{owner}/playlists/{kind}"), &[]).await?;
                let items = j_objs(r.get("tracks"));
                let full: Vec<Track> = items
                    .iter()
                    .filter_map(|o| o.get("track").and_then(|t| self.parse_track(t)))
                    .collect();
                let embedded_count = items.iter().filter(|o| o.get("track").is_some()).count();
                if embedded_count == items.len() {
                    return Ok(full.into_iter().map(NodeItem::from_track).collect());
                }
                let ids: Vec<String> = items
                    .iter()
                    .filter_map(|o| {
                        let tid = j_str_any(o, "id")?;
                        Some(match j_str_any(o, "albumId") {
                            Some(aid) => format!("{tid}:{aid}"),
                            None => tid,
                        })
                    })
                    .collect();
                return Ok(self.tracks_by_ids(&ids).await?.into_iter().map(NodeItem::from_track).collect());
            }
            if let Some(tid) = rest.strip_prefix("track-").and_then(|s| s.strip_suffix("/similar")) {
                let r = self.api_get(&format!("/tracks/{tid}/similar"), &[]).await?;
                return Ok(j_objs(r.get("similarTracks"))
                    .into_iter()
                    .filter_map(|o| self.parse_track(o))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/tracks")) {
                let r = self
                    .api_get(
                        &format!("/artists/{aid}/tracks"),
                        &[("page", p.to_string()), ("page-size", "30".into())],
                    )
                    .await?;
                return Ok(j_objs(r.get("tracks")).into_iter().filter_map(|o| self.parse_track(o)).map(NodeItem::from_track).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/albums")) {
                let r = self
                    .api_get(
                        &format!("/artists/{aid}/direct-albums"),
                        &[("page-size", "100".into()), ("sort-by", "year".into())],
                    )
                    .await?;
                return Ok(j_objs(r.get("albums")).into_iter().filter_map(|o| self.parse_album(o)).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/similar")) {
                let r = self.api_get(&format!("/artists/{aid}/brief-info"), &[]).await?;
                return Ok(j_objs(r.get("similarArtists")).into_iter().filter_map(|o| self.parse_artist(o)).collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(vec![
                    NodeItem::root("ynd", &format!("artist-{aid}/tracks"), "Популярные треки", NodeKind::Directory, NodeKind::Track, true, false),
                    NodeItem::root("ynd", &format!("artist-{aid}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
                    NodeItem::root("ynd", &format!("artist-{aid}/similar"), "Похожие исполнители", NodeKind::Directory, NodeKind::Artist, false, false),
                ]);
            }
            Ok(Vec::new())
        })
    }

    fn get_radio_next(&self, path: &str, cursor: Option<&str>) -> BoxFut<'_, anyhow::Result<RadioUpdate>> {
        let station = if path.ends_with("myWave") {
            "user:onyourwave".to_string()
        } else if let Some(s) = path.strip_prefix("ynd/station-") {
            s.replacen('_', ":", 1)
        } else {
            "user:onyourwave".to_string()
        };
        let cursor = cursor.map(str::to_string);
        Box::pin(async move { self.wave_next(&station, cursor.as_deref()).await })
    }

    fn related_paths(&self, node: &NodeItem) -> Vec<NamedPath> {
        let mut out = Vec::new();
        if let Some(t) = &node.track {
            out.push(NamedPath {
                name: "Волна по треку".into(),
                kind: NodeKind::Radio,
                service_id: "ynd".into(),
                path: format!("ynd/station-track_{}", t.id),
            });
            if let Some(aid) = &t.album_id {
                out.push(NamedPath {
                    name: t.album_name.clone().unwrap_or_else(|| "Альбом".into()),
                    kind: NodeKind::Album,
                    service_id: "ynd".into(),
                    path: format!("ynd/album-{aid}"),
                });
            }
            for (aid, aname) in t.artist_ids.iter().zip(t.artist_names.iter()) {
                out.push(NamedPath {
                    name: aname.clone(),
                    kind: NodeKind::Artist,
                    service_id: "ynd".into(),
                    path: format!("ynd/artist-{aid}"),
                });
            }
            out.push(NamedPath {
                name: "Похожие треки".into(),
                kind: NodeKind::Track,
                service_id: "ynd".into(),
                path: format!("ynd/track-{}/similar", t.id),
            });
        } else if node.kind == NodeKind::Artist {
            out.push(NamedPath {
                name: "Волна исполнителя".into(),
                kind: NodeKind::Radio,
                service_id: "ynd".into(),
                path: format!("ynd/station-artist_{}", node.id),
            });
        } else if node.kind == NodeKind::Album {
            if let Some((aid, aname)) = node.cursor.as_deref().and_then(|c| c.split_once('|')) {
                out.push(NamedPath {
                    name: aname.to_string(),
                    kind: NodeKind::Artist,
                    service_id: "ynd".into(),
                    path: format!("ynd/artist-{aid}"),
                });
            }
        }
        out
    }

    fn can_handle_url(&self, url: &str) -> bool {
        PLAYLIST_UUID_RE.is_match(url)
            || TRACK_URL_RE.is_match(url)
            || ALBUM_URL_RE.is_match(url)
            || ARTIST_URL_RE.is_match(url)
            || USER_PL_URL_RE.is_match(url)
    }

    fn get_node_from_url(&self, url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let url = url.to_string();
        Box::pin(async move {
            if let Some(c) = PLAYLIST_UUID_RE.captures(&url) {
                let r = self
                    .api_get(&format!("/playlist/{}", &c[1]), &[("rich-tracks", "false".into())])
                    .await?;
                return self.parse_playlist(&r).ok_or_else(|| anyhow::anyhow!("Плейлист недоступен"));
            }
            if let Some(c) = TRACK_URL_RE.captures(&url) {
                return self.get_node(&format!("ynd/track-{}", &c[1])).await;
            }
            if let Some(c) = ALBUM_URL_RE.captures(&url) {
                return self.get_node(&format!("ynd/album-{}", &c[1])).await;
            }
            if let Some(c) = ARTIST_URL_RE.captures(&url) {
                return self.get_node(&format!("ynd/artist-{}", &c[1])).await;
            }
            if let Some(c) = USER_PL_URL_RE.captures(&url) {
                return self.get_node(&format!("ynd/playlist-{}_{}", &c[1], &c[2])).await;
            }
            anyhow::bail!("Ссылка Яндекс Музыки не распознана")
        })
    }

    fn get_tracks_by_media_ids(&self, media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: Vec<String> = media_ids.iter().map(|m| parse_media_id(m).1.to_string()).collect();
        Box::pin(async move { self.tracks_by_ids(&ids).await })
    }

    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
            let r = self.api_get(&format!("/users/{uid}/likes/tracks"), &[]).await?;
            let ids: Vec<String> = j_objs(r.get("library").and_then(|l| l.get("tracks")))
                .into_iter()
                .filter_map(|t| {
                    let id = j_str_any(t, "id")?;
                    Some(match j_str_any(t, "albumId") {
                        Some(aid) => format!("{id}:{aid}"),
                        None => id,
                    })
                })
                .collect();
            self.tracks_by_ids(&ids).await
        })
    }

    fn get_disliked_media_ids(&self) -> BoxFut<'_, anyhow::Result<Vec<String>>> {
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
            let r = self.api_get(&format!("/users/{uid}/dislikes/tracks"), &[]).await?;
            let ids: Vec<String> = j_objs(r.get("library").and_then(|l| l.get("tracks")))
                .into_iter()
                .filter_map(|t| j_str_any(t, "id").map(|id| build_media_id("ynd", &id)))
                .collect();
            Ok(ids)
        })
    }

    fn set_like(&self, track: &Track, like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        let track_id = track.id.clone();
        let tid = match &track.album_id {
            Some(a) => format!("{}:{a}", track.id),
            None => track.id.clone(),
        };
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
            let action = if like { "add-multiple" } else { "remove" };
            let _ = self
                .api_post_form(&format!("/users/{uid}/likes/tracks/{action}"), &[("track-ids", tid.clone())])
                .await?;
            let session = self.wave_of_track.read().get(&track_id).cloned();
            if let Some(session) = session {
                self.wave_feedback(
                    &session,
                    if like { "like" } else { "unlike" },
                    Some(&tid),
                    None,
                )
                .await;
            }
            Ok(())
        })
    }

    fn set_dislike(&self, track: &Track, on: bool, played_ms: Option<i64>) -> BoxFut<'_, anyhow::Result<()>> {
        let track_id = track.id.clone();
        let tid = match &track.album_id {
            Some(a) => format!("{}:{a}", track.id),
            None => track.id.clone(),
        };
        let played_sec = played_ms.map(|ms| (ms.max(0) as f64) / 1000.0);
        Box::pin(async move {
            let uid = self.uid().ok_or_else(|| anyhow::anyhow!("Нужен вход в Яндекс Музыку"))?;
            let action = if on { "add-multiple" } else { "remove" };
            let _ = self
                .api_post_form(
                    &format!("/users/{uid}/dislikes/tracks/{action}"),
                    &[("track-ids", tid.clone())],
                )
                .await?;
            // Отправляем сигнал dislike/undislike прямо в активную сессию «Моей волны» (или базовую станцию рекомендаций),
            // чтобы ротор Яндекса сразу перестроил выдачу рекомендаций.
            let session = self
                .wave_of_track
                .read()
                .get(&track_id)
                .cloned()
                .or_else(|| self.active_wave.read().clone())
                .unwrap_or_else(|| WaveSession {
                    id: String::new(),
                    station: "user:onyourwave".to_string(),
                    batch: None,
                    legacy: true,
                });
            self.wave_feedback(
                &session,
                if on { "dislike" } else { "undislike" },
                Some(&tid),
                played_sec,
            )
            .await;
            let mut rec = self.recent_wave();
            rec.retain(|x| x != &tid);
            if on {
                rec.insert(0, tid);
                rec.truncate(60);
            }
            self.prefs.put_str("wave.recent", rec.join(","));
            Ok(())
        })
    }

    fn on_track_event(&self, track: &Track, started: bool, played_ms: i64) -> BoxFut<'_, ()> {
        let track = track.clone();
        Box::pin(async move {
            let session = match self.wave_of_track.read().get(&track.id).cloned() {
                Some(s) => s,
                None => return,
            };
            let id = match &track.album_id {
                Some(a) => format!("{}:{a}", track.id),
                None => track.id.clone(),
            };
            if started {
                self.wave_feedback(&session, "trackStarted", Some(&id), None).await;
                let mut rec = self.recent_wave();
                rec.retain(|x| x != &id);
                rec.insert(0, id);
                rec.truncate(60);
                self.prefs.put_str("wave.recent", rec.join(","));
            } else {
                let finished = track.duration_ms > 0 && played_ms >= track.duration_ms - 5000;
                self.wave_feedback(
                    &session,
                    if finished { "trackFinished" } else { "skip" },
                    Some(&id),
                    Some(played_ms as f64 / 1000.0),
                )
                .await;
            }
        })
    }

    fn resolve_best_source(&self, track: &Track, for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            let max_kbps = if for_download {
                100_000
            } else {
                crate::audio::player::PLAYER.quality().max_kbps()
            };
            if max_kbps >= 1000 && self.is_logged() {
                let allow_aac_mp4 = for_download || crate::audio::engine::vlc_available();
                if let Some(src) = self.file_info(&track, allow_aac_mp4).await {
                    return Ok(src);
                }
            }
            self.mp3_download_url(&track, max_kbps.min(320)).await
        })
    }

    fn resolve_fallback_source(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            // При ошибке lossless/flac-mp4 в VLC/Symphonia переключаемся на надёжный MP3 с учётом выбранного качества
            let max_kbps = crate::audio::player::PLAYER.quality().max_kbps().min(320);
            Ok(Some(self.mp3_download_url(&track, max_kbps).await?))
        })
    }

    fn get_lyrics(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<Lyrics>>> {
        let track = track.clone();
        Box::pin(async move {
            let formats: &[bool] = match track.extra.get("lyrics").map(|s| s.as_str()) {
                Some("none") => return Ok(None),
                Some("sync") => &[true],
                Some("text") => &[false],
                _ => &[true, false],
            };
            for &sync in formats {
                let ts = now_sec().to_string();
                let mut mac = Hmac::<Sha256>::new_from_slice(LYRICS_KEY.as_bytes())?;
                mac.update(format!("{}{ts}", track.id).as_bytes());
                let sign =
                    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
                let Ok(r) = self
                    .api_get(
                        &format!("/tracks/{}/lyrics", track.id),
                        &[
                            ("format", if sync { "LRC" } else { "TEXT" }.into()),
                            ("timeStamp", ts),
                            ("sign", sign),
                        ],
                    )
                    .await
                else {
                    continue;
                };
                let Some(url) = j_str(&r, "downloadUrl") else {
                    continue;
                };
                let Ok(resp) = HTTP_STATELESS.get(url).send().await else {
                    continue;
                };
                if !resp.status().is_success() {
                    continue;
                }
                let text = resp.text().await?;
                if text.trim().is_empty() {
                    continue;
                }
                if sync {
                    return Ok(Some(crate::lyrics::parse_lrc(
                        &text,
                        &track.artists_str(),
                        &track.title,
                    )));
                } else {
                    return Ok(Some(Lyrics::plain_only(text)));
                }
            }
            Ok(None)
        })
    }

    fn liked_playlist_url(&self) -> BoxFut<'_, Option<String>> {
        Box::pin(async move {
            let uid = self.uid()?;
            if let Some((u, url)) = self.liked_url.read().as_ref() {
                if u == &uid {
                    return Some(url.clone());
                }
            }
            let url = self
                .get_node(&format!("ynd/playlist-{uid}_3"))
                .await
                .ok()
                .and_then(|n| n.service_url)
                .unwrap_or_else(|| format!("https://music.yandex.ru/users/{uid}/playlists/3"));
            *self.liked_url.write() = Some((uid, url.clone()));
            Some(url)
        })
    }
}
