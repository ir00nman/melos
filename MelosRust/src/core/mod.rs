pub mod model;

use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_sec() -> i64 {
    now_ms() / 1000
}

pub fn sha_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let d = h.finalize();
    hex::encode(&d[..16])
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!(
        "{}.{}.{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("dat"),
        std::process::id(),
        seq
    ));
    let write_res: std::io::Result<()> = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // На Windows антивирус или индексатор могут на пару мс заблокировать целевой файл — повторяем rename
    let mut last_err = None;
    for attempt in 0..4 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
                }
            }
        }
    }
    let copy_res = fs::copy(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match copy_res {
        Ok(_) => Ok(()),
        Err(e) => Err(last_err.unwrap_or(e)),
    }
}

pub fn atomic_write_text(path: &Path, text: &str) -> std::io::Result<()> {
    atomic_write_bytes(path, text.as_bytes())
}

/// Читает JSON-файл; если файл повреждён (ошибка парсинга), сохраняет резервную копию `.corrupt` и пишет в лог.
pub fn read_json_or_backup<T>(path: &Path) -> T
where
    T: serde::de::DeserializeOwned + Default,
{
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<T>(&text) {
            Ok(v) => v,
            Err(e) => {
                backup_corrupt_file(path);
                log_error(&format!(
                    "Повреждён JSON {}: {e} (сохранена резервная копия)",
                    path.display()
                ));
                T::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => T::default(),
        Err(e) => {
            log_error(&format!("Не удалось прочитать {}: {e}", path.display()));
            T::default()
        }
    }
}

pub fn backup_corrupt_file(path: &Path) {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("json");
    let bak = path.with_extension(format!("{ext}.corrupt"));
    let _ = fs::copy(path, &bak);
}

// ── Paths (1-to-1 compatible with Kotlin Melos ~/Library/Application Support/Melos & %APPDATA%\Melos) ──

pub struct Paths {
    pub home: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub prefs: PathBuf,
    pub default_downloads: PathBuf,
}

impl Paths {
    pub fn file(&self, name: &str) -> PathBuf {
        self.home.join(name)
    }

    pub fn covers_dir(&self) -> PathBuf {
        let d = self.cache.join("covers");
        let _ = fs::create_dir_all(&d);
        d
    }

    pub fn local_covers_dir(&self) -> PathBuf {
        let d = self.cache.join("local-covers");
        let _ = fs::create_dir_all(&d);
        d
    }

    pub fn pages_dir(&self) -> PathBuf {
        let d = self.cache.join("pages");
        let _ = fs::create_dir_all(&d);
        d
    }

    pub fn analysis_dir(&self) -> PathBuf {
        let d = self.cache.join("analysis");
        let _ = fs::create_dir_all(&d);
        d
    }
}

pub static PATHS: Lazy<Paths> = Lazy::new(|| {
    let custom_home = std::env::var("MELOS_HOME").ok().filter(|s| !s.trim().is_empty());
    let home = if let Some(ref custom) = custom_home {
        PathBuf::from(custom)
    } else if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library/Application Support/Melos")
    } else if cfg!(target_os = "windows") {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Melos")
    } else {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("melos")
    };
    let _ = fs::create_dir_all(&home);
    // На Linux следуем XDG Base Directory (кэш в ~/.cache/melos, логи в ~/.local/state/melos)
    let (cache, logs) = if cfg!(target_os = "linux") && custom_home.is_none() {
        let cache = dirs::cache_dir()
            .unwrap_or_else(|| home.join("cache"))
            .join("melos");
        let logs = dirs::state_dir()
            .map(|d| d.join("melos").join("logs"))
            .unwrap_or_else(|| cache.join("logs"));
        (cache, logs)
    } else {
        (home.join("cache"), home.join("logs"))
    };
    let prefs = home.join("prefs");
    let _ = fs::create_dir_all(&cache);
    let _ = fs::create_dir_all(&logs);
    let _ = fs::create_dir_all(&prefs);
    let user_home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let music_dir = dirs::audio_dir().unwrap_or_else(|| user_home.join("Music"));
    let flayer_dl = music_dir.join("Flayer");
    let default_downloads = if flayer_dl.is_dir() {
        flayer_dl
    } else {
        music_dir.join("Melos")
    };
    Paths {
        home,
        cache,
        logs,
        prefs,
        default_downloads,
    }
});

// ── JsonStore (flat key-value JSON compatible with Kotlin JsonStore) ──

pub struct JsonStore {
    file: PathBuf,
    map: Arc<RwLock<Map<String, Value>>>,
    io_lock: Arc<Mutex<()>>,
    write_scheduled: Arc<AtomicBool>,
}

