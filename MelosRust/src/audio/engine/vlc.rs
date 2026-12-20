use super::{mono_us, AudioOutputDevice, DeckShared, DeckStatus, EqParams};
use anyhow::{bail, ensure, Context, Result};
use libloading::Library;
use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Handle = *mut c_void;

#[repr(C)]
struct LibVlcAudioOutput {
    psz_name: *mut c_char,
    psz_description: *mut c_char,
    p_next: *mut LibVlcAudioOutput,
}

#[repr(C)]
struct LibVlcAudioOutputDevice {
    p_next: *mut LibVlcAudioOutputDevice,
    psz_device: *mut c_char,
    psz_description: *mut c_char,
}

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
    set_app_id: unsafe extern "C" fn(Handle, *const c_char, *const c_char, *const c_char),
    errmsg: unsafe extern "C" fn() -> *const c_char,
    media_new_location: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
    media_new_path: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
    media_add_option: unsafe extern "C" fn(Handle, *const c_char),
    media_release: unsafe extern "C" fn(Handle),
    media_player_new: unsafe extern "C" fn(Handle) -> Handle,
    media_player_new_from_media: unsafe extern "C" fn(Handle) -> Handle,
    media_player_release: unsafe extern "C" fn(Handle),
    media_player_play: unsafe extern "C" fn(Handle) -> c_int,
    media_player_stop: unsafe extern "C" fn(Handle),
    media_player_set_pause: unsafe extern "C" fn(Handle, c_int),
    media_player_get_state: unsafe extern "C" fn(Handle) -> c_int,
    media_player_get_time: unsafe extern "C" fn(Handle) -> i64,
    media_player_set_time: unsafe extern "C" fn(Handle, i64),
    media_player_get_length: unsafe extern "C" fn(Handle) -> i64,
    audio_output_list_get: unsafe extern "C" fn(Handle) -> *mut LibVlcAudioOutput,
    audio_output_list_release: unsafe extern "C" fn(*mut LibVlcAudioOutput),
    audio_output_device_list_get: unsafe extern "C" fn(Handle, *const c_char) -> *mut LibVlcAudioOutputDevice,
    audio_output_device_enum: unsafe extern "C" fn(Handle) -> *mut LibVlcAudioOutputDevice,
    audio_output_device_list_release: unsafe extern "C" fn(*mut LibVlcAudioOutputDevice),
    audio_output_set: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    audio_output_device_set: unsafe extern "C" fn(Handle, *const c_char, *const c_char),
    audio_get_volume: unsafe extern "C" fn(Handle) -> c_int,
    audio_set_volume: unsafe extern "C" fn(Handle, c_int) -> c_int,
    audio_get_mute: unsafe extern "C" fn(Handle) -> c_int,
    audio_set_mute: unsafe extern "C" fn(Handle, c_int),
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
            #[cfg(target_os = "linux")]
            {
                paths.push(dir.join("libvlc.so.5"));
                paths.push(dir.join("libvlc.so"));
                paths.push(dir.join("lib").join("libvlc.so.5"));
                paths.push(dir.join("lib").join("libvlc.so"));
                if let Some(prefix) = dir.parent() {
                    paths.push(prefix.join("lib").join("libvlc.so.5"));
                    paths.push(prefix.join("lib64").join("libvlc.so.5"));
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
        if let Some(ld_paths) = std::env::var_os("LD_LIBRARY_PATH") {
            for dir in std::env::split_paths(&ld_paths) {
                paths.push(dir.join("libvlc.so.5"));
                paths.push(dir.join("libvlc.so"));
            }
        }
        for p in [
            "/usr/lib/x86_64-linux-gnu/libvlc.so.5",
            "/usr/lib/aarch64-linux-gnu/libvlc.so.5",
            "/usr/lib64/libvlc.so.5",
            "/usr/lib/libvlc.so.5",
            "/usr/local/lib64/libvlc.so.5",
            "/usr/local/lib/libvlc.so.5",
            "/run/current-system/sw/lib/libvlc.so.5",
            "/app/lib/libvlc.so.5",
            "/usr/lib/x86_64-linux-gnu/libvlc.so",
            "/usr/lib/aarch64-linux-gnu/libvlc.so",
            "/usr/lib64/libvlc.so",
            "/usr/lib/libvlc.so",
            "/usr/local/lib64/libvlc.so",
            "/usr/local/lib/libvlc.so",
            "/run/current-system/sw/lib/libvlc.so",
            "/app/lib/libvlc.so",
        ] {
            paths.push(PathBuf::from(p));
        }
        // Bedrock Linux: libvlc может стоять в любом другом стратуме (/bedrock/strata/<stratum>/...)
        if let Ok(entries) = std::fs::read_dir("/bedrock/strata") {
            let mut strata: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            strata.sort();
            for stratum in strata {
                for rel in [
                    "usr/lib/x86_64-linux-gnu/libvlc.so.5",
                    "usr/lib/aarch64-linux-gnu/libvlc.so.5",
                    "usr/lib64/libvlc.so.5",
                    "usr/lib/libvlc.so.5",
                    "usr/lib/x86_64-linux-gnu/libvlc.so",
                    "usr/lib/aarch64-linux-gnu/libvlc.so",
                    "usr/lib64/libvlc.so",
                    "usr/lib/libvlc.so",
                ] {
                    paths.push(stratum.join(rel));
                }
            }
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
        // На NixOS/Guix и при симлинках в /usr/lib плагины лежат рядом с реальным файлом библиотеки.
        let mut dirs = vec![dir.to_path_buf()];
        if let Ok(canon) = library.canonicalize() {
            if let Some(cdir) = canon.parent() {
                if !dirs.iter().any(|d| d == cdir) {
                    dirs.push(cdir.to_path_buf());
                }
            }
        }
        for d in dirs {
            for cand in [d.join("vlc").join("plugins"), d.join("plugins")] {
                if cand.is_dir() {
                    return Some(cand);
                }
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
    #[cfg(target_os = "linux")]
    let core = {
        use libloading::os::unix::{Library as UnixLibrary, RTLD_GLOBAL, RTLD_NOW};
        let mut loaded = None;
        let mut search_dirs: Vec<PathBuf> = Vec::new();
        if path.is_absolute() {
            if let Some(p) = path.parent() {
                search_dirs.push(p.to_path_buf());
            }
            if let Ok(canon) = path.canonicalize() {
                if let Some(p) = canon.parent() {
                    if !search_dirs.iter().any(|d| d == p) {
                        search_dirs.push(p.to_path_buf());
                    }
                }
            }
        }
        'outer: for dir in &search_dirs {
            for name in ["libvlccore.so.9", "libvlccore.so"] {
                let core_path = dir.join(name);
                if core_path.is_file() {
                    if let Ok(lib) = UnixLibrary::open(Some(&core_path), RTLD_NOW | RTLD_GLOBAL) {
                        loaded = Some(lib.into());
                        break 'outer;
                    }
                }
            }
        }
        // При загрузке по имени (NixOS/Gentoo/LD_LIBRARY_PATH) тоже поднимаем libvlccore с RTLD_GLOBAL для плагинов.
        if loaded.is_none() {
            for name in ["libvlccore.so.9", "libvlccore.so"] {
                if let Ok(lib) = UnixLibrary::open(Some(name), RTLD_NOW | RTLD_GLOBAL) {
                    loaded = Some(lib.into());
                    break;
                }
            }
        }
        loaded
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let core = None;

    Api::load(open_library(path)?, core)
}

#[cfg(target_os = "linux")]
fn linux_runtime_sockets() -> (bool, bool) {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let has_pipewire = runtime_dir
        .as_ref()
        .is_some_and(|d| d.join("pipewire-0").exists());
    let has_pulse = std::env::var_os("PULSE_SERVER")
        .is_some_and(|s| !s.is_empty())
        || runtime_dir
            .as_ref()
            .is_some_and(|d| d.join("pulse").join("native").exists());
    (has_pipewire, has_pulse)
}

#[cfg(target_os = "linux")]
pub(super) fn linux_vlc_aout_label() -> &'static str {
    match linux_runtime_sockets() {
        (true, true) => "PipeWire / PulseAudio",
        (false, true) => "PulseAudio",
        (true, false) => "PipeWire / ALSA",
        (false, false) => "ALSA",
    }
}

#[cfg(target_os = "linux")]
pub(super) fn linux_cpal_label() -> &'static str {
    match linux_runtime_sockets() {
        (true, _) => "ALSA / PipeWire",
        (false, true) => "ALSA / PulseAudio",
        (false, false) => "ALSA",
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub(super) fn linux_cpal_label() -> &'static str {
    "системный"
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
        c"--no-audio-time-stretch".as_ptr(),
        c"--quiet".as_ptr(),
        c"--http-reconnect".as_ptr(),
        c"--network-caching=1500".as_ptr(),
    ];
    let aout_label = if silent {
        args.push(c"--aout=dummy".as_ptr());
        "dummy"
    } else if cfg!(target_os = "windows") {
        // MMDevice (WASAPI) automatically follows Windows default output & Bluetooth A2DP/HFP switches;
        // fallback to directsound/waveout prevents silent playback if MMDevice fails to initialize.
        args.push(c"--aout=mmdevice,directsound,waveout".as_ptr());
        "MMDevice"
    } else if cfg!(target_os = "macos") {
        "CoreAudio"
    } else {
        #[cfg(target_os = "linux")]
        {
            // На Linux VLC сам выбирает pulse (PipeWire/PulseAudio) → alsa; жёсткий --aout не ломает редкие сборки без pulse-плагина
            linux_vlc_aout_label()
        }
        #[cfg(not(target_os = "linux"))]
        {
            "системный"
        }
    };
    (args, aout_label)
}

fn create_vlc_instance(api: &Api, silent: bool) -> Result<(NonNull<c_void>, &'static str)> {
    let (args, aout_label) = instance_args(silent);
    let raw = unsafe { (api.new)(args.len() as c_int, args.as_ptr()) };
    let handle = NonNull::new(raw).context("libvlc_new вернул NULL (проверьте плагины VLC 3)")?;
    if let Ok(ver_c) = CString::new(env!("CARGO_PKG_VERSION")) {
        unsafe {
            (api.set_app_id)(
                handle.as_ptr(),
                c"app.melos".as_ptr(),
                ver_c.as_ptr(),
                c"melos".as_ptr(),
            );
        }
    }
    Ok((handle, aout_label))
}

fn probe_runtime() -> ProbeResult {
    let silent = std::env::var("MELOS_SILENT").ok().as_deref() == Some("1");
    #[allow(unused_mut)]
    let mut candidates: Vec<PathBuf> = library_paths()
        .into_iter()
        .filter(|path| path.is_absolute() && path.is_file())
        .collect();

    // На Linux также пробуем системный загрузчик ld.so (покрывает NixOS, Guix, Gentoo и нестандартные префиксы)
    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from("libvlc.so.5"));
        candidates.push(PathBuf::from("libvlc.so"));
    }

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
        if !had_plugin_env && path.is_absolute() {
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
                if path.is_absolute() || last_err.is_empty() {
                    last_err = format!("Не удалось загрузить {}: {e}", path.display());
                }
                if !had_plugin_env {
                    std::env::remove_var("VLC_PLUGIN_PATH");
                }
            }
        }
    }

    ProbeResult::Unavailable(if cfg!(target_os = "linux") && last_err.contains("cannot open shared object") {
        "VLC 3 (libvlc) не найден — установите пакет vlc или libvlc5".to_string()
    } else if last_err.is_empty() {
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
    // libVLC 3 сериализует полосы эквалайзера через snprintf("%f"), а парсит с точкой:
    // при русской локали (LC_ALL/LC_NUMERIC=ru_RU.UTF-8) запятые ломают полосы эквалайзера.
    #[cfg(unix)]
    {
        if let Some(lc_all) = std::env::var_os("LC_ALL") {
            if lc_all != std::ffi::OsStr::new("C") && lc_all != std::ffi::OsStr::new("POSIX") {
                if std::env::var_os("LANG").is_none() {
                    std::env::set_var("LANG", &lc_all);
                }
                if std::env::var_os("LC_CTYPE").is_none() {
                    std::env::set_var("LC_CTYPE", &lc_all);
                }
                std::env::remove_var("LC_ALL");
            }
        }
        if std::env::var_os("LC_NUMERIC").as_deref() != Some(std::ffi::OsStr::new("C")) {
            std::env::set_var("LC_NUMERIC", "C");
        }
    }
    // На Linux задаём имя/иконку/роль потока для микшеров PipeWire и PulseAudio до создания аудиопотоков
    #[cfg(target_os = "linux")]
    {
        for (k, v) in [
            ("PULSE_PROP_application.name", "Melos"),
            ("PULSE_PROP_application.id", "app.melos"),
            ("PULSE_PROP_application.icon_name", "melos"),
            ("PULSE_PROP_media.role", "music"),
        ] {
            if std::env::var_os(k).is_none() {
                std::env::set_var(k, v);
            }
        }
    }
    let _ = runtime();
}

pub(super) fn available() -> bool {
    matches!(runtime(), ProbeResult::Ready(_))
}

pub(super) fn parse_device_id(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("vlc:")?;
    let (module, dev) = rest.split_once(':')?;
    Some((module, dev))
}

pub(super) fn format_device_id(module: &str, dev: &str) -> String {
    format!("vlc:{module}:{dev}")
}

fn module_display_label(module: &str) -> String {
    match module {
        "pulse" => {
            #[cfg(target_os = "linux")]
            {
                if linux_runtime_sockets().0 {
                    "PipeWire / Pulse".to_string()
                } else {
                    "PulseAudio".to_string()
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                "PulseAudio".to_string()
            }
        }
        "alsa" => "ALSA".to_string(),
        "jack" => "JACK".to_string(),
        "oss" => "OSS".to_string(),
        "sndio" => "sndio".to_string(),
        "mmdevice" => "WASAPI".to_string(),
        "directsound" => "DirectSound".to_string(),
        "waveout" => "WaveOut".to_string(),
        "auhal" => "CoreAudio".to_string(),
        other => other.to_string(),
    }
}

fn module_priority(module: &str) -> u8 {
    if cfg!(target_os = "linux") {
        match module {
            "pulse" => 0,
            "alsa" => 1,
            "jack" => 2,
            "sndio" => 3,
            "oss" => 4,
            _ => 10,
        }
    } else if cfg!(target_os = "windows") {
        match module {
            "mmdevice" => 0,
            "directsound" => 1,
            "waveout" => 2,
            _ => 10,
        }
    } else {
        match module {
            "auhal" => 0,
            _ => 10,
        }
    }
}

fn is_non_playback_module(module: &str) -> bool {
    matches!(module, "adummy" | "dummy" | "afile" | "file" | "amem" | "none")
}

unsafe fn collect_device_list(
    list: *mut LibVlcAudioOutputDevice,
    api: &Api,
    module: &str,
    backend_label: &str,
    out: &mut Vec<AudioOutputDevice>,
) {
    if list.is_null() {
        return;
    }
    let mut cur = list;
    while !cur.is_null() {
        let node = &*cur;
        let dev_id = if node.psz_device.is_null() {
            String::new()
        } else {
            CStr::from_ptr(node.psz_device).to_string_lossy().trim().to_string()
        };
        let desc = if node.psz_description.is_null() {
            String::new()
        } else {
            CStr::from_ptr(node.psz_description)
                .to_string_lossy()
                .trim()
                .to_string()
        };
        if !dev_id.is_empty() {
            let id = format_device_id(module, &dev_id);
            if !out.iter().any(|d| d.id == id) {
                let name = if desc.is_empty() {
                    dev_id.clone()
                } else {
                    desc
                };
                out.push(AudioOutputDevice {
                    id,
                    name,
                    backend: backend_label.to_string(),
                });
            }
        }
        cur = node.p_next;
    }
    (api.audio_output_device_list_release)(list);
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_proc_asound_pcm(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.to_ascii_lowercase().contains("playback") {
            continue;
        }
        let Some((id_part, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let Some((card_s, dev_s)) = id_part.trim().split_once('-') else {
            continue;
        };
        let Ok(card) = card_s.trim().parse::<u32>() else {
            continue;
        };
        let Ok(dev) = dev_s.trim().parse::<u32>() else {
            continue;
        };
        let label = rest
            .split(':')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ALSA PCM");
        let alsa_id = format!("plughw:{card},{dev}");
        let display = format!("{label} (plughw:{card},{dev})");
        if !out.iter().any(|(id, _)| id == &alsa_id) {
            out.push((alsa_id, display));
        }
    }
    out
}

pub(super) fn list_devices() -> Vec<AudioOutputDevice> {
    let ProbeResult::Ready(rt) = runtime() else {
        return Vec::new();
    };
    let api = &rt.api;
    let inst = rt.shared_instance.handle.as_ptr();
    let mut modules: Vec<(String, String)> = Vec::new();
    unsafe {
        let aouts = (api.audio_output_list_get)(inst);
        if !aouts.is_null() {
            let mut cur = aouts;
            while !cur.is_null() {
                let node = &*cur;
                let name = if node.psz_name.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(node.psz_name).to_string_lossy().trim().to_string()
                };
                let desc = if node.psz_description.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(node.psz_description)
                        .to_string_lossy()
                        .trim()
                        .to_string()
                };
                if !name.is_empty()
                    && !is_non_playback_module(&name)
                    && !modules.iter().any(|(m, _)| m == &name)
                {
                    modules.push((name, desc));
                }
                cur = node.p_next;
            }
            (api.audio_output_list_release)(aouts);
        }
    }
    modules.sort_by_key(|(m, _)| module_priority(m));

    let mut out = Vec::new();
    for (module, desc) in &modules {
        let label = module_display_label(module);
        let before = out.len();
        if let Ok(mod_c) = CString::new(module.as_str()) {
            unsafe {
                let static_list = (api.audio_output_device_list_get)(inst, mod_c.as_ptr());
                collect_device_list(static_list, api, module, &label, &mut out);

                // Динамические модули (pulse, mmdevice, auhal) отдают список живых устройств через device_enum
                if out.len() == before {
                    let probe_mp = (api.media_player_new)(inst);
                    if !probe_mp.is_null() {
                        let _ = (api.audio_output_set)(probe_mp, mod_c.as_ptr());
                        let live_list = (api.audio_output_device_enum)(probe_mp);
                        collect_device_list(live_list, api, module, &label, &mut out);
                        (api.media_player_release)(probe_mp);
                    }
                }
            }
        }
        // Если модуль присутствует в VLC, но не вернул список устройств (например JACK/OSS) — даём выбрать сам модуль
        if out.len() == before {
            let id = format_device_id(module, "");
            if !out.iter().any(|d| d.id == id) {
                let name = if desc.is_empty() {
                    format!("{label} (по умолчанию)")
                } else {
                    desc.clone()
                };
                out.push(AudioOutputDevice {
                    id,
                    name,
                    backend: label,
                });
            }
        }
    }

    // На Linux (включая стратумы Bedrock Linux) /proc/asound/pcm доступен глобально из ядра:
    // добавляем прямые plughw:CARD,DEV устройства, даже если локальный asound.conf стратума их скрыл.
    #[cfg(target_os = "linux")]
    if modules.iter().any(|(m, _)| m == "alsa") {
        if let Ok(pcm_text) = std::fs::read_to_string("/proc/asound/pcm") {
            for (alsa_dev, display) in parse_proc_asound_pcm(&pcm_text) {
                let id = format_device_id("alsa", &alsa_dev);
                if !out.iter().any(|d| d.id == id) {
                    out.push(AudioOutputDevice {
                        id,
                        name: display,
                        backend: "ALSA".to_string(),
                    });
                }
            }
        }
    }

    out
}

fn apply_vlc_device_to_player(api: &Api, player: Handle, device_spec: Option<&str>, set_module: bool) {
    let Some(spec) = device_spec else {
        if set_module {
            // None = оставить автовыбор модуля VLC
        } else {
            unsafe {
                (api.audio_output_device_set)(player, ptr::null(), ptr::null());
            }
        }
        return;
    };
    let Some((module, dev_id)) = parse_device_id(spec) else {
        return;
    };
    let mod_c = if module.is_empty() {
        None
    } else {
        CString::new(module).ok()
    };
    let dev_c = if dev_id.is_empty() {
        None
    } else {
        CString::new(dev_id).ok()
    };
    unsafe {
        if set_module {
            if let Some(ref m) = mod_c {
                let _ = (api.audio_output_set)(player, m.as_ptr());
            }
        }
        if let Some(ref d) = dev_c {
            let m_ptr = mod_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
            (api.audio_output_device_set)(player, m_ptr, d.as_ptr());
        }
    }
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

fn default_http_user_agent() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
    }
    #[cfg(target_os = "linux")]
    {
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
    }
}

fn vlc_err_msg(api: &Api, fallback: &str) -> String {
    let raw = unsafe { (api.errmsg)() };
    if raw.is_null() {
        return fallback.to_string();
    }
    let msg = unsafe { CStr::from_ptr(raw) }.to_string_lossy();
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        format!("{fallback}: {trimmed}")
    }
}

