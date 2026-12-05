use super::{mono_us, DeckShared, DeckStatus, EqParams, VLC_UNITY_PREAMP};
use anyhow::{bail, ensure, Context, Result};
use libloading::Library;
use once_cell::sync::OnceCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::Ordering;
use std::time::Duration;

type Handle = *mut c_void;

macro_rules! vlc_api {
    ($($name:ident: $signature:ty),+ $(,)?) => {
        struct Api {
            version: String,
            $($name: $signature,)+
            _library: Library,
            _core: Option<Library>,
        }

        impl Api {
            unsafe fn load(library: Library, core: Option<Library>) -> Result<Self> {
                let get_version = library.get::<unsafe extern "C" fn() -> *const c_char>(b"libvlc_get_version")?;
                let version_c = CStr::from_ptr(get_version());
                let version = version_c.to_string_lossy().into_owned();
                ensure!(version.starts_with("3."), "Melos требует VLC 3 (найден {version})");
                Ok(Self {
                    version,
                    $($name: *library.get::<$signature>(concat!("libvlc_", stringify!($name)).as_bytes())?,)+
                    _library: library,
                    _core: core,
                })
            }
        }
    };
}

vlc_api! {
    new: unsafe extern "C" fn(c_int, *const *const c_char) -> Handle,
    release: unsafe extern "C" fn(Handle),
    media_new_location: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
    media_new_path: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
    media_add_option: unsafe extern "C" fn(Handle, *const c_char),
    media_release: unsafe extern "C" fn(Handle),
    media_player_new_from_media: unsafe extern "C" fn(Handle) -> Handle,
    media_player_release: unsafe extern "C" fn(Handle),
    media_player_play: unsafe extern "C" fn(Handle) -> c_int,
    media_player_stop: unsafe extern "C" fn(Handle),
    media_player_set_pause: unsafe extern "C" fn(Handle, c_int),
    media_player_get_state: unsafe extern "C" fn(Handle) -> c_int,
    media_player_get_time: unsafe extern "C" fn(Handle) -> i64,
    media_player_set_time: unsafe extern "C" fn(Handle, i64),
    media_player_get_length: unsafe extern "C" fn(Handle) -> i64,
    media_player_set_rate: unsafe extern "C" fn(Handle, f32) -> c_int,
    audio_set_volume: unsafe extern "C" fn(Handle, c_int) -> c_int,
    audio_equalizer_new: unsafe extern "C" fn() -> Handle,
    audio_equalizer_release: unsafe extern "C" fn(Handle),
    audio_equalizer_set_preamp: unsafe extern "C" fn(Handle, f32) -> c_int,
    audio_equalizer_set_amp_at_index: unsafe extern "C" fn(Handle, f32, c_uint) -> c_int,
    media_player_set_equalizer: unsafe extern "C" fn(Handle, Handle) -> c_int,
}

struct SharedInstance {
    handle: NonNull<c_void>,
}

// libvlc_instance_t is thread-safe for creating independent media / media_player instances.
unsafe impl Send for SharedInstance {}
unsafe impl Sync for SharedInstance {}

struct VlcRuntime {
    api: Api,
    path: PathBuf,
    shared_instance: SharedInstance,
    aout_label: &'static str,
}

pub(super) enum VlcStatus {
    Available {
        short_version: String,
        path: PathBuf,
        aout: &'static str,
    },
    Unavailable {
        reason: String,
    },
}

enum ProbeResult {
    Ready(VlcRuntime),
    Unavailable(String),
}

static RUNTIME: OnceCell<ProbeResult> = OnceCell::new();

#[cfg(target_os = "windows")]
fn normalize_win_path(path: PathBuf) -> PathBuf {
    // LoadLibraryExW with LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR rejects forward slashes (`/`).
    let s = path.to_string_lossy().replace('/', "\\");
    PathBuf::from(s)
}

#[cfg(not(target_os = "windows"))]
fn normalize_win_path(path: PathBuf) -> PathBuf {
    path
}

