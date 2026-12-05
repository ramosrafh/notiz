//! OAuth 2.0 "installed app" (loopback) flow for plugin connections.
//!
//! Desktop apps can't keep a secret, so Google's recommended flow for a
//! "Desktop app" client is the loopback redirect: Notiz opens the system
//! browser at the consent screen, Google redirects back to a short-lived local
//! HTTP server on `http://127.0.0.1:<port>`, and we exchange the returned code
//! for tokens. We persist only the long-lived **refresh token** (in the OS
//! keyring, with a `chmod 600` file fallback); the short-lived access token is
//! minted on demand.
//!
//! Isolation: set `NOTIZ_OAUTH_DIR` to force the file store into a scratch
//! directory (used by tests and the smoke run so the real OS keyring is never
//! touched).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use directories::ProjectDirs;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::agents::{AgentError, AgentResult};

/// Everything the loopback flow needs: the client identity the user pasted from
/// Google Cloud plus the plugin's endpoints and scopes.
#[derive(Debug, Clone)]
pub struct OAuthConfig {
    pub client_id: String,
    pub client_secret: String,
    pub auth_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
}

/// The outcome of a successful connection: a stable account id, the discovered
/// label (email), and the refresh token (already persisted by [`connect`]).
#[derive(Debug, Clone)]
pub struct Connection {
    pub account_id: Uuid,
    pub label: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    #[serde(default)]
    email: Option<String>,
}

/// Runs the full loopback flow and persists the refresh token. Returns the new
/// account (caller appends it to the plugin state and saves the config).
///
/// Blocks on the user completing sign-in in their browser, with a generous
/// timeout so a cancelled flow doesn't hang forever.
pub async fn connect(config: OAuthConfig) -> AgentResult<Connection> {
    if config.client_id.trim().is_empty() || config.client_secret.trim().is_empty() {
        return Err(AgentError::Config(
            "add the OAuth client id and secret from Google Cloud first".to_owned(),
        ));
    }

    // Bind a loopback port first so we can build the exact redirect URI.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(AgentError::Io)?;
    let port = listener.local_addr().map_err(AgentError::Io)?.port();
    let redirect = format!("http://127.0.0.1:{port}");

    // CSRF guard: the redirect must echo this back.
    let state = Uuid::new_v4().to_string();

    // Always request identity scopes so we can label the account by email.
    let mut scopes = config.scopes.clone();
    for extra in ["openid", "email"] {
        if !scopes.iter().any(|s| s == extra) {
            scopes.push(extra.to_owned());
        }
    }
    let scope = scopes.join(" ");

    let auth_url = format!(
        "{base}?client_id={client}&redirect_uri={redirect}&response_type=code\
         &scope={scope}&access_type=offline&prompt=consent&state={state}",
        base = config.auth_url,
        client = urlencode(&config.client_id),
        redirect = urlencode(&redirect),
        scope = urlencode(&scope),
        state = urlencode(&state),
    );

    open_browser(&auth_url);

    // Wait for Google to redirect back with the authorization code.
    let code = tokio::time::timeout(Duration::from_secs(300), accept_code(listener, &state))
        .await
        .map_err(|_| AgentError::Config("sign-in timed out; please try again".to_owned()))??;

    // Exchange the code for tokens.
    let client = reqwest::Client::new();
    let body = form_body(&[
        ("code", code.as_str()),
        ("client_id", config.client_id.trim()),
        ("client_secret", config.client_secret.trim()),
        ("redirect_uri", redirect.as_str()),
        ("grant_type", "authorization_code"),
    ]);
    let token: TokenResponse = post_form(&client, &config.token_url, body).await?;

    let refresh = token.refresh_token.ok_or_else(|| {
        AgentError::Config(
            "Google did not return a refresh token; remove the app under your Google Account \
             permissions and connect again"
                .to_owned(),
        )
    })?;

    // Discover the email for a friendly label (best-effort).
    let label = fetch_email(&client, &token.access_token)
        .await
        .unwrap_or_else(|| "connected account".to_owned());

    let account_id = Uuid::new_v4();
    store_refresh_token(account_id, &refresh)?;

    Ok(Connection { account_id, label })
}

