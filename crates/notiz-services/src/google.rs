//! Thin Gmail + Google Calendar REST calls used by agent tools (Phase 4).
//!
//! Each call mints a fresh access token from the stored refresh token via
//! [`crate::oauth::access_token`], then hits the Google REST API directly with
//! `reqwest`. Read calls return a compact, human-readable string that is fed
//! straight back to the model; write calls (send email, create event) are only
//! ever invoked from the app's *Approve* handler, never by the model directly.

use serde::Deserialize;
use uuid::Uuid;

use crate::agents::{AgentError, AgentResult, ToolCall};
use crate::oauth::{self, OAuthConfig};

const GMAIL_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const CALENDAR_BASE: &str = "https://www.googleapis.com/calendar/v3/calendars/primary";
const DRIVE_BASE: &str = "https://www.googleapis.com/drive/v3/files";

/// Runs any Gmail/Calendar tool call and returns a human-readable result that
/// is fed back to the model (for read tools) or shown as the outcome of an
/// approved write. The caller is responsible for the approval gate: write tools
/// must only reach here after the user approves.
pub async fn run_tool(
    config: OAuthConfig,
    account_id: Uuid,
    call: ToolCall,
) -> AgentResult<String> {
    let max = call.arg("max").parse::<usize>().unwrap_or(5);
    match call.tool.as_str() {
        "search_email" => search_email(&config, account_id, call.arg("query"), max).await,
        "read_email" => read_email(&config, account_id, call.arg("id")).await,
        "send_email" => {
            send_email(
                &config,
                account_id,
                call.arg("to"),
                call.arg("subject"),
                call.arg("body"),
            )
            .await
        }
        "list_events" => {
            let days_back = call.arg("days_back").parse::<i64>().unwrap_or(7);
            list_events(&config, account_id, max, days_back).await
        }
        "read_notes" => read_notes(&config, account_id, call.arg("doc_id")).await,
        "create_event" => {
            create_event(
                &config,
                account_id,
                call.arg("summary"),
                call.arg("start"),
                call.arg("end"),
            )
            .await
        }
        other => Err(AgentError::Config(format!("unknown tool: {other}"))),
    }
}

// --- Gmail -------------------------------------------------------------------

#[derive(Deserialize)]
struct MessageList {
    #[serde(default)]
    messages: Vec<MessageRef>,
}

#[derive(Deserialize)]
struct MessageRef {
    id: String,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    payload: Payload,
}

#[derive(Deserialize, Default)]
struct Payload {
    #[serde(default)]
    headers: Vec<Header>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

/// Lists recent emails (optionally filtered by `query`), returning a numbered
/// summary the model can read: sender, subject and snippet per message.
pub async fn search_email(
    config: &OAuthConfig,
    account_id: Uuid,
    query: &str,
    max: usize,
) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    let max = max.clamp(1, 20);
    let mut url = format!("{GMAIL_BASE}/messages?maxResults={max}");
    if !query.trim().is_empty() {
        url.push_str(&format!("&q={}", urlencode(query.trim())));
    }
    let list: MessageList = get_json(&client, &url, &token).await?;
    if list.messages.is_empty() {
        return Ok("No messages found.".to_owned());
    }
    let mut out = String::new();
    for (index, reference) in list.messages.iter().enumerate() {
        let message: Message = get_json(
            &client,
            &format!(
                "{GMAIL_BASE}/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date",
                reference.id
            ),
            &token,
        )
        .await?;
        let header = |name: &str| {
            message
                .payload
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(name))
                .map(|h| h.value.as_str())
                .unwrap_or("")
        };
        out.push_str(&format!(
            "{}. id={} | From: {} | Subject: {} | {}\n   {}\n",
            index + 1,
            reference.id,
            header("From"),
            header("Subject"),
            header("Date"),
            message.snippet.trim(),
        ));
    }
    Ok(out)
}