impl Player<'_> {
    fn open(url: &str, start_ms: i64, user_agent: Option<&str>, silent: bool) -> Result<Self> {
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
        let ua_opt = if is_http {
            let raw_ua = user_agent
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_http_user_agent());
            let clean_ua: String = raw_ua
                .chars()
                .filter(|&c| c != '\r' && c != '\n' && c != '\0')
                .collect();
            Some(CString::new(format!(":http-user-agent={clean_ua}"))?)
        } else {
            None
        };

        let handle = unsafe {
            if let Some(ref st) = start {
                (api.media_add_option)(media, st.as_ptr());
            }
            if let Some(ref ua) = ua_opt {
                (api.media_add_option)(media, ua.as_ptr());
                (api.media_add_option)(media, c":http-reconnect".as_ptr());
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
                // В libVLC вход эквалайзера ослаблен в 4 раза (−12 дБ), поэтому «без изменений» = +12.0 дБ
                // (`VLC_UNITY_PREAMP`). Значение `params.vlc_preamp` уже хранится в шкале VLC — передаём как есть!
                (api.audio_equalizer_set_preamp)(eq, vlc_eq_preamp(params.vlc_preamp));
                for (band, amp) in params.amps.into_iter().enumerate() {
                    (api.audio_equalizer_set_amp_at_index)(eq, amp.clamp(-20.0, 20.0), band as c_uint);
                }
                (api.media_player_set_equalizer)(player, eq);
                (api.audio_equalizer_release)(eq);
            }
        }
    }
}