impl JsonStore {
    pub fn open(file: PathBuf) -> Arc<Self> {
        let map = match fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(m)) => m,
                _ => {
                    backup_corrupt_file(&file);
                    log_error(&format!(
                        "Повреждён JSON {} (создана резервная копия)",
                        file.display()
                    ));
                    Map::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
            Err(e) => {
                log_error(&format!("Ошибка чтения {}: {e}", file.display()));
                Map::new()
            }
        };
        Arc::new(Self {
            file,
            map: Arc::new(RwLock::new(map)),
            io_lock: Arc::new(Mutex::new(())),
            write_scheduled: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn string(&self, key: &str) -> Option<String> {
        let m = self.map.read();
        match m.get(key)? {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }

    pub fn i64(&self, key: &str) -> Option<i64> {
        let m = self.map.read();
        match m.get(key)? {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Value::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        let m = self.map.read();
        match m.get(key)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        let m = self.map.read();
        match m.get(key)? {
            Value::Bool(b) => Some(*b),
            Value::String(s) => match s.as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn put_val(&self, key: &str, value: Option<Value>) {
        {
            let mut m = self.map.write();
            if let Some(v) = value {
                m.insert(key.to_string(), v);
            } else {
                m.remove(key);
            }
        }
        // Схлопываем частые записи (напр. Look::save или перетаскивание EQ) в одну фоновую задачу Tokio
        if self
            .write_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let file = self.file.clone();
            let map = self.map.clone();
            let lock = self.io_lock.clone();
            let sched = self.write_scheduled.clone();
            RUNTIME.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                sched.store(false, Ordering::Release);
                let _ = tokio::task::spawn_blocking(move || {
                    let _g = lock.lock();
                    let text = {
                        let m = map.read();
                        serde_json::to_string(&Value::Object(m.clone()))
                            .unwrap_or_else(|_| "{}".into())
                    };
                    if let Err(e) = atomic_write_text(&file, &text) {
                        log_error(&format!("Ошибка записи {}: {e}", file.display()));
                    }
                })
                .await;
            });
        }
    }

    pub fn put_str(&self, key: &str, val: impl Into<String>) {
        self.put_val(key, Some(Value::String(val.into())));
    }

    pub fn put_bool(&self, key: &str, val: bool) {
        self.put_val(key, Some(Value::Bool(val)));
    }

    pub fn put_i64(&self, key: &str, val: i64) {
        self.put_val(key, Some(Value::Number(val.into())));
    }

    pub fn put_f64(&self, key: &str, val: f64) {
        if let Some(n) = serde_json::Number::from_f64(val) {
            self.put_val(key, Some(Value::Number(n)));
        }
    }

    pub fn remove(&self, key: &str) {
        self.put_val(key, None);
    }

    pub fn flush(&self) {
        let _g = self.io_lock.lock();
        let text = {
            let m = self.map.read();
            serde_json::to_string(&Value::Object(m.clone())).unwrap_or_else(|_| "{}".into())
        };
        if let Err(e) = atomic_write_text(&self.file, &text) {
            log_error(&format!("Ошибка записи {}: {e}", self.file.display()));
        }
    }
}

pub static SETTINGS: Lazy<Arc<JsonStore>> = Lazy::new(|| JsonStore::open(PATHS.file("settings.json")));

// ── PageCache (disk cache for pages/covers with configurable MB limit) ──

pub struct PageCache;

static PAGE_CACHE_WRITES: AtomicU64 = AtomicU64::new(0);

impl PageCache {
    pub fn limit_mb() -> i64 {
        SETTINGS.i64("cache.limit.mb").unwrap_or(500).clamp(128, 4096)
    }

    pub fn set_limit_mb(mb: i64) {
        SETTINGS.put_i64("cache.limit.mb", mb.clamp(128, 4096));
    }

    pub fn get_json<T: for<'de> Deserialize<'de>>(key: &str) -> Option<T> {
        let p = PATHS.pages_dir().join(format!("{}.json", sha_hex(key)));
        // TTL 24 часа, но в офлайне не удаляем кэш, чтобы библиотека и тексты оставались доступны
        if !NetStatus::is_offline() {
            if let Ok(meta) = fs::metadata(&p) {
                if let Ok(modified) = meta.modified() {
                    if let Ok(age) = SystemTime::now().duration_since(modified) {
                        if age.as_secs() > 24 * 3600 {
                            let _ = fs::remove_file(&p);
                            return None;
                        }
                    }
                }
            }
        }
        let text = fs::read_to_string(p).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn put_json<T: Serialize>(key: &str, value: &T) {
        let p = PATHS.pages_dir().join(format!("{}.json", sha_hex(key)));
        if let Ok(text) = serde_json::to_string(value) {
            let _ = atomic_write_text(&p, &text);
            if PAGE_CACHE_WRITES.fetch_add(1, Ordering::Relaxed) % 25 == 24 {
                Self::trim();
            }
        }
    }

    fn cache_dirs() -> [PathBuf; 3] {
        [
            PATHS.pages_dir(),
            PATHS.covers_dir(),
            PATHS.analysis_dir(),
        ]
    }

    pub fn used_bytes() -> u64 {
        let mut total = 0u64;
        for dir in Self::cache_dirs() {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    if let Ok(m) = e.metadata() {
                        if m.is_file() {
                            total += m.len();
                        }
                    }
                }
            }
        }
        let upd_dir = PATHS.cache.join("updates");
        if let Ok(rd) = fs::read_dir(upd_dir) {
            for e in rd.flatten() {
                if let Ok(m) = e.metadata() {
                    if m.is_file() {
                        total += m.len();
                    }
                }
            }
        }
        total
    }

    pub fn clear() {
        for dir in Self::cache_dirs() {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let upd_dir = PATHS.cache.join("updates");
        if let Ok(rd) = fs::read_dir(upd_dir) {
            for e in rd.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    pub fn trim() {
        let limit = (Self::limit_mb().max(64) as u64) * 1_000_000;
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total = 0u64;
        for dir in Self::cache_dirs() {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    if let Ok(m) = e.metadata() {
                        if m.is_file() {
                            let len = m.len();
                            let t = m.modified().unwrap_or(UNIX_EPOCH);
                            total += len;
                            files.push((e.path(), len, t));
                        }
                    }
                }
            }
        }
        // Удаляем старые скачанные установщики (> 3 дней)
        let upd_dir = PATHS.cache.join("updates");
        if let Ok(rd) = fs::read_dir(upd_dir) {
            let cutoff = SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(3 * 86_400))
                .unwrap_or(UNIX_EPOCH);
            for e in rd.flatten() {
                if let Ok(m) = e.metadata() {
                    if m.is_file() && m.modified().unwrap_or(UNIX_EPOCH) < cutoff {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        if total <= limit {
            return;
        }
        files.sort_by_key(|x| x.2);
        let target = limit * 8 / 10;
        for (p, len, _) in files {
            if total <= target {
                break;
            }
            if fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

// ── Toasts ──

#[derive(Clone, Debug)]
pub struct ToastItem {
    pub text: String,
    pub error: bool,
    pub born_ms: i64,
    pub dur_ms: i64,
}

static TOASTS: Lazy<Mutex<VecDeque<ToastItem>>> = Lazy::new(|| Mutex::new(VecDeque::new()));

pub fn toast_short(text: impl Into<String>) {
    push_toast(text.into(), false, 2600);
}

pub fn toast_long(text: impl Into<String>) {
    push_toast(text.into(), false, 5200);
}

static LOG_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
static LOG_PRUNED: AtomicBool = AtomicBool::new(false);

pub fn log_error(text: &str) {
    // В юнит-тестах не загрязняем реальный домашний каталог пользователя (если MELOS_HOME не задан явно)
    #[cfg(test)]
    if std::env::var_os("MELOS_HOME").is_none() {
        let _ = text;
        return;
    }
    write_log_to_dir(&PATHS.logs, "ERROR", text);
}

fn write_log_to_dir(dir: &Path, level: &str, text: &str) {
    let _g = LOG_LOCK.lock();
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    if !LOG_PRUNED.swap(true, Ordering::Relaxed) {
        prune_old_logs(dir, 14);
    }
    let now = chrono::Local::now();
    let path = dir.join(format!("melos-{}.log", now.format("%Y-%m-%d")));
    let clean = text.replace(['\r', '\n'], " ");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] [{}] {}", now.format("%Y-%m-%d %H:%M:%S"), level, clean);
    }
}

fn prune_old_logs(dir: &Path, keep_days: u64) {
    let cutoff = SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(keep_days * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let is_log = p
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.starts_with("melos-") && n.ends_with(".log"));
        if !is_log {
            continue;
        }
        if let Ok(m) = entry.metadata().and_then(|m| m.modified()) {
            if m < cutoff {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

pub fn toast_error(text: impl Into<String>) {
    let msg = text.into();
    log_error(&msg);
    push_toast(msg, true, 4600);
}

fn push_toast(text: String, error: bool, dur_ms: i64) {
    let mut q = TOASTS.lock();
    q.push_back(ToastItem {
        text,
        error,
        born_ms: now_ms(),
        dur_ms,
    });
    while q.len() > 3 {
        q.pop_front();
    }
}

pub fn active_toasts() -> Vec<ToastItem> {
    let now = now_ms();
    let mut q = TOASTS.lock();
    q.retain(|t| now - t.born_ms < t.dur_ms);
    q.iter().cloned().collect()
}

// ── Network status (manual offline + auto probe) ──

static MANUAL_OFFLINE: Lazy<AtomicBool> =
    Lazy::new(|| AtomicBool::new(SETTINGS.bool("offline.manual").unwrap_or(false)));
static NET_DOWN: AtomicBool = AtomicBool::new(false);

pub struct NetStatus;

impl NetStatus {
    pub fn manual_offline() -> bool {
        MANUAL_OFFLINE.load(Ordering::Relaxed)
    }
    pub fn set_manual_offline(v: bool) {
        MANUAL_OFFLINE.store(v, Ordering::Relaxed);
        SETTINGS.put_bool("offline.manual", v);
    }
    pub fn is_offline() -> bool {
        Self::manual_offline() || NET_DOWN.load(Ordering::Relaxed)
    }
    pub fn set_net_down(v: bool) {
        NET_DOWN.store(v, Ordering::Relaxed);
    }

    /// Фоновая проверка доступности сети каждые 30 с (как в Kotlin NetStatus.kt).
    pub fn start_probe() {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        RUNTIME.spawn(async {
            loop {
                Self::probe_once().await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    }

    async fn probe_once() {
        static CONSEC_FAILS: AtomicU64 = AtomicU64::new(0);
        let hosts = ["api.music.yandex.net:443", "1.1.1.1:443", "www.google.com:443"];
        let mut ok = false;
        for h in hosts {
            if tokio::time::timeout(
                std::time::Duration::from_secs(3),
                tokio::net::TcpStream::connect(h),
            )
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false)
            {
                ok = true;
                break;
            }
        }
        // На Windows за системным прокси прямой TCP к 443 может блокироваться — проверяем через reqwest
        if !ok {
            ok = HTTP_STATELESS
                .head("https://api.music.yandex.net/")
                .timeout(std::time::Duration::from_secs(4))
                .send()
                .await
                .is_ok();
        }
        if ok {
            CONSEC_FAILS.store(0, Ordering::Relaxed);
            Self::set_net_down(false);
        } else if CONSEC_FAILS.fetch_add(1, Ordering::Relaxed) + 1 >= 2 {
            Self::set_net_down(true);
        }
    }
}

// ── Shared tokio runtime & HTTP client ──

pub static RUNTIME: Lazy<tokio::runtime::Runtime> = Lazy::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("melos-io")
        .worker_threads(4)
        .build()
        .expect("tokio runtime")
});

#[cfg(target_os = "windows")]
const DEFAULT_BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

#[cfg(target_os = "linux")]
const DEFAULT_BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
const DEFAULT_BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

pub static HTTP: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(DEFAULT_BROWSER_UA)
        .cookie_store(true)
        .connect_timeout(std::time::Duration::from_secs(12))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("reqwest client")
});

/// HTTP-клиент без общего cookie jar (для запросов с явным заголовком Cookie, напр. YouTube Music).
pub static HTTP_STATELESS: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(DEFAULT_BROWSER_UA)
        .connect_timeout(std::time::Duration::from_secs(12))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("reqwest stateless client")
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_error_logs_and_shows_error_toast() {
        TOASTS.lock().clear();
        toast_error("test visible error");
        let list = active_toasts();
        assert_eq!(list.len(), 1);
        assert!(list[0].error);
        assert_eq!(list[0].text, "test visible error");
    }

    #[test]
    fn write_log_to_dir_appends_timestamped_error() {
        let dir = tempfile::tempdir().unwrap();
        write_log_to_dir(dir.path(), "ERROR", "sample failure\nline2");
        let name = format!("melos-{}.log", chrono::Local::now().format("%Y-%m-%d"));
        let content = fs::read_to_string(dir.path().join(name)).unwrap();
        assert!(content.contains("[ERROR] sample failure line2"));
    }

    #[test]
    fn read_json_or_backup_preserves_corrupt_copy() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("favorites.json");
        fs::write(&file, "{broken json").unwrap();
        let loaded: Vec<String> = read_json_or_backup(&file);
        assert!(loaded.is_empty());
        assert!(dir.path().join("favorites.json.corrupt").is_file());
    }
}