/// Exchanges a stored refresh token for a fresh access token (used by tools).
pub async fn access_token(config: &OAuthConfig, account_id: Uuid) -> AgentResult<String> {
    let refresh = load_refresh_token(account_id)?
        .ok_or_else(|| AgentError::Config("account is not connected".to_owned()))?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let body = form_body(&[
        ("refresh_token", refresh.as_str()),
        ("client_id", config.client_id.trim()),
        ("client_secret", config.client_secret.trim()),
        ("grant_type", "refresh_token"),
    ]);
    let token: TokenResponse = post_form(&client, &config.token_url, body).await?;
    Ok(token.access_token)
}

/// Accepts a single HTTP request on the loopback socket and returns the `code`
/// query parameter, validating `state`.
async fn accept_code(listener: TcpListener, expected_state: &str) -> AgentResult<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(AgentError::Io)?;
        let mut buffer = [0u8; 2048];
        let read = stream.read(&mut buffer).await.map_err(AgentError::Io)?;
        let request = String::from_utf8_lossy(&buffer[..read]);
        let Some(target) = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
        else {
            continue;
        };

        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let mut code = None;
        let mut state_ok = false;
        let mut error = None;
        for (key, value) in parse_query(query) {
            match key.as_str() {
                "code" => code = Some(value),
                "state" => state_ok = value == expected_state,
                "error" => error = Some(value),
                _ => {}
            }
        }

        let (status, message) = if error.is_some() {
            ("400 Bad Request", "Sign-in failed. You can close this tab.")
        } else if code.is_some() && state_ok {
            ("200 OK", "Notiz is connected. You can close this tab.")
        } else {
            (
                "400 Bad Request",
                "Invalid response. You can close this tab.",
            )
        };
        let body = format!(
            "<!doctype html><html><body style=\"font-family:sans-serif;padding:3rem;\
             text-align:center\"><h2>{message}</h2></body></html>"
        );
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {len}\r\nConnection: close\r\n\r\n{body}",
            len = body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;

        if let Some(error) = error {
            return Err(AgentError::Config(format!("Google returned: {error}")));
        }
        if let Some(code) = code {
            if state_ok {
                return Ok(code);
            }
            return Err(AgentError::Config(
                "state mismatch (possible CSRF)".to_owned(),
            ));
        }
        // Ignore unrelated requests (e.g. favicon) and keep waiting.
    }
}

async fn fetch_email(client: &reqwest::Client, access_token: &str) -> Option<String> {
    let info: UserInfo = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    info.email
}

/// Opens a URL or local file with the desktop default handler.
pub fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program).arg(url).spawn();
}

// --- token storage (durable chmod 600 file, with keyring legacy migration) ---
//
// The refresh token is kept in a `chmod 600` file under the config dir. We used
// to store it in the Secret Service (gnome-keyring) first, but that proved
// fragile: when the keyring is locked, not yet unlocked, or only offers a
// volatile session collection at the moment we write, `set_password` does not
// persist durably — so the token silently vanishes and the account reports as
// "disconnected" on the next launch. A plain file is immune to all of that
// (the approach gcloud/gh take). Any token found in the old keyring entry is
// migrated to the file on first read.

const KEYRING_SERVICE: &str = "dev.notiz.Notiz.oauth";

fn store_refresh_token(account_id: Uuid, token: &str) -> AgentResult<()> {
    write_token_file(&active_store_dir()?, account_id, token)
}

fn load_refresh_token(account_id: Uuid) -> AgentResult<Option<String>> {
    let dir = active_store_dir()?;
    if let Some(token) = read_token_file(&dir, account_id)? {
        return Ok(Some(token));
    }
    // Migrate a token left behind in the legacy keyring entry (skipped when a
    // scratch override is active, so tests/smoke never touch the real keyring).
    if file_store_dir().is_none()
        && let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &account_id.to_string())
        && let Ok(token) = entry.get_password()
    {
        // Persist to the durable store so we never depend on the keyring again.
        let _ = write_token_file(&dir, account_id, &token);
        return Ok(Some(token));
    }
    Ok(None)
}

/// Removes a stored refresh token (best-effort; used on disconnect).
pub fn forget_refresh_token(account_id: Uuid) {
    if let Ok(dir) = active_store_dir() {
        let _ = std::fs::remove_file(token_file(&dir, account_id));
    }
    // Also clear any legacy keyring entry so a disconnect is complete.
    if file_store_dir().is_none()
        && let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &account_id.to_string())
    {
        let _ = entry.delete_credential();
    }
}

