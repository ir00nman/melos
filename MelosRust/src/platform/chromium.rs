use crate::core::{toast_long, PATHS};
use anyhow::{bail, ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

static LOGIN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static PROCESS: Lazy<Mutex<Option<Child>>> = Lazy::new(|| Mutex::new(None));

pub fn shutdown() {
    if let Some(mut child) = PROCESS.lock().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub enum Capture {
    Yandex,
    SoundCloud,
    Youtube,
    Vk,
}

struct Session {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    seq: u64,
    urls: Vec<String>,
    callback: Option<&'static str>,
    _profile: tempfile::TempDir,
}

impl Drop for Session {
    fn drop(&mut self) {
        shutdown();
    }
}

impl Session {
    async fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<u64> {
        self.seq += 1;
        let mut msg = json!({"id": self.seq, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::Text(msg.to_string().into())).await?;
        Ok(self.seq)
    }

    async fn command(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send(method, params, None).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let msg = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .context("Chromium не отвечает")?
                .context("Окно входа закрыто")??;
            let Message::Text(raw) = msg else { continue };
            let event: Value = serde_json::from_str(&raw)?;
            if event["id"].as_u64() == Some(id) {
                if let Some(err) = event.get("error") {
                    bail!(
                        "Chromium: {}",
                        err["message"].as_str().unwrap_or("ошибка входа")
                    );
                }
                return Ok(event["result"].clone());
            }
            match event["method"].as_str() {
                Some("Target.attachedToTarget") => {
                    if let Some(s) = event["params"]["sessionId"].as_str() {
                        if let Some(callback) = self.callback {
                            self.send("Fetch.enable", json!({"patterns": [{"urlPattern": format!("{callback}*"), "requestStage": "Request"}]}), Some(s)).await?;
                        }
                        self.send("Runtime.runIfWaitingForDebugger", json!({}), Some(s))
                            .await?;
                    }
                }
                Some("Fetch.requestPaused") => {
                    if let Some(url) = event["params"]["request"]["url"].as_str() {
                        self.urls.push(url.to_owned());
                    }
                    // Callback с одноразовым кодом обменивает Melos, а не страница сайта.
                    self.send("Fetch.fulfillRequest", json!({"requestId": event["params"]["requestId"], "responseCode": 200, "body": ""}), event["sessionId"].as_str()).await?;
                }
                Some("Target.targetInfoChanged") | Some("Target.targetCreated") => {
                    if let Some(url) = event["params"]["targetInfo"]["url"].as_str() {
                        self.urls.push(url.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
}

pub async fn login(start_url: &str, capture: Capture) -> Result<String> {
    let _lock = LOGIN
        .try_lock()
        .context("Уже открыто окно входа. Завершите или закройте его")?;
    let bin = binary().await?;
    // На Linux AppArmor может изолировать /tmp, поэтому профиль входа держим в PATHS.cache.
    let profile = if cfg!(target_os = "linux") {
        let _ = std::fs::create_dir_all(&PATHS.cache);
        tempfile::Builder::new()
            .prefix("melos-login-")
            .tempdir_in(&PATHS.cache)
            .or_else(|_| tempfile::Builder::new().prefix("melos-login-").tempdir())?
    } else {
        tempfile::Builder::new().prefix("melos-login-").tempdir()?
    };
    let mut cmd = Command::new(bin);
    cmd.arg(format!("--user-data-dir={}", profile.path().display()))
        .args([
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-background-mode",
            "--password-store=basic",
            "--new-window",
        ]);
    // На Linux Wayland включаем нативный Ozone-бэкенд для чёткого масштабирования окна входа
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        cmd.arg("--ozone-platform-hint=auto");
    }
    let child = cmd
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Не удалось запустить Chromium")?;
    *PROCESS.lock() = Some(child);
    let ws = match connect(profile.path()).await {
        Ok(ws) => ws,
        Err(e) => {
            shutdown();
            return Err(e);
        }
    };
    let mut session = Session {
        ws,
        seq: 0,
        urls: Vec::new(),
        callback: matches!(capture, Capture::SoundCloud)
            .then_some("https://soundcloud.com/signin/callback"),
        _profile: profile,
    };
    let initial = session.command("Target.getTargets", json!({})).await?;
    session
        .command("Target.setDiscoverTargets", json!({"discover": true}))
        .await?;
    session
        .command(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
        )
        .await?;
    session
        .command("Target.createTarget", json!({"url": start_url}))
        .await?;
    for target in initial["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page")
    {
        session
            .command(
                "Target.closeTarget",
                json!({"targetId": target["targetId"]}),
            )
            .await?;
    }
    let until = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        ensure!(
            tokio::time::Instant::now() < until,
            "Время входа истекло. Попробуйте ещё раз"
        );
        let targets = session.command("Target.getTargets", json!({})).await?;
        let pages: Vec<_> = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page")
            .collect();
        ensure!(!pages.is_empty(), "Вход отменён: окно Chromium закрыто");
        for page in &pages {
            if let Some(url) = page["url"].as_str() {
                session.urls.push(url.to_string());
            }
        }
        if matches!(capture, Capture::Vk) {
            let result = session.command("Storage.getCookies", json!({})).await?;
            if let Some(cookies) = vk_cookies(&result) {
                return Ok(cookies.to_string());
            }
        } else if matches!(capture, Capture::Youtube) {
            let cookies = session.command("Storage.getCookies", json!({})).await?;
            let cookie = youtube_cookie(&cookies);
            let on_music = pages.iter().any(|p| {
                url::Url::parse(p["url"].as_str().unwrap_or(""))
                    .ok()
                    .is_some_and(|u| u.host_str() == Some("music.youtube.com"))
            });
            if on_music
                && cookie.split(';').any(|p| {
                    p.trim().starts_with("SAPISID=") || p.trim().starts_with("__Secure-3PAPISID=")
                })
            {
                return Ok(cookie);
            }
        } else if let Some(value) = session.urls.iter().find_map(|u| captured_url(u, &capture)) {
            return Ok(value);
        }
        session.urls.clear();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn connect(profile: &Path) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let file = profile.join("DevToolsActivePort");
    let until = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(s) = std::fs::read_to_string(&file) {
            let mut lines = s.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                let port: u16 = port.parse()?;
                let (ws, _) = connect_async(format!("ws://127.0.0.1:{port}{path}")).await?;
                return Ok(ws);
            }
        }
        ensure!(
            PROCESS
                .lock()
                .as_mut()
                .is_some_and(|p| p.try_wait().ok() == Some(None)),
            "Chromium закрылся при запуске"
        );
        ensure!(
            tokio::time::Instant::now() < until,
            "Chromium не открыл порт входа"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn captured_url(raw: &str, capture: &Capture) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    match capture {
        Capture::Yandex
            if matches!(
                u.host_str(),
                Some("oauth.yandex.ru" | "music.yandex.ru" | "passport.yandex.ru" | "yandex.ru")
            ) =>
        {
            let fragment = u.fragment().unwrap_or("");
            url::form_urlencoded::parse(fragment.as_bytes())
                .find(|(k, v)| k == "access_token" && !v.is_empty())
                .map(|(_, v)| v.into_owned())
        }
        Capture::SoundCloud
            if u.host_str() == Some("soundcloud.com") && u.path() == "/signin/callback" =>
        {
            u.query_pairs()
                .any(|(k, v)| k == "code" && !v.is_empty())
                .then(|| raw.to_string())
        }
        _ => None,
    }
}

fn youtube_cookie(result: &Value) -> String {
    let mut cookies = std::collections::BTreeMap::new();
    for c in result["cookies"].as_array().into_iter().flatten() {
        let domain = c["domain"].as_str().unwrap_or("").trim_start_matches('.');
        if (domain == "youtube.com" || domain == "music.youtube.com")
            && c["path"].as_str().unwrap_or("/") == "/"
        {
            if let (Some(k), Some(v)) = (c["name"].as_str(), c["value"].as_str()) {
                cookies.insert(k, v);
            }
        }
    }
    cookies
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn vk_cookies(result: &Value) -> Option<Value> {
    for domain in ["vk.ru", "vk.com"] {
        let cookies: Vec<Value> = result["cookies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["domain"].as_str().unwrap_or("").trim_start_matches('.') == domain)
            .cloned()
            .collect();
        if cookies.iter().any(|c| {
            matches!(c["name"].as_str(), Some("remixsid" | "remixnsid"))
                && c["value"].as_str().is_some_and(|v| !v.is_empty())
        }) {
            return Some(
                json!({"domain": domain, "cookie": cookies.iter().filter_map(|c| Some(format!("{}={}", c["name"].as_str()?, c["value"].as_str()?))).collect::<Vec<_>>().join("; ")}),
            );
        }
    }
    None
}

fn own_binary(root: &Path) -> Option<PathBuf> {
    let rel = if cfg!(target_os = "macos") {
        "chrome-mac/Chromium.app/Contents/MacOS/Chromium"
    } else if cfg!(windows) {
        "chrome-win/chrome.exe"
    } else {
        "chrome-linux/chrome"
    };
    let p = root.join(rel);
    p.is_file().then_some(p)
}

async fn binary() -> Result<PathBuf> {
    if let Some(p) = own_binary(&PATHS.data.join("chromium")) {
        return Ok(p);
    }
    if let Some(p) = own_binary(&PATHS.home.join("chromium")) {
        return Ok(p);
    }
    #[cfg(target_os = "macos")]
    for base in [
        PathBuf::from("/Applications"),
        dirs::home_dir().unwrap_or_default().join("Applications"),
    ] {
        let p = base.join("Chromium.app/Contents/MacOS/Chromium");
        if p.is_file() {
            return Ok(p);
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Ищем нативный Chromium/Chrome/Brave/Vivaldi/Edge; /snap/bin намеренно пропускаем,
        // т.к. Snap AppArmor изолирует /tmp и ломает чтение DevToolsActivePort.
        const NAMES: &[&str] = &[
            "chromium",
            "chromium-browser",
            "ungoogled-chromium",
            "google-chrome-stable",
            "google-chrome",
            "brave-browser",
            "brave",
            "vivaldi-stable",
            "vivaldi",
            "microsoft-edge-stable",
            "microsoft-edge",
        ];
        const DIRS: &[&str] = &[
            "/usr/bin",
            "/usr/local/bin",
            "/usr/lib/chromium",
            "/opt/google/chrome",
            "/run/current-system/sw/bin",
        ];
        for dir in DIRS {
            for name in NAMES {
                let p = Path::new(dir).join(name);
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let ds = dir.to_string_lossy();
                if ds.starts_with("/snap/") || ds == "/snap/bin" {
                    continue;
                }
                for name in NAMES {
                    let p = dir.join(name);
                    if p.is_file() {
                        return Ok(p);
                    }
                }
            }
        }
    }
    download()
        .await
        .context("Не удалось подготовить Chromium для входа")
}

async fn download() -> Result<PathBuf> {
    #[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
    bail!(
        "Автозагрузка Chromium доступна только для Linux x86_64. Установите системный пакет chromium"
    );

    let (dir, archive) = if cfg!(target_os = "macos") {
        (
            if cfg!(target_arch = "aarch64") {
                "Mac_Arm"
            } else {
                "Mac"
            },
            "chrome-mac.zip",
        )
    } else if cfg!(windows) {
        ("Win_x64", "chrome-win.zip")
    } else {
        ("Linux_x64", "chrome-linux.zip")
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()?;
    let store = "https://commondatastorage.googleapis.com/chromium-browser-snapshots";
    let revision = client
        .get(format!("{store}/{dir}/LAST_CHANGE"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    ensure!(
        revision.trim().chars().all(|c| c.is_ascii_digit()) && !revision.trim().is_empty(),
        "Некорректная версия Chromium"
    );
    toast_long("Скачиваю Chromium для входа. Первый запуск займёт немного времени");
    let temp = tempfile::Builder::new()
        .prefix("chromium-download-")
        .tempdir_in(&PATHS.data)?;
    let zip = temp.path().join("chromium.zip");
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(&zip).await?;
    let mut response = client
        .get(format!("{store}/{dir}/{}/{archive}", revision.trim()))
        .send()
        .await?
        .error_for_status()?;
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    let dest = temp.path().to_path_buf();
    let unpacked_ok = tokio::task::spawn_blocking(move || -> std::io::Result<bool> {
        #[cfg(target_os = "macos")]
        {
            let status = Command::new("ditto")
                .args(["-x", "-k"])
                .arg(&zip)
                .arg(&dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            return Ok(status.success());
        }
        #[cfg(target_os = "linux")]
        {
            // На минимальных дистрибутивах unzip может отсутствовать — пробуем unzip -> bsdtar -> python3
            if Command::new("unzip")
                .arg("-q")
                .arg(&zip)
                .arg("-d")
                .arg(&dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                return Ok(true);
            }
            if Command::new("bsdtar")
                .arg("-xf")
                .arg(&zip)
                .arg("-C")
                .arg(&dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                return Ok(true);
            }
            let py_ok = Command::new("python3")
                .args(["-m", "zipfile", "-e"])
                .arg(&zip)
                .arg(&dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            return Ok(py_ok);
        }
        #[cfg(windows)]
        {
            let status = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Expand-Archive -LiteralPath $env:MELOS_ARCHIVE -DestinationPath $env:MELOS_DEST",
                ])
                .env("MELOS_ARCHIVE", &zip)
                .env("MELOS_DEST", &dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            return Ok(status.success());
        }
    })
    .await??;
    ensure!(unpacked_ok, "Не удалось распаковать Chromium");
    let extracted_bin = own_binary(temp.path()).context("В архиве нет Chromium")?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        // python3 -m zipfile не восстанавливает права +x у бинарника chrome и его helper-ов
        if let Some(chrome_dir) = extracted_bin.parent() {
            for exe_name in ["chrome", "chrome_crashpad_handler", "chrome_sandbox", "nacl_helper"] {
                let p = chrome_dir.join(exe_name);
                if p.is_file() {
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
    let _ = extracted_bin;
    std::fs::remove_file(temp.path().join("chromium.zip"))?;
    let dest = PATHS.data.join("chromium");
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(temp.path(), &dest)?;
    own_binary(&dest).context("В архиве нет Chromium")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_require_expected_origin_and_nonempty_credentials() {
        assert_eq!(
            captured_url(
                "https://oauth.yandex.ru/verification_code#access_token=abc&expires_in=1",
                &Capture::Yandex
            )
            .as_deref(),
            Some("abc")
        );
        assert!(captured_url("https://evil.test/#access_token=abc", &Capture::Yandex).is_none());
        assert!(captured_url(
            "https://soundcloud.com.evil.test/signin/callback?code=abc",
            &Capture::SoundCloud
        )
        .is_none());
        assert!(captured_url(
            "https://soundcloud.com/signin/callback?code=",
            &Capture::SoundCloud
        )
        .is_none());
        assert!(captured_url(
            "https://soundcloud.com/signin/callback?code=abc",
            &Capture::SoundCloud
        )
        .is_some());
    }

    #[test]
    fn youtube_cookies_exclude_other_services_and_paths() {
        let value = json!({"cookies": [
            {"domain": ".youtube.com", "path": "/", "name": "SAPISID", "value": "yt"},
            {"domain": "music.youtube.com", "path": "/", "name": "SID", "value": "music"},
            {"domain": ".google.com", "path": "/", "name": "SID", "value": "google"},
            {"domain": "youtube.com.evil.test", "path": "/", "name": "BAD", "value": "bad"},
            {"domain": ".youtube.com", "path": "/account", "name": "OTHER", "value": "other"}
        ]});
        assert_eq!(youtube_cookie(&value), "SAPISID=yt; SID=music");
    }

    #[tokio::test]
    #[ignore = "opens an isolated Chromium against a local test page"]
    async fn chromium_isolated_profile_and_cdp() {
        let _lock = LOGIN.lock().await;
        let bin = binary().await.unwrap();
        let profile = tempfile::Builder::new()
            .prefix("melos-test-")
            .tempdir()
            .unwrap();
        let path = profile.path().to_owned();
        let child = Command::new(bin)
            .arg(format!("--user-data-dir={}", path.display()))
            .args([
                "--headless=new",
                "--remote-debugging-port=0",
                "--no-first-run",
                "about:blank",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        *PROCESS.lock() = Some(child);
        let ws = connect(profile.path()).await.unwrap();
        let mut session = Session {
            ws,
            seq: 0,
            urls: Vec::new(),
            callback: None,
            _profile: profile,
        };
        let info = session
            .command("Browser.getVersion", json!({}))
            .await
            .unwrap();
        assert!(info["product"].as_str().unwrap().contains("Chrome"));
        session.command("Storage.setCookies", json!({"cookies": [{"name": "SAPISID", "value": "test-only", "domain": ".youtube.com", "path": "/", "secure": true}]})).await.unwrap();
        let cookies = session
            .command("Storage.getCookies", json!({}))
            .await
            .unwrap();
        assert_eq!(youtube_cookie(&cookies), "SAPISID=test-only");
        session.callback = Some("https://soundcloud.com/signin/callback");
        session
            .command("Target.setDiscoverTargets", json!({"discover": true}))
            .await
            .unwrap();
        session
            .command(
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            )
            .await
            .unwrap();
        let callback = "https://soundcloud.com/signin/callback?code=test-only";
        session
            .command("Target.createTarget", json!({"url": callback}))
            .await
            .unwrap();
        for _ in 0..30 {
            session
                .command("Target.getTargets", json!({}))
                .await
                .unwrap();
            if session.urls.iter().any(|u| u == callback) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            session.urls.iter().any(|u| u == callback),
            "callback must be captured before navigation"
        );
        drop(session);
        assert!(!path.exists());
        assert!(PROCESS.lock().is_none());
    }
}
