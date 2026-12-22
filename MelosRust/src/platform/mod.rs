use crate::audio::engine::DeckStatus;
use crate::audio::player::PLAYER;
use crate::core::model::Track;
use crate::core::{now_ms, toast_error, toast_short, NetStatus, HTTP_STATELESS, PATHS, RUNTIME, SETTINGS};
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
    let Ok(parsed) = url::Url::parse(url) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }
    // that_detached не блокирует UI-поток на Linux, если xdg-open держит процесс браузера
    let _ = open::that_detached(parsed.as_str());
}

// ── Предотвращение засыпания системы во время воспроизведения ──

static KEEP_AWAKE_STATE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
mod keep_awake_impl {
    use parking_lot::Mutex;
    use std::ffi::{c_char, c_void, CString};

    type CFStringRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type IOPMAssertionID = u32;
    type IOReturn = i32;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: CFAllocatorRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            assertion_level: u32,
            assertion_name: CFStringRef,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;
        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    }

    static ASSERTION_ID: Mutex<Option<IOPMAssertionID>> = Mutex::new(None);

    pub fn apply(active: bool) {
        let mut slot = ASSERTION_ID.lock();
        if active {
            if slot.is_some() {
                return;
            }
            let Ok(kind) = CString::new("NoIdleSleepAssertion") else {
                return;
            };
            let Ok(reason) = CString::new("Melos audio playback") else {
                return;
            };
            unsafe {
                let cf_kind =
                    CFStringCreateWithCString(std::ptr::null(), kind.as_ptr(), K_CF_STRING_ENCODING_UTF8);
                let cf_reason =
                    CFStringCreateWithCString(std::ptr::null(), reason.as_ptr(), K_CF_STRING_ENCODING_UTF8);
                if !cf_kind.is_null() && !cf_reason.is_null() {
                    let mut id: IOPMAssertionID = 0;
                    if IOPMAssertionCreateWithName(
                        cf_kind,
                        K_IOPM_ASSERTION_LEVEL_ON,
                        cf_reason,
                        &mut id,
                    ) == 0
                    {
                        *slot = Some(id);
                    }
                }
                if !cf_kind.is_null() {
                    CFRelease(cf_kind);
                }
                if !cf_reason.is_null() {
                    CFRelease(cf_reason);
                }
            }
        } else if let Some(id) = slot.take() {
            unsafe {
                let _ = IOPMAssertionRelease(id);
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod keep_awake_impl {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(es_flags: u32) -> u32;
    }

    pub fn apply(active: bool) {
        unsafe {
            let flags = if active {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            let _ = SetThreadExecutionState(flags);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod keep_awake_impl {
    pub fn apply(_active: bool) {}
}

pub fn set_keep_awake(active: bool) {
    let prev = KEEP_AWAKE_STATE.swap(active, Ordering::AcqRel);
    if prev != active {
        keep_awake_impl::apply(active);
    }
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
fn copy_via_linux_cli(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let run = |cmd: &str, args: &[&str]| -> bool {
        let Ok(mut child) = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let wrote = if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).is_ok()
        } else {
            false
        };
        // Забираем статус в фоне, чтобы не вешать UI-поток если wl-copy/xclip держит селекцию
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        wrote
    };

    if std::env::var_os("WAYLAND_DISPLAY").is_some() && run("wl-copy", &[]) {
        return true;
    }
    if std::env::var_os("DISPLAY").is_some() {
        return run("xclip", &["-selection", "clipboard"])
            || run("xsel", &["--clipboard", "--input"]);
    }
    false
}

pub fn copy_to_clipboard(text: &str) -> bool {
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
    ok
}

// ── GitHub Release Auto-Updater (скачивает и устанавливает обновление в 1 клик без браузера) ──

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    Available {
        version: String,
        release_url: String,
        asset_name: Option<String>,
        asset_url: Option<String>,
        asset_size: u64,
        checksum_url: Option<String>,
    },
    Downloading {
        version: String,
        progress: f32,
        downloaded: u64,
        total: u64,
    },
    Installing {
        version: String,
    },
}

pub struct Updater {
    state: RwLock<UpdateState>,
    dismissed: RwLock<Option<String>>,
}

impl Updater {
    pub fn state(&self) -> UpdateState {
        self.state.read().clone()
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            *self.state.read(),
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Installing { .. }
        )
    }

    pub fn dismiss(&self) {
        if let UpdateState::Available { version, .. } = self.state() {
            *self.dismissed.write() = Some(version);
            *self.state.write() = UpdateState::Idle;
        }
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
                Ok(Some(info)) => {
                    let dis = UPDATER.dismissed.read().clone();
                    if manual || dis.as_deref() != Some(info.version.as_str()) {
                        *UPDATER.state.write() = UpdateState::Available {
                            version: info.version,
                            release_url: info.release_url,
                            asset_name: info.asset_name,
                            asset_url: info.asset_url,
                            asset_size: info.asset_size,
                            checksum_url: info.checksum_url,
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

    /// Скачивает подходящий установщик/бинарник напрямую с GitHub и запускает установку с минимумом действий.
    pub fn apply_update(&self) {
        if NetStatus::manual_offline() {
            toast_error("Обновление недоступно в офлайн-режиме");
            return;
        }
        // Атомарная проверка и переход Available -> Downloading под одной блокировкой (без TOCTOU)
        let transition = {
            let mut st = self.state.write();
            match st.clone() {
                UpdateState::Available {
                    version,
                    release_url,
                    asset_name,
                    asset_url,
                    asset_size,
                    checksum_url,
                } => {
                    if let (Some(name), Some(dl_url)) = (asset_name.clone(), asset_url.clone()) {
                        let restore_state = UpdateState::Available {
                            version: version.clone(),
                            release_url,
                            asset_name,
                            asset_url,
                            asset_size,
                            checksum_url: checksum_url.clone(),
                        };
                        *st = UpdateState::Downloading {
                            version: version.clone(),
                            progress: 0.0,
                            downloaded: 0,
                            total: asset_size,
                        };
                        Some(Ok((version, name, dl_url, asset_size, checksum_url, restore_state)))
                    } else {
                        let url = if release_url.is_empty() {
                            LATEST_RELEASE_PAGE.to_string()
                        } else {
                            release_url
                        };
                        *self.dismissed.write() = Some(version);
                        *st = UpdateState::Idle;
                        Some(Err(url))
                    }
                }
                UpdateState::Downloading { .. } | UpdateState::Installing { .. } => return,
                _ => None,
            }
        };

        let Some(outcome) = transition else {
            open_url(LATEST_RELEASE_PAGE);
            return;
        };
        let (version, name, dl_url, asset_size, checksum_url, restore_state) = match outcome {
            Ok(v) => v,
            Err(url) => {
                open_url(&url);
                toast_short("Для этой платформы открыта страница релиза");
                return;
            }
        };

        RUNTIME.spawn(async move {
            let updates_dir = PATHS.cache.join("updates");
            if let Err(e) = tokio::fs::create_dir_all(&updates_dir).await {
                *UPDATER.state.write() = restore_state;
                toast_error(format!("Обновление: {e}"));
                return;
            }
            let safe_name: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            let dest = updates_dir.join(if safe_name.is_empty() {
                "melos-update".to_string()
            } else {
                safe_name
            });

            if let Err(e) = download_release_asset(
                &dl_url,
                &dest,
                &name,
                &version,
                asset_size,
                checksum_url.as_deref(),
            )
            .await
            {
                *UPDATER.state.write() = restore_state;
                toast_error(format!("Скачивание обновления: {e}"));
                return;
            }

            *UPDATER.state.write() = UpdateState::Installing {
                version: version.clone(),
            };
            let dest_clone = dest.clone();
            let name_clone = name.clone();
            let ver_clone = version.clone();
            let install_res = tokio::task::spawn_blocking(move || {
                install_downloaded_asset(&dest_clone, &name_clone, &ver_clone)
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("Сбой задачи установки: {e}")));

            match install_res {
                Ok(InstallOutcome::Relaunching) => {
                    toast_short(format!("Устанавливаю Melos {version} и перезапускаю…"));
                    QUIT_APP_REQ.store(true, Ordering::Release);
                }
                Ok(InstallOutcome::OpenedInstaller) => {
                    *UPDATER.state.write() = UpdateState::Idle;
                    *UPDATER.dismissed.write() = Some(version);
                    toast_short("Установщик скачан и запущен");
                }
                Err(e) => {
                    *UPDATER.state.write() = restore_state;
                    toast_error(format!("Установка обновления: {e}"));
                }
            }
        });
    }
}

pub static UPDATER: Lazy<Updater> = Lazy::new(|| Updater {
    state: RwLock::new(UpdateState::Idle),
    dismissed: RwLock::new(None),
});

struct ReleaseInfo {
    version: String,
    release_url: String,
    asset_name: Option<String>,
    asset_url: Option<String>,
    asset_size: u64,
    checksum_url: Option<String>,
}

enum InstallOutcome {
    Relaunching,
    OpenedInstaller,
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".melos-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn is_linux_system_deb_install() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let in_usr = exe.starts_with("/usr/bin") || exe.starts_with("/usr/local/bin");
    let writable = exe.parent().is_some_and(dir_is_writable);
    let has_dpkg = Path::new("/usr/bin/dpkg").is_file() || Path::new("/bin/dpkg").is_file();
    in_usr && !writable && has_dpkg
}

#[cfg(not(target_os = "linux"))]
fn is_linux_system_deb_install() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn is_linux_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn is_linux_appimage() -> bool {
    false
}

fn is_trusted_update_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    if h == "github.com" {
        let p = u.path();
        if p.contains("..") {
            return false;
        }
        let expected_prefix = format!("/{REPO}/releases/download/").to_ascii_lowercase();
        return p.to_ascii_lowercase().starts_with(&expected_prefix);
    }
    matches!(
        h.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

fn parse_sha256_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.to_ascii_lowercase();
    for line in sums_text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(fname) = parts.next() else { continue };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let clean_name = fname
            .trim_start_matches('*')
            .rsplit('/')
            .next()
            .unwrap_or(fname)
            .to_ascii_lowercase();
        if clean_name == target {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn asset_matches_arch(lower_name: &str, arch: &str) -> bool {
    match arch {
        "aarch64" => lower_name.contains("arm64") || lower_name.contains("aarch64"),
        _ => {
            lower_name.contains("x86_64")
                || lower_name.contains("x64")
                || lower_name.contains("amd64")
                || lower_name.contains("intel")
        }
    }
}

fn asset_has_other_arch(lower_name: &str, arch: &str) -> bool {
    match arch {
        "aarch64" => {
            lower_name.contains("x86_64")
                || lower_name.contains("x64")
                || lower_name.contains("amd64")
                || lower_name.contains("intel")
        }
        _ => lower_name.contains("arm64") || lower_name.contains("aarch64"),
    }
}

fn pick_asset_for_platform(
    assets: &[(String, String, u64)],
    os: &str,
    arch: &str,
    system_deb_install: bool,
    running_appimage: bool,
) -> Option<(String, String, u64)> {
    let find_first = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String, u64)> {
        assets
            .iter()
            .find(|(name, url, _)| url.starts_with("https://") && pred(&name.to_ascii_lowercase()))
            .cloned()
    };

    match os {
        "macos" => {
            // Сначала ищем точное совпадение архитектуры, затем универсальный (без тега чужой архитектуры)
            find_first(&|n| n.ends_with(".dmg") && !n.contains("kotlin") && asset_matches_arch(n, arch))
                .or_else(|| find_first(&|n| n.ends_with(".dmg") && !n.contains("kotlin") && !asset_has_other_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".pkg") && asset_matches_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".pkg") && !asset_has_other_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".zip") && n.contains("macos") && asset_matches_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".zip") && n.contains("macos") && !asset_has_other_arch(n, arch)))
        }
        "windows" => {
            find_first(&|n| n.ends_with(".exe") && !n.contains("setup") && asset_matches_arch(n, arch))
                .or_else(|| find_first(&|n| n.ends_with(".exe") && !n.contains("setup") && !asset_has_other_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".exe") && asset_matches_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".exe") && !asset_has_other_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".zip") && n.contains("windows") && asset_matches_arch(n, arch)))
                .or_else(|| find_first(&|n| n.ends_with(".zip") && n.contains("windows") && !asset_has_other_arch(n, arch)))
        }
        "linux" => {
            let (arch_tok, deb_arch) = match arch {
                "aarch64" => ("aarch64", "arm64"),
                _ => ("x86_64", "amd64"),
            };
            if running_appimage {
                find_first(&|n| n.ends_with(".appimage") && n.contains(arch_tok))
                    .or_else(|| find_first(&|n| n.ends_with(".tar.gz") && n.contains(arch_tok)))
                    .or_else(|| find_first(&|n| n.ends_with(".deb") && n.contains(deb_arch)))
            } else if system_deb_install {
                find_first(&|n| n.ends_with(".deb") && n.contains(deb_arch))
                    .or_else(|| find_first(&|n| n.ends_with(".tar.gz") && n.contains(arch_tok)))
                    .or_else(|| find_first(&|n| n.ends_with(".appimage") && n.contains(arch_tok)))
            } else {
                find_first(&|n| n.ends_with(".tar.gz") && n.contains(arch_tok))
                    .or_else(|| find_first(&|n| n.ends_with(".appimage") && n.contains(arch_tok)))
                    .or_else(|| find_first(&|n| n.ends_with(".deb") && n.contains(deb_arch)))
                    .or_else(|| find_first(&|n| n.ends_with(".tar.gz") && n.contains("linux")))
            }
        }
        _ => None,
    }
}

async fn check_github() -> anyhow::Result<Option<ReleaseInfo>> {
    if NetStatus::manual_offline() {
        anyhow::bail!("Включён офлайн-режим");
    }
    let resp = HTTP_STATELESS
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
    let raw_assets: Vec<(String, String, u64)> = val
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.to_string();
                    let dl = item.get("browser_download_url")?.as_str()?.to_string();
                    let sz = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                    Some((name, dl, sz))
                })
                .collect()
        })
        .unwrap_or_default();
    let checksum_url = raw_assets
        .iter()
        .find(|(n, u, _)| {
            let l = n.to_ascii_lowercase();
            is_trusted_update_url(u)
                && matches!(
                    l.as_str(),
                    "sha256sums" | "sha256sums.txt" | "checksums.txt" | "checksums-sha256.txt"
                )
        })
        .map(|(_, u, _)| u.clone());
    let picked = pick_asset_for_platform(
        &raw_assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
        is_linux_system_deb_install(),
        is_linux_appimage(),
    );
    let (asset_name, asset_url, asset_size) = match picked {
        Some((n, u, s)) => (Some(n), Some(u), s),
        None => (None, None, 0),
    };
    Ok(Some(ReleaseInfo {
        version: tag,
        release_url: url,
        asset_name,
        asset_url,
        asset_size,
        checksum_url,
    }))
}

