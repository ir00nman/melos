pub mod chromium;

use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::core::model::Track;
use crate::core::{now_ms, toast_error, toast_short, HTTP, RUNTIME, SETTINGS};
use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde_json::Value;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO: &str = "ir00nman/melos";
pub const RELEASES_PAGE: &str = "https://github.com/ir00nman/melos/releases";
pub const LATEST_RELEASE_PAGE: &str = "https://github.com/ir00nman/melos/releases/latest";

static RAISE_WINDOW_REQ: AtomicBool = AtomicBool::new(false);
static QUIT_APP_REQ: AtomicBool = AtomicBool::new(false);

pub fn take_raise_window_req() -> bool {
    RAISE_WINDOW_REQ.swap(false, Ordering::AcqRel)
}

pub fn take_quit_app_req() -> bool {
    QUIT_APP_REQ.swap(false, Ordering::AcqRel)
}

pub fn open_url(url: &str) {
    // that_detached не блокирует UI-поток на Linux, если xdg-open держит процесс браузера
    let _ = open::that_detached(url);
}

pub fn open_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = open::that_detached(dir);
}

pub fn pick_folder(start: &Path) -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new().set_title("Куда сохранить");
    if start.is_dir() {
        dlg = dlg.set_directory(start);
    }
    dlg.pick_folder()
}

// На Linux X11/Wayland владелец буфера обмена живёт ровно пока жив объект Clipboard;
// храним единый экземпляр на всё время работы приложения, чтобы скопированное не пропадало при выходе из функции.
static CLIPBOARD: Lazy<Mutex<Option<arboard::Clipboard>>> = Lazy::new(|| Mutex::new(None));

#[cfg(target_os = "linux")]
fn copy_via_wl_copy(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    let Ok(mut child) = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

pub fn copy_to_clipboard(text: &str) {
    let mut slot = CLIPBOARD.lock();
    if slot.is_none() {
        *slot = arboard::Clipboard::new().ok();
    }
    let ok = if let Some(ref mut cb) = *slot {
        if cb.set_text(text.to_string()).is_ok() {
            true
        } else {
            // После перезапуска X11/Wayland-сессии пересоздаём соединение один раз
            *slot = arboard::Clipboard::new().ok();
            slot.as_mut()
                .is_some_and(|c| c.set_text(text.to_string()).is_ok())
        }
    } else {
        false
    };
    drop(slot);
    #[cfg(target_os = "linux")]
    if !ok {
        let _ = copy_via_wl_copy(text);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = ok;
}

// ── GitHub Release Checker (проверяет последний релиз и открывает страницу релизов в браузере) ──

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    Available { version: String, release_url: String },
}

pub struct Updater {
    state: RwLock<UpdateState>,
    dismissed: RwLock<Option<String>>,
}

impl Updater {
    pub fn state(&self) -> UpdateState {
        self.state.read().clone()
    }

    pub fn dismiss(&self) {
        if let UpdateState::Available { version, .. } = self.state() {
            *self.dismissed.write() = Some(version);
        }
        *self.state.write() = UpdateState::Idle;
    }

    pub fn start_check(&self) {
        self.start_check_inner(false);
    }

    pub fn start_check_manual(&self) {
        *self.dismissed.write() = None;
        self.start_check_inner(true);
    }

    fn start_check_inner(&self, manual: bool) {
        {
            let mut st = self.state.write();
            if !matches!(*st, UpdateState::Idle) {
                return;
            }
            *st = UpdateState::Checking;
        }
        RUNTIME.spawn(async move {
            match check_github().await {
                Ok(Some((ver, url))) => {
                    let dis = UPDATER.dismissed.read().clone();
                    if manual || dis.as_deref() != Some(ver.as_str()) {
                        *UPDATER.state.write() = UpdateState::Available {
                            version: ver,
                            release_url: url,
                        };
                    } else {
                        *UPDATER.state.write() = UpdateState::Idle;
                    }
                }
                Ok(None) => {
                    *UPDATER.state.write() = UpdateState::Idle;
                    if manual {
                        toast_short(format!("У вас последняя версия Melos {APP_VERSION}"));
                    }
                }
                Err(e) => {
                    *UPDATER.state.write() = UpdateState::Idle;
                    if manual {
                        toast_error(format!("Обновления: {e}"));
                    }
                }
            }
        });
    }

    /// Открывает страницу нового релиза на GitHub в браузере.
    pub fn apply_update(&self) {
        let url = match self.state() {
            UpdateState::Available { release_url, .. } if !release_url.is_empty() => release_url,
            _ => LATEST_RELEASE_PAGE.to_string(),
        };
        self.dismiss();
        open_url(&url);
        toast_short("Страница релизов открыта в браузере");
    }
}

pub static UPDATER: Lazy<Updater> = Lazy::new(|| Updater {
    state: RwLock::new(UpdateState::Idle),
    dismissed: RwLock::new(None),
});

async fn check_github() -> anyhow::Result<Option<(String, String)>> {
    let resp = HTTP
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?;
    if resp.status().as_u16() == 404 {
        return Ok(None);
    }
    if !resp.status().is_success() {
        anyhow::bail!("GitHub HTTP {}", resp.status().as_u16());
    }
    let val: Value = resp.json().await?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if !is_newer(&tag, APP_VERSION) {
        return Ok(None);
    }
    let url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("https://"))
        .unwrap_or(LATEST_RELEASE_PAGE)
        .to_string();
    Ok(Some((tag, url)))
}

