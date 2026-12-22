pub mod local;
pub mod soundcloud;
pub mod vk;
pub mod yandex;
pub mod ytm;

use crate::core::model::{AudioSource, Lyrics, NamedPath, NodeItem, Track};
use crate::core::{JsonStore, PATHS, RUNTIME};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Debug)]
pub enum LoginStep {
    Success,
    TwoFa { label: String, state: HashMap<String, String> },
    Captcha { image_url: String, state: HashMap<String, String> },
}

#[derive(Clone, Debug)]
pub struct CredentialField {
    pub id: &'static str,
    pub label: &'static str,
    pub secure: bool,
}

#[derive(Clone, Debug)]
pub struct CredentialVariant {
    pub id: &'static str,
    pub label: &'static str,
    pub fields: Vec<CredentialField>,
}

#[derive(Clone, Debug)]
pub struct LoginDescriptor {
    pub web_label: Option<&'static str>,
    pub secondary_web_label: Option<&'static str>,
    pub uses_device_auth: bool,
    pub help_text: &'static str,
    pub variants: Vec<CredentialVariant>,
}

#[derive(Clone, Debug)]
pub struct DeviceAuthPrompt {
    pub url: String,
    pub user_code: Option<String>,
    pub show_qr: bool,
    pub hint: String,
    pub open_label: String,
    pub poll_interval_sec: u64,
    pub expires_at: i64,
    pub state: HashMap<String, String>,
}

#[derive(Clone, Debug)]
pub enum DeviceAuthPoll {
    Pending { status: Option<String> },
    NeedOtp { prompt: String },
    Success,
    Expired,
}

#[derive(Clone, Debug)]
pub struct RadioUpdate {
    pub cursor: Option<String>,
    pub tracks: Vec<Track>,
}

pub trait MusicService: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn is_logged(&self) -> bool;
    fn login_info(&self) -> String;
    fn supports_likes(&self) -> bool {
        false
    }
    fn login_descriptor(&self) -> Option<LoginDescriptor> {
        None
    }
    fn start_device_login(&self) -> BoxFut<'_, anyhow::Result<DeviceAuthPrompt>> {
        Box::pin(async { anyhow::bail!("Вход по QR/коду не поддерживается") })
    }
    fn poll_device_login(
        &self,
        _state: &HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<DeviceAuthPoll>> {
        Box::pin(async { anyhow::bail!("Вход по QR/коду не поддерживается") })
    }
    fn submit_device_code(
        &self,
        _state: &HashMap<String, String>,
        _code: &str,
    ) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { anyhow::bail!("Подтверждение кодом не поддерживается") })
    }
    fn external_login_url(&self) -> BoxFut<'_, anyhow::Result<String>> {
        Box::pin(async { anyhow::bail!("Внешний вход не поддерживается") })
    }
    fn credentials_login(
        &self,
        _variant_id: &str,
        _args: HashMap<String, String>,
    ) -> BoxFut<'_, anyhow::Result<LoginStep>> {
        Box::pin(async { anyhow::bail!("Вход не поддерживается") })
    }
    fn logout(&self) {}
    fn on_create(&self) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
    fn root_nodes(&self) -> Vec<NodeItem>;
    fn specify_search(&self, root: &NodeItem, query: &str) -> NodeItem {
        let mut n = root.clone();
        n.path = format!("{}/q/{}", root.path, urlencoding::encode(query));
        n.name = format!("{}: {query}", root.name);
        n
    }
    fn get_node(&self, path: &str) -> BoxFut<'_, anyhow::Result<NodeItem>>;
    fn get_node_content(&self, path: &str, page: Option<usize>) -> BoxFut<'_, anyhow::Result<Vec<NodeItem>>>;
    fn get_radio_next(&self, _path: &str, _cursor: Option<&str>) -> BoxFut<'_, anyhow::Result<RadioUpdate>> {
        Box::pin(async { anyhow::bail!("Радио не поддерживается") })
    }
    fn related_paths(&self, _node: &NodeItem) -> Vec<NamedPath> {
        Vec::new()
    }
    fn can_handle_url(&self, _url: &str) -> bool {
        false
    }
    fn get_node_from_url(&self, _url: &str) -> BoxFut<'_, anyhow::Result<NodeItem>> {
        Box::pin(async { anyhow::bail!("Ссылка не поддерживается") })
    }
    fn get_tracks_by_media_ids(&self, _media_ids: &[String]) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get_liked_tracks(&self) -> BoxFut<'_, anyhow::Result<Vec<Track>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get_disliked_media_ids(&self) -> BoxFut<'_, anyhow::Result<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn set_like(&self, _track: &Track, _like: bool) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { anyhow::bail!("Лайки не поддерживаются") })
    }
    fn set_dislike(&self, _track: &Track, _on: bool, _played_ms: Option<i64>) -> BoxFut<'_, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn on_track_event(&self, _track: &Track, _started: bool, _played_ms: i64) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
    fn resolve_best_source(&self, track: &Track, for_download: bool) -> BoxFut<'_, anyhow::Result<AudioSource>>;
    /// Запасной источник при ошибке воспроизведения основного потока (напр. MP3 вместо FLAC-MP4 или bridge вместо прямого YTM).
    fn resolve_fallback_source(&self, _track: &Track) -> BoxFut<'_, anyhow::Result<Option<AudioSource>>> {
        Box::pin(async { Ok(None) })
    }
    fn get_lyrics(&self, _track: &Track) -> BoxFut<'_, anyhow::Result<Option<Lyrics>>> {
        Box::pin(async { Ok(None) })
    }
    fn liked_playlist_url(&self) -> BoxFut<'_, Option<String>> {
        Box::pin(async { None })
    }
}