async fn download_release_asset(
    url: &str,
    dest: &Path,
    asset_name: &str,
    version: &str,
    expected_size: u64,
    checksum_url: Option<&str>,
) -> anyhow::Result<()> {
    use futures_util::StreamExt;
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;

    if !is_trusted_update_url(url) {
        anyhow::bail!("Недоверенный URL обновления");
    }
    let expected_sha256 = if let Some(cs_url) = checksum_url {
        if !is_trusted_update_url(cs_url) {
            anyhow::bail!("Недоверенный URL контрольных сумм");
        }
        let resp = HTTP_STATELESS
            .get(cs_url)
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        if !resp.status().is_success() || !is_trusted_update_url(resp.url().as_str()) {
            anyhow::bail!("Не удалось загрузить контрольные суммы SHA256");
        }
        let body = resp.text().await?;
        parse_sha256_for_asset(&body, asset_name)
    } else {
        None
    };

    let resp = HTTP_STATELESS
        .get(url)
        .timeout(Duration::from_secs(600))
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status().as_u16());
    }
    if !is_trusted_update_url(resp.url().as_str()) {
        anyhow::bail!("Редирект обновления на недоверенный хост");
    }
    let total = resp.content_length().unwrap_or(expected_size);
    let part = dest.with_extension(format!(
        "{}.part",
        dest.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));
    let mut file = tokio::fs::File::create(&part).await?;
    let mut stream = resp.bytes_stream();
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_ui_ms: i64 = 0;

    let dl_res: anyhow::Result<()> = async {
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            hasher.update(&bytes);
            file.write_all(&bytes).await?;
            downloaded += bytes.len() as u64;
            let now = now_ms();
            if now - last_ui_ms >= 50 || (total > 0 && downloaded >= total) {
                last_ui_ms = now;
                let progress = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                *UPDATER.state.write() = UpdateState::Downloading {
                    version: version.to_string(),
                    progress,
                    downloaded,
                    total,
                };
            }
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = dl_res {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }

    if downloaded < 512 * 1024 || (total > 0 && downloaded != total) {
        let _ = tokio::fs::remove_file(&part).await;
        anyhow::bail!("Файл обновления повреждён или недокачан ({downloaded}/{total} Б)");
    }
    if let Some(exp) = expected_sha256 {
        let got = hex::encode(hasher.finalize());
        if got != exp {
            let _ = tokio::fs::remove_file(&part).await;
            anyhow::bail!("Контрольная сумма SHA-256 обновления не совпала");
        }
    }
    let _ = tokio::fs::remove_file(dest).await;
    tokio::fs::rename(&part, dest).await?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn current_macos_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // .../Melos.app/Contents/MacOS/melos
    let macos_dir = exe.parent()?;
    let contents_dir = macos_dir.parent()?;
    let app_bundle = contents_dir.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|s| s.to_str()) == Some("Contents")
        && app_bundle.extension().and_then(|s| s.to_str()) == Some("app")
    {
        Some(app_bundle.to_path_buf())
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn install_downloaded_asset(path: &Path, asset_name: &str, _version: &str) -> anyhow::Result<InstallOutcome> {
    use std::process::{Command, Stdio};

    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".dmg") {
        if let Some(target_app) = current_macos_app_bundle() {
            if target_app.parent().is_some_and(dir_is_writable) {
                let pid = std::process::id();
                let base = path.parent().unwrap_or_else(|| Path::new("/tmp"));
                let mnt = base.join(format!("mnt-{pid}"));
                let stage = base.join(format!("stage-{pid}"));
                let _ = std::fs::remove_dir_all(&mnt);
                let _ = std::fs::remove_dir_all(&stage);
                std::fs::create_dir_all(&mnt)?;
                std::fs::create_dir_all(&stage)?;

                let attach_ok = Command::new("hdiutil")
                    .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                    .arg(&mnt)
                    .arg(path)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !attach_ok {
                    let _ = std::fs::remove_dir_all(&mnt);
                    let _ = std::fs::remove_dir_all(&stage);
                    anyhow::bail!("Не удалось проверить или смонтировать DMG-образ обновления");
                }

                let mounted_app = mnt.join("Melos.app");
                let staged_app = stage.join("Melos.app");
                let copied = mounted_app.is_dir()
                    && Command::new("ditto")
                        .arg(&mounted_app)
                        .arg(&staged_app)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success())
                    && staged_app.join("Contents/MacOS/melos").is_file();

                let _ = Command::new("hdiutil")
                    .args(["detach", "-force"])
                    .arg(&mnt)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = std::fs::remove_dir_all(&mnt);

                if !copied {
                    let _ = std::fs::remove_dir_all(&stage);
                    anyhow::bail!("В образе обновления не найден корректный Melos.app");
                }

                let _ = Command::new("xattr")
                    .args(["-cr"])
                    .arg(&staged_app)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();

                // Проверяем целостность подписи нового бандла до замены текущего приложения
                let sig_ok = Command::new("codesign")
                    .args(["--verify", "--deep", "--strict"])
                    .arg(&staged_app)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !sig_ok {
                    let _ = std::fs::remove_dir_all(&stage);
                    anyhow::bail!("Проверка подписи нового Melos.app не пройдена");
                }

                // Атомарная замена на одной ФС: сначала копируем рядом в .melos-new, затем мгновенный swap через mv с откатом
                let script = r#"
pid="$1"; src="$2"; dst="$3"; dmg="$4"; stg="$5"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  sleep 0.1
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null; then
  rm -rf "$stg" "$dmg" 2>/dev/null || true
  exit 1
fi
new="${dst}.melos-new-${pid}"
bak="${dst}.melos-bak-${pid}"
rm -rf "$new" "$bak" 2>/dev/null || true
if ditto "$src" "$new"; then
  xattr -cr "$new" 2>/dev/null || true
  if mv "$dst" "$bak"; then
    if mv "$new" "$dst"; then
      rm -rf "$bak" 2>/dev/null || true
    else
      mv "$bak" "$dst" 2>/dev/null || true
      rm -rf "$new" 2>/dev/null || true
    fi
  else
    rm -rf "$new" 2>/dev/null || true
  fi
fi
rm -rf "$stg" "$dmg" 2>/dev/null || true
open -a "$dst"
"#;
                Command::new("/bin/sh")
                    .args(["-c", script, "melos-updater"])
                    .arg(pid.to_string())
                    .arg(&staged_app)
                    .arg(&target_app)
                    .arg(path)
                    .arg(&stage)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                return Ok(InstallOutcome::Relaunching);
            }
        }
    }

    open::that_detached(path)?;
    Ok(InstallOutcome::OpenedInstaller)
}

