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

/// Google calls must fail visibly instead of leaving an agent "running".
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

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
                &OutgoingEmail {
                    to: call.arg("to"),
                    cc: call.arg("cc"),
                    subject: call.arg("subject"),
                    body: call.arg("body"),
                    reply_to: call.arg("reply_to"),
                },
            )
            .await
        }
        "list_events" => {
            let days_back = call.arg("days_back").parse::<i64>().unwrap_or(7);
            list_events(&config, account_id, max, days_back, call.arg("query")).await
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
    #[serde(default, rename = "threadId")]
    thread_id: String,
    #[serde(default, rename = "internalDate")]
    internal_date: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    payload: Payload,
}

#[derive(Deserialize, Default)]
struct Payload {
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default, rename = "mimeType")]
    mime_type: String,
    #[serde(default)]
    body: PartBody,
    #[serde(default)]
    parts: Vec<Payload>,
}

/// A MIME part's body. Gmail puts the content in `data` (base64url) for leaf
/// parts; container parts (multipart/*) leave it empty and carry `parts`.
#[derive(Deserialize, Default)]
struct PartBody {
    #[serde(default)]
    data: String,
}

impl Payload {
    /// Walks the MIME tree and returns the best human-readable body: the first
    /// `text/plain` part if present, otherwise a tag-stripped `text/html` part.
    /// Returns an empty string when nothing decodable is found.
    fn best_text(&self) -> String {
        if let Some(text) = self.find_decoded("text/plain") {
            return text;
        }
        if let Some(html) = self.find_decoded("text/html") {
            return strip_html(&html);
        }
        String::new()
    }

    fn find_decoded(&self, mime: &str) -> Option<String> {
        if self.mime_type.eq_ignore_ascii_case(mime) && !self.body.data.is_empty() {
            let decoded = base64url_decode(&self.body.data);
            let text = String::from_utf8_lossy(&decoded).trim().to_owned();
            if !text.is_empty() {
                return Some(text);
            }
        }
        for part in &self.parts {
            if let Some(found) = part.find_decoded(mime) {
                return Some(found);
            }
        }
        None
    }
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
    let client = http_client();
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
    if !out.is_empty() {
        // The model tends to answer from these teasers; remind it in-band.
        out.push_str(
            "\n(Previews only, cut mid-sentence. Call read_email{id} to read an email in full \
             before summarizing or quoting it.)\n",
        );
    }
    Ok(out)
}

/// Opens the newest threaded reply among recent sender matches.
pub async fn latest_email_reply(
    config: &OAuthConfig,
    account_id: Uuid,
    query: &str,
) -> AgentResult<Option<(String, String)>> {
    use futures::{StreamExt, TryStreamExt};

    let token = oauth::access_token(config, account_id).await?;
    let client = http_client();
    let list: MessageList = get_json(
        &client,
        &format!("{GMAIL_BASE}/messages?maxResults=10&q={}", urlencode(query)),
        &token,
    )
    .await?;
    let candidates: Vec<_> = futures::stream::iter(list.messages)
        .map(|reference| {
            let (client, token) = (&client, &token);
            async move {
                let message: Message = get_json(
                    client,
                    &format!("{GMAIL_BASE}/messages/{}?format=metadata&metadataHeaders=In-Reply-To&metadataHeaders=References", reference.id),
                    token,
                )
                .await?;
                Ok::<_, AgentError>((reference.id, message))
            }
        })
        .buffered(5)
        .try_collect()
        .await?;
    let Some((id, _)) = newest_threaded_reply(candidates) else {
        return Ok(None);
    };
    let body = fetch_email(&client, &token, &id, EmailBody::ReplyOnly).await?;
    Ok(Some((id, body)))
}

/// Drops the quoted conversation in common top-posted replies without treating
/// inline quotes (or ordinary text containing "wrote:") as the end of the reply.
fn trim_quoted_reply(body: &str) -> &str {
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let marker = line.trim().to_ascii_lowercase();
        if matches!(
            marker.as_str(),
            "-----original message-----" | "-----mensagem original-----"
        ) || (marker.starts_with("on ") && marker.ends_with(" wrote:"))
            || (marker.starts_with("em ") && marker.ends_with(" escreveu:"))
        {
            return body[..offset].trim_end();
        }
        offset += line.len();
    }

    // Some clients send just a trailing `>` block, with no attribution line.
    let mut end = body.len();
    for line in body.split_inclusive('\n').rev() {
        if line.trim().is_empty() || line.trim_start().starts_with('>') {
            end -= line.len();
        } else {
            break;
        }
    }
    body[..end].trim_end()
}

