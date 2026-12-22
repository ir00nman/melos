use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeKind {
    Track,
    Album,
    Artist,
    Playlist,
    Radio,
    Directory,
}

impl NodeKind {
    pub fn label_ru(self) -> &'static str {
        match self {
            NodeKind::Track => "Трек",
            NodeKind::Album => "Альбом",
            NodeKind::Artist => "Исполнитель",
            NodeKind::Playlist => "Плейлист",
            NodeKind::Radio => "Волна",
            NodeKind::Directory => "Раздел",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum QualityTier {
    Low,
    Normal,
    High,
    Lossless,
    HiRes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamContainer {
    Progressive,
    Hls,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSource {
    pub id: String,
    pub url: Option<String>,
    pub ext: String, // "flac", "mp3", "m4a", "aac", "ogg", "opus", "wav"
    pub bitrate_kbps: u32,
    pub tier: QualityTier,
    pub container: StreamContainer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
}

impl AudioSource {
    pub fn new(
        id: impl Into<String>,
        url: Option<String>,
        ext: impl Into<String>,
        bitrate_kbps: u32,
        container: StreamContainer,
    ) -> Self {
        let ext = ext.into().to_lowercase();
        let tier = if bitrate_kbps >= 2000 {
            QualityTier::HiRes
        } else if ext == "flac" || ext == "wav" || bitrate_kbps >= 1411 {
            QualityTier::Lossless
        } else if bitrate_kbps >= 256 {
            QualityTier::High
        } else if bitrate_kbps >= 128 {
            QualityTier::Normal
        } else {
            QualityTier::Low
        };
        Self {
            id: id.into(),
            url,
            ext,
            bitrate_kbps,
            tier,
            container,
            user_agent: None,
        }
    }

    pub fn with_url(&self, url: String) -> Self {
        let mut s = self.clone();
        s.url = Some(url);
        s
    }

    pub fn with_user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(ua.into());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub service_id: String,
    pub media_id: String, // "<service_id>_<id>" compatible with Murglar MediaId
    pub node_path: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub artist_ids: Vec<String>,
    pub artist_names: Vec<String>,
    pub duration_ms: i64,
    pub sources: Vec<AudioSource>,
    pub album_id: Option<String>,
    pub album_name: Option<String>,
    pub small_cover_url: Option<String>,
    pub big_cover_url: Option<String>,
    pub service_url: Option<String>,
    pub genre: Option<String>,
    pub explicit: bool,
    pub index_in_album: Option<i32>,
    pub year: Option<i32>,
    pub gain_db: Option<f32>,
    pub peak: Option<f32>,
    #[serde(default)]
    pub extra: HashMap<String, String>,
}

impl Track {
    pub fn full_title(&self) -> String {
        match &self.subtitle {
            Some(sub)
                if !sub.is_empty()
                    && !self.extra.contains_key("partial")
                    && !self.title.to_lowercase().contains(&sub.to_lowercase()) =>
            {
                format!("{} ({})", self.title, sub)
            }
            _ => self.title.clone(),
        }
    }

    pub fn artists_str(&self) -> String {
        self.artist_names.join(", ")
    }

    pub fn best_cover(&self) -> Option<&str> {
        self.big_cover_url
            .as_deref()
            .or(self.small_cover_url.as_deref())
    }

    pub fn small_cover(&self) -> Option<&str> {
        self.small_cover_url
            .as_deref()
            .or(self.big_cover_url.as_deref())
    }

    pub fn is_partial(&self) -> bool {
        self.extra.contains_key("partial")
    }

    pub fn to_snap(&self) -> Snap {
        Snap {
            media_id: self.media_id.clone(),
            service: self.service_id.clone(),
            title: self.full_title(),
            artists: self.artists_str(),
            album: self.album_name.clone(),
            cover: self.small_cover().map(|s| s.to_string()),
            duration_ms: self.duration_ms,
            at: crate::core::now_ms(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeItem {
    pub id: String,
    pub service_id: String,
    pub path: String,
    pub name: String,
    pub summary: Option<String>,
    pub kind: NodeKind,
    pub content_kind: NodeKind,
    pub pageable: bool,
    pub searchable: bool,
    pub small_cover_url: Option<String>,
    pub big_cover_url: Option<String>,
    pub service_url: Option<String>,
    pub cursor: Option<String>,
    pub track: Option<Track>,
}

impl NodeItem {
    pub fn best_cover(&self) -> Option<&str> {
        self.big_cover_url
            .as_deref()
            .or(self.small_cover_url.as_deref())
            .or_else(|| self.track.as_ref().and_then(|t| t.best_cover()))
    }

    pub fn from_track(t: Track) -> Self {
        let path = if t.node_path.is_empty() {
            format!("{}/track-{}", t.service_id, t.id)
        } else {
            t.node_path.clone()
        };
        Self {
            id: t.id.clone(),
            service_id: t.service_id.clone(),
            path,
            name: t.full_title(),
            summary: Some(t.artists_str()),
            kind: NodeKind::Track,
            content_kind: NodeKind::Track,
            pageable: false,
            searchable: false,
            small_cover_url: t.small_cover_url.clone(),
            big_cover_url: t.big_cover_url.clone(),
            service_url: t.service_url.clone(),
            cursor: None,
            track: Some(t),
        }
    }

    pub fn root(
        service_id: &str,
        id: &str,
        name: &str,
        kind: NodeKind,
        content_kind: NodeKind,
        pageable: bool,
        searchable: bool,
    ) -> Self {
        Self {
            id: id.to_string(),
            service_id: service_id.to_string(),
            path: format!("{service_id}/{id}"),
            name: name.to_string(),
            summary: None,
            kind,
            content_kind,
            pageable,
            searchable,
            small_cover_url: None,
            big_cover_url: None,
            service_url: None,
            cursor: None,
            track: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedPath {
    pub name: String,
    pub kind: NodeKind,
    pub service_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncedLine {
    pub start_ms: i64,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lyrics {
    pub plain: String,
    pub synced: Option<Vec<SyncedLine>>,
    pub artist: String,
    pub title: String,
}

impl Lyrics {
    pub fn plain_only(text: impl Into<String>) -> Self {
        Self {
            plain: text.into(),
            synced: None,
            artist: String::new(),
            title: String::new(),
        }
    }

    pub fn build_lrc(&self, with_header: bool) -> String {
        let Some(lines) = &self.synced else {
            return self.plain.clone();
        };
        let clean = |s: &str| s.replace(['\r', '\n'], " ");
        let mut out = String::new();
        if with_header {
            if !self.artist.is_empty() {
                out.push_str(&format!("[ar:{}]\n", clean(&self.artist)));
            }
            if !self.title.is_empty() {
                out.push_str(&format!("[ti:{}]\n", clean(&self.title)));
            }
        }
        for l in lines {
            let ms = l.start_ms.max(0);
            let m = ms / 60_000;
            let s = (ms / 1000) % 60;
            let cs = (ms % 1000) / 10;
            out.push_str(&format!("[{:02}:{:02}.{:02}]{}\n", m, s, cs, clean(&l.text)));
        }
        out
    }
}

/// Compatible JSON field names with Kotlin `melos.library.Snap`!
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snap {
    pub media_id: String,
    pub service: String,
    pub title: String,
    pub artists: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub at: i64,
}

pub fn build_media_id(service_id: &str, id: &str) -> String {
    format!("{service_id}_{id}")
}

pub fn parse_media_id(media_id: &str) -> (&str, &str) {
    media_id.split_once('_').unwrap_or(("", media_id))
}
