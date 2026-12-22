use crate::core::model::{
    build_media_id, parse_media_id, AudioSource, Lyrics, NamedPath, NodeItem, NodeKind,
    StreamContainer, SyncedLine, Track,
};
use crate::core::{now_sec, JsonStore, HTTP_STATELESS};
use crate::services::vk::merge_set_cookies;
use crate::services::{
    j_i64, j_objs, j_str, prefs_for, BoxFut, CredentialField, CredentialVariant, LoginDescriptor,
    LoginStep, MusicService, RadioUpdate, SERVICES,
};
use futures_util::future::join_all;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use regex::Regex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const ORIGIN: &str = "https://music.youtube.com";
const API: &str = "https://music.youtube.com/youtubei/v1";
const MOBILE_PLAYER_API: &str = "https://youtubei.googleapis.com/youtubei/v1/player";
const WEB_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

fn web_client_version() -> String {
    format!("1.{}.01.00", chrono::Utc::now().format("%Y%m%d"))
}

const PARAM_SONGS: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA==";
const PARAM_ALBUMS: &str = "EgWKAQIYAWoKEAkQChAFEAMQBA==";
const PARAM_ARTISTS: &str = "EgWKAQIgAWoKEAkQChAFEAMQBA==";
const PARAM_PLAYLISTS: &str = "EgWKAQIoAWoKEAkQChAFEAMQBA==";

static SIZE_PARAM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"=w\d+-h\d+[^&\s]*|=s\d+[^&\s]*").unwrap());
static DURATION_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(\d{1,2}:)?\d{1,2}:\d{2}$").unwrap());
static YEAR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(19|20)\d{2}$").unwrap());
static WATCH_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:music\.|www\.|m\.)?youtube\.com/watch\?[^#\s]*\bv=([A-Za-z0-9_-]{11})").unwrap());
static SHORT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"youtu\.be/([A-Za-z0-9_-]{11})").unwrap());
static PLAYLIST_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:music\.|www\.|m\.)?youtube\.com/playlist\?[^#\s]*\blist=([A-Za-z0-9_-]+)").unwrap());
static BROWSE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"music\.youtube\.com/browse/([A-Za-z0-9_-]+)").unwrap());
static CHANNEL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:music\.|www\.|m\.)?youtube\.com/channel/(UC[A-Za-z0-9_-]+)").unwrap());
static CURL_COOKIE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(?:(?:-H\s+'cookie:\s*|-b\s+')([^'\r\n]+)'|(?:-H\s+"cookie:\s*|-b\s+"|"cookie"\s*:\s*")([^"\r\n]+)")"#).unwrap()
});
static CURL_AUTHUSER_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(?:x-goog-authuser['"]?\s*:\s*['"]?)(\d+)"#).unwrap()
});

pub struct YtmService {
    prefs: Arc<JsonStore>,
    continuations: RwLock<HashMap<String, String>>,
    radio_seen: RwLock<HashMap<String, HashSet<String>>>,
    cookie_lock: parking_lot::Mutex<()>,
}

impl YtmService {
    pub fn new() -> Self {
        Self {
            prefs: prefs_for("ytm"),
            continuations: RwLock::new(HashMap::new()),
            radio_seen: RwLock::new(HashMap::new()),
            cookie_lock: parking_lot::Mutex::new(()),
        }
    }

    fn save_continuation(&self, ns: &str, page: usize, tok: Option<String>) {
        let mut map = self.continuations.write();
        if page == 0 {
            let pref = format!("{ns}:");
            map.retain(|k, _| !k.starts_with(&pref));
        }
        if map.len() > 64 {
            map.clear();
        }
        if let Some(nt) = tok {
            map.insert(format!("{ns}:{}", page + 1), nt);
        }
    }

    fn sapisid(&self) -> Option<String> {
        self.prefs.string("auth.sapisid").filter(|s| !s.is_empty())
    }
    fn manual_cookie(&self) -> Option<String> {
        self.prefs.string("auth.cookie").filter(|s| !s.is_empty())
    }
    fn auth_user(&self) -> String {
        self.prefs
            .string("auth.authuser")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".into())
    }

    fn sha1_sig(now: i64, sid: &str) -> String {
        let mut h = Sha1::new();
        h.update(format!("{now} {sid} {ORIGIN}").as_bytes());
        format!("{now}_{}", hex::encode(h.finalize()))
    }

    fn auth_header(&self, fallback_sapisid: &str) -> String {
        let now = now_sec();
        let cookie = self.manual_cookie().unwrap_or_default();
        let mut parts = Vec::new();
        let mut sap = None;
        let mut p1 = None;
        let mut p3 = None;
        for kv in cookie.split(';') {
            if let Some((k, v)) = kv.trim().split_once('=') {
                let v = v.trim();
                if v.is_empty() {
                    continue;
                }
                match k.trim() {
                    "SAPISID" => sap = Some(v),
                    "__Secure-1PAPISID" => p1 = Some(v),
                    "__Secure-3PAPISID" => p3 = Some(v),
                    _ => {}
                }
            }
        }
        let main_sap = sap.or(p3).unwrap_or(fallback_sapisid);
        parts.push(format!("SAPISIDHASH {}", Self::sha1_sig(now, main_sap)));
        if let Some(v) = p1 {
            parts.push(format!("SAPISID1PHASH {}", Self::sha1_sig(now, v)));
        }
        if let Some(v) = p3 {
            parts.push(format!("SAPISID3PHASH {}", Self::sha1_sig(now, v)));
        }
        parts.join(" ")
    }