#[cfg(target_os = "windows")]
fn read_windows_vlc_registry_dirs() -> Vec<PathBuf> {
    const HKEY_LOCAL_MACHINE: isize = -2147483646; // 0x80000002
    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;
    const RRF_SUBKEY_WOW6432KEY: u32 = 0x0002_0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    let subkey: Vec<u16> = "SOFTWARE\\VideoLAN\\VLC\0".encode_utf16().collect();
    let value: Vec<u16> = "InstallDir\0".encode_utf16().collect();
    let mut dirs = Vec::new();
    for (root, flags) in [
        (HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY),
        (HKEY_CURRENT_USER, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY),
        (HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6432KEY),
    ] {
        let mut buf = [0u16; 512];
        let mut bytes = (buf.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                flags,
                ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut bytes,
            )
        };
        if status == 0 && bytes >= 2 {
            let units = (bytes as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            if end > 0 {
                let dir = PathBuf::from(String::from_utf16_lossy(&buf[..end]));
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
    }
    dirs
}

fn library_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::env::var_os("MELOS_LIBVLC")
        .map(|p| normalize_win_path(PathBuf::from(p)))
        .into_iter()
        .collect();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            #[cfg(target_os = "windows")]
            {
                paths.push(normalize_win_path(dir.join("libvlc.dll")));
                paths.push(normalize_win_path(dir.join("vlc").join("libvlc.dll")));
            }
            #[cfg(target_os = "macos")]
            {
                paths.push(dir.join("lib").join("libvlc.dylib"));
                if let Some(contents) = dir.parent() {
                    paths.push(contents.join("Frameworks").join("libvlc.dylib"));
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for root in [
            Some(PathBuf::from("/Applications")),
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications")),
        ]
        .into_iter()
        .flatten()
        {
            paths.push(
                root.join("VLC.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("lib")
                    .join("libvlc.dylib"),
            );
        }
        paths.push(PathBuf::from("/opt/homebrew/lib/libvlc.dylib"));
        paths.push(PathBuf::from("/usr/local/lib/libvlc.dylib"));
    }

    #[cfg(target_os = "windows")]
    {
        for reg_dir in read_windows_vlc_registry_dirs() {
            paths.push(normalize_win_path(reg_dir.join("libvlc.dll")));
        }
        for key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(root) = std::env::var_os(key) {
                paths.push(normalize_win_path(
                    PathBuf::from(root)
                        .join("VideoLAN")
                        .join("VLC")
                        .join("libvlc.dll"),
                ));
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(normalize_win_path(
                PathBuf::from(local)
                    .join("Programs")
                    .join("VideoLAN")
                    .join("VLC")
                    .join("libvlc.dll"),
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        for p in [
            "/usr/lib/x86_64-linux-gnu/libvlc.so.5",
            "/usr/lib/aarch64-linux-gnu/libvlc.so.5",
            "/usr/lib/libvlc.so.5",
            "/usr/lib64/libvlc.so.5",
            "/usr/lib/x86_64-linux-gnu/libvlc.so",
            "/usr/lib/aarch64-linux-gnu/libvlc.so",
            "/usr/lib/libvlc.so",
            "/usr/lib64/libvlc.so",
        ] {
            paths.push(PathBuf::from(p));
        }
    }

    // Deduplicate while preserving search priority
    let mut unique = Vec::with_capacity(paths.len());
    for p in paths {
        if !unique.contains(&p) {
            unique.push(p);
        }
    }
    unique
}

fn plugins_dir_for(library: &Path) -> Option<PathBuf> {
    let dir = library.parent()?;
    #[cfg(target_os = "macos")]
    {
        if let Some(parent) = dir.parent() {
            let p = parent.join("plugins");
            if p.is_dir() {
                return Some(p);
            }
        }
        let p = dir.join("plugins");
        if p.is_dir() {
            return Some(p);
        }
        let p = dir.join("vlc").join("plugins");
        if p.is_dir() {
            return Some(p);
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let p = normalize_win_path(dir.join("plugins"));
        p.is_dir().then_some(p)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        for cand in [dir.join("vlc").join("plugins"), dir.join("plugins")] {
            if cand.is_dir() {
                return Some(cand);
            }
        }
        None
    }
}

unsafe fn open_library(path: &Path) -> Result<Library> {
    #[cfg(target_os = "windows")]
    {
        use libloading::os::windows::{
            Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        };
        let norm = normalize_win_path(path.to_path_buf());
        match WindowsLibrary::load_with_flags(
            &norm,
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        ) {
            Ok(lib) => Ok(lib.into()),
            Err(_) => Ok(Library::new(&norm)?),
        }
    }
    #[cfg(not(target_os = "windows"))]
    Ok(Library::new(path)?)
}

unsafe fn load_api(path: &Path) -> Result<Api> {
    #[cfg(target_os = "macos")]
    let core = {
        use libloading::os::unix::{Library as UnixLibrary, RTLD_GLOBAL, RTLD_NOW};
        // The VLC app resolves this @rpath dependency using its executable's runpath.
        let core_path = path.with_file_name("libvlccore.dylib");
        if core_path.is_file() {
            Some(UnixLibrary::open(Some(core_path), RTLD_NOW | RTLD_GLOBAL)?.into())
        } else {
            None
        }
    };
    #[cfg(target_os = "windows")]
    let core = {
        let core_path = normalize_win_path(path.with_file_name("libvlccore.dll"));
        if core_path.is_file() {
            Some(open_library(&core_path)?)
        } else {
            None
        }
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let core = None;

    Api::load(open_library(path)?, core)
}

fn instance_args(silent: bool) -> (Vec<*const c_char>, &'static str) {
    let mut args = vec![
        c"--ignore-config".as_ptr(),
        c"--no-video".as_ptr(),
        c"--no-spu".as_ptr(),
        c"--no-osd".as_ptr(),
        c"--no-video-title-show".as_ptr(),
        c"--no-lua".as_ptr(),
        c"--no-stats".as_ptr(),
        c"--quiet".as_ptr(),
        c"--http-reconnect".as_ptr(),
        c"--network-caching=1500".as_ptr(),
    ];
    let aout_label = if silent {
        args.push(c"--aout=dummy".as_ptr());
        "dummy"
    } else if cfg!(target_os = "windows") {
        // MMDevice (WASAPI) automatically follows Windows default output & Bluetooth A2DP/HFP switches.
        args.push(c"--aout=mmdevice".as_ptr());
        "MMDevice"
    } else if cfg!(target_os = "macos") {
        "CoreAudio"
    } else {
        "системный"
    };
    (args, aout_label)
}

fn create_vlc_instance(api: &Api, silent: bool) -> Result<(NonNull<c_void>, &'static str)> {
    let (args, aout_label) = instance_args(silent);
    let raw = unsafe { (api.new)(args.len() as c_int, args.as_ptr()) };
    let handle = NonNull::new(raw).context("libvlc_new вернул NULL (проверьте плагины VLC 3)")?;
    Ok((handle, aout_label))
}

fn probe_runtime() -> ProbeResult {
    let silent = std::env::var("MELOS_SILENT").ok().as_deref() == Some("1");
    let candidates: Vec<PathBuf> = library_paths()
        .into_iter()
        .filter(|path| path.is_absolute() && path.is_file())
        .collect();

    if candidates.is_empty() {
        return ProbeResult::Unavailable(if cfg!(target_os = "windows") {
            "VLC 3 (64-bit) не установлен".to_string()
        } else {
            "VLC 3 не установлен".to_string()
        });
    }

    let mut last_err = String::new();
    for path in candidates {
        let had_plugin_env = std::env::var_os("VLC_PLUGIN_PATH").is_some();
        if !had_plugin_env {
            if let Some(plugins) = plugins_dir_for(&path) {
                std::env::set_var("VLC_PLUGIN_PATH", &plugins);
            }
        }
        match unsafe { load_api(&path) } {
            Ok(api) => match create_vlc_instance(&api, silent) {
                Ok((handle, aout_label)) => {
                    return ProbeResult::Ready(VlcRuntime {
                        api,
                        path,
                        shared_instance: SharedInstance { handle },
                        aout_label,
                    });
                }
                Err(e) => {
                    last_err = format!("Не удалось инициализировать VLC ({}): {e}", path.display());
                    if !had_plugin_env {
                        std::env::remove_var("VLC_PLUGIN_PATH");
                    }
                }
            },
            Err(e) => {
                last_err = format!("Не удалось загрузить {}: {e}", path.display());
                if !had_plugin_env {
                    std::env::remove_var("VLC_PLUGIN_PATH");
                }
            }
        }
    }

    ProbeResult::Unavailable(if last_err.is_empty() {
        "VLC 3 не найден".to_string()
    } else {
        last_err
    })
}

fn runtime() -> &'static ProbeResult {
    RUNTIME.get_or_init(probe_runtime)
}

/// Должна вызываться в `main()` до запуска рабочих потоков, чтобы безопасно выставить `VLC_PLUGIN_PATH`
/// и заранее проверить доступность libVLC 3.
pub(crate) fn configure_vlc_plugins() {
    let _ = runtime();
}

pub(super) fn available() -> bool {
    matches!(runtime(), ProbeResult::Ready(_))
}

pub(super) fn status() -> VlcStatus {
    match runtime() {
        ProbeResult::Ready(rt) => {
            let short = rt
                .api
                .version
                .split_whitespace()
                .next()
                .unwrap_or(&rt.api.version)
                .to_string();
            VlcStatus::Available {
                short_version: short,
                path: rt.path.clone(),
                aout: rt.aout_label,
            }
        }
        ProbeResult::Unavailable(reason) => VlcStatus::Unavailable {
            reason: reason.clone(),
        },
    }
}

struct OwnedInstance<'a> {
    api: &'a Api,
    handle: NonNull<c_void>,
}

impl Drop for OwnedInstance<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.release)(self.handle.as_ptr()) };
    }
}

struct Player<'a> {
    api: &'a Api,
    handle: NonNull<c_void>,
    _owned_instance: Option<OwnedInstance<'a>>,
}

impl Drop for Player<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.media_player_stop)(self.handle.as_ptr());
            (self.api.media_player_release)(self.handle.as_ptr());
        }
    }
}

