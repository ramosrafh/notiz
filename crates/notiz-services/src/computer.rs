//! The agent's computer: a Chromium in a Docker container, driven over the
//! Chrome DevTools Protocol (CDP).
//!
//! * The browser runs in `chromedp/headless-shell` as the user's own uid, with a
//!   persistent profile under `~/.local/share/notiz/computer/<profile>` (`0700`),
//!   so cookies and logins survive restarts. The default profile is shared by
//!   every agent; an agent may opt into a private one.
//! * CDP is published on `127.0.0.1` only.
//! * Agent tools (open, read, click, type, screenshot…) each open a short CDP
//!   session; [`screencast`] streams live JPEG frames for the "watch / take
//!   control" view and forwards the user's mouse and keys.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use base64::Engine as _;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::agents::{AgentError, AgentResult, ToolCall};

/// Container image: Chromium's headless shell (no X, ~375 MB).
pub const IMAGE: &str = "chromedp/headless-shell:latest";
/// The shared profile every agent uses unless it asks for its own.
pub const SHARED_PROFILE: &str = "shared";
/// Viewport of the agent's browser.
pub const VIEWPORT: (u32, u32) = (1280, 800);

/// The Computer's start page: a calm dark screen with a clock, shown instead of
/// a blank white tab. Self-contained (`data:` URL), so it loads offline.
pub const START_PAGE_URL: &str = "data:text/html;charset=utf-8,%3C!doctype html%3E%3Chtml%3E%3Chead%3E%3Ctitle%3ENotiz Computer%3C/title%3E%3Cstyle%3Ehtml,body%7Bmargin:0;height:100%25;background:radial-gradient(1200px 700px at 50%25 0%25,%23232838,%23101115);color:%23e8e9ee;font-family:Inter,system-ui,sans-serif;display:flex;align-items:center;justify-content:center%7D.c%7Btext-align:center%7D%23t%7Bfont-size:96px;font-weight:300;letter-spacing:-2px%7D%23d%7Bfont-size:20px;color:%23a3a7b5;margin-top:6px%7Dh1%7Bfont-size:22px;font-weight:500;margin:42px 0 8px%7Dp%7Bcolor:%238a8e9c;font-size:16px;margin:0%7D%3C/style%3E%3C/head%3E%3Cbody%3E%3Cdiv class=c%3E%3Cdiv id=t%3E%3C/div%3E%3Cdiv id=d%3E%3C/div%3E%3Ch1%3ENotiz Computer%3C/h1%3E%3Cp%3EAsk your agent to open a site, or type an address above.%3C/p%3E%3C/div%3E%3Cscript%3Efunction u()%7Bvar n=new Date();t.textContent=n.toLocaleTimeString(%5B%5D,%7Bhour:'2-digit',minute:'2-digit',hour12:false%7D);d.textContent=n.toLocaleDateString(%5B%5D,%7Bweekday:'long',day:'numeric',month:'long'%7D)%7Du();setInterval(u,1000)%3C/script%3E%3C/body%3E%3C/html%3E";

/// The host IANA timezone (from `$TZ` or the `/etc/localtime` link), else UTC.
fn host_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ")
        && !tz.is_empty()
    {
        return tz.trim_start_matches(':').to_owned();
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|link| {
            let link = link.to_string_lossy().into_owned();
            link.split_once("zoneinfo/")
                .map(|(_, zone)| zone.to_owned())
        })
        .unwrap_or_else(|| "UTC".to_owned())
}

/// Whether `url` is an empty tab (about:blank / new-tab), i.e. nothing to show.
pub fn is_blank(url: &str) -> bool {
    url.is_empty()
        || url == "about:blank"
        || url.starts_with("chrome://newtab")
        || url.starts_with("chrome://new-tab-page")
}