#[cfg(target_os = "windows")]
fn install_downloaded_asset(path: &Path, asset_name: &str, _version: &str) -> anyhow::Result<InstallOutcome> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".exe") && !lower.contains("setup") {
        let mut magic = [0u8; 2];
        std::fs::File::open(path)?.read_exact(&mut magic)?;
        if &magic != b"MZ" {
            anyhow::bail!("Скачанный файл не является PE-программой");
        }
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(dir) = cur_exe.parent() {
                if dir_is_writable(dir) {
                    let pid = std::process::id();
                    let staged = dir.join(format!("Melos.update.{pid}.exe"));
                    std::fs::copy(path, &staged)?;
                    let _ = std::fs::remove_file(path);

                    // Передаём пути строго через переменные окружения (без batch-инъекций и битого ping -n 1)
                    let bat = std::env::temp_dir().join(format!("melos-update-{pid}.cmd"));
                    let script = "@echo off\r\nchcp 65001 >nul\r\nfor /L %%i in (1,1,30) do (\r\n  tasklist /FI \"PID eq %MELOS_UPD_PID%\" 2>nul | find \"%MELOS_UPD_PID%\" >nul || goto :replace\r\n  ping -n 2 127.0.0.1 >nul\r\n)\r\ntasklist /FI \"PID eq %MELOS_UPD_PID%\" 2>nul | find \"%MELOS_UPD_PID%\" >nul && goto :abort\r\n:replace\r\nset \"MELOS_UPD_BAK=%MELOS_UPD_DST%.bak\"\r\ndel /F /Q \"%MELOS_UPD_BAK%\" >nul 2>nul\r\nfor /L %%i in (1,1,20) do (\r\n  move /Y \"%MELOS_UPD_DST%\" \"%MELOS_UPD_BAK%\" >nul 2>nul && goto :swap\r\n  ping -n 2 127.0.0.1 >nul\r\n)\r\ngoto :abort\r\n:swap\r\nmove /Y \"%MELOS_UPD_SRC%\" \"%MELOS_UPD_DST%\" >nul 2>nul && (\r\n  del /F /Q \"%MELOS_UPD_BAK%\" >nul 2>nul\r\n  goto :launch\r\n)\r\nmove /Y \"%MELOS_UPD_BAK%\" \"%MELOS_UPD_DST%\" >nul 2>nul\r\ngoto :abort\r\n:launch\r\nstart \"\" \"%MELOS_UPD_DST%\"\r\ngoto :cleanup\r\n:abort\r\ndel /F /Q \"%MELOS_UPD_SRC%\" >nul 2>nul\r\n:cleanup\r\ndel \"%~f0\" >nul 2>nul\r\n";
                    std::fs::write(&bat, script)?;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    Command::new("cmd")
                        .args(["/C"])
                        .arg(&bat)
                        .env("MELOS_UPD_PID", pid.to_string())
                        .env("MELOS_UPD_SRC", &staged)
                        .env("MELOS_UPD_DST", &cur_exe)
                        .creation_flags(CREATE_NO_WINDOW)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()?;
                    return Ok(InstallOutcome::Relaunching);
                }
            }
        }
    }

    open::that_detached(path)?;
    Ok(InstallOutcome::OpenedInstaller)
}