impl Player<'_> {
    fn open(url: &str, start_ms: i64, silent: bool) -> Result<Self> {
        let rt = match runtime() {
            ProbeResult::Ready(rt) => rt,
            ProbeResult::Unavailable(reason) => bail!("VLC 3 недоступен: {reason}"),
        };
        let api = &rt.api;
        let (instance_ptr, owned_instance) = if silent && rt.aout_label != "dummy" {
            let (h, _) = create_vlc_instance(api, true)?;
            let ptr = h.as_ptr();
            (ptr, Some(OwnedInstance { api, handle: h }))
        } else {
            (rt.shared_instance.handle.as_ptr(), None)
        };

        let source = CString::new(url)?;
        let is_url = url::Url::parse(url)
            .is_ok_and(|u| matches!(u.scheme(), "file" | "http" | "https"));
        let is_http = url::Url::parse(url)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https"));

        let media = unsafe {
            if is_url {
                (api.media_new_location)(instance_ptr, source.as_ptr())
            } else {
                (api.media_new_path)(instance_ptr, source.as_ptr())
            }
        };
        ensure!(!media.is_null(), "VLC не открыл трек");

        let start = if start_ms > 0 {
            Some(CString::new(format!(
                ":start-time={:.3}",
                start_ms as f64 / 1000.0
            ))?)
        } else {
            None
        };

        let handle = unsafe {
            if let Some(ref st) = start {
                (api.media_add_option)(media, st.as_ptr());
            }
            if is_http {
                (api.media_add_option)(media, c":http-user-agent=Mozilla/5.0 Melos".as_ptr());
            }
            let player = (api.media_player_new_from_media)(media);
            (api.media_release)(media);
            NonNull::new(player).context("VLC не создал проигрыватель")?
        };
        Ok(Self {
            api,
            handle,
            _owned_instance: owned_instance,
        })
    }

    fn set_eq(&self, params: EqParams) {
        let api = self.api;
        let player = self.handle.as_ptr();
        unsafe {
            if !params.enabled {
                (api.media_player_set_equalizer)(player, ptr::null_mut());
                return;
            }
            let eq = (api.audio_equalizer_new)();
            if !eq.is_null() {
                (api.audio_equalizer_set_preamp)(eq, params.vlc_preamp - VLC_UNITY_PREAMP);
                for (band, amp) in params.amps.into_iter().enumerate() {
                    (api.audio_equalizer_set_amp_at_index)(eq, amp, band as c_uint);
                }
                (api.media_player_set_equalizer)(player, eq);
                (api.audio_equalizer_release)(eq);
            }
        }
    }
}