/// Whether `url` is the Notiz start page (displayed as an empty address bar).
pub fn is_start_page(url: &str) -> bool {
    url.starts_with("data:text/html") && url.contains("Notiz%20Computer")
        || url.starts_with("data:text/html") && url.contains("Notiz Computer")
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn err(message: impl Into<String>) -> AgentError {
    AgentError::Config(message.into())
}

/// Profile name → (container name, host port). Ports are stable per profile.
fn container_for(profile: &str) -> (String, u16) {
    let slug: String = profile
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    let hash = profile
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    let port = if profile == SHARED_PROFILE {
        19222
    } else {
        19223 + (hash % 700) as u16
    };
    (format!("notiz-computer-{slug}"), port)
}

fn profile_dir(profile: &str) -> AgentResult<PathBuf> {
    let base = std::env::var_os("NOTIZ_COMPUTER_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            directories::ProjectDirs::from("", "", "notiz")
                .map(|dirs| dirs.data_dir().join("computer"))
        })
        .ok_or(AgentError::ConfigDirectory)?;
    let dir = base.join(profile);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

async fn docker(args: &[&str]) -> AgentResult<String> {
    let output = tokio::process::Command::new("docker")
        .args(args)
        .output()
        .await
        .map_err(|e| err(format!("Docker is not available: {e}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(err(format!(
            "docker {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Whether the computer for `profile` is running.
pub async fn is_running(profile: &str) -> bool {
    let (name, _) = container_for(profile);
    docker(&["inspect", "-f", "{{.State.Running}}", &name])
        .await
        .is_ok_and(|out| out == "true")
}

/// The image's Chromium major version (e.g. "158"), cached; used so the
/// desktop user agent matches the real engine (a mismatch is itself a tell).
async fn chrome_major() -> String {
    static MAJOR: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    MAJOR
        .get_or_init(|| async {
            docker(&[
                "run",
                "--rm",
                "--entrypoint",
                "/headless-shell/headless-shell",
                IMAGE,
                "--version",
            ])
            .await
            .ok()
            .and_then(|out| parse_chrome_major(&out))
            .unwrap_or_else(|| "140".to_owned())
        })
        .await
        .clone()
}

/// "Chromium 158.0.8127.37" → "158".
fn parse_chrome_major(version: &str) -> Option<String> {
    version
        .split_whitespace()
        .find_map(|word| word.split('.').next().filter(|m| m.parse::<u32>().is_ok()))
        .map(str::to_owned)
}

/// A normal Linux desktop Chrome UA (Chrome reports a frozen `.0.0.0`).
fn desktop_user_agent(major: &str) -> String {
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
         Chrome/{major}.0.0.0 Safari/537.36"
    )
}

/// Runs in every page before its own scripts: removes the usual automation
/// tells (webdriver flag, empty plugins, missing `chrome` object, headless
/// permission quirk) so sites treat it like a regular browser.
const DISGUISE_SCRIPT: &str = r#"(() => {
  const def = (o, k, v) => { try { Object.defineProperty(o, k, { get: () => v, configurable: true }); } catch (_) {} };
  def(Navigator.prototype, 'webdriver', undefined);
  def(Navigator.prototype, 'languages', ['pt-BR', 'pt', 'en-US', 'en']);
  def(Navigator.prototype, 'hardwareConcurrency', 8);
  def(Navigator.prototype, 'deviceMemory', 8);
  if (!window.chrome) { window.chrome = { runtime: {}, app: { isInstalled: false }, csi: () => ({}), loadTimes: () => ({}) }; }
  // Only fake plugins when the engine has none (a native PluginArray is best).
  if (!navigator.plugins.length) try {
    const mime = { type: 'application/pdf', suffixes: 'pdf', description: 'Portable Document Format' };
    const names = ['PDF Viewer', 'Chrome PDF Viewer', 'Chromium PDF Viewer', 'Microsoft Edge PDF Viewer', 'WebKit built-in PDF'];
    const plugins = names.map(name => ({ name, filename: 'internal-pdf-viewer', description: 'Portable Document Format', length: 1, 0: mime }));
    plugins.item = i => plugins[i]; plugins.namedItem = n => plugins.find(p => p.name === n) || null; plugins.refresh = () => {};
    plugins.forEach(p => Object.setPrototypeOf(p, Plugin.prototype));
    Object.setPrototypeOf(mime, MimeType.prototype);
    Object.setPrototypeOf(plugins, PluginArray.prototype);
    def(Navigator.prototype, 'plugins', plugins);
    const mimes = [mime]; mimes.item = i => mimes[i]; mimes.namedItem = () => mime;
    Object.setPrototypeOf(mimes, MimeTypeArray.prototype);
    def(Navigator.prototype, 'mimeTypes', mimes);
  } catch (_) {}
  try {
    const query = navigator.permissions.query.bind(navigator.permissions);
    navigator.permissions.query = p => p && p.name === 'notifications'
      ? Promise.resolve({ state: Notification.permission, onchange: null }) : query(p);
  } catch (_) {}
  try {
    const getParameter = WebGLRenderingContext.prototype.getParameter;
    WebGLRenderingContext.prototype.getParameter = function (p) {
      if (p === 37445) return 'Intel Inc.';
      if (p === 37446) return 'Intel Iris OpenGL Engine';
      return getParameter.call(this, p);
    };
  } catch (_) {}
  try {
    const major = (navigator.userAgent.match(/Chrome\/(\d+)/) || [])[1] || '140';
    const brands = [{ brand: 'Chromium', version: major }, { brand: 'Google Chrome', version: major }, { brand: 'Not_A Brand', version: '24' }];
    if (!navigator.userAgentData || !navigator.userAgentData.brands.length) {
      def(Navigator.prototype, 'userAgentData', {
        brands, mobile: false, platform: 'Linux',
        getHighEntropyValues: async () => ({ brands, mobile: false, platform: 'Linux', architecture: 'x86', bitness: '64', model: '', platformVersion: '6.0.0', uaFullVersion: major + '.0.0.0', fullVersionList: brands }),
        toJSON() { return { brands, mobile: false, platform: 'Linux' }; },
      });
    }
  } catch (_) {}
  def(window, 'outerWidth', window.innerWidth);
  def(window, 'outerHeight', window.innerHeight + 85);
})();"#;

const IDLE_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct BrowserLifetime {
    last_used: Option<Instant>,
    watchdog: bool,
}

#[derive(Default)]
struct BrowserProfile {
    lifetime: Arc<AsyncMutex<BrowserLifetime>>,
    port: tokio::sync::watch::Sender<Option<u16>>,
}

fn browser_profile(profile: &str) -> Arc<BrowserProfile> {
    static PROFILES: OnceLock<Mutex<HashMap<String, Arc<BrowserProfile>>>> = OnceLock::new();
    PROFILES
        .get_or_init(Mutex::default)
        .lock()
        .expect("browser profiles lock")
        .entry(profile.to_owned())
        .or_default()
        .clone()
}

fn idle_time_left(last_used: Instant) -> Duration {
    IDLE_TIMEOUT.saturating_sub(last_used.elapsed())
}

/// A tool holds this lock while it works, so the idle timer cannot stop a
/// browser between connecting and finishing the operation.
struct BrowserUse(OwnedMutexGuard<BrowserLifetime>);

impl Drop for BrowserUse {
    fn drop(&mut self) {
        self.0.last_used = Some(Instant::now());
    }
}

async fn use_browser(profile: &str) -> AgentResult<(u16, BrowserUse)> {
    let state = browser_profile(profile);
    let mut lifetime = state.lifetime.clone().lock_owned().await;
    let port = start_browser(profile).await?;
    state
        .port
        .send_if_modified(|current| current.replace(port) != Some(port));
    if !lifetime.watchdog {
        lifetime.watchdog = true;
        tokio::spawn(stop_when_idle(profile.to_owned(), state));
    }
    Ok((port, BrowserUse(lifetime)))
}

async fn stop_when_idle(profile: String, state: Arc<BrowserProfile>) {
    loop {
        let delay = {
            let mut lifetime = state.lifetime.lock().await;
            let Some(last_used) = lifetime.last_used else {
                lifetime.watchdog = false;
                return;
            };
            let remaining = idle_time_left(last_used);
            if remaining.is_zero() {
                if stop_browser(&profile).await.is_ok() {
                    state.port.send_replace(None);
                    *lifetime = BrowserLifetime::default();
                    return;
                }
                Duration::from_secs(30)
            } else {
                remaining
            }
        };
        tokio::time::sleep(delay).await;
    }
}

/// Starts (or reuses) the computer for `profile` and returns its CDP port.
pub async fn ensure_running(profile: &str) -> AgentResult<u16> {
    let (port, _activity) = use_browser(profile).await?;
    let mut session = Session::connect(port).await?;
    if let Ok(href) = session.eval("location.href").await
        && is_blank(href.as_str().unwrap_or_default())
    {
        session
            .call("Page.navigate", json!({ "url": START_PAGE_URL }))
            .await?;
    }
    Ok(port)
}

async fn start_browser(profile: &str) -> AgentResult<u16> {
    let (name, port) = container_for(profile);
    if !is_running(profile).await {
        let _ = docker(&["rm", "-f", &name]).await;
        let dir = profile_dir(profile)?;
        // Chromium refuses to start while a stale lock from a killed run exists.
        for lock in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(dir.join(lock));
        }
        let uid = docker_uid();
        let publish = format!("127.0.0.1:{port}:9222");
        let volume = format!("{}:/profile", dir.display());
        let window = format!("--window-size={},{}", VIEWPORT.0, VIEWPORT.1);
        // The page clock (and sites) should use the user's timezone, not UTC.
        let tz = format!("TZ={}", host_timezone());
        // No automation flag and a normal language list. (The image's entrypoint
        // splits args on spaces, so the UA is set over CDP in `disguise`.)
        docker(&[
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "--user",
            &uid,
            "-e",
            "HOME=/tmp",
            "-e",
            &tz,
            "--shm-size=512m",
            "-p",
            &publish,
            "-v",
            &volume,
            IMAGE,
            "--user-data-dir=/profile",
            "--password-store=basic",
            "--restore-last-session",
            "--lang=pt-BR",
            "--accept-lang=pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7",
            "--disable-blink-features=AutomationControlled",
            "--hide-scrollbars",
            &window,
        ])
        .await?;
    }
    // Wait for CDP to answer.
    for _ in 0..40 {
        if http_json(port, "/json/version", "GET").await.is_ok() {
            return Ok(port);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(err("the computer did not start in time"))
}

/// Stops the computer for `profile` (the profile, and its logins, stay).
pub async fn stop(profile: &str) -> AgentResult<()> {
    let state = browser_profile(profile);
    let mut lifetime = state.lifetime.lock().await;
    stop_browser(profile).await?;
    lifetime.last_used = None;
    state.port.send_replace(None);
    Ok(())
}

async fn stop_browser(profile: &str) -> AgentResult<()> {
    if !is_running(profile).await {
        return Ok(());
    }
    let (name, _) = container_for(profile);
    docker(&["stop", "-t", "3", &name]).await.map(|_| ())
}

fn docker_uid() -> String {
    // `/proc/self` is owned by the running process's uid/gid on Linux.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata("/proc/self") {
            return format!("{}:{}", meta.uid(), meta.gid());
        }
    }
    "1000:1000".to_owned()
}

async fn http_json(port: u16, path: &str, method: &str) -> AgentResult<Value> {
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}{path}");
    let request = if method == "PUT" {
        client.put(url)
    } else {
        client.get(url)
    };
    request
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|e| AgentError::Http(e.to_string()))?
        .json::<Value>()
        .await
        .map_err(|_| AgentError::MalformedResponse)
}