/// Stores a bare API key (ClickUp and other `AuthKind::ApiKey` plugins) in the
/// same durable `chmod 600` file store used for refresh tokens, keyed by the
/// connected account's id. Reuses the token file so disconnect logic is shared.
pub fn store_api_key(account_id: Uuid, key: &str) -> AgentResult<()> {
    store_refresh_token(account_id, key.trim())
}

/// Loads a previously stored API key, or `None` when the account is not
/// connected.
pub fn load_api_key(account_id: Uuid) -> AgentResult<Option<String>> {
    load_refresh_token(account_id)
}

/// Scratch override for tests/smoke; when set, the keyring is bypassed.
fn file_store_dir() -> Option<PathBuf> {
    std::env::var_os("NOTIZ_OAUTH_DIR").map(PathBuf::from)
}

/// The directory tokens are read from and written to: the scratch override when
/// set, otherwise the per-user config dir.
fn active_store_dir() -> AgentResult<PathBuf> {
    match file_store_dir() {
        Some(dir) => Ok(dir),
        None => config_store_dir(),
    }
}

fn config_store_dir() -> AgentResult<PathBuf> {
    let project = ProjectDirs::from("dev", "notiz", "Notiz").ok_or(AgentError::ConfigDirectory)?;
    Ok(project.config_dir().join("oauth"))
}

fn token_file(dir: &Path, account_id: Uuid) -> PathBuf {
    dir.join(format!("{account_id}.token"))
}

fn write_token_file(dir: &Path, account_id: Uuid, token: &str) -> AgentResult<()> {
    std::fs::create_dir_all(dir)?;
    let path = token_file(dir, account_id);
    std::fs::write(&path, token)?;
    restrict_permissions(&path);
    Ok(())
}

fn read_token_file(dir: &Path, account_id: Uuid) -> AgentResult<Option<String>> {
    match std::fs::read_to_string(token_file(dir, account_id)) {
        Ok(token) => Ok(Some(token)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AgentError::Io(error)),
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

// --- tiny URL helpers (avoid pulling in a URL crate) -------------------------

/// Encodes form pairs as `application/x-www-form-urlencoded`.
fn form_body(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// POSTs a urlencoded form body and deserializes the JSON response.
async fn post_form<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    body: String,
) -> AgentResult<T> {
    let response = client
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    if !status.is_success() {
        return Err(AgentError::Api {
            status: status.as_u16(),
            body: text,
        });
    }
    serde_json::from_str(&text).map_err(|_| AgentError::MalformedResponse)
}

/// Percent-encodes everything that isn't an unreserved URL character.
fn urlencode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn urldecode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (urldecode(key), urldecode(value)),
            None => (urldecode(pair), String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencode_escapes_reserved_characters() {
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
        assert_eq!(urlencode("safe-_.~"), "safe-_.~");
    }

    #[test]
    fn query_parsing_round_trips_encoded_values() {
        let parsed = parse_query("code=4%2Fabc&state=xy+z&error=");
        assert_eq!(parsed[0], ("code".to_owned(), "4/abc".to_owned()));
        assert_eq!(parsed[1], ("state".to_owned(), "xy z".to_owned()));
        assert_eq!(parsed[2], ("error".to_owned(), String::new()));
    }

    #[test]
    fn file_store_round_trips_and_forgets_under_override() {
        let dir = std::env::temp_dir().join(format!("notiz-oauth-{}", Uuid::new_v4()));
        // SAFETY: single-threaded test; sets a scoped env override.
        unsafe { std::env::set_var("NOTIZ_OAUTH_DIR", &dir) };
        let id = Uuid::new_v4();
        assert_eq!(load_refresh_token(id).unwrap(), None);
        store_refresh_token(id, "refresh-123").unwrap();
        assert_eq!(
            load_refresh_token(id).unwrap().as_deref(),
            Some("refresh-123")
        );
        forget_refresh_token(id);
        assert_eq!(load_refresh_token(id).unwrap(), None);
        unsafe { std::env::remove_var("NOTIZ_OAUTH_DIR") };
        std::fs::remove_dir_all(&dir).ok();
    }
}