/// Converts Melos's linear amplitude gain (`vol^3 * replaygain`) back to libVLC's
/// cubic volume scale (`0..150`, where VLC applies `(v/100)^3` internally).
#[inline]
pub(super) fn linear_gain_to_vlc_vol(linear_gain: f32) -> c_int {
    if !linear_gain.is_finite() || linear_gain <= 0.0 {
        return 0;
    }
    (linear_gain.clamp(0.0, 2.0).cbrt() * 100.0)
        .round()
        .clamp(0.0, 150.0) as c_int
}

pub(super) fn play(url: &str, start_ms: i64, shared: &DeckShared, silent: bool) -> Result<()> {
    let vlc = Player::open(url, start_ms, silent)?;
    let api = vlc.api;
    let player = vlc.handle.as_ptr();
    let mut vol = linear_gain_to_vlc_vol(shared.gain());
    let mut rate = shared.rate();
    let (mut eq_version, eq) = *shared.eq_params.lock();
    vlc.set_eq(eq);
    unsafe {
        (api.audio_set_volume)(player, vol);
        (api.media_player_set_rate)(player, rate);
        ensure!(
            (api.media_player_play)(player) == 0,
            "VLC не начал воспроизведение"
        );
    }

    let mut paused = false;
    let mut started = false;
    let mut last_vlc_time: i64 = start_ms.max(0);
    shared.vlc_time_ms.store(last_vlc_time, Ordering::Relaxed);
    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);

    while !shared.cancel.load(Ordering::Acquire) {
        let state = unsafe { (api.media_player_get_state)(player) };
        let status = match state {
            3 => DeckStatus::Playing,
            4 => DeckStatus::Paused,
            6 => return Ok(()),
            5 if started => return Ok(()),
            7 => bail!("Ошибка воспроизведения VLC"),
            2 if started => DeckStatus::Buffering,
            _ => DeckStatus::Opening,
        };
        let pause_requested = shared.paused.load(Ordering::Relaxed);
        if matches!(status, DeckStatus::Playing | DeckStatus::Paused) {
            let next_vol = linear_gain_to_vlc_vol(shared.gain());
            let next_rate = shared.rate();
            unsafe {
                if !started || next_vol != vol {
                    if (api.audio_set_volume)(player, next_vol) == 0 {
                        vol = next_vol;
                    }
                }
                if !started || (next_rate - rate).abs() > 1e-4 {
                    if (api.media_player_set_rate)(player, next_rate) == 0 {
                        rate = next_rate;
                    }
                }
                if pause_requested != paused {
                    (api.media_player_set_pause)(player, c_int::from(pause_requested));
                    paused = pause_requested;
                    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
                }
                let seek = shared.seek_req_ms.swap(-1, Ordering::AcqRel);
                if seek >= 0 {
                    (api.media_player_set_time)(player, seek);
                    last_vlc_time = seek;
                    shared.vlc_time_ms.store(seek, Ordering::Relaxed);
                    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
                }
            }
            started = true;
        }

        let (version, eq) = *shared.eq_params.lock();
        if version != eq_version {
            vlc.set_eq(eq);
            eq_version = version;
        }
        let time_ms = unsafe { (api.media_player_get_time)(player) };
        let length_ms = unsafe { (api.media_player_get_length)(player) };
        if time_ms >= 0 && time_ms != last_vlc_time {
            last_vlc_time = time_ms;
            shared.vlc_time_ms.store(time_ms, Ordering::Relaxed);
            shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
        }
        if length_ms > 0 {
            shared.length_ms.store(length_ms, Ordering::Relaxed);
        }
        let mut current = shared.status.lock();
        if !shared.cancel.load(Ordering::Acquire) {
            *current = if started && shared.paused.load(Ordering::Relaxed) {
                DeckStatus::Paused
            } else {
                status
            };
        }
        drop(current);
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    #[test]
    fn vlc_volume_inverts_cubic_gain_without_double_cubing() {
        assert_eq!(linear_gain_to_vlc_vol(0.0), 0);
        assert_eq!(linear_gain_to_vlc_vol(0.5_f32.powi(3)), 50);
        assert_eq!(linear_gain_to_vlc_vol(0.8_f32.powi(3)), 80);
        assert_eq!(linear_gain_to_vlc_vol(1.0), 100);
        assert_eq!(linear_gain_to_vlc_vol(1.5), 114);
    }

    #[test]
    #[ignore = "requires an installed VLC 3"]
    fn plays_and_seeks_with_libvlc() {
        configure_vlc_plugins();
        assert!(available(), "VLC 3 must be discovered and initialized");

        let mut wav = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let data_len = 8_000u32 * 2 * 8;
        wav.write_all(b"RIFF").unwrap();
        wav.write_all(&(36 + data_len).to_le_bytes()).unwrap();
        wav.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
        wav.write_all(&8_000u32.to_le_bytes()).unwrap();
        wav.write_all(&16_000u32.to_le_bytes()).unwrap();
        wav.write_all(b"\x02\0\x10\0data").unwrap();
        wav.write_all(&data_len.to_le_bytes()).unwrap();
        wav.write_all(&vec![0; data_len as usize]).unwrap();
        wav.flush().unwrap();

        let shared = DeckShared::new(false, 0);
        let path = url::Url::from_file_path(wav.path()).unwrap();
        let worker = shared.clone();
        let thread = std::thread::spawn(move || play(path.as_str(), 0, &worker, true));
        let wait_for = |condition: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !condition() && !thread.is_finished() && start.elapsed() < Duration::from_secs(3)
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            condition()
        };

        let playing = wait_for(&|| *shared.status.lock() == DeckStatus::Playing);
        shared.seek_req_ms.store(5_000, Ordering::Release);
        let seeked = wait_for(&|| shared.vlc_time_ms.load(Ordering::Relaxed) >= 5_000);
        shared.paused.store(true, Ordering::Relaxed);
        let paused = wait_for(&|| *shared.status.lock() == DeckStatus::Paused);
        shared.cancel.store(true, Ordering::Release);
        thread.join().unwrap().unwrap();
        assert!(playing && seeked && paused);
        assert_eq!(shared.length_ms.load(Ordering::Relaxed), 8_000);
    }
}