/// Reads a single message's metadata and snippet by id.
pub async fn read_email(config: &OAuthConfig, account_id: Uuid, id: &str) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    let message: Message = get_json(
        &client,
        &format!(
            "{GMAIL_BASE}/messages/{id}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Subject&metadataHeaders=Date"
        ),
        &token,
    )
    .await?;
    let header = |name: &str| {
        message
            .payload
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
            .unwrap_or("")
    };
    Ok(format!(
        "From: {}\nTo: {}\nDate: {}\nSubject: {}\n\n{}",
        header("From"),
        header("To"),
        header("Date"),
        header("Subject"),
        message.snippet.trim(),
    ))
}

/// Sends an email (write — only call after user approval). Returns a short
/// confirmation with the new message id.
pub async fn send_email(
    config: &OAuthConfig,
    account_id: Uuid,
    to: &str,
    subject: &str,
    body: &str,
) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    // Minimal RFC 822 message, base64url-encoded as Gmail requires.
    let raw = format!(
        "To: {to}\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}"
    );
    let payload = serde_json::json!({ "raw": base64url(raw.as_bytes()) });
    #[derive(Deserialize)]
    struct Sent {
        id: String,
    }
    let sent: Sent = post_json(
        &client,
        &format!("{GMAIL_BASE}/messages/send"),
        &token,
        payload,
    )
    .await?;
    Ok(format!("Email sent to {to} (id {}).", sent.id))
}

// --- Calendar ----------------------------------------------------------------

#[derive(Deserialize)]
struct EventList {
    #[serde(default)]
    items: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    start: EventTime,
    #[serde(default)]
    end: EventTime,
    /// Free-text notes on the invite — often where meeting notes / agendas live.
    #[serde(default)]
    description: String,
    #[serde(default)]
    location: String,
    /// Google Meet / Hangouts link, when the event is a video call.
    #[serde(default, rename = "hangoutLink")]
    hangout_link: String,
    /// Attached files (e.g. a linked "Meeting notes" Google Doc).
    #[serde(default)]
    attachments: Vec<Attachment>,
}

#[derive(Deserialize, Default)]
struct Attachment {
    #[serde(default)]
    title: String,
    #[serde(default, rename = "fileUrl")]
    file_url: String,
    #[serde(default, rename = "fileId")]
    file_id: String,
}

#[derive(Deserialize, Default)]
struct EventTime {
    #[serde(default, rename = "dateTime")]
    date_time: Option<String>,
    #[serde(default)]
    date: Option<String>,
}

impl EventTime {
    fn display(&self) -> String {
        self.date_time
            .clone()
            .or_else(|| self.date.clone())
            .unwrap_or_default()
    }
}

/// Lists upcoming events from now, ordered by start time.
pub async fn list_events(
    config: &OAuthConfig,
    account_id: Uuid,
    max: usize,
    days_back: i64,
) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    let max = max.clamp(1, 20);
    // Include recent past events (default a week back) so finished meetings —
    // and their attached notes — are reachable, not just the upcoming agenda.
    let days_back = days_back.clamp(0, 60);
    let time_min = (chrono::Utc::now() - chrono::Duration::days(days_back)).to_rfc3339();
    let url = format!(
        "{CALENDAR_BASE}/events?maxResults={max}&singleEvents=true&orderBy=startTime&timeMin={}",
        urlencode(&time_min)
    );
    let list: EventList = get_json(&client, &url, &token).await?;
    if list.items.is_empty() {
        return Ok("No events in that range.".to_owned());
    }
    let mut out = String::new();
    for (index, event) in list.items.iter().enumerate() {
        out.push_str(&format!(
            "{}. {} — {} → {}\n",
            index + 1,
            if event.summary.is_empty() {
                "(no title)"
            } else {
                &event.summary
            },
            event.start.display(),
            event.end.display(),
        ));
        if !event.location.is_empty() {
            out.push_str(&format!("   Location: {}\n", event.location));
        }
        if !event.hangout_link.is_empty() {
            out.push_str(&format!("   Meet: {}\n", event.hangout_link));
        }
        let notes = event.description.trim();
        if !notes.is_empty() {
            // Indent the invite's notes so multi-line agendas stay readable.
            out.push_str("   Notes:\n");
            for line in notes.lines() {
                out.push_str(&format!("     {line}\n"));
            }
        }
        for attachment in &event.attachments {
            let title = if attachment.title.is_empty() {
                "attachment"
            } else {
                &attachment.title
            };
            // Surface the file id so the agent can call `read_notes` to fetch the
            // linked Google Doc's text (e.g. "Meeting notes").
            if attachment.file_id.is_empty() {
                out.push_str(&format!(
                    "   Attachment: {title} — {}\n",
                    attachment.file_url
                ));
            } else {
                out.push_str(&format!(
                    "   Attachment: {title} — {} (doc_id: {})\n",
                    attachment.file_url, attachment.file_id
                ));
            }
        }
    }
    Ok(out)
}