/// Clamps Melos's VLC-scale preamp (`12.0 = 0 dB` unity) directly for `libvlc_audio_equalizer_set_preamp`.
#[inline]
pub(super) fn vlc_eq_preamp(vlc_preamp: f32) -> f32 {
    if !vlc_preamp.is_finite() {
        return 12.0;
    }
    vlc_preamp.clamp(-20.0, 20.0)
}

/// Converts Melos's linear amplitude gain (`replaygain * crossfade`) to libVLC's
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

pub(super) fn play(
    url: &str,
    start_ms: i64,
    user_agent: Option<&str>,
    shared: &DeckShared,
    silent: bool,
    output_device: &Arc<Mutex<Option<String>>>,
    device_epoch: &Arc<AtomicU64>,
) -> Result<()> {
    let vlc = Player::open(url, start_ms, user_agent, silent)?;
    let api = vlc.api;
    let player = vlc.handle.as_ptr();
    let mut applied_dev_epoch = device_epoch.load(Ordering::Acquire);
    let mut desired_dev = output_device.lock().clone();
    let mut dev_confirmed_on_aout = desired_dev.is_none();
    if !silent {
        apply_vlc_device_to_player(api, player, desired_dev.as_deref(), true);
    }
    let initial_vol = linear_gain_to_vlc_vol(shared.vlc_gain());
    // Не считаем громкость применённой до подтверждения в Playing/Paused:
    // до открытия aout libvlc_audio_set_volume часто возвращает -1 или сбрасывается драйвером (CoreAudio/MMDevice).
    let mut vol: c_int = -1;
    let mut vol_confirmed = false;
    let mut vol_retries: u8 = 0;
    let mut unmuted_once = false;
    let (mut eq_version, eq) = *shared.eq_params.lock();
    vlc.set_eq(eq);
    if shared.cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    unsafe {
        if initial_vol > 0 {
            (api.audio_set_mute)(player, 0);
        }
        (api.audio_set_volume)(player, initial_vol);
        ensure!(
            (api.media_player_play)(player) == 0,
            "VLC не начал воспроизведение"
        );
    }

    let mut paused = false;
    let mut started = false;
    let mut ever_buffered = false;
    let opened_at = Instant::now();
    let mut last_vol_retry = opened_at;
    let mut last_seek_at: Option<Instant> = None;
    let mut last_resume_at: Option<Instant> = None;
    let mut last_vlc_time: i64 = start_ms.max(0);
    shared.vlc_time_ms.store(last_vlc_time, Ordering::Relaxed);
    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);

    while !shared.cancel.load(Ordering::Acquire) {
        let state = unsafe { (api.media_player_get_state)(player) };
        let status = match state {
            3 => DeckStatus::Playing,
            4 => DeckStatus::Paused,
            // В VLC 3 HTTP-ошибка (403/404/TLS) часто переводит плеер сразу в Ended (6) без Playing (3)
            6 => {
                if started {
                    return Ok(());
                }
                bail!("{}", vlc_err_msg(api, "VLC не смог открыть поток"));
            }
            5 => {
                if started {
                    return Ok(());
                }
                if opened_at.elapsed() > Duration::from_secs(2) {
                    bail!("{}", vlc_err_msg(api, "VLC остановил поток до старта"));
                }
                DeckStatus::Opening
            }
            7 => bail!("{}", vlc_err_msg(api, "Ошибка воспроизведения VLC")),
            2 => {
                ever_buffered = true;
                if started {
                    DeckStatus::Buffering
                } else {
                    DeckStatus::Opening
                }
            }
            _ => DeckStatus::Opening,
        };
        if !started {
            let timeout_s = if ever_buffered { 25 } else { 18 };
            if opened_at.elapsed() > Duration::from_secs(timeout_s) {
                bail!("Таймаут открытия потока VLC");
            }
        }
        let pause_requested = shared.paused.load(Ordering::Acquire);
        if matches!(status, DeckStatus::Playing | DeckStatus::Paused) {
            let next_vol = linear_gain_to_vlc_vol(shared.vlc_gain());
            unsafe {
                let actual_vol = (api.audio_get_volume)(player);
                let mut vol_changed = vol != next_vol;
                if !silent {
                    let cur_epoch = device_epoch.load(Ordering::Acquire);
                    if cur_epoch != applied_dev_epoch {
                        applied_dev_epoch = cur_epoch;
                        desired_dev = output_device.lock().clone();
                        apply_vlc_device_to_player(api, player, desired_dev.as_deref(), false);
                        dev_confirmed_on_aout = true;
                        vol_confirmed = false;
                        vol_retries = 0;
                        vol_changed = true;
                    } else if !dev_confirmed_on_aout && actual_vol >= 0 {
                        // После открытия aout повторно подтверждаем выбранное устройство (нужно для MMDevice/PulseAudio/CoreAudio)
                        apply_vlc_device_to_player(api, player, desired_dev.as_deref(), false);
                        dev_confirmed_on_aout = true;
                        vol_confirmed = false;
                        vol_retries = 0;
                        vol_changed = true;
                    }
                }
                if vol_changed {
                    vol_confirmed = false;
                    vol_retries = 0;
                }
                // На Windows MMDevice/WASAPI audio_get_volume возвращает уровень микшера Windows:
                // подтверждаем целевую громкость один раз при старте / смене gain / смене устройства,
                // и после подтверждения не перетираем ручные изменения в системном микшере громкости.
                if !vol_confirmed {
                    if next_vol > 0 && !unmuted_once {
                        let muted = (api.audio_get_mute)(player);
                        if muted > 0 {
                            (api.audio_set_mute)(player, 0);
                        } else if muted == 0 {
                            unmuted_once = true;
                        }
                    }
                    if !vol_changed && actual_vol >= 0 && (actual_vol - next_vol).abs() <= 1 {
                        vol = next_vol;
                        vol_confirmed = true;
                    } else if vol_retries >= 5 {
                        // Не долбим драйвер вечно (например при ReplayGain > 100 на ограниченном aout)
                        vol = next_vol;
                        vol_confirmed = true;
                    } else if !started
                        || vol_changed
                        || last_vol_retry.elapsed() >= Duration::from_millis(150)
                    {
                        if next_vol > 0 && (api.audio_get_mute)(player) > 0 {
                            (api.audio_set_mute)(player, 0);
                        }
                        let _ = (api.audio_set_volume)(player, next_vol);
                        vol = next_vol;
                        vol_retries = vol_retries.saturating_add(1);
                        last_vol_retry = Instant::now();
                    }
                }
                if pause_requested != paused {
                    (api.media_player_set_pause)(player, c_int::from(pause_requested));
                    paused = pause_requested;
                    if !paused {
                        last_resume_at = Some(Instant::now());
                    }
                    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
                }
                let seek = shared.seek_req_ms.swap(-1, Ordering::AcqRel);
                if seek >= 0 {
                    (api.media_player_set_time)(player, seek);
                    last_vlc_time = seek;
                    last_seek_at = Some(Instant::now());
                    shared.vlc_time_ms.store(seek, Ordering::Relaxed);
                    shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
                }
            }
            if !started {
                started = true;
                shared.ever_played.store(true, Ordering::Release);
            }
        }

        let (version, eq) = *shared.eq_params.lock();
        if version != eq_version {
            vlc.set_eq(eq);
            eq_version = version;
        }
        let time_ms = unsafe { (api.media_player_get_time)(player) };
        let length_ms = unsafe { (api.media_player_get_length)(player) };
        if time_ms >= 0 && time_ms != last_vlc_time {
            // Защита от «отскока» ползунка: сразу после set_time libVLC ~100-300 мс ещё отдаёт старую позицию
            let ignore_stale_seek = last_seek_at.is_some_and(|t| {
                t.elapsed() < Duration::from_millis(350) && (time_ms - last_vlc_time).abs() > 1500
            });
            if !ignore_stale_seek {
                last_seek_at = None;
                last_vlc_time = time_ms;
                shared.vlc_time_ms.store(time_ms, Ordering::Relaxed);
                shared.vlc_time_at_us.store(mono_us(), Ordering::Relaxed);
            }
        }
        if length_ms > 0 {
            shared.length_ms.store(length_ms, Ordering::Relaxed);
        }
        let mut current = shared.status.lock();
        if !shared.cancel.load(Ordering::Acquire) {
            let want_paused = shared.paused.load(Ordering::Acquire);
            let unpause_grace = !want_paused
                && status == DeckStatus::Paused
                && last_resume_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300));
            if status == DeckStatus::Playing {
                last_resume_at = None;
            }
            *current = if started && want_paused {
                DeckStatus::Paused
            } else if started && unpause_grace {
                DeckStatus::Playing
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

    #[test]
    fn vlc_eq_preamp_preserves_vlc_scale_without_double_attenuation() {
        assert_eq!(vlc_eq_preamp(super::super::VLC_UNITY_PREAMP), 12.0);
        assert_eq!(vlc_eq_preamp(5.0), 5.0);
        assert_eq!(vlc_eq_preamp(-25.0), -20.0);
        assert_eq!(vlc_eq_preamp(25.0), 20.0);
        assert_eq!(vlc_eq_preamp(f32::NAN), 12.0);
    }

    #[test]
    fn vlc_volume_inverts_cubic_gain_without_double_cubing() {
        assert_eq!(linear_gain_to_vlc_vol(0.0), 0);
        assert_eq!(linear_gain_to_vlc_vol(0.5_f32.powi(3)), 50);
        assert_eq!(linear_gain_to_vlc_vol(0.8_f32.powi(3)), 80);
        assert_eq!(linear_gain_to_vlc_vol(1.0), 100);
        assert_eq!(linear_gain_to_vlc_vol(1.5), 114);
    }

    #[test]
    fn vlc_device_id_roundtrip_and_proc_asound_parser() {
        let id = format_device_id("alsa", "plughw:1,0");
        assert_eq!(id, "vlc:alsa:plughw:1,0");
        assert_eq!(parse_device_id(&id), Some(("alsa", "plughw:1,0")));
        assert_eq!(parse_device_id("vlc:jack:"), Some(("jack", "")));
        assert_eq!(parse_device_id("cpal:default"), None);

        let sample = "\
00-00: ALC1220 Analog : ALC1220 Analog : playback 1 : capture 1
00-02: ALC1220 Alt Analog : ALC1220 Alt Analog : capture 1
01-03: HDMI 0 : HDMI 0 : playback 1
02-00: USB Audio : USB Audio : playback 1 : capture 1
";
        let parsed = parse_proc_asound_pcm(sample);
        assert_eq!(
            parsed,
            vec![
                ("plughw:0,0".to_string(), "ALC1220 Analog (plughw:0,0)".to_string()),
                ("plughw:1,3".to_string(), "HDMI 0 (plughw:1,3)".to_string()),
                ("plughw:2,0".to_string(), "USB Audio (plughw:2,0)".to_string()),
            ]
        );
    }

    #[test]
    #[ignore = "requires an installed VLC 3"]
    fn plays_and_seeks_with_libvlc() {
        configure_vlc_plugins();
        assert!(available(), "VLC 3 must be discovered and initialized");
        let devices = list_devices();
        assert!(!devices.is_empty(), "VLC 3 should expose at least one audio output");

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
        let out_dev = Arc::new(Mutex::new(None));
        let dev_epoch = Arc::new(AtomicU64::new(0));
        let thread = std::thread::spawn(move || {
            play(path.as_str(), 0, None, &worker, true, &out_dev, &dev_epoch)
        });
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