/// The page target agents and the viewer share (created when missing).
async fn page_ws_url(port: u16) -> AgentResult<String> {
    let targets = http_json(port, "/json/list", "GET").await?;
    let page = targets.as_array().and_then(|list| {
        list.iter()
            .find(|t| t["type"] == "page")
            .and_then(|t| t["webSocketDebuggerUrl"].as_str().map(str::to_owned))
    });
    if let Some(url) = page {
        return Ok(url);
    }
    let created = http_json(port, "/json/new?about:blank", "PUT").await?;
    created["webSocketDebuggerUrl"]
        .as_str()
        .map(str::to_owned)
        .ok_or(AgentError::MalformedResponse)
}

/// A short CDP session on the shared page.
struct Session {
    ws: Ws,
    next: u64,
    _activity: Option<BrowserUse>,
}

impl Session {
    async fn open(profile: &str) -> AgentResult<Self> {
        let (port, activity) = use_browser(profile).await?;
        let mut session = Self::connect(port).await?;
        session._activity = Some(activity);
        Ok(session)
    }

    async fn connect(port: u16) -> AgentResult<Self> {
        let url = page_ws_url(port).await?;
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| AgentError::Http(e.to_string()))?;
        let mut session = Self {
            ws,
            next: 1,
            _activity: None,
        };
        session.disguise().await;
        Ok(session)
    }

    async fn call(&mut self, method: &str, params: Value) -> AgentResult<Value> {
        let id = self.next;
        self.next += 1;
        let request = json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(WsMessage::text(request.to_string()))
            .await
            .map_err(|e| AgentError::Http(e.to_string()))?;
        let wait = async {
            while let Some(frame) = self.ws.next().await {
                let frame = frame.map_err(|e| AgentError::Http(e.to_string()))?;
                let WsMessage::Text(raw) = frame else {
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if value["id"].as_u64() == Some(id) {
                    if let Some(error) = value.get("error") {
                        return Err(err(format!("{method}: {}", error["message"])));
                    }
                    return Ok(value["result"].clone());
                }
            }
            Err(err("the computer closed the connection"))
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .map_err(|_| err(format!("{method} timed out")))?
    }

    /// Applies the desktop-browser disguise to this page. `setUserAgentOverride`
    /// also fixes the client hints (`Sec-CH-UA`, `navigator.userAgentData`),
    /// which otherwise still say "HeadlessChrome". Best-effort: never fails.
    async fn disguise(&mut self) {
        let major = chrome_major().await;
        let brands = json!([
            { "brand": "Chromium", "version": major },
            { "brand": "Google Chrome", "version": major },
            { "brand": "Not_A Brand", "version": "24" },
        ]);
        let _ = self
            .call(
                "Network.setUserAgentOverride",
                json!({
                    "userAgent": desktop_user_agent(&major),
                    "acceptLanguage": "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7",
                    "platform": "Linux x86_64",
                    "userAgentMetadata": {
                        "brands": brands,
                        "fullVersion": format!("{major}.0.0.0"),
                        "platform": "Linux",
                        "platformVersion": "6.0.0",
                        "architecture": "x86",
                        "model": "",
                        "mobile": false,
                    },
                }),
            )
            .await;
        // Page domain must be on for new-document scripts to register.
        let _ = self.call("Page.enable", json!({})).await;
        let _ = self
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": DISGUISE_SCRIPT }),
            )
            .await;
        // …and to the page already open (the script above only runs on the
        // next navigation).
        let _ = self
            .call("Runtime.evaluate", json!({ "expression": DISGUISE_SCRIPT }))
            .await;
    }

    async fn eval(&mut self, expression: &str) -> AgentResult<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            return Err(err(format!("page script failed: {}", details["text"])));
        }
        Ok(result["result"]["value"].clone())
    }

    /// Waits until the document finished loading (bounded).
    async fn settle(&mut self) {
        for _ in 0..40 {
            if let Ok(state) = self.eval("document.readyState").await
                && state == "complete"
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

/// Page snapshot the model reads: title, URL, visible text and numbered
/// interactive elements (`[n]`) to click or type into.
const SNAPSHOT_JS: &str = r#"(() => {
  const sel = 'a[href],button,input,textarea,select,[role=button],[role=link],[role=tab],[role=menuitem],[contenteditable=true],summary';
  const visible = el => { const r = el.getBoundingClientRect(); const s = getComputedStyle(el);
    return r.width > 1 && r.height > 1 && s.visibility !== 'hidden' && s.display !== 'none'; };
  document.querySelectorAll('[data-notiz-ref]').forEach(el => el.removeAttribute('data-notiz-ref'));
  const items = []; let n = 0;
  for (const el of document.querySelectorAll(sel)) {
    if (!visible(el) || n >= 150) continue;
    n += 1; el.setAttribute('data-notiz-ref', n);
    const tag = el.tagName.toLowerCase();
    const kind = tag === 'a' ? 'link' : tag === 'input' ? 'input:' + (el.type || 'text') : tag;
    const label = (el.innerText || el.value || el.placeholder || el.getAttribute('aria-label') || el.title || el.name || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    items.push(`[${n}] ${kind} ${label}`);
  }
  const text = (document.body ? document.body.innerText : '').replace(/\n{3,}/g, '\n\n').slice(0, 6000);
  return `Title: ${document.title}\nURL: ${location.href}\n\n${text}\n\nInteractive elements:\n${items.join('\n')}`;
})()"#;

/// Runs one Computer tool call.
pub async fn run_tool(profile: &str, call: ToolCall) -> AgentResult<String> {
    let mut session = Session::open(profile).await?;
    match call.tool.as_str() {
        "browser_open" => {
            let mut url = call.arg("url").trim().to_owned();
            if url.is_empty() {
                return Err(err("browser_open needs a url"));
            }
            if !url.contains("://") {
                url = format!("https://{url}");
            }
            session.call("Page.navigate", json!({ "url": url })).await?;
            session.settle().await;
            snapshot(&mut session).await
        }
        "browser_read" => snapshot(&mut session).await,
        "browser_click" | "browser_submit" => {
            let target = element(call.arg("ref"))?;
            let clicked = session
                .eval(&format!(
                    "(() => {{ const el = {target}; if (!el) return false; el.scrollIntoView({{block:'center'}}); el.click(); return true; }})()"
                ))
                .await?;
            if clicked != Value::Bool(true) {
                return Err(err("element not found; call browser_read for fresh refs"));
            }
            session.settle().await;
            snapshot(&mut session).await
        }
        "browser_type" => {
            let target = element(call.arg("ref"))?;
            let focused = session
                .eval(&format!(
                    "(() => {{ const el = {target}; if (!el) return false; el.focus(); if ('value' in el) el.value = ''; return true; }})()"
                ))
                .await?;
            if focused != Value::Bool(true) {
                return Err(err("element not found; call browser_read for fresh refs"));
            }
            session
                .call("Input.insertText", json!({ "text": call.arg("text") }))
                .await?;
            if call.arg("submit") == "true" {
                key_press(&mut session, "Enter").await?;
                session.settle().await;
            }
            snapshot(&mut session).await
        }
        "browser_key" => {
            key_press(&mut session, call.arg("key")).await?;
            session.settle().await;
            snapshot(&mut session).await
        }
        "browser_scroll" => {
            let down = call.arg("direction") != "up";
            session
                .eval(&format!(
                    "window.scrollBy(0, {} * window.innerHeight * 0.8)",
                    if down { 1 } else { -1 }
                ))
                .await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            snapshot(&mut session).await
        }
        "browser_back" => {
            session.eval("history.back()").await?;
            session.settle().await;
            snapshot(&mut session).await
        }
        other => Err(err(format!("unknown tool: {other}"))),
    }
}

fn element(reference: &str) -> AgentResult<String> {
    let n: u32 = reference
        .trim()
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| err("ref must be the number shown as [n] by browser_read"))?;
    Ok(format!(
        "document.querySelector('[data-notiz-ref=\"{n}\"]')"
    ))
}