fn is_newer(tag: &str, cur: &str) -> bool {
    let split_pre = |s: &str| -> (Vec<u32>, bool) {
        let mut parts = s.splitn(2, '-');
        let core = parts.next().unwrap_or("");
        let is_pre = parts.next().is_some();
        let nums = core
            .split('.')
            .map(|p| {
                p.chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u32>()
                    .unwrap_or(0)
            })
            .collect();
        (nums, is_pre)
    };
    let (a, a_pre) = split_pre(tag);
    let (b, b_pre) = split_pre(cur);
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    // Финальный релиз новее пререлиза той же версии
    !a_pre && b_pre
}

// ── OS Media Keys & Now Playing bridge (macOS MediaPlayer / Windows SMTC / Linux MPRIS) ──

#[cfg(target_os = "linux")]
fn has_session_dbus() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| PathBuf::from(d).join("bus").exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn linux_mpris_bus_name() -> String {
    // По спецификации MPRIS2 суффикс .instance<PID> позволяет запускать несколько экземпляров без конфликта имён D-Bus
    format!("melos.instance{}", std::process::id())
}

pub struct MediaKeyBridge {
    controls: Option<MediaControls>,
    last_track_id: String,
    last_status: Option<DeckStatus>,
    last_pos_sync_ms: i64,
    last_synced_pos_ms: i64,
    #[cfg(target_os = "linux")]
    last_volume: i32,
}

impl MediaKeyBridge {
    pub fn new(hwnd: Option<*mut std::ffi::c_void>) -> Self {
        let empty = || Self {
            controls: None,
            last_track_id: String::new(),
            last_status: None,
            last_pos_sync_ms: 0,
            last_synced_pos_ms: -1,
            #[cfg(target_os = "linux")]
            last_volume: -1,
        };
        if !SETTINGS.bool("mediakeys.enabled").unwrap_or(true) {
            return empty();
        }
        // На Linux без сессионного D-Bus zbus-поток souvlaki паникует (.unwrap() при panic="abort")
        #[cfg(target_os = "linux")]
        if !has_session_dbus() {
            return empty();
        }
        #[cfg(target_os = "linux")]
        let dbus_name_owned = linux_mpris_bus_name();
        #[cfg(target_os = "linux")]
        let dbus_name: &str = &dbus_name_owned;
        #[cfg(not(target_os = "linux"))]
        let dbus_name: &str = "melos";
        let cfg = PlatformConfig {
            dbus_name,
            display_name: "Melos",
            hwnd,
        };
        let mut controls = MediaControls::new(cfg).ok();
        if let Some(ref mut mc) = controls {
            let _ = mc.attach(|ev| match ev {
                MediaControlEvent::Play => PLAYER.resume(),
                MediaControlEvent::Pause => PLAYER.pause(),
                MediaControlEvent::Toggle => PLAYER.toggle(),
                MediaControlEvent::Next => PLAYER.next(),
                MediaControlEvent::Previous => PLAYER.prev(),
                MediaControlEvent::Stop => PLAYER.pause(),
                MediaControlEvent::SetPosition(pos) => PLAYER.seek(pos.0.as_millis() as i64),
                MediaControlEvent::Seek(dir) => {
                    let delta = match dir {
                        SeekDirection::Forward => 10_000,
                        SeekDirection::Backward => -10_000,
                    };
                    PLAYER.seek_by(delta);
                }
                MediaControlEvent::SeekBy(dir, dur) => {
                    let ms = dur.as_millis() as i64;
                    PLAYER.seek_by(match dir {
                        SeekDirection::Forward => ms,
                        SeekDirection::Backward => -ms,
                    });
                }
                MediaControlEvent::SetVolume(vol) => {
                    PLAYER.set_volume((vol.clamp(0.0, 1.0) * 100.0).round() as i32);
                }
                MediaControlEvent::Raise => {
                    RAISE_WINDOW_REQ.store(true, Ordering::Release);
                }
                MediaControlEvent::Quit => {
                    QUIT_APP_REQ.store(true, Ordering::Release);
                }
                _ => {}
            });
        }
        Self {
            controls,
            last_track_id: String::new(),
            last_status: None,
            last_pos_sync_ms: 0,
            last_synced_pos_ms: -1,
            #[cfg(target_os = "linux")]
            last_volume: -1,
        }
    }