fn newest_threaded_reply(candidates: Vec<(String, Message)>) -> Option<(String, Message)> {
    candidates
        .into_iter()
        .filter(|(_, message)| {
            message.payload.headers.iter().any(|header| {
                !header.value.trim().is_empty()
                    && (header.name.eq_ignore_ascii_case("In-Reply-To")
                        || header.name.eq_ignore_ascii_case("References"))
            })
        })
        .max_by_key(|(_, message)| message.internal_date.parse::<i64>().unwrap_or_default())
}

/// Reads a single message by id: headers plus the full decoded body. Gmail's
/// `snippet` is only a ~200-char teaser cut mid-sentence, so we fetch
/// `format=full` and decode the actual MIME body (plain text preferred, HTML
/// stripped as a fallback), bounded so a huge email can't blow up the context.
pub async fn read_email(config: &OAuthConfig, account_id: Uuid, id: &str) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    fetch_email(&http_client(), &token, id, EmailBody::Full).await
}

#[derive(Clone, Copy)]
enum EmailBody {
    Full,
    ReplyOnly,
}

async fn fetch_email(
    client: &reqwest::Client,
    token: &str,
    id: &str,
    view: EmailBody,
) -> AgentResult<String> {
    let message: Message = get_json(
        client,
        &format!("{GMAIL_BASE}/messages/{id}?format=full"),
        token,
    )
    .await?;
    Ok(format_email(id, &message, view))
}

fn format_email(id: &str, message: &Message, view: EmailBody) -> String {
    let header = |name: &str| {
        message
            .payload
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
            .unwrap_or("")
    };
    // Prefer the decoded body; fall back to the snippet only if nothing decodes.
    let mut body = message.payload.best_text();
    if body.is_empty() {
        body = message.snippet.trim().to_owned();
    }
    if matches!(view, EmailBody::ReplyOnly) {
        body = trim_quoted_reply(&body).to_owned();
    }
    // Keep the payload bounded so a huge email doesn't blow up the context.
    const MAX: usize = 8000;
    if body.len() > MAX {
        let mut end = MAX;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body = format!("{}\n…(truncated)", &body[..end]);
    }
    format!(
        "Id: {id}\nFrom: {}\nTo: {}\nCc: {}\nDate: {}\nSubject: {}\n\n{}",
        header("From"),
        header("To"),
        header("Cc"),
        header("Date"),
        header("Subject"),
        body,
    )
}

/// An outgoing email. `reply_to` is the Gmail id of the message being answered:
/// the send is threaded under it (threadId + In-Reply-To/References), and an
/// empty `to`/`subject` falls back to the original's sender / "Re: subject".
pub struct OutgoingEmail<'a> {
    pub to: &'a str,
    pub cc: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    pub reply_to: &'a str,
}

/// Headers of the message being replied to, for threading.
pub struct ReplyContext {
    pub thread_id: String,
    pub message_id: String,
    pub references: String,
    pub from: String,
    pub reply_to: String,
    pub subject: String,
}