pub const HIDDEN_BUILTINS: &[&str] = &["local"];

pub fn site_menu_layout(service_id: &str) -> Vec<(Option<&'static str>, Vec<&'static str>)> {
    match service_id {
        "ynd" => vec![
            (None, vec!["myWave", "chart", "newReleases"]),
            (Some("Коллекция"), vec!["myTracks", "myPlaylists", "myAlbums", "myArtists"]),
        ],
        "ytm" => vec![
            (None, vec!["charts", "newReleases"]),
            (Some("Библиотека"), vec!["myTracks", "myPlaylists", "myAlbums", "myArtists", "history"]),
        ],
        "sc" => vec![
            (None, vec!["stream"]),
            (Some("Библиотека"), vec!["myTracks", "myPlaylists"]),
        ],
        "vk" => vec![
            (None, vec!["recommendations"]),
            (Some("Моя музыка"), vec!["myTracks", "myPlaylists"]),
        ],
        _ => vec![],
    }
}

pub fn prefs_for(id: &str) -> Arc<JsonStore> {
    JsonStore::open(PATHS.prefs.join(format!("{id}.json")))
}

pub struct ServiceRegistry {
    services: RwLock<Vec<Arc<dyn MusicService>>>,
    yandex: Arc<yandex::YandexService>,
    vk: Arc<vk::VkService>,
    rev: AtomicU64,
}

impl ServiceRegistry {
    pub fn all(&self) -> Vec<Arc<dyn MusicService>> {
        self.services.read().clone()
    }

    pub fn visible(&self) -> Vec<Arc<dyn MusicService>> {
        self.services
            .read()
            .iter()
            .filter(|s| !HIDDEN_BUILTINS.contains(&s.id()))
            .cloned()
            .collect()
    }

    pub fn by_id(&self, id: &str) -> Option<Arc<dyn MusicService>> {
        self.services.read().iter().find(|s| s.id() == id).cloned()
    }

    pub fn for_path(&self, path: &str) -> Option<Arc<dyn MusicService>> {
        let sid = path.split('/').next()?;
        self.by_id(sid)
    }

    pub fn yandex(&self) -> &Arc<yandex::YandexService> {
        &self.yandex
    }

    pub fn vk(&self) -> &Arc<vk::VkService> {
        &self.vk
    }

    pub fn revision(&self) -> u64 {
        self.rev.load(Ordering::Relaxed)
    }

    pub fn bump(&self) {
        self.rev.fetch_add(1, Ordering::Relaxed);
        crate::library::SERVICE_LIKES.refresh();
        crate::library::LIBRARY.refresh_service_dislikes();
    }

    pub fn init_background(&self) {
        crate::library::SERVICE_LIKES.load_cached();
        crate::library::LIBRARY.load_cached_service_dislikes();
        let all = self.all();
        RUNTIME.spawn(async move {
            if !crate::core::NetStatus::is_offline() {
                let mut handles = Vec::new();
                for s in all {
                    handles.push(tokio::spawn(async move {
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(8),
                            s.on_create(),
                        )
                        .await;
                    }));
                }
                for h in handles {
                    let _ = h.await;
                }
            }
            SERVICES.rev.fetch_add(1, Ordering::Relaxed);
            crate::library::SERVICE_LIKES.refresh();
            crate::library::LIBRARY.refresh_service_dislikes();
        });
    }
}

pub static SERVICES: Lazy<ServiceRegistry> = Lazy::new(|| {
    let ynd = Arc::new(yandex::YandexService::new());
    let ytm = Arc::new(ytm::YtmService::new());
    let sc = Arc::new(soundcloud::SoundCloudService::new());
    let vk = Arc::new(vk::VkService::new());
    let loc = Arc::new(local::LocalService::new());
    let list: Vec<Arc<dyn MusicService>> = vec![
        ynd.clone(),
        ytm,
        sc,
        vk.clone(),
        loc,
    ];
    ServiceRegistry {
        services: RwLock::new(list),
        yandex: ynd,
        vk,
        rev: AtomicU64::new(1),
    }
});

// ── Shared JSON helpers ──

pub fn j_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

pub fn j_str_any(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn j_i64(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub fn j_bool(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "1",
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    }
}

pub fn j_objs(v: Option<&Value>) -> Vec<&Value> {
    v.and_then(|x| x.as_array())
        .map(|a| a.iter().filter(|e| e.is_object()).collect())
        .unwrap_or_default()
}