    fn web_context() -> Value {
        json!({
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": web_client_version(),
                "hl": "ru",
                "gl": "US"
            }
        })
    }

    async fn post_api(&self, endpoint: &str, body: &Value, extra: &[(&str, &str)]) -> anyhow::Result<Value> {
        if crate::core::NetStatus::manual_offline() {
            anyhow::bail!("Включён офлайн-режим");
        }
        let ver = web_client_version();
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..2 {
            let mut req = HTTP_STATELESS
                .post(format!("{API}/{endpoint}"))
                .query(&[("prettyPrint", "false")])
                .query(extra)
                .header("Origin", ORIGIN)
                .header("Referer", format!("{ORIGIN}/"))
                .header("X-Origin", ORIGIN)
                .header("X-Youtube-Client-Name", "67")
                .header("X-Youtube-Client-Version", &ver)
                .header("User-Agent", WEB_UA);
            if let Some(sid) = self.sapisid() {
                req = req
                    .header("Authorization", self.auth_header(&sid))
                    .header("X-Goog-AuthUser", self.auth_user());
            }
            if let Some(c) = self.manual_cookie() {
                req = req.header("Cookie", c);
            }
            match req.json(body).send().await {
                Ok(resp) => {
                    // Атомарно сохраняем ротируемые PSIDTS/SAPISID-куки под cookie_lock
                    let set_cookies: Vec<String> = resp
                        .headers()
                        .get_all(reqwest::header::SET_COOKIE)
                        .iter()
                        .filter_map(|h| h.to_str().ok().map(str::to_string))
                        .collect();
                    if !set_cookies.is_empty() {
                        let _cg = self.cookie_lock.lock();
                        if let Some(cur_cookie) = self.manual_cookie() {
                            let merged = merge_set_cookies(&cur_cookie, &set_cookies);
                            if merged != cur_cookie && !merged.is_empty() {
                                if let Some(new_sap) = merged
                                    .split(';')
                                    .filter_map(|p| p.trim().split_once('='))
                                    .find(|(k, _)| matches!(k.trim(), "SAPISID" | "__Secure-3PAPISID" | "__Secure-1PAPISID"))
                                    .map(|(_, v)| v.trim().to_string())
                                    .filter(|v| !v.is_empty())
                                {
                                    self.prefs.put_str("auth.sapisid", new_sap);
                                }
                                self.prefs.put_str("auth.cookie", merged);
                            }
                        }
                    }
                    let code = resp.status().as_u16();
                    if resp.status().is_success() {
                        return Ok(resp.json().await?);
                    }
                    if attempt == 0 && (code == 429 || code >= 500) {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        continue;
                    }
                    if code == 401 || (code == 403 && self.is_logged()) {
                        anyhow::bail!("YouTube Music: сессия устарела — обновите Cookie");
                    }
                    anyhow::bail!("YouTube Music HTTP {code}");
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
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Ошибка запроса YouTube Music")))
    }

    async fn browse(&self, browse_id: &str, cont: Option<&str>) -> anyhow::Result<Value> {
        let body = if let Some(c) = cont {
            json!({ "context": Self::web_context(), "continuation": c })
        } else {
            json!({ "context": Self::web_context(), "browseId": browse_id })
        };
        let extra = match cont {
            Some(c) => vec![("ctoken", c), ("continuation", c)],
            None => vec![],
        };
        self.post_api("browse", &body, &extra).await
    }

    async fn search_raw(&self, query: &str, params: &str, cont: Option<&str>) -> anyhow::Result<Value> {
        let body = if let Some(c) = cont {
            json!({ "context": Self::web_context(), "continuation": c })
        } else {
            json!({ "context": Self::web_context(), "query": query, "params": params })
        };
        let extra = match cont {
            Some(c) => vec![("ctoken", c), ("continuation", c)],
            None => vec![],
        };
        self.post_api("search", &body, &extra).await
    }

    fn find_all<'a>(el: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
        match el {
            Value::Object(m) => {
                if let Some(v) = m.get(key) {
                    if v.is_object() {
                        out.push(v);
                    }
                }
                for v in m.values() {
                    Self::find_all(v, key, out);
                }
            }
            Value::Array(a) => {
                for v in a {
                    Self::find_all(v, key, out);
                }
            }
            _ => {}
        }
    }

    fn find_first_str<'a>(el: &'a Value, key: &str) -> Option<&'a str> {
        match el {
            Value::Object(m) => {
                if let Some(s) = m.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    return Some(s);
                }
                for v in m.values() {
                    if let Some(s) = Self::find_first_str(v, key) {
                        return Some(s);
                    }
                }
            }
            Value::Array(a) => {
                for v in a {
                    if let Some(s) = Self::find_first_str(v, key) {
                        return Some(s);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn runs_text(el: Option<&Value>) -> String {
        let Some(el) = el else { return String::new() };
        let joined: String = j_objs(el.get("runs"))
            .into_iter()
            .filter_map(|r| j_str(r, "text"))
            .collect();
        if !joined.is_empty() {
            joined
        } else {
            j_str(el, "simpleText").unwrap_or("").to_string()
        }
    }

    fn resize_thumb(url: Option<&str>, size: usize) -> Option<String> {
        let u = url.filter(|s| !s.trim().is_empty())?;
        let u = if u.starts_with("//") { format!("https:{u}") } else { u.to_string() };
        if u.contains("googleusercontent.com") || u.contains("ggpht.com") {
            if SIZE_PARAM_RE.is_match(&u) {
                Some(SIZE_PARAM_RE.replace(&u, format!("=w{size}-h{size}-l90-rj")).to_string())
            } else {
                Some(format!("{u}=w{size}-h{size}-l90-rj"))
            }
        } else {
            Some(u)
        }
    }

    fn best_thumbs(el: Option<&Value>) -> (Option<String>, Option<String>) {
        let list = j_objs(el);
        let best = list
            .iter()
            .max_by_key(|t| j_i64(t, "width").unwrap_or(0) * j_i64(t, "height").unwrap_or(1))
            .or_else(|| list.last())
            .and_then(|t| j_str(t, "url"));
        (Self::resize_thumb(best, 226), Self::resize_thumb(best, 800))
    }

    fn parse_dur(s: &str) -> i64 {
        let clean = s.trim();
        if !DURATION_RE.is_match(clean) {
            return 0;
        }
        let p: Vec<i64> = clean.split(':').filter_map(|x| x.parse().ok()).collect();
        match p.len() {
            2 => (p[0] * 60 + p[1]) * 1000,
            3 => (p[0] * 3600 + p[1] * 60 + p[2]) * 1000,
            _ => 0,
        }
    }

    fn next_token(el: &Value) -> Option<String> {
        let mut a = Vec::new();
        Self::find_all(el, "nextContinuationData", &mut a);
        if let Some(tok) = a.first().and_then(|o| j_str(o, "continuation")) {
            return Some(tok.to_string());
        }
        let mut b = Vec::new();
        Self::find_all(el, "continuationEndpoint", &mut b);
        b.first()
            .and_then(|o| o.get("continuationCommand"))
            .and_then(|c| j_str(c, "token"))
            .map(str::to_string)
    }

    fn parse_responsive_track(
        &self,
        o: &Value,
        fb_alb_id: Option<&str>,
        fb_alb_name: Option<&str>,
        fb_thumbs: Option<&(Option<String>, Option<String>)>,
    ) -> Option<Track> {
        let vid = o
            .get("playlistItemData")
            .and_then(|d| j_str(d, "videoId"))
            .or_else(|| o.get("overlay").and_then(|x| Self::find_first_str(x, "videoId")))
            .or_else(|| o.get("flexColumns").and_then(|x| Self::find_first_str(x, "videoId")))?
            .to_string();
        let cols: Vec<&Value> = j_objs(o.get("flexColumns"))
            .into_iter()
            .filter_map(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
            .collect();
        let title = Self::runs_text(cols.first().and_then(|c| c.get("text")));
        if title.is_empty() {
            return None;
        }
        let mut artist_ids = Vec::new();
        let mut artist_names = Vec::new();
        let mut album_id = fb_alb_id.map(str::to_string);
        let mut album_name = fb_alb_name.map(str::to_string);
        let mut dur_ms = 0i64;
        let mut year = None;

        for c in cols.iter().skip(1) {
            for r in j_objs(c.get("text").and_then(|t| t.get("runs"))) {
                let t = j_str(r, "text").unwrap_or("").trim();
                if t.is_empty() || matches!(t, "•" | "·" | "," | "&") {
                    continue;
                }
                let bid = r
                    .get("navigationEndpoint")
                    .and_then(|n| n.get("browseEndpoint"))
                    .and_then(|b| j_str(b, "browseId"));
                if let Some(b) = bid {
                    if b.starts_with("UC") {
                        artist_ids.push(b.to_string());
                        artist_names.push(t.to_string());
                        continue;
                    }
                    if b.starts_with("MPREb_") || b.starts_with("OLAK5uy_") {
                        album_id = Some(b.to_string());
                        album_name = Some(t.to_string());
                        continue;
                    }
                }
                if DURATION_RE.is_match(t) {
                    dur_ms = Self::parse_dur(t);
                } else if YEAR_RE.is_match(t) {
                    year = t.parse().ok();
                }
            }
        }
        if dur_ms == 0 {
            for c in j_objs(o.get("fixedColumns")) {
                if let Some(fc) = c.get("musicResponsiveListItemFixedColumnRenderer") {
                    for r in j_objs(fc.get("text").and_then(|t| t.get("runs"))) {
                        let t = j_str(r, "text").unwrap_or("").trim();
                        if DURATION_RE.is_match(t) {
                            dur_ms = Self::parse_dur(t);
                            break;
                        }
                    }
                }
            }
        }
        if artist_names.is_empty() {
            if let Some(c1) = cols.get(1) {
                for r in j_objs(c1.get("text").and_then(|t| t.get("runs"))) {
                    let t = j_str(r, "text").unwrap_or("").trim();
                    let low = t.to_lowercase();
                    if !t.is_empty()
                        && !matches!(t, "•" | "·")
                        && !DURATION_RE.is_match(t)
                        && !matches!(low.as_str(), "song" | "песня" | "трек" | "video" | "видео")
                    {
                        artist_names.push(t.to_string());
                        break;
                    }
                }
            }
        }
        if artist_names.is_empty() {
            artist_names.push("YouTube Music".into());
        }
        let thumbs = Self::best_thumbs(
            o.get("thumbnail")
                .and_then(|t| t.get("musicThumbnailRenderer"))
                .and_then(|m| m.get("thumbnail"))
                .and_then(|t| t.get("thumbnails")),
        );
        let small = thumbs.0.or_else(|| fb_thumbs.and_then(|x| x.0.clone()));
        let big = thumbs.1.or_else(|| fb_thumbs.and_then(|x| x.1.clone()));
        let idx = Self::runs_text(o.get("index")).parse::<i32>().ok();
        let mut badges = Vec::new();
        if let Some(b) = o.get("badges") {
            Self::find_all(b, "musicInlineBadgeRenderer", &mut badges);
        }
        let explicit = badges
            .iter()
            .any(|b| b.get("icon").and_then(|i| j_str(i, "iconType")) == Some("MUSIC_EXPLICIT_BADGE"));
        Some(Track {
            id: vid.clone(),
            service_id: "ytm".into(),
            media_id: build_media_id("ytm", &vid),
            node_path: format!("ytm/track-{vid}"),
            title,
            subtitle: None,
            artist_ids,
            artist_names,
            duration_ms: dur_ms,
            sources: vec![
                AudioSource::new("m4a-128", Some(format!("ytm:{vid}")), "m4a", 128, StreamContainer::Progressive),
                AudioSource::new("opus-160", Some(format!("ytm:{vid}")), "opus", 160, StreamContainer::Progressive),
            ],
            album_id,
            album_name,
            small_cover_url: small,
            big_cover_url: big,
            service_url: Some(format!("{ORIGIN}/watch?v={vid}")),
            genre: None,
            explicit,
            index_in_album: idx,
            year,
            gain_db: None,
            peak: None,
            extra: HashMap::new(),
        })
    }

    fn parse_panel_track(&self, o: &Value) -> Option<Track> {
        let vid = j_str(o, "videoId").filter(|s| !s.is_empty())?.to_string();
        let title = Self::runs_text(o.get("title"));
        if title.is_empty() {
            return None;
        }
        let mut artist_ids = Vec::new();
        let mut artist_names = Vec::new();
        let mut album_id = None;
        let mut album_name = None;
        let mut year = None;
        for r in j_objs(o.get("longBylineText").and_then(|x| x.get("runs"))) {
            let t = j_str(r, "text").unwrap_or("").trim();
            if t.is_empty() || matches!(t, "•" | "·" | "," | "&") {
                continue;
            }
            let bid = r
                .get("navigationEndpoint")
                .and_then(|n| n.get("browseEndpoint"))
                .and_then(|b| j_str(b, "browseId"));
            if let Some(b) = bid {
                if b.starts_with("UC") {
                    artist_ids.push(b.to_string());
                    artist_names.push(t.to_string());
                } else if b.starts_with("MPREb_") || b.starts_with("OLAK5uy_") {
                    album_id = Some(b.to_string());
                    album_name = Some(t.to_string());
                }
            } else if YEAR_RE.is_match(t) {
                year = t.parse().ok();
            }
        }
        if artist_names.is_empty() {
            let sb = Self::runs_text(o.get("shortBylineText"));
            artist_names.push(if sb.is_empty() { "YouTube Music".into() } else { sb });
        }
        let (small, big) = Self::best_thumbs(o.get("thumbnail").and_then(|t| t.get("thumbnails")));
        Some(Track {
            id: vid.clone(),
            service_id: "ytm".into(),
            media_id: build_media_id("ytm", &vid),
            node_path: format!("ytm/track-{vid}"),
            title,
            subtitle: None,
            artist_ids,
            artist_names,
            duration_ms: Self::parse_dur(&Self::runs_text(o.get("lengthText"))),
            sources: vec![
                AudioSource::new("m4a-128", Some(format!("ytm:{vid}")), "m4a", 128, StreamContainer::Progressive),
                AudioSource::new("opus-160", Some(format!("ytm:{vid}")), "opus", 160, StreamContainer::Progressive),
            ],
            album_id,
            album_name,
            small_cover_url: small,
            big_cover_url: big,
            service_url: Some(format!("{ORIGIN}/watch?v={vid}")),
            genre: None,
            explicit: false,
            index_in_album: None,
            year,
            gain_db: None,
            peak: None,
            extra: HashMap::new(),
        })
    }

    fn parse_album_item(&self, o: &Value, two_row: bool) -> Option<NodeItem> {
        let bid = o
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(|b| j_str(b, "browseId"))?;
        if !bid.starts_with("MPREb_") && !bid.starts_with("OLAK5uy_") {
            return None;
        }
        let (title, summary, thumbs) = if two_row {
            let title = Self::runs_text(o.get("title"));
            let sub = Self::runs_text(o.get("subtitle"));
            let th = Self::best_thumbs(
                o.get("thumbnailRenderer")
                    .and_then(|t| t.get("musicThumbnailRenderer"))
                    .and_then(|m| m.get("thumbnail"))
                    .and_then(|t| t.get("thumbnails")),
            );
            (title, if sub.is_empty() { None } else { Some(sub) }, th)
        } else {
            let cols: Vec<&Value> = j_objs(o.get("flexColumns"))
                .into_iter()
                .filter_map(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
                .collect();
            let title = Self::runs_text(cols.first().and_then(|c| c.get("text")));
            let sub = Self::runs_text(cols.get(1).and_then(|c| c.get("text")));
            let th = Self::best_thumbs(
                o.get("thumbnail")
                    .and_then(|t| t.get("musicThumbnailRenderer"))
                    .and_then(|m| m.get("thumbnail"))
                    .and_then(|t| t.get("thumbnails")),
            );
            (title, if sub.is_empty() { None } else { Some(sub) }, th)
        };
        if title.is_empty() {
            return None;
        }
        Some(NodeItem {
            id: bid.to_string(),
            service_id: "ytm".into(),
            path: format!("ytm/album-{bid}"),
            name: title,
            summary,
            kind: NodeKind::Album,
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: thumbs.0,
            big_cover_url: thumbs.1,
            service_url: Some(format!("{ORIGIN}/browse/{bid}")),
            cursor: None,
            track: None,
        })
    }

    fn parse_artist_item(&self, o: &Value) -> Option<NodeItem> {
        let bid = o
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(|b| j_str(b, "browseId"))?;
        if !bid.starts_with("UC") {
            return None;
        }
        let cols: Vec<&Value> = j_objs(o.get("flexColumns"))
            .into_iter()
            .filter_map(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
            .collect();
        let name = Self::runs_text(cols.first().and_then(|c| c.get("text")));
        if name.is_empty() {
            return None;
        }
        let th = Self::best_thumbs(
            o.get("thumbnail")
                .and_then(|t| t.get("musicThumbnailRenderer"))
                .and_then(|m| m.get("thumbnail"))
                .and_then(|t| t.get("thumbnails")),
        );
        Some(NodeItem {
            id: bid.to_string(),
            service_id: "ytm".into(),
            path: format!("ytm/artist-{bid}"),
            name,
            summary: None,
            kind: NodeKind::Artist,
            content_kind: NodeKind::Directory,
            pageable: false,
            searchable: false,
            small_cover_url: th.0,
            big_cover_url: th.1,
            service_url: Some(format!("{ORIGIN}/channel/{bid}")),
            cursor: None,
            track: None,
        })
    }

    fn parse_playlist_item(&self, o: &Value, two_row: bool) -> Option<NodeItem> {
        let bid = o
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(|b| j_str(b, "browseId"))?;
        let pid = bid.strip_prefix("VL").unwrap_or(bid);
        if pid.is_empty() || pid == "LM" || bid.starts_with("UC") || bid.starts_with("MPREb_") {
            return None;
        }
        let (title, sub, th) = if two_row {
            let t = Self::runs_text(o.get("title"));
            let s = Self::runs_text(o.get("subtitle"));
            let th = Self::best_thumbs(
                o.get("thumbnailRenderer")
                    .and_then(|t| t.get("musicThumbnailRenderer"))
                    .and_then(|m| m.get("thumbnail"))
                    .and_then(|t| t.get("thumbnails")),
            );
            (t, if s.is_empty() { None } else { Some(s) }, th)
        } else {
            let cols: Vec<&Value> = j_objs(o.get("flexColumns"))
                .into_iter()
                .filter_map(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
                .collect();
            let t = Self::runs_text(cols.first().and_then(|c| c.get("text")));
            let s = Self::runs_text(cols.get(1).and_then(|c| c.get("text")));
            let th = Self::best_thumbs(
                o.get("thumbnail")
                    .and_then(|t| t.get("musicThumbnailRenderer"))
                    .and_then(|m| m.get("thumbnail"))
                    .and_then(|t| t.get("thumbnails")),
            );
            (t, if s.is_empty() { None } else { Some(s) }, th)
        };
        if title.is_empty() {
            return None;
        }
        Some(NodeItem {
            id: pid.to_string(),
            service_id: "ytm".into(),
            path: format!("ytm/playlist-{pid}"),
            name: title,
            summary: sub,
            kind: NodeKind::Playlist,
            content_kind: NodeKind::Track,
            pageable: true,
            searchable: false,
            small_cover_url: th.0,
            big_cover_url: th.1,
            service_url: Some(format!("{ORIGIN}/playlist?list={pid}")),
            cursor: None,
            track: None,
        })
    }

    async fn probe_stream_url(url: &str, ua: &str, range: bool) -> bool {
        let mut req = HTTP_STATELESS
            .get(url)
            .header("User-Agent", ua)
            .timeout(std::time::Duration::from_secs(4));
        if range {
            req = req.header("Range", "bytes=0-1");
        }
        match req.send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                code == 200 || code == 206
            }
            Err(_) => false,
        }
    }

    async fn resolve_direct_player(&self, video_id: &str, for_download: bool) -> Option<AudioSource> {
        if crate::core::NetStatus::manual_offline() {
            return None;
        }
        let clients = [
            (
                "IOS",
                "20.10.4",
                "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
                "5",
                json!({"deviceMake": "Apple", "deviceModel": "iPhone16,2", "osName": "iPhone", "osVersion": "18.3.2.22D82"}),
            ),
            (
                "ANDROID_VR",
                "1.61.48",
                "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
                "28",
                json!({"osName": "Android", "osVersion": "12L", "androidSdkVersion": 32}),
            ),
        ];
        let max_kbps = if for_download {
            100_000
        } else {
            crate::audio::player::PLAYER.quality().max_kbps()
        };
        let allow_opus = !for_download && crate::audio::engine::vlc_available();
        let mut hls_fallbacks: Vec<(String, &'static str)> = Vec::new();
        for (name, ver, ua, cid, extra) in clients {
            let mut client = json!({
                "clientName": name,
                "clientVersion": ver,
                "hl": "ru",
                "gl": "US"
            });
            if let (Some(cm), Some(em)) = (client.as_object_mut(), extra.as_object()) {
                for (k, v) in em {
                    cm.insert(k.clone(), v.clone());
                }
            }
            let body = json!({
                "context": { "client": client },
                "videoId": video_id,
                "contentCheckOk": true,
                "racyCheckOk": true
            });
            let Ok(resp) = HTTP_STATELESS
                .post(MOBILE_PLAYER_API)
                .timeout(std::time::Duration::from_secs(8))
                .query(&[("prettyPrint", "false")])
                .header("User-Agent", ua)
                .header("X-Youtube-Client-Name", cid)
                .header("X-Youtube-Client-Version", ver)
                .json(&body)
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(val) = resp.json::<Value>().await else { continue };
            let Some(sd) = val.get("streamingData") else { continue };
            // WebM/Opus разрешаем только для VLC; когда Opus разрешён, сортируем сначала по битрейту (160k Opus > 128k M4A)
            let mut formats: Vec<&Value> = j_objs(sd.get("adaptiveFormats"))
                .into_iter()
                .filter(|f| {
                    let mime = j_str(f, "mimeType").unwrap_or("");
                    let is_opus = mime.contains("opus") || mime.contains("webm");
                    mime.starts_with("audio/")
                        && (allow_opus || !is_opus)
                        && j_str(f, "url").map(|u| !u.is_empty()).unwrap_or(false)
                })
                .collect();
            if !formats.is_empty() {
                formats.sort_by_key(|f| {
                    let mime = j_str(f, "mimeType").unwrap_or("");
                    let fmt_rank = if mime.contains("mp4a.40.2") {
                        0
                    } else if mime.contains("opus") || mime.contains("webm") {
                        if allow_opus { 1 } else { 3 }
                    } else if mime.contains("mp4") || mime.contains("aac") {
                        2
                    } else {
                        3
                    };
                    let kbps = (j_i64(f, "bitrate").unwrap_or(0) / 1000) as u32;
                    let over = if kbps <= max_kbps { 0 } else { 1 };
                    (
                        if allow_opus { 0 } else { fmt_rank },
                        over,
                        std::cmp::Reverse(kbps),
                        fmt_rank,
                    )
                });
                // Параллельно проверяем топ-3 кандидата с тем же User-Agent (в 3 раза быстрее при 403)
                let top_cands: Vec<(String, String, u32)> = formats
                    .into_iter()
                    .take(3)
                    .filter_map(|cand| {
                        let url = j_str(cand, "url").filter(|u| !u.is_empty())?.to_string();
                        let mime = j_str(cand, "mimeType").unwrap_or("");
                        let ext = if mime.contains("mp4") || mime.contains("aac") {
                            "m4a"
                        } else if mime.contains("opus") || mime.contains("webm") {
                            "opus"
                        } else {
                            "mp3"
                        }
                        .to_string();
                        let kbps = ((j_i64(cand, "bitrate").unwrap_or(128_000) / 1000) as u32).max(64);
                        Some((url, ext, kbps))
                    })
                    .collect();
                let checks = join_all(
                    top_cands
                        .iter()
                        .map(|(url, _, _)| Self::probe_stream_url(url, ua, true)),
                )
                .await;
                for ((url, ext, kbps), ok) in top_cands.into_iter().zip(checks) {
                    if ok {
                        return Some(
                            AudioSource::new(
                                "ytm-direct",
                                Some(url),
                                ext,
                                kbps,
                                StreamContainer::Progressive,
                            )
                            .with_user_agent(ua),
                        );
                    }
                }
            }
            if let Some(hls) = j_str(sd, "hlsManifestUrl").filter(|s| !s.is_empty()) {
                hls_fallbacks.push((hls.to_string(), ua));
            }
        }
        for (hls, ua) in hls_fallbacks {
            if Self::probe_stream_url(&hls, ua, false).await {
                return Some(
                    AudioSource::new("ytm-hls", Some(hls), "m4a", 128, StreamContainer::Hls)
                        .with_user_agent(ua),
                );
            }
        }
        None
    }

    async fn resolve_via_bridge(&self, track: &Track, for_download: bool) -> anyhow::Result<AudioSource> {
        let artist = track.artists_str();
        let q = if artist.is_empty() || artist == "YouTube Music" {
            track.title.clone()
        } else {
            format!("{artist} {}", track.title)
        };
        let ref_t = crate::search::RefTrack {
            artists: track.artist_names.clone(),
            title: track.full_title(),
            duration_ms: track.duration_ms,
            picture: None,
            rank: 0,
            source: "ytm",
        };
        let want_title = crate::search::norm(&track.title);
        // 1) Сначала ищем в локальной библиотеке, затем параллельно по онлайн-площадкам (без анонимного Яндекса с 30с превью)
        let futs = ["local", "ynd", "vk", "sc"].into_iter().map(|sid| {
            let q = q.clone();
            let want_title = want_title.clone();
            async move {
                let svc = SERVICES.by_id(sid)?;
                if sid == "ynd" && !svc.is_logged() {
                    return None;
                }
                let root = svc
                    .root_nodes()
                    .into_iter()
                    .find(|r| r.searchable && r.content_kind == NodeKind::Track)?;
                let sn = svc.specify_search(&root, &q);
                let items = tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    svc.get_node_content(&sn.path, Some(0)),
                )
                .await
                .ok()?
                .ok()?;
                let cands: Vec<Track> = items
                    .into_iter()
                    .filter_map(|i| i.track)
                    .filter(|t| !t.is_partial())
                    .filter(|t| {
                        let ct = crate::search::norm(&t.full_title());
                        !want_title.is_empty()
                            && !ct.is_empty()
                            && (ct.contains(&want_title) || want_title.contains(&ct))
                    })
                    .collect();
                Some(cands)
            }
        });
        let all_cands: Vec<Track> = join_all(futs).await.into_iter().flatten().flatten().collect();
        if !all_cands.is_empty() {
            let ynd_plus = SERVICES.yandex().has_plus();
            let groups = crate::search::group_tracks(
                &q,
                &all_cands,
                &[ref_t],
                ynd_plus,
                &|id| SERVICES.vk().measured_kbps(id),
            );
            let dur_ms = track.duration_ms;
            for g in groups {
                let ct = crate::search::norm(&g.best.track.full_title());
                let title_ok = !want_title.is_empty()
                    && !ct.is_empty()
                    && (ct.contains(&want_title) || want_title.contains(&ct));
                let dur_ok = dur_ms <= 0
                    || g.best.track.duration_ms <= 0
                    || (dur_ms - g.best.track.duration_ms).abs() < 15_000;
                if !(g.original || (title_ok && dur_ok && g.score >= 0.8)) {
                    continue;
                }
                for ver in g.versions {
                    if let Some(svc) = SERVICES.by_id(&ver.service_id) {
                        if let Ok(src) = svc.resolve_best_source(&ver.track, for_download).await {
                            return Ok(src);
                        }
                    }
                }
            }
        }
        anyhow::bail!("Не удалось получить аудиопоток YouTube Music")
    }
}

impl MusicService for YtmService {
    fn id(&self) -> &'static str {
        "ytm"
    }
    fn name(&self) -> &'static str {
        "YouTube Music"
    }
    fn is_logged(&self) -> bool {
        self.sapisid().is_some()
    }
    fn login_info(&self) -> String {
        if self.is_logged() {
            self.prefs.string("auth.name").unwrap_or_else(|| "Google".into())
        } else {
            String::new()
        }
    }
    fn supports_likes(&self) -> bool {
        self.is_logged()
    }

    fn login_descriptor(&self) -> Option<LoginDescriptor> {
        Some(LoginDescriptor {
            web_label: Some("Открыть YouTube Music"),
            secondary_web_label: None,
            uses_device_auth: false,
            help_text: "Поиск, чарты и радио работают без входа. Для библиотеки и лайков откройте music.youtube.com, в DevTools (Сеть → browse) скопируйте запрос как cURL или заголовок Cookie и вставьте ниже.",
            variants: vec![CredentialVariant {
                id: "cookie",
                label: "Cookie / cURL",
                fields: vec![CredentialField {
                    id: "cookie",
                    label: "Cookie или Copy as cURL с music.youtube.com",
                    secure: true,
                }],
            }],
        })
    }

    fn external_login_url(&self) -> BoxFut<'_, anyhow::Result<String>> {
        Box::pin(async move { Ok(ORIGIN.to_string()) })
    }

    fn credentials_login(
        &self,
        _variant_id: &str,
        args: HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<LoginStep>> {
        Box::pin(async move {
            let input = args.get("cookie").cloned().unwrap_or_default();
            let (raw, auth_user) = parse_ytm_cookie_input(&input);
            let sapisid = raw
                .split(';')
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| matches!(k.trim(), "SAPISID" | "__Secure-3PAPISID" | "__Secure-1PAPISID"))
                .map(|(_, v)| v.trim().to_string())
                .ok_or_else(|| anyhow::anyhow!("В Cookie не найден SAPISID — скопируйте запрос browse из DevTools"))?;
            self.prefs.put_str("auth.cookie", raw);
            self.prefs.put_str("auth.sapisid", sapisid);
            self.prefs.put_str("auth.authuser", auth_user);
            // Проверяем реальную авторизацию через account/account_menu (не публичный browse)
            let body = json!({ "context": Self::web_context() });
            match self.post_api("account/account_menu", &body, &[]).await {
                Ok(val) => {
                    let mut hdrs = Vec::new();
                    Self::find_all(&val, "activeAccountHeaderRenderer", &mut hdrs);
                    if let Some(hdr) = hdrs.first() {
                        let name = Self::runs_text(hdr.get("accountName"));
                        let label = if name.trim().is_empty() {
                            "YouTube Music".to_string()
                        } else {
                            name.trim().to_string()
                        };
                        self.prefs.put_str("auth.name", label);
                        Ok(LoginStep::Success)
                    } else {
                        self.logout();
                        anyhow::bail!("Cookie не авторизованы в YouTube Music (сессия устарела)")
                    }
                }
                Err(e) => {
                    self.logout();
                    anyhow::bail!("Cookie не приняты YouTube Music: {e}")
                }
            }
        })
    }

    fn logout(&self) {
        self.continuations.write().clear();
        self.radio_seen.write().clear();
        for k in ["auth.cookie", "auth.sapisid", "auth.name", "auth.authuser"] {
            self.prefs.remove(k);
        }
    }

    fn root_nodes(&self) -> Vec<NodeItem> {
        let mut out = vec![
            NodeItem::root("ytm", "charts", "Чарты", NodeKind::Directory, NodeKind::Track, false, false),
            NodeItem::root("ytm", "newReleases", "Новинки", NodeKind::Directory, NodeKind::Album, false, false),
        ];
        if self.is_logged() {
            out.extend([
                NodeItem::root("ytm", "myTracks", "Понравившиеся", NodeKind::Directory, NodeKind::Track, true, false),
                NodeItem::root("ytm", "myPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, true, false),
                NodeItem::root("ytm", "myAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, true, false),
                NodeItem::root("ytm", "myArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, false, false),
                NodeItem::root("ytm", "history", "История", NodeKind::Directory, NodeKind::Track, false, false),
            ]);
        }
        out.extend([
            NodeItem::root("ytm", "searchTracks", "Треки", NodeKind::Directory, NodeKind::Track, true, true),
            NodeItem::root("ytm", "searchAlbums", "Альбомы", NodeKind::Directory, NodeKind::Album, true, true),
            NodeItem::root("ytm", "searchArtists", "Исполнители", NodeKind::Directory, NodeKind::Artist, true, true),
            NodeItem::root("ytm", "searchPlaylists", "Плейлисты", NodeKind::Directory, NodeKind::Playlist, true, true),
        ]);
        out
    }

    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let path = path.to_string();
        Box::pin(async move {
            let rest = path.strip_prefix("ytm/").unwrap_or(&path);
            if let Some(bid) = rest.strip_prefix("album-") {
                let r = self.browse(bid, None).await?;
                let mut h = Vec::new();
                Self::find_all(&r, "musicResponsiveHeaderRenderer", &mut h);
                if h.is_empty() {
                    Self::find_all(&r, "musicDetailHeaderRenderer", &mut h);
                }
                let hdr = h.first().copied();
                let title = Self::runs_text(hdr.and_then(|x| x.get("title")));
                let sub = Self::runs_text(hdr.and_then(|x| x.get("subtitle")));
                let sub2 = Self::runs_text(hdr.and_then(|x| x.get("straplineTextOne")));
                let summary = match (sub2.trim(), sub.trim()) {
                    ("", "") => None,
                    (a, "") => Some(a.to_string()),
                    ("", b) => Some(b.to_string()),
                    (a, b) => Some(format!("{a} · {b}")),
                };
                let artist_cursor = hdr.and_then(|x| {
                    for field in ["straplineTextOne", "subtitle"] {
                        for r in j_objs(x.get(field).and_then(|v| v.get("runs"))) {
                            let bid = r
                                .get("navigationEndpoint")
                                .and_then(|n| n.get("browseEndpoint"))
                                .and_then(|b| j_str(b, "browseId"));
                            if let Some(id) = bid.filter(|b| b.starts_with("UC")) {
                                let name = j_str(r, "text").unwrap_or("Исполнитель");
                                return Some(format!("{id}|{name}"));
                            }
                        }
                    }
                    None
                });
                let th = Self::best_thumbs(
                    hdr.and_then(|x| x.get("thumbnail"))
                        .and_then(|t| t.get("musicThumbnailRenderer").or_else(|| t.get("croppedSquareThumbnailRenderer")))
                        .and_then(|m| m.get("thumbnail"))
                        .and_then(|t| t.get("thumbnails")),
                );
                return Ok(NodeItem {
                    id: bid.to_string(),
                    service_id: "ytm".into(),
                    path: format!("ytm/album-{bid}"),
                    name: if title.is_empty() { "Альбом".into() } else { title },
                    summary,
                    kind: NodeKind::Album,
                    content_kind: NodeKind::Track,
                    pageable: false,
                    searchable: false,
                    small_cover_url: th.0,
                    big_cover_url: th.1,
                    service_url: Some(format!("{ORIGIN}/browse/{bid}")),
                    cursor: artist_cursor,
                    track: None,
                });
            }
            if let Some(pid) = rest.strip_prefix("playlist-") {
                let bid = if pid.starts_with("VL") { pid.to_string() } else { format!("VL{pid}") };
                let r = self.browse(&bid, None).await?;
                let mut h = Vec::new();
                Self::find_all(&r, "musicResponsiveHeaderRenderer", &mut h);
                if h.is_empty() {
                    Self::find_all(&r, "musicDetailHeaderRenderer", &mut h);
                }
                let hdr = h.first().copied();
                let title = Self::runs_text(hdr.and_then(|x| x.get("title")));
                let sub = Self::runs_text(hdr.and_then(|x| x.get("subtitle")));
                let clean = bid.strip_prefix("VL").unwrap_or(&bid).to_string();
                let th = Self::best_thumbs(
                    hdr.and_then(|x| x.get("thumbnail"))
                        .and_then(|t| t.get("musicThumbnailRenderer").or_else(|| t.get("croppedSquareThumbnailRenderer")))
                        .and_then(|m| m.get("thumbnail"))
                        .and_then(|t| t.get("thumbnails")),
                );
                return Ok(NodeItem {
                    id: clean.clone(),
                    service_id: "ytm".into(),
                    path: format!("ytm/playlist-{clean}"),
                    name: if title.is_empty() { "Плейлист".into() } else { title },
                    summary: if sub.trim().is_empty() { None } else { Some(sub) },
                    kind: NodeKind::Playlist,
                    content_kind: NodeKind::Track,
                    pageable: true,
                    searchable: false,
                    small_cover_url: th.0,
                    big_cover_url: th.1,
                    service_url: Some(format!("{ORIGIN}/playlist?list={clean}")),
                    cursor: None,
                    track: None,
                });
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                if let Some(id) = aid.strip_suffix("/popular") {
                    return Ok(NodeItem::root("ytm", &format!("artist-{id}/popular"), "Популярные треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                if let Some(id) = aid.strip_suffix("/albums") {
                    return Ok(NodeItem::root("ytm", &format!("artist-{id}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false));
                }
                let r = self.browse(aid, None).await?;
                let mut h = Vec::new();
                for key in ["musicImmersiveHeaderRenderer", "musicVisualHeaderRenderer", "musicHeaderRenderer"] {
                    Self::find_all(&r, key, &mut h);
                    if !h.is_empty() {
                        break;
                    }
                }
                let hdr = h.first().copied();
                let name = Self::runs_text(hdr.and_then(|x| x.get("title")));
                let th = Self::best_thumbs(
                    hdr.and_then(|x| x.get("thumbnail").or_else(|| x.get("foregroundThumbnail")))
                        .and_then(|t| t.get("musicThumbnailRenderer"))
                        .and_then(|m| m.get("thumbnail"))
                        .and_then(|t| t.get("thumbnails")),
                );
                return Ok(NodeItem {
                    id: aid.to_string(),
                    service_id: "ytm".into(),
                    path: format!("ytm/artist-{aid}"),
                    name: if name.is_empty() { "Исполнитель".into() } else { name },
                    summary: None,
                    kind: NodeKind::Artist,
                    content_kind: NodeKind::Directory,
                    pageable: false,
                    searchable: false,
                    small_cover_url: th.0,
                    big_cover_url: th.1,
                    service_url: Some(format!("{ORIGIN}/channel/{aid}")),
                    cursor: None,
                    track: None,
                });
            }
            if let Some(vid) = rest.strip_prefix("radio-") {
                let n = self.get_node(&format!("ytm/track-{vid}")).await?;
                let t = n.track.ok_or_else(|| anyhow::anyhow!("Трек недоступен"))?;
                return Ok(NodeItem {
                    id: t.id.clone(),
                    service_id: "ytm".into(),
                    path: format!("ytm/radio-{}", t.id),
                    name: format!("Волна: {}", t.title),
                    summary: Some(t.artists_str()),
                    kind: NodeKind::Radio,
                    content_kind: NodeKind::Track,
                    pageable: true,
                    searchable: false,
                    small_cover_url: t.small_cover_url,
                    big_cover_url: t.big_cover_url,
                    service_url: t.service_url,
                    cursor: None,
                    track: None,
                });
            }
            if let Some(vid) = rest.strip_prefix("track-") {
                if let Some(id) = vid.strip_suffix("/similar") {
                    return Ok(NodeItem::root("ytm", &format!("track-{id}/similar"), "Похожие треки", NodeKind::Directory, NodeKind::Track, false, false));
                }
                let r = self
                    .post_api(
                        "next",
                        &json!({ "context": Self::web_context(), "videoId": vid, "playlistId": format!("RDAMVM{vid}") }),
                        &[],
                    )
                    .await?;
                let mut panels = Vec::new();
                Self::find_all(&r, "playlistPanelVideoRenderer", &mut panels);
                if let Some(t) = panels
                    .into_iter()
                    .find(|p| j_str(p, "videoId") == Some(vid))
                    .and_then(|p| self.parse_panel_track(p))
                {
                    return Ok(NodeItem::from_track(t));
                }
                // Фолбэк через /player videoDetails (как в Kotlin YtmMurglar)
                if let Ok(pr) = self
                    .post_api(
                        "player",
                        &json!({ "context": Self::web_context(), "videoId": vid }),
                        &[],
                    )
                    .await
                {
                    if let Some(vd) = pr.get("videoDetails") {
                        let title = j_str(vd, "title").unwrap_or("").to_string();
                        if !title.is_empty() {
                            let author = j_str(vd, "author").unwrap_or("YouTube Music").to_string();
                            let dur_ms = j_i64(vd, "lengthSeconds").unwrap_or(0) * 1000;
                            let (small, big) = Self::best_thumbs(
                                vd.get("thumbnail").and_then(|t| t.get("thumbnails")),
                            );
                            let t = Track {
                                id: vid.to_string(),
                                service_id: "ytm".into(),
                                media_id: build_media_id("ytm", vid),
                                node_path: format!("ytm/track-{vid}"),
                                title,
                                subtitle: None,
                                artist_ids: j_str(vd, "channelId")
                                    .map(|c| vec![c.to_string()])
                                    .unwrap_or_default(),
                                artist_names: vec![author],
                                duration_ms: dur_ms,
                                sources: vec![
                                    AudioSource::new(
                                        "m4a-128",
                                        Some(format!("ytm:{vid}")),
                                        "m4a",
                                        128,
                                        StreamContainer::Progressive,
                                    ),
                                    AudioSource::new(
                                        "opus-160",
                                        Some(format!("ytm:{vid}")),
                                        "opus",
                                        160,
                                        StreamContainer::Progressive,
                                    ),
                                ],
                                album_id: None,
                                album_name: None,
                                small_cover_url: small,
                                big_cover_url: big,
                                service_url: Some(format!("{ORIGIN}/watch?v={vid}")),
                                genre: None,
                                explicit: false,
                                index_in_album: None,
                                year: None,
                                gain_db: None,
                                peak: None,
                                extra: HashMap::new(),
                            };
                            return Ok(NodeItem::from_track(t));
                        }
                    }
                }
                anyhow::bail!("Трек {vid} недоступен")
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
            let rest = path.strip_prefix("ytm/").unwrap_or(&path);
            let p = page.unwrap_or(0);

            if rest == "charts" {
                let r = self.browse("FEmusic_charts", None).await?;
                let mut rows = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                let mut tracks: Vec<NodeItem> = rows
                    .into_iter()
                    .filter_map(|o| self.parse_responsive_track(o, None, None, None))
                    .filter(|t| seen.insert(t.id.clone()))
                    .map(NodeItem::from_track)
                    .collect();
                if tracks.is_empty() {
                    let mut two = Vec::new();
                    Self::find_all(&r, "musicTwoRowItemRenderer", &mut two);
                    for o in two {
                        let Some(vid) = o
                            .get("navigationEndpoint")
                            .and_then(|n| n.get("watchEndpoint"))
                            .and_then(|w| j_str(w, "videoId"))
                        else {
                            continue;
                        };
                        let title = Self::runs_text(o.get("title"));
                        if title.is_empty() || !seen.insert(vid.to_string()) {
                            continue;
                        }
                        let sub = Self::runs_text(o.get("subtitle"));
                        let artist = sub
                            .split(['•', '·'])
                            .next()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("YouTube Music")
                            .to_string();
                        let (small, big) = Self::best_thumbs(
                            o.get("thumbnailRenderer")
                                .and_then(|t| t.get("musicThumbnailRenderer"))
                                .and_then(|m| m.get("thumbnail"))
                                .and_then(|t| t.get("thumbnails")),
                        );
                        tracks.push(NodeItem::from_track(Track {
                            id: vid.to_string(),
                            service_id: "ytm".into(),
                            media_id: build_media_id("ytm", vid),
                            node_path: format!("ytm/track-{vid}"),
                            title,
                            subtitle: None,
                            artist_ids: Vec::new(),
                            artist_names: vec![artist],
                            duration_ms: 0,
                            sources: vec![AudioSource::new(
                                "m4a-128",
                                Some(format!("ytm:{vid}")),
                                "m4a",
                                128,
                                StreamContainer::Progressive,
                            )],
                            album_id: None,
                            album_name: None,
                            small_cover_url: small,
                            big_cover_url: big,
                            service_url: Some(format!("{ORIGIN}/watch?v={vid}")),
                            genre: None,
                            explicit: false,
                            index_in_album: None,
                            year: None,
                            gain_db: None,
                            peak: None,
                            extra: HashMap::new(),
                        }));
                    }
                }
                return Ok(tracks);
            }
            if rest == "newReleases" {
                let r = self.browse("FEmusic_new_releases_albums", None).await?;
                let mut rows = Vec::new();
                Self::find_all(&r, "musicTwoRowItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                let mut albums: Vec<NodeItem> = rows
                    .into_iter()
                    .filter_map(|o| self.parse_album_item(o, true))
                    .filter(|a| seen.insert(a.id.clone()))
                    .collect();
                if albums.is_empty() {
                    let r2 = self.browse("FEmusic_explore", None).await?;
                    let mut rows2 = Vec::new();
                    Self::find_all(&r2, "musicTwoRowItemRenderer", &mut rows2);
                    albums = rows2
                        .into_iter()
                        .filter_map(|o| self.parse_album_item(o, true))
                        .filter(|a| seen.insert(a.id.clone()))
                        .collect();
                }
                return Ok(albums);
            }
            if matches!(rest, "myTracks" | "myPlaylists" | "myAlbums" | "myArtists" | "history") {
                let bid = match rest {
                    "myTracks" => "FEmusic_liked_videos",
                    "myPlaylists" => "FEmusic_liked_playlists",
                    "myAlbums" => "FEmusic_liked_albums",
                    "myArtists" => "FEmusic_library_corpus_track_artists",
                    _ => "FEmusic_history",
                };
                let r = if p == 0 {
                    self.browse(bid, None).await?
                } else {
                    let Some(tok) = self.continuations.read().get(&format!("b:{bid}:{p}")).cloned() else {
                        return Ok(Vec::new());
                    };
                    self.browse(bid, Some(&tok)).await?
                };
                self.save_continuation(&format!("b:{bid}"), p, Self::next_token(&r));
                let mut seen = HashSet::new();
                let mut resp = Vec::new();
                let mut two = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut resp);
                Self::find_all(&r, "musicTwoRowItemRenderer", &mut two);
                return Ok(match rest {
                    "myTracks" | "history" => resp
                        .into_iter()
                        .filter_map(|o| self.parse_responsive_track(o, None, None, None))
                        .filter(|t| seen.insert(t.id.clone()))
                        .map(NodeItem::from_track)
                        .collect(),
                    "myPlaylists" => two
                        .into_iter()
                        .filter_map(|o| self.parse_playlist_item(o, true))
                        .chain(resp.into_iter().filter_map(|o| self.parse_playlist_item(o, false)))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                    "myAlbums" => two
                        .into_iter()
                        .filter_map(|o| self.parse_album_item(o, true))
                        .chain(resp.into_iter().filter_map(|o| self.parse_album_item(o, false)))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                    _ => resp
                        .into_iter()
                        .filter_map(|o| self.parse_artist_item(o))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                });
            }
            if let Some((kind_key, enc_q)) = rest.split_once("/q/") {
                let q = urlencoding::decode(enc_q).unwrap_or_default().to_string();
                let param = match kind_key {
                    "searchTracks" => PARAM_SONGS,
                    "searchAlbums" => PARAM_ALBUMS,
                    "searchArtists" => PARAM_ARTISTS,
                    "searchPlaylists" => PARAM_PLAYLISTS,
                    _ => PARAM_SONGS,
                };
                let ckey = format!("s:{kind_key}:{q}");
                let r = if p == 0 {
                    self.search_raw(&q, param, None).await?
                } else {
                    let Some(tok) = self.continuations.read().get(&format!("{ckey}:{p}")).cloned() else {
                        return Ok(Vec::new());
                    };
                    self.search_raw(&q, param, Some(&tok)).await?
                };
                self.save_continuation(&ckey, p, Self::next_token(&r));
                let mut rows = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                return Ok(match kind_key {
                    "searchTracks" => rows
                        .into_iter()
                        .filter_map(|o| self.parse_responsive_track(o, None, None, None))
                        .filter(|t| seen.insert(t.id.clone()))
                        .map(NodeItem::from_track)
                        .collect(),
                    "searchAlbums" => rows
                        .into_iter()
                        .filter_map(|o| self.parse_album_item(o, false))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                    "searchArtists" => rows
                        .into_iter()
                        .filter_map(|o| self.parse_artist_item(o))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                    _ => rows
                        .into_iter()
                        .filter_map(|o| self.parse_playlist_item(o, false))
                        .filter(|n| seen.insert(n.id.clone()))
                        .collect(),
                });
            }
            if let Some(bid) = rest.strip_prefix("album-") {
                let r = self.browse(bid, None).await?;
                let mut h = Vec::new();
                Self::find_all(&r, "musicResponsiveHeaderRenderer", &mut h);
                if h.is_empty() {
                    Self::find_all(&r, "musicDetailHeaderRenderer", &mut h);
                }
                let hdr = h.first().copied();
                let title = Self::runs_text(hdr.and_then(|x| x.get("title")));
                let th = Self::best_thumbs(
                    hdr.and_then(|x| x.get("thumbnail"))
                        .and_then(|t| t.get("musicThumbnailRenderer").or_else(|| t.get("croppedSquareThumbnailRenderer")))
                        .and_then(|m| m.get("thumbnail"))
                        .and_then(|t| t.get("thumbnails")),
                );
                let mut rows = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut rows);
                return Ok(rows
                    .into_iter()
                    .filter_map(|o| self.parse_responsive_track(o, Some(bid), Some(&title), Some(&th)))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(pid) = rest.strip_prefix("playlist-") {
                let bid = if pid.starts_with("VL") { pid.to_string() } else { format!("VL{pid}") };
                let r = if p == 0 {
                    self.browse(&bid, None).await?
                } else {
                    let Some(tok) = self.continuations.read().get(&format!("b:{bid}:{p}")).cloned() else {
                        return Ok(Vec::new());
                    };
                    self.browse(&bid, Some(&tok)).await?
                };
                self.save_continuation(&format!("b:{bid}"), p, Self::next_token(&r));
                let mut rows = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                return Ok(rows
                    .into_iter()
                    .filter_map(|o| self.parse_responsive_track(o, None, None, None))
                    .filter(|t| seen.insert(t.id.clone()))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(vid) = rest.strip_prefix("track-").and_then(|s| s.strip_suffix("/similar")) {
                let r = self
                    .post_api(
                        "next",
                        &json!({ "context": Self::web_context(), "videoId": vid, "playlistId": format!("RDAMVM{vid}"), "isAudioOnly": true }),
                        &[],
                    )
                    .await?;
                let mut panels = Vec::new();
                Self::find_all(&r, "playlistPanelVideoRenderer", &mut panels);
                let mut seen = HashSet::new();
                return Ok(panels
                    .into_iter()
                    .filter_map(|o| self.parse_panel_track(o))
                    .filter(|t| t.id != vid && seen.insert(t.id.clone()))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/popular")) {
                let r = self.browse(aid, None).await?;
                let mut rows = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                return Ok(rows
                    .into_iter()
                    .filter_map(|o| self.parse_responsive_track(o, None, None, None))
                    .filter(|t| seen.insert(t.id.clone()))
                    .map(NodeItem::from_track)
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-").and_then(|s| s.strip_suffix("/albums")) {
                let r = self.browse(aid, None).await?;
                let mut rows = Vec::new();
                Self::find_all(&r, "musicTwoRowItemRenderer", &mut rows);
                let mut seen = HashSet::new();
                return Ok(rows
                    .into_iter()
                    .filter_map(|o| self.parse_album_item(o, true))
                    .filter(|n| seen.insert(n.id.clone()))
                    .collect());
            }
            if let Some(aid) = rest.strip_prefix("artist-") {
                return Ok(vec![
                    NodeItem::root("ytm", &format!("artist-{aid}/popular"), "Популярные треки", NodeKind::Directory, NodeKind::Track, false, false),
                    NodeItem::root("ytm", &format!("artist-{aid}/albums"), "Альбомы", NodeKind::Directory, NodeKind::Album, false, false),
                ]);
            }
            Ok(Vec::new())
        })
    }

    fn get_radio_next(&self, path: &str, cursor: Option<&str>) -> BoxFut<'_, anyhow::Result<RadioUpdate>> {
        let seed = path.strip_prefix("ytm/radio-").unwrap_or("").to_string();
        let fresh = cursor.is_none();
        let cur = cursor.unwrap_or(&seed).to_string();
        Box::pin(async move {
            if fresh {
                self.radio_seen.write().remove(&seed);
            }
            let r = self
                .post_api(
                    "next",
                    &json!({ "context": Self::web_context(), "videoId": cur, "playlistId": format!("RDAMVM{cur}"), "isAudioOnly": true }),
                    &[],
                )
                .await?;
            let mut panels = Vec::new();
            Self::find_all(&r, "playlistPanelVideoRenderer", &mut panels);
            let tracks_raw: Vec<Track> = panels.into_iter().filter_map(|o| self.parse_panel_track(o)).collect();
            let mut map = self.radio_seen.write();
            if fresh && map.len() >= 16 {
                if let Some(k) = map.keys().next().cloned() {
                    map.remove(&k);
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
                .take(15)
                .collect();
            let nc = next.last().map(|t| t.id.clone());
            Ok(RadioUpdate { cursor: nc, tracks: next })
        })
    }

    fn related_paths(&self, node: &NodeItem) -> Vec<NamedPath> {
        let mut out = Vec::new();
        if let Some(t) = &node.track {
            out.push(NamedPath {
                name: "Волна по треку".into(),
                kind: NodeKind::Radio,
                service_id: "ytm".into(),
                path: format!("ytm/radio-{}", t.id),
            });
            if let Some(aid) = &t.album_id {
                out.push(NamedPath {
                    name: t.album_name.clone().unwrap_or_else(|| "Альбом".into()),
                    kind: NodeKind::Album,
                    service_id: "ytm".into(),
                    path: format!("ytm/album-{aid}"),
                });
            }
            for (aid, aname) in t.artist_ids.iter().zip(t.artist_names.iter()) {
                out.push(NamedPath {
                    name: aname.clone(),
                    kind: NodeKind::Artist,
                    service_id: "ytm".into(),
                    path: format!("ytm/artist-{aid}"),
                });
            }
            out.push(NamedPath {
                name: "Похожие треки".into(),
                kind: NodeKind::Track,
                service_id: "ytm".into(),
                path: format!("ytm/track-{}/similar", t.id),
            });
        } else if node.kind == NodeKind::Album {
            if let Some((aid, aname)) = node.cursor.as_deref().and_then(|c| c.split_once('|')) {
                out.push(NamedPath {
                    name: aname.to_string(),
                    kind: NodeKind::Artist,
                    service_id: "ytm".into(),
                    path: format!("ytm/artist-{aid}"),
                });
            }
        }
        out
    }

    fn can_handle_url(&self, url: &str) -> bool {
        WATCH_RE.is_match(url)
            || SHORT_RE.is_match(url)
            || PLAYLIST_RE.is_match(url)
            || CHANNEL_RE.is_match(url)
            || BROWSE_RE.is_match(url)
    }

    fn get_node_from_url(&self, url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        let url = url.to_string();
        Box::pin(async move {
            if let Some(c) = WATCH_RE.captures(&url).or_else(|| SHORT_RE.captures(&url)) {
                return self.get_node(&format!("ytm/track-{}", &c[1])).await;
            }
            if let Some(c) = PLAYLIST_RE.captures(&url) {
                return self.get_node(&format!("ytm/playlist-{}", &c[1])).await;
            }
            if let Some(c) = CHANNEL_RE.captures(&url) {
                return self.get_node(&format!("ytm/artist-{}", &c[1])).await;
            }
            if let Some(c) = BROWSE_RE.captures(&url) {
                let id = &c[1];
                let pref = if id.starts_with("MPREb_") || id.starts_with("OLAK5uy_") {
                    "album"
                } else if id.starts_with("UC") {
                    "artist"
                } else {
                    "playlist"
                };
                return self.get_node(&format!("ytm/{pref}-{id}")).await;
            }
            anyhow::bail!("Ссылка YouTube Music не распознана")
        })
    }

    fn get_tracks_by_media_ids(&self, media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        let ids: Vec<String> = media_ids.iter().map(|m| parse_media_id(m).1.to_string()).collect();
        Box::pin(async move {
            let mut out = Vec::new();
            for chunk in ids.chunks(8) {
                let futs = chunk.iter().map(|id| async move {
                    self.get_node(&format!("ytm/track-{id}"))
                        .await
                        .ok()
                        .and_then(|n| n.track)
                });
                for item in join_all(futs).await.into_iter().flatten() {
                    out.push(item);
                }
            }
            Ok(out)
        })
    }

    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async move {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            let mut cont: Option<String> = None;
            // Локальный курсор не затирает self.continuations для открытой страницы ytm/myTracks
            for page in 0..40 {
                let r = if page == 0 {
                    self.browse("FEmusic_liked_videos", None).await?
                } else if let Some(ref c) = cont {
                    self.browse("FEmusic_liked_videos", Some(c)).await?
                } else {
                    break;
                };
                let mut resp = Vec::new();
                Self::find_all(&r, "musicResponsiveListItemRenderer", &mut resp);
                let before = out.len();
                for o in resp {
                    if let Some(t) = self.parse_responsive_track(o, None, None, None) {
                        if seen.insert(t.id.clone()) {
                            out.push(t);
                        }
                    }
                }
                cont = Self::next_token(&r);
                if out.len() == before || cont.is_none() {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn set_like(&self, track: &Track, like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        let vid = track.id.clone();
        Box::pin(async move {
            let body = json!({
                "context": Self::web_context(),
                "target": { "videoId": vid }
            });
            self.post_api(if like { "like/like" } else { "like/removelike" }, &body, &[])
                .await?;
            Ok(())
        })
    }

    fn set_dislike(&self, track: &Track, on: bool, _played_ms: Option<i64>) -> BoxFut<'_, anyhow::Result<()>> {
        let vid = track.id.clone();
        Box::pin(async move {
            if !self.is_logged() {
                return Ok(());
            }
            let body = json!({
                "context": Self::web_context(),
                "target": { "videoId": vid }
            });
            self.post_api(if on { "like/dislike" } else { "like/removelike" }, &body, &[])
                .await?;
            if on {
                let mut map = self.radio_seen.write();
                for seen in map.values_mut() {
                    seen.insert(vid.clone());
                }
            }
            Ok(())
        })
    }

    fn resolve_best_source(&self, track: &Track, for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>> {
        let track = track.clone();
        Box::pin(async move {
            let mid = track.media_id.clone();
            if let Ok(Some(dl)) = tokio::task::spawn_blocking(move || {
                crate::download::DOWNLOAD_INDEX.get_verified(&mid)
            })
            .await
            {
                let p = std::path::PathBuf::from(&dl.path);
                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("mp3");
                if let Ok(u) = url::Url::from_file_path(&p) {
                    return Ok(AudioSource::new("local", Some(u.to_string()), ext, 320, StreamContainer::Progressive));
                }
            }
            if let Some(src) = self.resolve_direct_player(&track.id, for_download).await {
                if src.ext != "opus" || (!for_download && crate::audio::engine::vlc_available()) {
                    return Ok(src);
                }
            }
            self.resolve_via_bridge(&track, for_download).await
        })
    }

    fn resolve_fallback_source(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        let track = track.clone();
        Box::pin(async move {
            Ok(Some(self.resolve_via_bridge(&track, false).await?))
        })
    }

    fn get_lyrics(&self, track: &Track) -> BoxFut<'_, anyhow::Result<Option<Lyrics>>> {
        let vid = track.id.clone();
        let artist = track.artists_str();
        let title = track.title.clone();
        Box::pin(async move {
            let next = self
                .post_api("next", &json!({ "context": Self::web_context(), "videoId": vid }), &[])
                .await?;
            let mut tabs = Vec::new();
            Self::find_all(&next, "tabRenderer", &mut tabs);
            let tab_bid = tabs
                .into_iter()
                .filter_map(|t| {
                    t.get("endpoint")
                        .and_then(|e| e.get("browseEndpoint"))
                        .and_then(|b| j_str(b, "browseId"))
                })
                .find(|id| id.starts_with("MPLYt_"));
            let Some(bid) = tab_bid else { return Ok(None); };
            let page = self.browse(bid, None).await?;
            // Сначала проверяем синхронные титры (timedLyricsRenderer)
            let mut timed = Vec::new();
            Self::find_all(&page, "timedLyricsModel", &mut timed);
            if let Some(model) = timed.first() {
                let mut lines = Vec::new();
                for entry in j_objs(model.get("lyricsData")) {
                    let start_ms = entry
                        .get("cueRange")
                        .and_then(|cr| j_i64(cr, "startTimeMilliseconds"))
                        .unwrap_or(-1);
                    let line_txt = j_str(entry, "lyricLine").unwrap_or("").trim().to_string();
                    if start_ms >= 0 && !line_txt.is_empty() {
                        lines.push(SyncedLine {
                            start_ms,
                            text: line_txt,
                        });
                    }
                }
                if !lines.is_empty() {
                    let plain = lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Ok(Some(Lyrics {
                        plain,
                        synced: Some(lines),
                        artist,
                        title,
                    }));
                }
            }
            let mut shelves = Vec::new();
            Self::find_all(&page, "musicDescriptionShelfRenderer", &mut shelves);
            let text = shelves
                .first()
                .map(|s| Self::runs_text(s.get("description")))
                .unwrap_or_default();
            if text.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(Lyrics::plain_only(text)))
            }
        })
    }
}

fn parse_ytm_cookie_input(input: &str) -> (String, String) {
    let trimmed = input.trim();
    let auth_user = CURL_AUTHUSER_RE
        .captures(trimmed)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| "0".to_string());
    if let Some(c) = CURL_COOKIE_RE.captures(trimmed) {
        if let Some(m) = c.get(1).or_else(|| c.get(2)) {
            return (m.as_str().trim().to_string(), auth_user);
        }
    }
    let cookie = trimmed
        .strip_prefix("Cookie:")
        .or_else(|| trimmed.strip_prefix("cookie:"))
        .unwrap_or(trimmed)
        .trim()
        .to_string();
    (cookie, auth_user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ytm_cookie_extracts_from_curl_and_authuser() {
        let curl = r#"curl 'https://music.youtube.com/youtubei/v1/browse' -H 'x-goog-authuser: 2' -H 'cookie: SID=1; SAPISID=abc123; __Secure-3PAPISID=xyz'"#;
        let (cookie, au) = parse_ytm_cookie_input(curl);
        assert_eq!(au, "2");
        assert!(cookie.contains("SAPISID=abc123"));
        assert!(cookie.contains("__Secure-3PAPISID=xyz"));
    }
}