async fn snapshot(session: &mut Session) -> AgentResult<String> {
    let value = session.eval(SNAPSHOT_JS).await?;
    Ok(value.as_str().unwrap_or_default().to_owned())
}

/// Takes a JPEG screenshot of the page (bytes), for the chat preview.
pub async fn screenshot(profile: &str) -> AgentResult<Vec<u8>> {
    let mut session = Session::open(profile).await?;
    let shot = session
        .call(
            "Page.captureScreenshot",
            json!({ "format": "jpeg", "quality": 70 }),
        )
        .await?;
    decode(shot["data"].as_str().unwrap_or_default())
}

/// The page's current URL and title, for the viewer's address bar.
pub async fn location(profile: &str) -> AgentResult<(String, String)> {
    let mut session = Session::open(profile).await?;
    let value = session
        .eval("JSON.stringify([location.href, document.title])")
        .await?;
    let pair: (String, String) =
        serde_json::from_str(value.as_str().unwrap_or("[\"\",\"\"]")).unwrap_or_default();
    Ok(pair)
}

/// Navigates the shared page (from the viewer's address bar).
pub async fn navigate(profile: &str, url: &str) -> AgentResult<()> {
    let url = normalize_url(url);
    let mut session = Session::open(profile).await?;
    session.call("Page.navigate", json!({ "url": url })).await?;
    Ok(())
}