#[cfg(target_os = "linux")]
fn install_downloaded_asset(path: &Path, asset_name: &str, _version: &str) -> anyhow::Result<InstallOutcome> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let lower = asset_name.to_ascii_lowercase();
    let pid = std::process::id();
    let has_pkexec = Command::new("pkexec")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();

    if lower.ends_with(".tar.gz") {
        let base = path.parent().unwrap_or_else(|| Path::new("/tmp"));
        let stage = base.join(format!("stage-{pid}"));
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage)?;
        let ok = Command::new("tar")
            .args(["-xzf"])
            .arg(path)
            .args(["-C"])
            .arg(&stage)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let new_bin = stage.join("melos/melos");
        if !ok || !new_bin.is_file() {
            let _ = std::fs::remove_dir_all(&stage);
            anyhow::bail!("Не удалось распаковать архив обновления");
        }
        let mut magic = [0u8; 4];
        std::fs::File::open(&new_bin)?.read_exact(&mut magic)?;
        if &magic != b"\x7fELF" {
            let _ = std::fs::remove_dir_all(&stage);
            anyhow::bail!("Некорректный бинарник в архиве обновления");
        }
        // Обновляем иконку в пользовательском меню, если установлена локально
        if let Some(data_dir) = dirs::data_dir() {
            let icon_dst = data_dir.join("icons/hicolor/512x512/apps/melos.png");
            let icon_src = stage.join("melos/melos.png");
            if icon_dst.is_file() && icon_src.is_file() {
                let _ = std::fs::copy(&icon_src, &icon_dst);
            }
        }
        if let Ok(cur_exe) = std::env::current_exe() {
            if cur_exe.parent().is_some_and(dir_is_writable) {
                let script = r#"
pid="$1"; src="$2"; dst="$3"; arc="$4"; stg="$5"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  sleep 0.1
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null; then
  rm -rf "$stg" "$arc" 2>/dev/null || true
  exit 1
fi
install -m 0755 "$src" "${dst}.new" && mv -f "${dst}.new" "$dst"
rm -rf "$stg" "$arc" 2>/dev/null || true
nohup "$dst" </dev/null >/dev/null 2>&1 &
"#;
                Command::new("/bin/sh")
                    .args(["-c", script, "melos-updater"])
                    .arg(pid.to_string())
                    .arg(&new_bin)
                    .arg(&cur_exe)
                    .arg(path)
                    .arg(&stage)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                return Ok(InstallOutcome::Relaunching);
            } else if has_pkexec {
                let script = r#"
pid="$1"; src="$2"; dst="$3"; arc="$4"; stg="$5"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  sleep 0.1
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null; then
  rm -rf "$stg" "$arc" 2>/dev/null || true
  exit 1
fi
ok=0
if pkexec install -m 0755 "$src" "$dst"; then
  ok=1
fi
rm -rf "$stg" "$arc" 2>/dev/null || true
if [ "$ok" -eq 1 ]; then
  nohup "$dst" </dev/null >/dev/null 2>&1 &
fi
"#;
                Command::new("/bin/sh")
                    .args(["-c", script, "melos-updater"])
                    .arg(pid.to_string())
                    .arg(&new_bin)
                    .arg(&cur_exe)
                    .arg(path)
                    .arg(&stage)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                return Ok(InstallOutcome::Relaunching);
            }
        }
        open_dir(&stage);
        return Ok(InstallOutcome::OpenedInstaller);
    }

    if lower.ends_with(".deb") && has_pkexec {
        let script = r#"
pid="$1"; deb="$2"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  sleep 0.1
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null; then
  rm -f "$deb" 2>/dev/null || true
  exit 1
fi
ok=0
if pkexec dpkg -i "$deb"; then
  ok=1
fi
rm -f "$deb" 2>/dev/null || true
if [ "$ok" -eq 1 ]; then
  nohup melos </dev/null >/dev/null 2>&1 &
fi
"#;
        Command::new("/bin/sh")
            .args(["-c", script, "melos-updater"])
            .arg(pid.to_string())
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        return Ok(InstallOutcome::Relaunching);
    }

    if lower.ends_with(".appimage") {
        let _ = Command::new("chmod").args(["+x"]).arg(path).status();
        if let Some(appimage_dst) = std::env::var_os("APPIMAGE").map(PathBuf::from) {
            if appimage_dst.parent().is_some_and(dir_is_writable) {
                let script = r#"
pid="$1"; src="$2"; dst="$3"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  sleep 0.1
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null; then
  rm -f "$src" 2>/dev/null || true
  exit 1
fi
if install -m 0755 "$src" "${dst}.new" && mv -f "${dst}.new" "$dst"; then
  rm -f "$src" 2>/dev/null || true
  nohup "$dst" </dev/null >/dev/null 2>&1 &
else
  rm -f "${dst}.new" "$src" 2>/dev/null || true
fi
"#;
                Command::new("/bin/sh")
                    .args(["-c", script, "melos-updater"])
                    .arg(pid.to_string())
                    .arg(path)
                    .arg(&appimage_dst)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                return Ok(InstallOutcome::Relaunching);
            }
        }
    }

    open::that_detached(path)?;
    Ok(InstallOutcome::OpenedInstaller)
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn install_downloaded_asset(path: &Path, _asset_name: &str, _version: &str) -> anyhow::Result<InstallOutcome> {
    open::that_detached(path)?;
    Ok(InstallOutcome::OpenedInstaller)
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
    use std::os::unix::net::UnixStream;
    let check_socket = |p: &Path| UnixStream::connect(p).is_ok();
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        let addr = addr.trim();
        if !addr.is_empty() {
            for part in addr.split(';') {
                if let Some(rest) = part.strip_prefix("unix:") {
                    for kv in rest.split(',') {
                        if let Some(p) = kv.strip_prefix("path=") {
                            let decoded = urlencoding::decode(p).unwrap_or(std::borrow::Cow::Borrowed(p));
                            if check_socket(Path::new(decoded.as_ref())) {
                                return true;
                            }
                        } else if kv == "runtime=yes" {
                            if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR") {
                                if check_socket(&PathBuf::from(d).join("bus")) {
                                    return true;
                                }
                            }
                        } else if kv.starts_with("abstract=") {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|d| check_socket(&PathBuf::from(d).join("bus")))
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
}

impl MediaKeyBridge {
    pub fn new(hwnd: Option<*mut std::ffi::c_void>) -> Self {
        let empty = || Self {
            controls: None,
            last_track_id: String::new(),
            last_status: None,
            last_pos_sync_ms: 0,
            last_synced_pos_ms: -1,
        };
        if !SETTINGS.bool("mediakeys.enabled").unwrap_or(true) {
            return empty();
        }
        // На Windows souvlaki требует валидный HWND — без него MediaControls::new вернёт ошибку или паникует
        #[cfg(target_os = "windows")]
        if hwnd.is_none() {
            return empty();
        }
        // На Linux без живого сессионного D-Bus zbus-поток souvlaki паникует (.unwrap() при panic="abort")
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
                let full_title = t.full_title();
                let artists = t.artists_str();
                let dur = if t.duration_ms > 0 {
                    Some(Duration::from_millis(t.duration_ms as u64))
                } else {
                    None
                };
                let raw_cover = t.big_cover_url.as_deref().or(t.small_cover_url.as_deref());
                let cover_owned: Option<String> = raw_cover.map(normalize_media_cover_url);
                let meta = MediaMetadata {
                    title: Some(&full_title),
                    artist: Some(&artists),
                    album: t.album_name.as_deref(),
                    cover_url: cover_owned.as_deref(),
                    duration: dur,
                };
                if mc.set_metadata(meta).is_err() && cover_owned.is_some() {
                    let _ = mc.set_metadata(MediaMetadata {
                        title: Some(&full_title),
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
            // При Opening/Buffering сохраняем Playing, чтобы системный виджет Now Playing/SMTC/MPRIS не мигал в Stopped
            let pb = match status {
                DeckStatus::Playing | DeckStatus::Opening | DeckStatus::Buffering
                    if track.is_some() =>
                {
                    MediaPlayback::Playing { progress: prog }
                }
                DeckStatus::Paused if track.is_some() => MediaPlayback::Paused { progress: prog },
                _ => MediaPlayback::Stopped,
            };
            let _ = mc.set_playback(pb);
        }
    }
}

fn normalize_media_cover_url(raw: &str) -> String {
    #[cfg(windows)]
    {
        if raw.starts_with("http://") || raw.starts_with("https://") {
            return raw.to_string();
        }
        if raw.starts_with("file://") {
            if let Ok(parsed) = url::Url::parse(raw) {
                if let Ok(path) = parsed.to_file_path() {
                    return format!("file://{}", path.display());
                }
            }
            return raw.to_string();
        }
        return format!("file://{raw}");
    }
    #[cfg(not(windows))]
    {
        // MPRIS2 на Linux требует валидный URI (file:///...), сырой локальный путь обложки игнорируется.
        if !raw.starts_with("http://") && !raw.starts_with("https://") && !raw.starts_with("file://") {
            if let Ok(uri) = url::Url::from_file_path(raw) {
                return uri.into();
            }
        }
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{is_newer, is_trusted_update_url, normalize_media_cover_url, pick_asset_for_platform};

    #[test]
    fn semver_comparison_handles_releases_and_prereleases() {
        assert!(is_newer("1.0.13", "1.0.12"));
        assert!(is_newer("1.1.0", "1.0.12"));
        assert!(!is_newer("1.0.12", "1.0.12"));
        assert!(!is_newer("1.0.11", "1.0.12"));
        assert!(is_newer("1.0.12", "1.0.12-beta1"));
        assert!(!is_newer("1.0.12-beta1", "1.0.12"));
    }

    #[test]
    fn release_asset_picker_selects_direct_installers_per_os() {
        let assets = vec![
            ("Melos.dmg".into(), "https://github.com/r/Melos.dmg".into(), 8_000_000),
            ("Melos.pkg".into(), "https://github.com/r/Melos.pkg".into(), 8_000_000),
            ("Melos-windows-x64.exe".into(), "https://github.com/r/Melos-windows-x64.exe".into(), 20_000_000),
            ("Melos-windows-x64.zip".into(), "https://github.com/r/Melos-windows-x64.zip".into(), 9_000_000),
            ("Melos-linux-x86_64.tar.gz".into(), "https://github.com/r/Melos-linux-x86_64.tar.gz".into(), 12_000_000),
            ("Melos-linux-x86_64.AppImage".into(), "https://github.com/r/Melos-linux-x86_64.AppImage".into(), 14_000_000),
            ("melos_amd64.deb".into(), "https://github.com/r/melos_amd64.deb".into(), 9_000_000),
        ];
        assert_eq!(
            pick_asset_for_platform(&assets, "macos", "aarch64", false, false).map(|a| a.0),
            Some("Melos.dmg".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&assets, "windows", "x86_64", false, false).map(|a| a.0),
            Some("Melos-windows-x64.exe".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&assets, "linux", "x86_64", false, false).map(|a| a.0),
            Some("Melos-linux-x86_64.tar.gz".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&assets, "linux", "x86_64", true, false).map(|a| a.0),
            Some("melos_amd64.deb".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&assets, "linux", "x86_64", false, true).map(|a| a.0),
            Some("Melos-linux-x86_64.AppImage".to_string())
        );
    }

    #[test]
    fn release_asset_picker_respects_arch_and_trusted_urls() {
        let arch_assets = vec![
            ("Melos-macos-x86_64.dmg".into(), "https://github.com/r/Melos-macos-x86_64.dmg".into(), 8_000_000),
            ("Melos-macos-arm64.dmg".into(), "https://github.com/r/Melos-macos-arm64.dmg".into(), 8_000_000),
            ("Melos-windows-arm64.exe".into(), "https://github.com/r/Melos-windows-arm64.exe".into(), 12_000_000),
            ("Melos-windows-x64.exe".into(), "https://github.com/r/Melos-windows-x64.exe".into(), 12_000_000),
        ];
        assert_eq!(
            pick_asset_for_platform(&arch_assets, "macos", "aarch64", false, false).map(|a| a.0),
            Some("Melos-macos-arm64.dmg".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&arch_assets, "macos", "x86_64", false, false).map(|a| a.0),
            Some("Melos-macos-x86_64.dmg".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&arch_assets, "windows", "aarch64", false, false).map(|a| a.0),
            Some("Melos-windows-arm64.exe".to_string())
        );
        assert_eq!(
            pick_asset_for_platform(&arch_assets, "windows", "x86_64", false, false).map(|a| a.0),
            Some("Melos-windows-x64.exe".to_string())
        );

        assert!(is_trusted_update_url("https://github.com/ir00nman/melos/releases/download/v1.0.17/Melos.dmg"));
        assert!(is_trusted_update_url("https://objects.githubusercontent.com/github-production-release-asset/123"));
        assert!(is_trusted_update_url("https://release-assets.githubusercontent.com/github-production-release-asset/123"));
        assert!(!is_trusted_update_url("http://github.com/ir00nman/melos/releases/download/v1.0.17/Melos.dmg"));
        assert!(!is_trusted_update_url("https://github.com/other/repo/releases/download/v1/Melos.dmg"));
        assert!(!is_trusted_update_url("https://gist.github.com/evil/Melos.dmg"));
        assert!(!is_trusted_update_url("https://raw.githubusercontent.com/evil/repo/main/Melos.dmg"));
        assert!(!is_trusted_update_url("https://evil-github.com/Melos.dmg"));

        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  Melos.dmg\nbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *dist/Melos-windows-x64.exe\n";
        assert_eq!(
            super::parse_sha256_for_asset(sums, "Melos.dmg").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            super::parse_sha256_for_asset(sums, "Melos-windows-x64.exe").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(super::parse_sha256_for_asset(sums, "missing.dmg"), None);
    }

    #[test]
    fn normalize_media_cover_url_converts_local_unix_path_to_file_uri() {
        assert_eq!(
            normalize_media_cover_url("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
        assert_eq!(
            normalize_media_cover_url("/tmp/my cover.jpg"),
            "file:///tmp/my%20cover.jpg"
        );
    }
}