/// Reads a meeting's attached Google Doc as plain text, exporting it via the
/// Drive API. `doc_id` is the attachment's `fileId` surfaced by `list_events`.
pub async fn read_notes(
    config: &OAuthConfig,
    account_id: Uuid,
    doc_id: &str,
) -> AgentResult<String> {
    if doc_id.trim().is_empty() {
        return Err(AgentError::Config("missing doc_id".to_owned()));
    }
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    // Export the Google Doc as plain text; Drive renders Docs → text for us.
    let url = format!(
        "{DRIVE_BASE}/{}/export?mimeType=text/plain",
        urlencode(doc_id.trim())
    );
    let text = get_text(&client, &url, &token).await?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok("(the document is empty)".to_owned());
    }
    // Keep the payload bounded so a huge doc doesn't blow up the context.
    const MAX: usize = 8000;
    if trimmed.len() > MAX {
        let mut end = MAX;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        return Ok(format!("{}\n…(truncated)", &trimmed[..end]));
    }
    Ok(trimmed.to_owned())
}

/// Creates a calendar event (write — only after approval). `start`/`end` are
/// RFC 3339 timestamps (e.g. `2026-11-05T15:00:00-03:00`).
pub async fn create_event(
    config: &OAuthConfig,
    account_id: Uuid,
    summary: &str,
    start: &str,
    end: &str,
) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = reqwest::Client::new();
    let payload = serde_json::json!({
        "summary": summary,
        "start": { "dateTime": start },
        "end": { "dateTime": end },
    });
    #[derive(Deserialize)]
    struct Created {
        #[serde(default, rename = "htmlLink")]
        html_link: String,
    }
    let created: Created =
        post_json(&client, &format!("{CALENDAR_BASE}/events"), &token, payload).await?;
    Ok(format!(
        "Event \"{summary}\" created. {}",
        created.html_link
    ))
}

// --- HTTP helpers ------------------------------------------------------------

async fn get_json<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    token: &str,
) -> AgentResult<T> {
    let response = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    decode(response).await
}

/// Fetches a URL and returns the raw body as text (for non-JSON responses like
/// a Drive plain-text export).
async fn get_text(client: &reqwest::Client, url: &str, token: &str) -> AgentResult<String> {
    let response = client
        .get(url)
        .bearer_auth(token)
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
    Ok(text)
}

async fn post_json<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: serde_json::Value,
) -> AgentResult<T> {
    let response = client
        .post(url)
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    decode(response).await
}

async fn decode<T: for<'de> Deserialize<'de>>(response: reqwest::Response) -> AgentResult<T> {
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

/// Percent-encodes a query value (mirrors `oauth::urlencode`, kept local to
/// avoid widening that module's API surface).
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

/// Base64url (no padding), as Gmail's `messages.send` expects for `raw`.
fn base64url(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_known_vectors() {
        // Standard RFC 4648 test vectors, base64url without padding.
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(b"foob"), "Zm9vYg");
        assert_eq!(base64url(b"fooba"), "Zm9vYmE");
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
        // The RFC822 blob must never contain '+' or '/'.
        let encoded = base64url(b"To: a@b\r\nSubject: hi>>\xff\xfe");
        assert!(!encoded.contains('+') && !encoded.contains('/'));
    }

    #[test]
    fn urlencode_escapes_spaces_and_reserved() {
        assert_eq!(
            urlencode("from:me after:2026/01/01"),
            "from%3Ame%20after%3A2026%2F01%2F01"
        );
    }
}