fn decode(data: &str) -> AgentResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| AgentError::MalformedResponse)
}

async fn key_press(session: &mut Session, key: &str) -> AgentResult<()> {
    let (key, code, vk) = key_codes(key);
    for kind in ["keyDown", "keyUp"] {
        let mut params = json!({
            "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk,
        });
        if kind == "keyDown" && key == "Enter" {
            params["text"] = json!("\r");
        }
        session.call("Input.dispatchKeyEvent", params).await?;
    }
    Ok(())
}

/// Named keys the agent and the viewer forward (key, code, virtual key code).
pub fn key_codes(key: &str) -> (&'static str, &'static str, u32) {
    match key.trim().to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter", 13),
        "tab" => ("Tab", "Tab", 9),
        "escape" | "esc" => ("Escape", "Escape", 27),
        "backspace" => ("Backspace", "Backspace", 8),
        "delete" => ("Delete", "Delete", 46),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39),
        "home" => ("Home", "Home", 36),
        "end" => ("End", "End", 35),
        "pageup" => ("PageUp", "PageUp", 33),
        "pagedown" => ("PageDown", "PageDown", 34),
        _ => ("Enter", "Enter", 13),
    }
}

/// A user input forwarded from the live viewer (coordinates in page pixels).
#[derive(Debug, Clone)]
pub enum Input {
    Move { x: f64, y: f64 },
    Press { x: f64, y: f64 },
    Release { x: f64, y: f64 },
    Scroll { x: f64, y: f64, dy: f64 },
    Text(String),
    Key(&'static str),
    Navigate(String),
    Back,
    Reload,
}

/// Events the live viewer receives.
#[derive(Debug, Clone)]
pub enum ViewEvent {
    /// The input sender for this stream (sent once, first).
    Ready(tokio::sync::mpsc::UnboundedSender<Input>),
    /// A JPEG frame of the page.
    Frame(Vec<u8>),
    /// URL changed (after a navigation).
    Url(String),
    Standby,
    Error(String),
}

/// Observe browser activity without starting Chromium or resetting its idle timer.
pub fn screencast(profile: String) -> impl futures::Stream<Item = ViewEvent> {
    iced_stream(move |mut out| async move {
        let state = browser_profile(&profile);
        let mut ports = state.port.subscribe();
        loop {
            let port = *ports.borrow_and_update();
            if let Some(port) = port {
                tokio::select! {
                    _ = stream_page(port, &state, &mut out) => {},
                    change = ports.changed() => {
                        if change.is_err() { return; }
                        continue;
                    }
                }
            } else if out.send(ViewEvent::Standby).await.is_err() {
                return;
            }
            if ports.changed().await.is_err() {
                return;
            }
        }
    })
}

async fn stream_page(
    port: u16,
    state: &BrowserProfile,
    out: &mut futures::channel::mpsc::Sender<ViewEvent>,
) {
    let mut session = match Session::connect(port).await {
        Ok(session) => session,
        Err(error) => {
            let _ = out.send(ViewEvent::Error(error.to_string())).await;
            return;
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Input>();
    if out.send(ViewEvent::Ready(tx)).await.is_err() {
        return;
    }
    let start = json!({
        "format": "jpeg", "quality": 72,
        "maxWidth": VIEWPORT.0, "maxHeight": VIEWPORT.1, "everyNthFrame": 1,
    });
    let _ = session.call("Page.enable", json!({})).await;
    // A fresh browser sits on about:blank (a white void): show the Notiz
    // start page instead. Real pages (restored sessions) are left alone.
    if let Ok(href) = session.eval("location.href").await
        && is_blank(href.as_str().unwrap_or_default())
    {
        let _ = session
            .call("Page.navigate", json!({ "url": START_PAGE_URL }))
            .await;
    }
    let _ = out
        .send(ViewEvent::Url(
            session
                .eval("location.href")
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
        ))
        .await;
    if let Err(error) = session.call("Page.startScreencast", start).await {
        let _ = out.send(ViewEvent::Error(error.to_string())).await;
        return;
    }
    let mut next = 10_000u64;
    loop {
        tokio::select! {
            frame = session.ws.next() => {
                let Some(Ok(WsMessage::Text(raw))) = frame else { break };
                let Ok(value) = serde_json::from_str::<Value>(&raw) else { continue };
                match value["method"].as_str() {
                    Some("Page.screencastFrame") => {
                        let params = &value["params"];
                        next += 1;
                        let ack = json!({ "id": next, "method": "Page.screencastFrameAck",
                            "params": { "sessionId": params["sessionId"] } });
                        let _ = session.ws.send(WsMessage::text(ack.to_string())).await;
                        if let Ok(bytes) = decode(params["data"].as_str().unwrap_or_default())
                            && out.send(ViewEvent::Frame(bytes)).await.is_err()
                        {
                            break;
                        }
                    }
                    Some("Page.frameNavigated") => {
                        let frame = &value["params"]["frame"];
                        if frame.get("parentId").is_none()
                            && let Some(url) = frame["url"].as_str()
                        {
                            let _ = out.send(ViewEvent::Url(url.to_owned())).await;
                        }
                    }
                    _ => {}
                }
            }
            input = rx.recv() => {
                let Some(input) = input else { break };
                let mut lifetime = state.lifetime.lock().await;
                if state.port.borrow().is_none() {
                    return;
                }
                lifetime.last_used = Some(Instant::now());
                for (method, params) in input_commands(input) {
                    next += 1;
                    let request = json!({ "id": next, "method": method, "params": params });
                    if session.ws.send(WsMessage::text(request.to_string())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
    let _ = out
        .send(ViewEvent::Error("Browser connection closed.".into()))
        .await;
}

/// CDP commands for one viewer input (fire-and-forget).
fn input_commands(input: Input) -> Vec<(&'static str, Value)> {
    let mouse = |kind: &str, x: f64, y: f64, buttons: u8, clicks: u8| {
        json!({ "type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" && buttons == 0 { "none" } else { "left" },
                "buttons": buttons, "clickCount": clicks })
    };
    match input {
        Input::Move { x, y } => vec![("Input.dispatchMouseEvent", mouse("mouseMoved", x, y, 0, 0))],
        Input::Press { x, y } => vec![(
            "Input.dispatchMouseEvent",
            mouse("mousePressed", x, y, 1, 1),
        )],
        Input::Release { x, y } => {
            vec![(
                "Input.dispatchMouseEvent",
                mouse("mouseReleased", x, y, 0, 1),
            )]
        }
        Input::Scroll { x, y, dy } => vec![(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": dy }),
        )],
        Input::Text(text) => vec![("Input.insertText", json!({ "text": text }))],
        Input::Key(key) => {
            let (key, code, vk) = key_codes(key);
            let mut down =
                json!({ "type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk });
            if key == "Enter" {
                down["text"] = json!("\r");
            }
            vec![
                ("Input.dispatchKeyEvent", down),
                (
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk }),
                ),
            ]
        }
        Input::Navigate(url) => vec![("Page.navigate", json!({ "url": url }))],
        Input::Back => vec![(
            "Runtime.evaluate",
            json!({ "expression": "history.back()" }),
        )],
        Input::Reload => vec![("Page.reload", json!({}))],
    }
}

/// Normalizes what the user typed in the viewer's address bar.
pub fn normalize_url(input: &str) -> String {
    let input = input.trim();
    if input.contains("://") || input.starts_with("data:") || input.starts_with("about:") {
        input.to_owned()
    } else if input.contains('.') && !input.contains(' ') {
        format!("https://{input}")
    } else {
        format!("https://duckduckgo.com/?q={}", input.replace(' ', "+"))
    }
}

/// A tiny channel-backed stream (avoids depending on iced here). The worker is
/// spawned on first poll so it starts inside the executor's tokio runtime.
fn iced_stream<F, Fut>(f: F) -> impl futures::Stream<Item = ViewEvent>
where
    F: FnOnce(futures::channel::mpsc::Sender<ViewEvent>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    futures::stream::once(async move {
        let (tx, rx) = futures::channel::mpsc::channel(4);
        tokio::spawn(f(tx));
        rx
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_is_a_plain_desktop_chrome() {
        assert_eq!(
            parse_chrome_major("Chromium 158.0.8127.37").as_deref(),
            Some("158")
        );
        assert_eq!(parse_chrome_major("garbage"), None);
        let ua = desktop_user_agent("158");
        assert!(ua.contains("Chrome/158.0.0.0") && !ua.contains("Headless"));
    }

    #[test]
    fn blank_tabs_get_the_start_page_and_it_is_recognised() {
        assert!(is_blank("about:blank") && is_blank("") && is_blank("chrome://newtab/"));
        assert!(!is_blank("https://example.com"));
        assert!(is_start_page(START_PAGE_URL));
        assert!(!is_start_page("https://example.com"));
        // Every byte is URL-safe, so Chromium loads it as written.
        assert!(!START_PAGE_URL.contains(['#', '"', '\n']));
    }

    #[test]
    fn profiles_map_to_stable_local_containers() {
        let (name, port) = container_for(SHARED_PROFILE);
        assert_eq!((name.as_str(), port), ("notiz-computer-shared", 19222));
        let (a, pa) = container_for("6c1f0e1a-agent");
        assert_eq!(container_for("6c1f0e1a-agent"), (a.clone(), pa));
        assert!(a.starts_with("notiz-computer-") && pa > 19222 && pa < 19923);
    }

    #[test]
    fn refs_and_urls_are_normalized() {
        assert!(element("[12]").unwrap().contains("\"12\""));
        assert!(element("abc").is_err());
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(normalize_url("http://x.io/a"), "http://x.io/a");
        assert!(normalize_url("rust iced").starts_with("https://duckduckgo.com/?q=rust+iced"));
        assert_eq!(key_codes("Enter").2, 13);
    }

    #[test]
    fn viewer_inputs_become_cdp_commands() {
        let press = input_commands(Input::Press { x: 10.0, y: 20.0 });
        assert_eq!(press[0].0, "Input.dispatchMouseEvent");
        assert_eq!(press[0].1["type"], "mousePressed");
        assert_eq!(input_commands(Input::Key("enter")).len(), 2);
    }

    /// Needs Docker + the image: `NOTIZ_COMPUTER_DIR=/tmp/nc cargo test -p
    /// notiz-services computer::tests::live -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_open_read_and_stop() {
        let profile = "itest";
        // The start page renders (its clock script runs) in the real browser.
        ensure_running(profile).await.unwrap();
        navigate(profile, START_PAGE_URL).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut session = Session::open(profile).await.unwrap();
        // A navigation inside a disguised session (like the live viewer).
        session
            .call("Page.navigate", json!({ "url": START_PAGE_URL }))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let shown = session
            .eval("document.title + '|' + location.href.slice(0, 40) + '|' + (document.getElementById('t') || {}).textContent")
            .await
            .unwrap();
        let shown = shown.as_str().unwrap_or_default().to_owned();
        assert!(
            shown.starts_with("Notiz Computer|") && shown.contains(':'),
            "{shown}"
        );
        // No automation tells: desktop UA (no "Headless"), no webdriver flag,
        // plugins present, client hints say Chrome.
        let tells = session
            .eval(
                "JSON.stringify([navigator.userAgent, navigator.webdriver ?? null, \
                 navigator.plugins.length, !!window.chrome, \
                 (navigator.userAgentData?.brands || []).map(b => b.brand).join()])",
            )
            .await
            .unwrap();
        let tells = tells.as_str().unwrap_or_default().to_owned();
        assert!(!tells.contains("Headless"), "{tells}");
        assert!(
            tells.contains("X11; Linux x86_64") && tells.contains("Google Chrome"),
            "{tells}"
        );
        let parsed: (String, Option<bool>, u32, bool, String) =
            serde_json::from_str(&tells).unwrap();
        assert_eq!(
            (parsed.1, parsed.2 > 0, parsed.3),
            (None, true, true),
            "{tells}"
        );
        if let Ok(path) = std::env::var("NOTIZ_START_SHOT") {
            let shot = session
                .call("Page.captureScreenshot", json!({"format":"jpeg"}))
                .await
                .unwrap();
            std::fs::write(path, decode(shot["data"].as_str().unwrap()).unwrap()).unwrap();
        }
        drop(session);
        let page = run_tool(
            profile,
            ToolCall {
                tool: "browser_open".to_owned(),
                account: None,
                args: [("url".to_owned(), "example.com".to_owned())].into(),
            },
        )
        .await
        .unwrap();
        assert!(page.contains("Example Domain"), "{page}");
        assert!(page.contains("[1] link"), "{page}");
        assert!(!screenshot(profile).await.unwrap().is_empty());
        // The live view streams frames and accepts input.
        let mut view = Box::pin(screencast(profile.to_owned()));
        let Some(ViewEvent::Ready(tx)) = view.next().await else {
            panic!("no ready event");
        };
        tx.send(Input::Reload).unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = view.next().await {
                if let ViewEvent::Frame(bytes) = event {
                    return bytes;
                }
            }
            Vec::new()
        })
        .await
        .unwrap();
        assert_eq!(&frame[..2], &[0xFF, 0xD8]);
        drop(view);
        stop(profile).await.unwrap();
    }
}