    pub fn sync(&mut self, track: Option<&Track>, status: DeckStatus) {
        let Some(ref mut mc) = self.controls else { return };
        let tid = track.map(|t| t.media_id.as_str()).unwrap_or("");
        let mut track_changed = false;
        if tid != self.last_track_id {
            self.last_track_id = tid.to_string();
            track_changed = true;
            if let Some(t) = track {
                let artists = t.artists_str();
                let dur = if t.duration_ms > 0 {
                    Some(Duration::from_millis(t.duration_ms as u64))
                } else {
                    None
                };
                // На Windows souvlaki ожидает локальный путь вида file://C:\... (без лишнего ведущего / и %20)
                let raw_cover = t.big_cover_url.as_deref().or(t.small_cover_url.as_deref());
                let cover_owned: Option<String> = raw_cover.map(|u| {
                    #[cfg(windows)]
                    if u.starts_with("file://") {
                        if let Ok(parsed) = url::Url::parse(u) {
                            if let Ok(path) = parsed.to_file_path() {
                                return format!("file://{}", path.display());
                            }
                        }
                    }
                    u.to_string()
                });
                let meta = MediaMetadata {
                    title: Some(&t.title),
                    artist: Some(&artists),
                    album: t.album_name.as_deref(),
                    cover_url: cover_owned.as_deref(),
                    duration: dur,
                };
                if mc.set_metadata(meta).is_err() && cover_owned.is_some() {
                    let _ = mc.set_metadata(MediaMetadata {
                        title: Some(&t.title),
                        artist: Some(&artists),
                        album: t.album_name.as_deref(),
                        cover_url: None,
                        duration: dur,
                    });
                }
            } else {
                let _ = mc.set_metadata(MediaMetadata::default());
            }
        }
        let now = now_ms();
        let cur_pos = PLAYER.time_ms().max(0);
        let jumped = self.last_synced_pos_ms >= 0
            && match status {
                DeckStatus::Playing => (cur_pos - self.last_synced_pos_ms - (now - self.last_pos_sync_ms)).abs() > 1500,
                DeckStatus::Paused => (cur_pos - self.last_synced_pos_ms).abs() > 400,
                _ => false,
            };
        let need_pb = track_changed
            || self.last_status != Some(status)
            || jumped
            || (status == DeckStatus::Playing && now - self.last_pos_sync_ms >= 2000);
        if need_pb {
            self.last_status = Some(status);
            self.last_pos_sync_ms = now;
            self.last_synced_pos_ms = cur_pos;
            let prog = Some(MediaPosition(Duration::from_millis(cur_pos as u64)));
            let pb = match status {
                DeckStatus::Playing => MediaPlayback::Playing { progress: prog },
                DeckStatus::Paused => MediaPlayback::Paused { progress: prog },
                _ => MediaPlayback::Stopped,
            };
            let _ = mc.set_playback(pb);
        }
        #[cfg(target_os = "linux")]
        {
            let vol = PLAYER.volume().clamp(0, 100);
            if vol != self.last_volume {
                self.last_volume = vol;
                let _ = mc.set_volume(vol as f64 / 100.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn semver_comparison_handles_releases_and_prereleases() {
        assert!(is_newer("1.0.13", "1.0.12"));
        assert!(is_newer("1.1.0", "1.0.12"));
        assert!(!is_newer("1.0.12", "1.0.12"));
        assert!(!is_newer("1.0.11", "1.0.12"));
        assert!(is_newer("1.0.12", "1.0.12-beta1"));
        assert!(!is_newer("1.0.12-beta1", "1.0.12"));
    }
}