/// Fetches the threading headers of a message (cheap `format=metadata`).
pub async fn reply_context(
    config: &OAuthConfig,
    account_id: Uuid,
    id: &str,
) -> AgentResult<ReplyContext> {
    let token = oauth::access_token(config, account_id).await?;
    let client = http_client();
    let message: Message = get_json(
        &client,
        &format!(
            "{GMAIL_BASE}/messages/{id}?format=metadata&metadataHeaders=Message-ID\
             &metadataHeaders=References&metadataHeaders=From&metadataHeaders=Reply-To\
             &metadataHeaders=Subject"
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
            .map(|h| h.value.trim().to_owned())
            .unwrap_or_default()
    };
    Ok(ReplyContext {
        thread_id: message.thread_id.clone(),
        message_id: header("Message-ID"),
        references: header("References"),
        from: header("From"),
        reply_to: header("Reply-To"),
        subject: header("Subject"),
    })
}

/// "Re: <subject>" unless it already starts with Re:.
pub fn reply_subject(subject: &str) -> String {
    let trimmed = subject.trim();
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("re:") {
        trimmed.to_owned()
    } else {
        format!("Re: {trimmed}")
    }
}

/// RFC 2047-encodes a header value when it isn't plain ASCII, so accented
/// subjects ("Reunião") arrive intact instead of mojibake.
fn encode_header(value: &str) -> String {
    if value.is_ascii() {
        value.to_owned()
    } else {
        format!("=?UTF-8?B?{}?=", base64_std(value.as_bytes()))
    }
}

/// Builds the RFC 822 message (CRLF line endings, UTF-8 body).
fn build_raw(
    email: &OutgoingEmail<'_>,
    to: &str,
    subject: &str,
    ctx: Option<&ReplyContext>,
) -> String {
    let clean = |s: &str| s.replace(['\r', '\n'], " ");
    let mut raw = format!("To: {}\r\n", clean(to));
    if !email.cc.trim().is_empty() {
        raw.push_str(&format!("Cc: {}\r\n", clean(email.cc)));
    }
    raw.push_str(&format!("Subject: {}\r\n", encode_header(&clean(subject))));
    if let Some(ctx) = ctx
        && !ctx.message_id.is_empty()
    {
        let references = if ctx.references.is_empty() {
            ctx.message_id.clone()
        } else {
            format!("{} {}", ctx.references, ctx.message_id)
        };
        raw.push_str(&format!("In-Reply-To: {}\r\n", clean(&ctx.message_id)));
        raw.push_str(&format!("References: {}\r\n", clean(&references)));
    }
    raw.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n");
    raw.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
    raw.push_str(&email.body.replace("\r\n", "\n").replace('\n', "\r\n"));
    raw
}

/// Sends an email (write — only call after user approval). Returns a short
/// confirmation with the new message id.
pub async fn send_email(
    config: &OAuthConfig,
    account_id: Uuid,
    email: &OutgoingEmail<'_>,
) -> AgentResult<String> {
    let ctx = if email.reply_to.trim().is_empty() {
        None
    } else {
        Some(reply_context(config, account_id, email.reply_to.trim()).await?)
    };
    let to = match (email.to.trim(), &ctx) {
        ("", Some(ctx)) if !ctx.reply_to.is_empty() => ctx.reply_to.clone(),
        ("", Some(ctx)) => ctx.from.clone(),
        (to, _) => to.to_owned(),
    };
    if to.is_empty() {
        return Err(AgentError::Config("send_email needs a recipient".into()));
    }
    let subject = match (email.subject.trim(), &ctx) {
        ("", Some(ctx)) => reply_subject(&ctx.subject),
        (subject, _) => subject.to_owned(),
    };
    let token = oauth::access_token(config, account_id).await?;
    let client = http_client();
    let raw = build_raw(email, &to, &subject, ctx.as_ref());
    let mut payload = serde_json::json!({ "raw": base64url(raw.as_bytes()) });
    if let Some(ctx) = &ctx
        && !ctx.thread_id.is_empty()
    {
        payload["threadId"] = serde_json::Value::String(ctx.thread_id.clone());
    }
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
    let threaded = if ctx.is_some() {
        " as a reply in the thread"
    } else {
        ""
    };
    Ok(format!("Email sent to {to}{threaded} (id {}).", sent.id))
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
    query: &str,
) -> AgentResult<String> {
    let token = oauth::access_token(config, account_id).await?;
    let client = http_client();
    let max = max.clamp(1, 20);
    // Include recent past events (default a week back) so finished meetings —
    // and their attached notes — are reachable, not just the upcoming agenda.
    let days_back = days_back.clamp(0, 60);
    let time_min = (chrono::Utc::now() - chrono::Duration::days(days_back)).to_rfc3339();
    let mut url = format!(
        "{CALENDAR_BASE}/events?maxResults={max}&singleEvents=true&orderBy=startTime&timeMin={}",
        urlencode(&time_min)
    );
    // Free-text filter (title, description, attendees) to find one past call.
    if !query.trim().is_empty() {
        url.push_str(&format!("&q={}", urlencode(query.trim())));
    }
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

/// `https://docs.google.com/document/d/<id>/edit…` or `…/file/d/<id>/…` → `<id>`.
fn doc_id_from(input: &str) -> String {
    let input = input.trim();
    let mut parts = input.split(['/', '?', '#']);
    while let Some(part) = parts.next() {
        if part == "d" {
            return parts.next().unwrap_or_default().to_owned();
        }
    }
    input.to_owned()
}

/// Reads a meeting's attached Google Doc as plain text, exporting it via the
/// Drive API. `doc_id` is the attachment's `fileId` surfaced by `list_events`.
pub async fn read_notes(
    config: &OAuthConfig,
    account_id: Uuid,
    doc_id: &str,
) -> AgentResult<String> {
    // Accept a pasted Docs/Drive URL as well as a bare file id.
    let doc_id = doc_id_from(doc_id);
    let doc_id = doc_id.as_str();
    if doc_id.is_empty() {
        return Err(AgentError::Config("missing doc_id".to_owned()));
    }
    let token = oauth::access_token(config, account_id).await?;
    let client = http_client();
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
    let client = http_client();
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

/// Standard base64 with padding (RFC 2047 encoded-words).
fn base64_std(input: &[u8]) -> String {
    let mut out = base64url(input).replace('-', "+").replace('_', "/");
    while !out.len().is_multiple_of(4) {
        out.push('=');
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

/// Decodes base64url (Gmail message bodies), tolerating missing padding and
/// embedded newlines. Invalid input yields whatever decoded cleanly.
fn base64url_decode(input: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in input.as_bytes() {
        let Some(v) = val(b) else { continue };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

/// Crudely turns an HTML email body into readable plain text: drops `<style>`/
/// `<script>` blocks, strips tags, and unescapes the few common entities. Good
/// enough for an agent to summarize; not a full HTML renderer.
fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Skip the content of <style>/<script> wholesale.
            let lower: String = html[i..(i + 8).min(html.len())].to_ascii_lowercase();
            let skip_tag = if lower.starts_with("<style") {
                Some("</style>")
            } else if lower.starts_with("<script") {
                Some("</script>")
            } else {
                None
            };
            if let Some(close) = skip_tag
                && let Some(rel) = html[i..].to_ascii_lowercase().find(close)
            {
                i += rel + close.len();
                continue;
            }
            // Otherwise skip just this tag; add a space so words don't fuse.
            if let Some(rel) = html[i..].find('>') {
                out.push(' ');
                i += rel + 1;
                continue;
            }
            break;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    // Collapse the runs of whitespace the tag-stripping leaves behind.
    let mut collapsed = String::with_capacity(out.len());
    let mut last_blank = false;
    for line in out.lines() {
        let trimmed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.is_empty() {
            if !last_blank {
                collapsed.push('\n');
            }
            last_blank = true;
        } else {
            collapsed.push_str(&trimmed);
            collapsed.push('\n');
            last_blank = false;
        }
    }
    collapsed.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_doc_id_is_read_from_docs_and_drive_urls() {
        assert_eq!(
            doc_id_from(
                "https://docs.google.com/document/d/12oyQb-9dF/edit?usp=meet_tnfm_calendar"
            ),
            "12oyQb-9dF"
        );
        assert_eq!(
            doc_id_from("https://drive.google.com/file/d/1qoSa9F/view"),
            "1qoSa9F"
        );
        assert_eq!(doc_id_from(" 12oyQb-9dF "), "12oyQb-9dF");
    }

    #[test]
    fn replies_are_threaded_with_cc_and_encoded_subjects() {
        let email = OutgoingEmail {
            to: "fabiano@gasmig.com.br",
            cc: "time@driva.io",
            subject: "",
            body: "Olá, Fabiano.\nObrigado!",
            reply_to: "abc",
        };
        let ctx = ReplyContext {
            thread_id: "t1".into(),
            message_id: "<m2@gasmig>".into(),
            references: "<m1@gasmig>".into(),
            from: "Fabiano <fabiano@gasmig.com.br>".into(),
            reply_to: String::new(),
            subject: "Gasmig - Reunião".into(),
        };
        let subject = reply_subject(&ctx.subject);
        assert_eq!(subject, "Re: Gasmig - Reunião");
        assert_eq!(reply_subject("RE: x"), "RE: x");
        let raw = build_raw(&email, email.to, &subject, Some(&ctx));
        assert!(raw.contains("Cc: time@driva.io\r\n"));
        assert!(raw.contains("In-Reply-To: <m2@gasmig>\r\n"));
        assert!(raw.contains("References: <m1@gasmig> <m2@gasmig>\r\n"));
        assert!(raw.contains("Subject: =?UTF-8?B?"));
        assert!(raw.ends_with("Olá, Fabiano.\r\nObrigado!"));
        // A new email has no threading headers or Cc.
        let fresh = OutgoingEmail {
            cc: "",
            reply_to: "",
            ..email
        };
        let raw = build_raw(&fresh, fresh.to, "Hello", None);
        assert!(!raw.contains("In-Reply-To") && !raw.contains("Cc:"));
        assert!(raw.contains("Subject: Hello\r\n"));
        assert_eq!(base64_std(b"Re"), "UmU=");
    }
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

    #[test]
    fn base64url_decode_roundtrips_and_ignores_newlines_and_padding() {
        for vector in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            let encoded = base64url(vector.as_bytes());
            assert_eq!(base64url_decode(&encoded), vector.as_bytes());
        }
        // Gmail wraps data with newlines and may include '=' padding.
        let encoded = base64url(b"Hello, world!");
        let wrapped = format!("{}\n{}==", &encoded[..4], &encoded[4..]);
        assert_eq!(base64url_decode(&wrapped), b"Hello, world!");
    }

    #[test]
    fn latest_reply_body_drops_quoted_conversation() {
        let reply = "Atualização importante.\n> Uma citação comentada\nSegue a resposta.";
        let history = "On Thu, Nov 27, 2026 at 1:00 PM Someone wrote:\nMensagem anterior";
        let body = format!("{reply}\n\n{history}");
        let message = Message {
            thread_id: String::new(),
            internal_date: String::new(),
            snippet: String::new(),
            payload: Payload {
                mime_type: "text/plain".into(),
                body: PartBody {
                    data: base64url(body.as_bytes()),
                },
                ..Payload::default()
            },
        };
        let latest = format_email("abc", &message, EmailBody::ReplyOnly);
        assert_eq!(latest.split_once("\n\n").unwrap().1, reply);
        assert!(format_email("abc", &message, EmailBody::Full).ends_with(&body));

        let body =
            "Resposta curta.\r\n\r\nEm 27 de novembro, alguém escreveu:\r\nMensagem anterior";
        assert_eq!(trim_quoted_reply(body), "Resposta curta.");
        let body = "Resposta curta.\n\n-----Original Message-----\nFrom: someone@example.com";
        assert_eq!(trim_quoted_reply(body), "Resposta curta.");
        assert_eq!(
            trim_quoted_reply("Resposta curta.\n\n> Mensagem anterior\n"),
            "Resposta curta."
        );
    }

    #[test]
    fn best_text_prefers_plain_and_walks_multipart() {
        // multipart/alternative with an HTML and a plain part: plain wins, whole.
        let plain = base64url(b"Line one.\nLine two, not cut off.");
        let html = base64url(b"<p>ignored</p>");
        let payload = Payload {
            headers: vec![],
            mime_type: "multipart/alternative".into(),
            body: PartBody::default(),
            parts: vec![
                Payload {
                    headers: vec![],
                    mime_type: "text/html".into(),
                    body: PartBody { data: html },
                    parts: vec![],
                },
                Payload {
                    headers: vec![],
                    mime_type: "text/plain".into(),
                    body: PartBody { data: plain },
                    parts: vec![],
                },
            ],
        };
        assert_eq!(payload.best_text(), "Line one.\nLine two, not cut off.");
    }

    #[test]
    fn best_text_falls_back_to_stripped_html() {
        let html = base64url(b"<style>p{color:red}</style><p>Hi&nbsp;there</p><b>bold</b>");
        let payload = Payload {
            headers: vec![],
            mime_type: "text/html".into(),
            body: PartBody { data: html },
            parts: vec![],
        };
        let text = payload.best_text();
        assert!(text.contains("Hi there"), "got: {text:?}");
        assert!(text.contains("bold"));
        assert!(!text.contains("color:red"));
    }
}
