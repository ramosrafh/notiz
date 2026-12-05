//! Minimal agent/chat backend for Notiz.
//!
//! Notiz can talk to any OpenAI-compatible endpoint (the Driva gateway,
//! OpenRouter, x.ai/Grok, OpenAI itself, a local server, …). A [`Provider`]
//! stores the base URL plus how to read its API key; an [`Agent`] pins a
//! provider, a model, and a system prompt. Everything is persisted as plain
//! JSON next to Notiz's data directory so it survives restarts.

use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("could not determine the Notiz config directory")]
    ConfigDirectory,
    #[error("config file is corrupt: {0}")]
    Config(String),
    #[error("no API key: set {0} in the environment or paste a key in the agent settings")]
    MissingKey(String),
    #[error("network error: {0}")]
    Http(String),
    #[error("the model returned an error ({status}): {body}")]
    Api { status: u16, body: String },
    #[error("unexpected response from the model")]
    MalformedResponse,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type AgentResult<T> = std::result::Result<T, AgentError>;

/// How an agent reads its API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Credential {
    /// Read the key from an environment variable, e.g. `OPENAI_API_KEY`.
    Env { var: String },
    /// An inline key typed into the settings. Stored as-is in the local config.
    Inline { key: String },
    /// No authentication (local servers such as Ollama or llama.cpp).
    None,
}

impl Credential {
    /// Resolves the credential to a bearer token, or `None` when unauthenticated.
    pub fn resolve(&self) -> AgentResult<Option<String>> {
        match self {
            Credential::None => Ok(None),
            Credential::Inline { key } if !key.trim().is_empty() => Ok(Some(key.clone())),
            Credential::Inline { .. } => Ok(None),
            Credential::Env { var } => match std::env::var(var) {
                Ok(value) if !value.trim().is_empty() => Ok(Some(value)),
                _ => Err(AgentError::MissingKey(var.clone())),
            },
        }
    }
}

/// An OpenAI-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: Uuid,
    pub name: String,
    /// Base URL ending in `/v1` (e.g. `https://openrouter.ai/api/v1`).
    pub base_url: String,
    pub credential: Credential,
}

impl Provider {
    fn chat_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    fn models_url(&self) -> String {
        format!("{}/models", self.base_url.trim_end_matches('/'))
    }

    /// Whether this source points at a local server (loopback host). Only such
    /// endpoints expose Lemonade's `/unload` and keep a model resident in RAM,
    /// so the "unload" control is offered only for these.
    pub fn is_local(&self) -> bool {
        let host = self
            .base_url
            .split("://")
            .nth(1)
            .unwrap_or(&self.base_url)
            .split(['/', ':'])
            .next()
            .unwrap_or_default();
        matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
    }
}

/// A configured assistant: a provider + model + persona.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub id: Uuid,
    pub name: String,
    pub provider_id: Uuid,
    pub model: String,
    /// Free-form description of what this agent does. Injected at the top of
    /// every conversation as the system prompt.
    #[serde(default, alias = "system_prompt")]
    pub role: String,
    /// Face style seed ("0".."7"); empty falls back to the first style.
    #[serde(default)]
    pub icon: String,
    /// Accent color as "#RRGGBB"; empty means the app default indigo.
    #[serde(default)]
    pub color: String,
    /// When true, the agent's long-term memory file is injected into the
    /// system prompt and its chat history is persisted to the hidden vault.
    #[serde(default = "default_true")]
    pub memory_enabled: bool,
    /// Ids of the plugins this agent may use (see [`crate::plugins`]). Only
    /// plugins that are both enabled globally and listed here are offered to
    /// the model.
    #[serde(default)]
    pub enabled_plugins: Vec<String>,
    /// Optional team this agent belongs to (see [`AgentConfig::teams`]). `None`
    /// means the agent is ungrouped.
    #[serde(default)]
    pub team_id: Option<Uuid>,
    /// When true, this agent may delegate to its teammates with `@name …` and
    /// then synthesize their answers back to the user. Off by default so an
    /// agent only orchestrates others when you explicitly allow it.
    #[serde(default)]
    pub can_delegate: bool,
    /// Use a private Computer profile (own cookies/logins) instead of the
    /// shared one every agent sees.
    #[serde(default)]
    pub private_computer: bool,
}

/// A named group of agents, with one optional lead that can delegate to the
/// others. Teams are reorderable and manageable from Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: Uuid,
    pub name: String,
    /// The lead agent for this team, if any.
    #[serde(default)]
    pub lead: Option<Uuid>,
}

fn default_true() -> bool {
    true
}

/// A scheduled routine: a saved prompt the agent runs automatically, either on
/// a fixed interval (GrokBot-style) or at specific local times of day. Created
/// by the agent via the `schedule_routine` tool after the user approves, and
/// manageable from the agent's config panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub id: Uuid,
    pub agent_id: Uuid,
    /// Short human label for the routine, e.g. "Morning email digest".
    pub title: String,
    /// The prompt sent to the agent each time the routine fires.
    pub prompt: String,
    /// How often it runs, in minutes (e.g. 1440 = daily). Used only when
    /// `daily_hours` is empty; otherwise it is ignored in favour of fixed times.
    pub every_minutes: i64,
    /// Specific local hours of the day to run at, 0..=23 (e.g. [8, 12, 16, 18]).
    /// When non-empty this overrides `every_minutes`, so a routine can run at
    /// chosen times without also firing overnight.
    #[serde(default)]
    pub daily_hours: Vec<u32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Unix epoch seconds of the next scheduled run.
    pub next_run: i64,
}

impl Routine {
    /// Advances `next_run` to the next slot strictly after `now` (epoch secs),
    /// so a missed run doesn't fire repeatedly. Uses the daily-times schedule
    /// when `daily_hours` is set, otherwise steps by `every_minutes`.
    pub fn advance_past(&mut self, now: i64) {
        if self.next_run > now {
            return;
        }
        self.next_run = self.next_slot_after(now);
    }

    /// The next run time strictly after `now` (epoch secs), per this routine's
    /// schedule. Public so callers can also seed `next_run` on creation.
    pub fn next_slot_after(&self, now: i64) -> i64 {
        if !self.daily_hours.is_empty() {
            return next_daily_slot(&self.daily_hours, now);
        }
        let step = self.every_minutes.max(1) * 60;
        let anchor = if self.next_run == 0 {
            now
        } else {
            self.next_run
        };
        if anchor > now {
            return anchor;
        }
        let behind = now - anchor;
        let skips = behind / step + 1;
        anchor + skips * step
    }

    /// A short machine-and-human readable cadence description, used both in the
    /// tools prompt (so the model can update a routine) and as a fallback label.
    pub fn cadence_label(&self) -> String {
        if !self.daily_hours.is_empty() {
            let mut hours = self.daily_hours.clone();
            hours.sort_unstable();
            hours.dedup();
            let times: Vec<String> = hours.iter().map(|h| format!("{h:02}:00")).collect();
            format!("daily at {}", times.join(", "))
        } else {
            format!("every {} minute(s)", self.every_minutes)
        }
    }
}

/// The next epoch-second strictly after `now` whose local time lands on one of
/// `hours` (each 0..=23) at minute 0. Scans up to two local days so DST shifts
/// never leave it without an answer. Invalid/ambiguous local times are skipped.
fn next_daily_slot(hours: &[u32], now: i64) -> i64 {
    use chrono::{Local, TimeZone};
    let mut sorted: Vec<u32> = hours.iter().copied().filter(|h| *h < 24).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        // No valid hours: fall back to one day out so we never busy-loop.
        return now + 24 * 3600;
    }
    let now_local = Local.timestamp_opt(now, 0).single();
    let base = match now_local {
        Some(dt) => dt.date_naive(),
        None => return now + 3600,
    };
    for day_offset in 0..2 {
        let date = base + chrono::Duration::days(day_offset);
        for &hour in &sorted {
            let Some(naive) = date.and_hms_opt(hour, 0, 0) else {
                continue;
            };
            // Resolve the local wall-clock time to an instant (pick the earlier
            // on a DST fold; skip nonexistent spring-forward times).
            let Some(dt) = Local.from_local_datetime(&naive).earliest() else {
                continue;
            };
            let ts = dt.timestamp();
            if ts > now {
                return ts;
            }
        }
    }
    // Everything today/tomorrow was already past (shouldn't happen): a day out.
    now + 24 * 3600
}

/// The whole agents configuration, persisted as one JSON file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    #[serde(default)]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub agents: Vec<Agent>,
    /// Teams that group agents (optional; agents may be ungrouped).
    #[serde(default)]
    pub teams: Vec<Team>,
    /// The agent selected in the UI, if any.
    #[serde(default)]
    pub selected_agent: Option<Uuid>,
    /// The "lead" agent, shown large and used as the Agents icon. It may
    /// delegate to the others.
    #[serde(default)]
    pub primary_agent: Option<Uuid>,
    /// Saved state for optional integrations (Gmail, Calendar, …). Absent means
    /// the plugin is off. See [`crate::plugins`].
    #[serde(default)]
    pub plugins: Vec<crate::plugins::PluginState>,
    /// Scheduled routines created by agents and approved by the user.
    #[serde(default)]
    pub routines: Vec<Routine>,
    /// Voice-dictation settings (local Whisper/Lemonade endpoint). Optional;
    /// defaults point at a local Lemonade server.
    #[serde(default)]
    pub dictation: Dictation,
    /// Per-agent "read until" marker (unix seconds): replies newer than this
    /// show the agent as unread in the rail.
    #[serde(default)]
    pub read_until: std::collections::HashMap<Uuid, i64>,
}

/// Settings for voice dictation: record the mic, POST the audio to an
/// OpenAI-compatible `audio/transcriptions` endpoint, and put the text in the
/// composer. Defaults target a local Lemonade server running Whisper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dictation {
    /// Base URL of the transcription server, including the `/api/v1` (or `/v1`)
    /// prefix, e.g. `http://localhost:13305/api/v1`.
    pub base_url: String,
    /// Model name sent as the `model` form field, e.g. `Whisper-Large-v3-Turbo`.
    pub model: String,
    /// Whether a `POST /load` is issued before the first transcription (Lemonade
    /// loads models on demand).
    pub load_model: bool,
}

impl Default for Dictation {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:13305/api/v1".to_owned(),
            model: "Whisper-Large-v3-Turbo".to_owned(),
            load_model: true,
        }
    }
}

impl AgentConfig {
    /// Seeds a first-run config pointing at the Driva gateway, so the feature
    /// works out of the box on this machine while staying fully editable.
    pub fn with_defaults() -> Self {
        let provider = Provider {
            id: Uuid::new_v4(),
            name: "Driva".to_owned(),
            base_url: "http://ai-server.netbird.driva.io:8317/v1".to_owned(),
            credential: Credential::Env {
                var: "OPENAI_API_KEY".to_owned(),
            },
        };
        let agent = Agent {
            id: Uuid::new_v4(),
            name: "Assistant".to_owned(),
            provider_id: provider.id,
            model: "gpt-6.1-terra".to_owned(),
            role: "You are a concise, helpful note-taking assistant.".to_owned(),
            icon: String::new(),
            color: String::new(),
            memory_enabled: true,
            enabled_plugins: Vec::new(),
            team_id: None,
            can_delegate: false,
            private_computer: false,
        };
        Self {
            selected_agent: Some(agent.id),
            primary_agent: Some(agent.id),
            providers: vec![provider],
            agents: vec![agent],
            teams: Vec::new(),
            plugins: Vec::new(),
            routines: Vec::new(),
            dictation: Dictation::default(),
            read_until: Default::default(),
        }
    }

    pub fn provider(&self, id: Uuid) -> Option<&Provider> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    pub fn agent(&self, id: Uuid) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    pub fn team(&self, id: Uuid) -> Option<&Team> {
        self.teams.iter().find(|team| team.id == id)
    }

    /// Agents that belong to `team`, in their config order.
    pub fn team_members(&self, team: Uuid) -> Vec<&Agent> {
        self.agents
            .iter()
            .filter(|agent| agent.team_id == Some(team))
            .collect()
    }

    /// The routines owned by `agent`, in config order.
    pub fn routines_for(&self, agent: Uuid) -> Vec<&Routine> {
        self.routines
            .iter()
            .filter(|routine| routine.agent_id == agent)
            .collect()
    }

    /// The lead agent (explicit `primary_agent`, else the first one).
    pub fn primary(&self) -> Option<&Agent> {
        self.primary_agent
            .and_then(|id| self.agent(id))
            .or_else(|| self.agents.first())
    }

    /// Returns the saved state for a plugin, if the user has touched it.
    pub fn plugin(&self, id: &str) -> Option<&crate::plugins::PluginState> {
        self.plugins.iter().find(|state| state.id == id)
    }

    /// Returns the saved state for a plugin, creating a default entry when it
    /// doesn't exist yet so the caller can edit it in place.
    pub fn plugin_mut(&mut self, id: &str) -> &mut crate::plugins::PluginState {
        if let Some(index) = self.plugins.iter().position(|state| state.id == id) {
            &mut self.plugins[index]
        } else {
            self.plugins.push(crate::plugins::PluginState::new(id));
            self.plugins.last_mut().expect("just pushed")
        }
    }

    /// Plugin ids that are enabled globally *and* ready to use (connected when
    /// they need OAuth). Agents can only use a subset of these.
    pub fn ready_plugins(&self) -> Vec<String> {
        crate::plugins::builtin()
            .into_iter()
            .filter(|spec| {
                // The Computer is not a global plugin: each agent switches it on
                // in its own drawer, so it is always available to grant.
                spec.id == crate::plugins::COMPUTER_ID
                    || self
                        .plugin(&spec.id)
                        .is_some_and(|state| state.is_ready(spec))
            })
            .map(|spec| spec.id)
            .collect()
    }
}

/// A single chat message exchanged with the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Unix epoch seconds when the message was created. Optional for backward
    /// compatibility with histories written before timestamps existed; skipped
    /// from the API request (only `role`/`content` are sent to the model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    /// Token usage reported for this assistant turn, if the endpoint returned
    /// it. Local-only; never sent back to the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl ChatMessage {
    /// A message stamped with the current time.
    pub fn now(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            at: Some(chrono::Utc::now().timestamp()),
            usage: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

/// Reads and writes the agents config file under the Notiz config directory.
#[derive(Debug, Clone)]
pub struct AgentStore {
    path: PathBuf,
}

impl AgentStore {
    /// Opens the store at the default location (`<config>/agents.json`),
    /// honouring `NOTIZ_AGENTS_CONFIG` for tests and isolated runs.
    pub fn open_default() -> AgentResult<Self> {
        let path = if let Some(path) = std::env::var_os("NOTIZ_AGENTS_CONFIG") {
            PathBuf::from(path)
        } else {
            let project =
                ProjectDirs::from("dev", "notiz", "Notiz").ok_or(AgentError::ConfigDirectory)?;
            project.config_dir().join("agents.json")
        };
        Ok(Self { path })
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Loads the config, falling back to seeded defaults when absent.
    pub fn load(&self) -> AgentResult<AgentConfig> {
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => {
                serde_json::from_str(&raw).map_err(|error| AgentError::Config(error.to_string()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = AgentConfig::with_defaults();
                self.save(&config)?;
                Ok(config)
            }
            Err(error) => Err(AgentError::Io(error)),
        }
    }

    pub fn save(&self, config: &AgentConfig) -> AgentResult<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(config)
            .map_err(|error| AgentError::Config(error.to_string()))?;
        std::fs::write(&self.path, raw)?;
        Ok(())
    }
}

/// Builds an HTTP client with sane timeouts. Without these, a hung or
/// restarting local server (e.g. Lemonade) leaves a request pending forever,
/// which never clears the UI's `chat_sending` guard and silently freezes the
/// chat. A failed request becomes a reported error instead.
fn http_client(request_timeout: std::time::Duration) -> AgentResult<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(request_timeout)
        .build()
        .map_err(|error| AgentError::Http(error.to_string()))
}

/// Lists the model ids a provider advertises via `GET /v1/models`.
pub async fn list_models(provider: Provider) -> AgentResult<Vec<String>> {
    let client = http_client(std::time::Duration::from_secs(30))?;
    let mut request = client.get(provider.models_url());
    if let Some(token) = provider.credential.resolve()? {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    if !status.is_success() {
        return Err(AgentError::Api {
            status: status.as_u16(),
            body,
        });
    }
    let parsed: ModelList =
        serde_json::from_str(&body).map_err(|_| AgentError::MalformedResponse)?;
    let mut ids: Vec<String> = parsed.data.into_iter().map(|model| model.id).collect();
    ids.sort();
    Ok(ids)
}

/// Asks a local server (Lemonade/FastFlowLM) to unload its resident model and
/// free the RAM/VRAM it held. `POST /api/v1/unload` with no body; a 404 (older
/// servers) is treated as success since there is then nothing to unload.
pub async fn unload_model(provider: Provider) -> AgentResult<()> {
    let client = http_client(std::time::Duration::from_secs(30))?;
    let url = format!("{}/unload", provider.base_url.trim_end_matches('/'));
    let mut request = client.post(url);
    if let Some(token) = provider.credential.resolve()? {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    let status = response.status();
    if status.is_success() || status.as_u16() == 404 {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    Err(AgentError::Api {
        status: status.as_u16(),
        body,
    })
}

/// Sends a chat completion (non-streaming) and returns the assistant reply.
pub async fn complete(
    provider: Provider,
    model: String,
    messages: Vec<ChatMessage>,
) -> AgentResult<Completion> {
    // Generation on a local NPU can take a while; allow more than the metadata
    // calls but still bound it so a stuck backend never hangs the chat forever.
    let client = http_client(std::time::Duration::from_secs(180))?;
    // Only role/content go to the model — strip local-only fields like `at`.
    let wire: Vec<WireMessage> = messages
        .iter()
        .map(|message| WireMessage {
            role: message.role,
            content: &message.content,
        })
        .collect();
    let mut request = client.post(provider.chat_url()).json(&ChatRequest {
        model: &model,
        messages: &wire,
        stream: false,
        stream_options: None,
    });
    if let Some(token) = provider.credential.resolve()? {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    if !status.is_success() {
        return Err(AgentError::Api {
            status: status.as_u16(),
            body,
        });
    }
    let parsed: ChatResponse =
        serde_json::from_str(&body).map_err(|_| AgentError::MalformedResponse)?;
    let usage = parsed.usage.map(Usage::from);
    parsed
        .choices
        .into_iter()
        .next()
        .map(|choice| Completion {
            content: choice.message.content,
            usage,
        })
        .ok_or(AgentError::MalformedResponse)
}

const STREAM_IDLE_TIMEOUT_SECS: u64 = 35;

/// One event from a streaming completion. The UI appends every [`Delta`] to the
/// in-flight bubble, then applies the final [`Completion`] (text + usage) when
/// [`Done`] arrives. [`Failed`] mirrors the error `complete` would have returned.
///
/// [`Delta`]: StreamEvent::Delta
/// [`Done`]: StreamEvent::Done
/// [`Failed`]: StreamEvent::Failed
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A chunk of assistant text to append to the current reply.
    Delta(String),
    /// The stream finished cleanly; carries the full text and any usage totals.
    Done(Completion),
    /// The request or stream failed; carries a human-readable message.
    Failed(String),
}

/// Minimal shape of a streaming `chat.completion.chunk` SSE payload.
#[derive(Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
}

#[derive(Deserialize, Default)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
}

/// Streams a chat completion, yielding [`StreamEvent`]s as tokens arrive.
///
/// Both backends we target (the Driva gateway and local Lemonade/FastFlowLM)
/// speak the same OpenAI SSE dialect: `data: {json}` lines, a trailing
/// `data: [DONE]`, and the final chunk carrying `usage`. Lemonade also emits
/// `: ping` comment lines, which we skip. The accumulated text is returned in
/// the terminal [`Done`](StreamEvent::Done) so the caller can still run the
/// whole-reply checks (tool calls, `@teammate` handoffs) exactly as before.
pub fn complete_stream(
    provider: Provider,
    model: String,
    messages: Vec<ChatMessage>,
) -> impl futures::Stream<Item = StreamEvent> {
    let start = StreamState::Start(Box::new((provider, model, messages)));
    futures::stream::unfold(start, |state| async move {
        match state {
            StreamState::Start(boxed) => {
                let (provider, model, messages) = *boxed;
                match open_stream(provider, model, messages).await {
                    Ok(response) => {
                        let running = RunningStream {
                            response,
                            buffer: String::new(),
                            text: String::new(),
                            usage: None,
                        };
                        pump_stream(running).await
                    }
                    Err(error) => Some((StreamEvent::Failed(error.to_string()), StreamState::End)),
                }
            }
            StreamState::Running(running) => pump_stream(*running).await,
            StreamState::End => None,
        }
    })
}

enum StreamState {
    Start(Box<(Provider, String, Vec<ChatMessage>)>),
    Running(Box<RunningStream>),
    End,
}

struct RunningStream {
    response: reqwest::Response,
    /// Bytes received but not yet split into complete SSE lines.
    buffer: String,
    /// All assistant text seen so far (returned in the final `Done`).
    text: String,
    usage: Option<Usage>,
}

/// Opens the streaming request and validates the HTTP status before any chunk
/// is consumed, so auth/model errors surface as a single `Failed`.
async fn open_stream(
    provider: Provider,
    model: String,
    messages: Vec<ChatMessage>,
) -> AgentResult<reqwest::Response> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(STREAM_IDLE_TIMEOUT_SECS))
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|error| AgentError::Http(error.to_string()))?;
    let wire: Vec<WireMessage> = messages
        .iter()
        .map(|message| WireMessage {
            role: message.role,
            content: &message.content,
        })
        .collect();
    let mut request = client.post(provider.chat_url()).json(&ChatRequest {
        model: &model,
        messages: &wire,
        stream: true,
        stream_options: Some(StreamOptions {
            include_usage: true,
        }),
    });
    if let Some(token) = provider.credential.resolve()? {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|error| {
        AgentError::Http(stream_transport_error(
            &error,
            "waiting for response headers",
        ))
    })?;
    let status = response.status();
    if !status.is_success() {
        let body = tokio::time::timeout(std::time::Duration::from_secs(10), response.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        return Err(AgentError::Api {
            status: status.as_u16(),
            body: stream_rejection(&model, &body),
        });
    }
    Ok(response)
}

/// Turns a gateway rejection into an actionable message. A model the gateway
/// no longer serves is routed to a fallback without credentials
/// (`auth_not_found`), which otherwise reads like an outage.
fn stream_rejection(model: &str, body: &str) -> String {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(|message| message.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().chars().take(300).collect());
    let lower = message.to_lowercase();
    if lower.contains("auth_not_found")
        || lower.contains("model_not_found")
        || lower.contains("unknown model")
        || lower.contains("model not found")
    {
        format!(
            "the model “{model}” is not available on this source anymore — choose another model in the agent's Specs"
        )
    } else if message.is_empty() {
        "the provider rejected the streaming request".to_owned()
    } else {
        message
    }
}

fn stream_transport_error(error: &reqwest::Error, phase: &str) -> String {
    if error.is_connect() && error.is_timeout() {
        "connecting to the model provider timed out".to_owned()
    } else if error.is_connect() {
        "could not connect to the model provider".to_owned()
    } else if error.is_timeout() {
        format!("model request timed out while {phase}")
    } else {
        format!("connection to the model provider failed while {phase}")
    }
}

/// Owns the running stream, emitting the next user-visible event. It first
/// drains any complete SSE lines already buffered; failing that it reads more
/// bytes and retries. Keeps looping over keep-alive/comment frames so they
/// never surface as events. `running` is threaded by value — no placeholders.
async fn pump_stream(mut running: RunningStream) -> Option<(StreamEvent, StreamState)> {
    loop {
        // 1) Try to produce an event from whole lines already buffered.
        match drain_buffer(&mut running) {
            DrainResult::Delta(text) => {
                return Some((
                    StreamEvent::Delta(text),
                    StreamState::Running(Box::new(running)),
                ));
            }
            DrainResult::Done => {
                let completion = Completion {
                    content: std::mem::take(&mut running.text),
                    usage: running.usage,
                };
                return Some((StreamEvent::Done(completion), StreamState::End));
            }
            DrainResult::NeedMore => {}
        }
        // 2) No full event buffered; pull the next network chunk.
        match tokio::time::timeout(
            std::time::Duration::from_secs(STREAM_IDLE_TIMEOUT_SECS),
            running.response.chunk(),
        )
        .await
        {
            Ok(Ok(Some(bytes))) => running.buffer.push_str(&String::from_utf8_lossy(&bytes)),
            Ok(Ok(None)) => {
                // Connection ended without an explicit [DONE]; finish with what
                // we have so the caller still gets the text and usage.
                let completion = Completion {
                    content: std::mem::take(&mut running.text),
                    usage: running.usage,
                };
                return Some((StreamEvent::Done(completion), StreamState::End));
            }
            Ok(Err(error)) => {
                return Some((
                    StreamEvent::Failed(stream_transport_error(
                        &error,
                        "reading the response stream",
                    )),
                    StreamState::End,
                ));
            }
            Err(_) => {
                return Some((
                    StreamEvent::Failed(format!(
                        "model stream timed out after {STREAM_IDLE_TIMEOUT_SECS}s without data"
                    )),
                    StreamState::End,
                ));
            }
        }
    }
}

#[derive(Debug)]
enum DrainResult {
    /// Text to append was decoded from one or more buffered chunks.
    Delta(String),
    /// A terminal `[DONE]` line was seen.
    Done,
    /// Only a partial line remains; the caller should read more bytes.
    NeedMore,
}

/// Pops complete `\n`-terminated SSE lines out of the buffer, accumulating text
/// and usage. Coalesces consecutive content deltas into one returned chunk so
/// the UI advances in reasonable steps.
fn drain_buffer(running: &mut RunningStream) -> DrainResult {
    parse_sse_lines(&mut running.buffer, &mut running.text, &mut running.usage)
}

/// Pure SSE parsing used by [`drain_buffer`], split out so it can be tested
/// without a live `reqwest::Response`. Mutates `buffer` (consuming whole lines),
/// appends decoded content to `text`, and records the latest `usage`.
fn parse_sse_lines(
    buffer: &mut String,
    text: &mut String,
    usage: &mut Option<Usage>,
) -> DrainResult {
    let mut delta = String::new();
    while let Some(newline) = buffer.find('\n') {
        let line: String = buffer.drain(..=newline).collect();
        let line = line.trim_end_matches(['\r', '\n']).trim();
        // Blank separators and `:`-prefixed comments (Lemonade `: ping`) are skipped.
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if payload == "[DONE]" {
            if !delta.is_empty() {
                // Surface the pending text first; [DONE] is re-read next pass
                // (the buffer is empty, so the next chunk/EOF ends the stream).
                text.push_str(&delta);
                buffer.push_str("data: [DONE]\n");
                return DrainResult::Delta(delta);
            }
            return DrainResult::Done;
        }
        let Ok(chunk) = serde_json::from_str::<ChatChunk>(payload) else {
            continue;
        };
        if let Some(wire) = chunk.usage {
            *usage = Some(Usage::from(wire));
        }
        for choice in chunk.choices {
            if let Some(content) = choice.delta.content {
                delta.push_str(&content);
            }
        }
    }
    if !delta.is_empty() {
        text.push_str(&delta);
        DrainResult::Delta(delta)
    } else {
        DrainResult::NeedMore
    }
}

/// A model reply plus the token accounting the endpoint reported (if any).
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub content: String,
    pub usage: Option<Usage>,
}

/// Token counts for a single completion, as returned by an OpenAI-compatible
/// endpoint's `usage` object. Note a plain `/chat/completions` endpoint does
/// NOT expose subscription/plan quota — only per-call counts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
    /// Prompt tokens served from the provider's automatic prefix cache (billed
    /// at a discount). Sourced from `prompt_tokens_details.cached_tokens`; stays
    /// 0 on endpoints that don't report it.
    #[serde(default)]
    pub cached_tokens: u32,
    /// Decoding (generation) speed in tokens/second, when the endpoint reports
    /// it (e.g. local Lemonade/FastFlowLM). `None` on endpoints that don't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoding_tps: Option<f32>,
    /// Fraction of the model's KV context window occupied after this call, 0..1,
    /// when the endpoint reports it (local models do). Lets the UI show how much
    /// of the context window is used. `None` on endpoints that don't report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<f32>,
}

/// Captures `usage.prompt_tokens_details.cached_tokens` so [`Usage`] can flatten
/// it in. Only the cached-token count is of interest to us.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u32,
}

/// Mirrors the wire `usage` object, including the nested details the flat
/// [`Usage`] doesn't model directly, then folds `cached_tokens` up.
#[derive(Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    #[serde(default)]
    total_tokens: u32,
    #[serde(default)]
    prompt_tokens_details: PromptTokensDetails,
    /// Local backends (Lemonade/FastFlowLM) report generation speed here.
    #[serde(default)]
    decoding_speed_tps: Option<f32>,
    /// Local backends report KV occupancy as a percentage (0..100).
    #[serde(default)]
    kv_token_occupancy_rate_percentage: Option<f32>,
}

impl From<WireUsage> for Usage {
    fn from(wire: WireUsage) -> Self {
        Usage {
            prompt_tokens: wire.prompt_tokens,
            completion_tokens: wire.completion_tokens,
            total_tokens: wire.total_tokens,
            cached_tokens: wire.prompt_tokens_details.cached_tokens,
            decoding_tps: wire.decoding_speed_tps.filter(|v| *v > 0.0),
            context_used: wire
                .kv_token_occupancy_rate_percentage
                .map(|pct| (pct / 100.0).clamp(0.0, 1.0)),
        }
    }
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [WireMessage<'a>],
    stream: bool,
    // OpenAI-compatible endpoints (Driva, Lemonade) only emit the final
    // `usage` chunk during streaming when explicitly asked. Without this the
    // per-turn token accounting is never reported and the session badge stays
    // empty. Omitted entirely for non-streaming calls, where usage always
    // comes back on the body.
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

/// The exact shape the chat API expects (no local-only fields).
#[derive(Serialize)]
struct WireMessage<'a> {
    role: ChatRole,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Deserialize)]
struct ChatChoiceMessage {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct ModelList {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// A file an agent generated (reports, exports, screenshots…).
#[derive(Debug, Clone, PartialEq)]
pub struct AgentFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<chrono::DateTime<chrono::Utc>>,
}

/// Per-agent persistent memory, kept in a hidden vault folder so it never shows
/// up among the user's notes but still lives alongside them (and syncs with
/// whatever syncs the vault).
///
/// Layout: `<vault>/.agents/<agent-id>/`
///   - `memory.md`   — long-term memory, Markdown, user- and agent-editable
///   - `history.json` — complete chat transcript, independent of model context
#[derive(Debug, Clone)]
pub struct AgentMemoryStore {
    root: PathBuf,
}

impl AgentMemoryStore {
    /// Roots the memory under the given vault directory's hidden `.agents` folder.
    pub fn for_vault(vault: impl Into<PathBuf>) -> Self {
        Self {
            root: vault.into().join(".agents"),
        }
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn agent_dir(&self, agent: Uuid) -> PathBuf {
        self.root.join(agent.to_string())
    }

    fn memory_path(&self, agent: Uuid) -> PathBuf {
        self.agent_dir(agent).join("memory.md")
    }

    fn history_path(&self, agent: Uuid) -> PathBuf {
        self.agent_dir(agent).join("history.json")
    }

    /// Where the agent's generated files live (`<vault>/.agents/<id>/files`).
    pub fn files_dir(&self, agent: Uuid) -> PathBuf {
        self.agent_dir(agent).join("files")
    }

    /// The agent's generated files, newest first.
    pub fn list_files(&self, agent: Uuid) -> Vec<AgentFile> {
        let Ok(entries) = std::fs::read_dir(self.files_dir(agent)) else {
            return Vec::new();
        };
        let mut files: Vec<AgentFile> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let meta = entry.metadata().ok()?;
                meta.is_file().then(|| AgentFile {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: entry.path(),
                    size: meta.len(),
                    modified: meta
                        .modified()
                        .ok()
                        .map(chrono::DateTime::<chrono::Utc>::from),
                })
            })
            .collect();
        files.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
        files
    }

    /// Writes a generated file. The name is reduced to a single safe path
    /// component, so an agent can never write outside its files folder.
    pub fn save_file(&self, agent: Uuid, name: &str, content: &[u8]) -> AgentResult<PathBuf> {
        let name: String = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let name = name.trim().trim_start_matches('.').trim();
        if name.is_empty() {
            return Err(AgentError::Config("a file needs a name".to_owned()));
        }
        let dir = self.files_dir(agent);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(name);
        std::fs::write(&path, content)?;
        Ok(path)
    }

    /// Reads the long-term memory note (empty string when absent).
    pub fn load_memory(&self, agent: Uuid) -> String {
        std::fs::read_to_string(self.memory_path(agent)).unwrap_or_default()
    }

    pub fn save_memory(&self, agent: Uuid, memory: &str) -> AgentResult<()> {
        let dir = self.agent_dir(agent);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(self.memory_path(agent), memory)?;
        Ok(())
    }

    /// Loads the complete chat transcript (empty when absent or unreadable).
    pub fn load_history(&self, agent: Uuid) -> Vec<ChatMessage> {
        std::fs::read_to_string(self.history_path(agent))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Persists every turn. Model context budgets and UI pagination must never
    /// truncate the user's transcript.
    pub fn save_history(&self, agent: Uuid, history: &[ChatMessage]) -> AgentResult<()> {
        let dir = self.agent_dir(agent);
        std::fs::create_dir_all(&dir)?;
        let raw = serde_json::to_string_pretty(history)
            .map_err(|error| AgentError::Config(error.to_string()))?;
        std::fs::write(self.history_path(agent), raw)?;
        Ok(())
    }

    /// Deletes everything stored for an agent (used when the agent is removed).
    pub fn forget(&self, agent: Uuid) -> AgentResult<()> {
        let dir = self.agent_dir(agent);
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Builds the effective system prompt from an agent's role plus its long-term
/// memory, so the model is told what it does and what it has learned.
pub fn compose_system_prompt(role: &str, memory: &str) -> Option<ChatMessage> {
    compose_system_prompt_with_team(role, memory, &[])
}

/// Like [`compose_system_prompt`], but also tells the agent which teammates it
/// can delegate to by name, so a lead agent knows it can call the others.
pub fn compose_system_prompt_with_team(
    role: &str,
    memory: &str,
    teammates: &[String],
) -> Option<ChatMessage> {
    let role = role.trim();
    let memory = memory.trim();
    if role.is_empty() && memory.is_empty() && teammates.is_empty() {
        return None;
    }
    let mut content = String::new();
    if !role.is_empty() {
        content.push_str(role);
    }
    if !teammates.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(
            "# Team\nYou lead a team of agents and can delegate to them. When a request fits a \
             teammate better, reply with ONLY `@<name> <instruction>` as the whole message. \
             That teammate will run and its answer comes back to you as a `[teammate reply]`; \
             then write the final answer for the user yourself, folding in what the teammate \
             returned. Your teammates are: ",
        );
        content.push_str(&teammates.join(", "));
        content.push('.');
    }
    if !memory.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("# Memory\nThings you remember about this user and past work:\n");
        content.push_str(memory);
    }
    Some(ChatMessage {
        role: ChatRole::System,
        content,
        at: None,
        usage: None,
    })
}

/// If a reply opens with `@name …`, returns the teammate name and the
/// instruction to hand off. Matches names case-insensitively, allowing spaces
/// when the stored name has them (longest match wins).
pub fn parse_delegation(reply: &str, teammates: &[String]) -> Option<(String, String)> {
    let trimmed = reply.trim_start();
    let rest = trimmed.strip_prefix('@')?;
    let lower = rest.to_lowercase();
    let mut best: Option<&String> = None;
    for name in teammates {
        let name_lower = name.to_lowercase();
        if lower.starts_with(&name_lower) && best.is_none_or(|current| name.len() > current.len()) {
            best = Some(name);
        }
    }
    let name = best?;
    let instruction = rest[name.len()..].trim().to_owned();
    Some((name.clone(), instruction))
}

/// A tool invocation the model requested, parsed from its reply.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub tool: String,
    /// Which connected account to act on (email/label), if the model named one.
    pub account: Option<String>,
    /// Free-form string arguments (query, to, subject, body, start, end, …).
    pub args: std::collections::BTreeMap<String, String>,
}

impl ToolCall {
    pub fn arg(&self, key: &str) -> &str {
        self.args.get(key).map(String::as_str).unwrap_or("")
    }
    /// Record a recovered draft in the transcript just like a model tool call.
    pub fn to_json(&self) -> String {
        serde_json::json!({ "tool": self.tool, "account": self.account, "args": self.args })
            .to_string()
    }
}

/// Returns the first balanced `{...}` slice of `s`, which must start with `{`.
/// Tracks string literals and escapes so braces inside strings don't miscount.
/// Returns `None` if the braces never balance.
fn first_json_object(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// The short prose an agent wrote *before* a tool call ("Let me check your
/// inbox."), or `None` when the reply is not a tool call or has no lead-in.
/// The chat shows this line so the user sees progress while tools run.
pub fn tool_call_preamble(reply: &str) -> Option<&str> {
    parse_tool_call(reply)?;
    let cut = match (xml_tool_call_start(reply), reply.find('{')) {
        (Some(xml), Some(json)) => xml.min(json),
        (xml, json) => xml.or(json)?,
    };
    let before = &reply[..cut];
    let before = before.trim_end();
    // Drop an opening code fence the JSON was wrapped in.
    let before = before
        .strip_suffix("```json")
        .or_else(|| before.strip_suffix("```"))
        .unwrap_or(before)
        .trim();
    (!before.is_empty()).then_some(before)
}

/// The part of a still-streaming reply that is safe to show: everything
/// before a tool-call JSON object (or its code fence) has started arriving.
pub fn visible_stream_text(text: &str) -> &str {
    let is_prefix_or_start = |rest: &str, word: &str| {
        let rest = rest.trim_start();
        rest.is_empty() || rest.starts_with(word) || word.starts_with(rest)
    };
    for (pos, ch) in text.char_indices() {
        let rest = &text[pos + ch.len_utf8()..];
        let cut = match ch {
            '{' => is_prefix_or_start(rest, "\"tool\""),
            // Native XML tool syntax (or a still-arriving prefix of it).
            '<' => {
                ["invoke ", "function_calls>"]
                    .iter()
                    .any(|tag| rest.starts_with(tag) || (!rest.is_empty() && tag.starts_with(rest)))
                    || rest.is_empty()
            }
            '`' if text[pos..].starts_with("```") => {
                let raw = &text[pos + 3..];
                // Only a fence that opens a JSON block (```json / ```{), or
                // a still-incomplete "```js…" at the very end.
                match raw.strip_prefix("json") {
                    Some(after) => is_prefix_or_start(after, "{"),
                    None => {
                        raw.trim_start().starts_with('{') || {
                            !raw.is_empty() && "json".starts_with(raw)
                        }
                    }
                }
            }
            _ => false,
        };
        if cut {
            return &text[..pos];
        }
    }
    // Hold back a trailing partial fence ("`" or "``") that may still become
    // the ```json wrapping a tool call.
    let held = text.len() - text.trim_end_matches('`').len();
    if (1..3).contains(&held) {
        return &text[..text.len() - held];
    }
    text
}

/// Recovers the common human-readable email draft format emitted by a model
/// that missed the JSON tool protocol. This only creates a pending `send_email`
/// call; the UI still requires explicit approval before anything is sent.
pub fn parse_email_draft(reply: &str) -> Option<ToolCall> {
    // Keep indices tied to the original string; Unicode case folding can
    // change byte offsets. Only recognize fields at the start of a line.
    let mut remaining = reply;
    let mut before_subject = String::new();
    let subject = loop {
        let (line, rest) = remaining.split_once('\n')?;
        remaining = rest;
        let line = line.trim();
        if let Some((label, value)) = line.split_once(':')
            && matches!(
                label.trim_matches('*').to_ascii_lowercase().as_str(),
                "assunto" | "subject"
            )
        {
            break value.strip_prefix("**").unwrap_or(value).trim();
        }
        before_subject.push_str(line);
        before_subject.push('\n');
    };
    let recipient = draft_recipient(&before_subject)?;
    // Drop a leading "**Corpo:**" / "Body:" label; keep the text after it.
    let mut body = remaining.trim();
    if let Some((label, value)) = body.split_once(':')
        && matches!(
            label.trim_matches('*').to_ascii_lowercase().as_str(),
            "corpo" | "body" | "mensagem" | "message"
        )
    {
        body = value.strip_prefix("**").unwrap_or(value).trim();
    }
    if subject.is_empty() || body.is_empty() {
        return None;
    }
    Some(ToolCall {
        tool: "send_email".to_owned(),
        account: None,
        args: [
            ("to".to_owned(), recipient),
            ("subject".to_owned(), subject.to_owned()),
            ("body".to_owned(), body.to_owned()),
        ]
        .into_iter()
        .collect(),
    })
}

/// The recipient of a prose draft: an explicit `To:`/`Para:` line wins;
/// otherwise the single distinct address mentioned before the subject. Several
/// different addresses are ambiguous, so nothing is recovered. The user still
/// sees (and can edit) the recipient in the approval card before sending.
fn draft_recipient(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((label, value)) = line.split_once(':')
            && matches!(
                label.trim_matches('*').to_ascii_lowercase().as_str(),
                "to" | "para" | "recipient" | "destinatário"
            )
            && let Some(address) = valid_address(value)
        {
            return Some(address.to_owned());
        }
    }
    let mut found: Option<&str> = None;
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || "._%+-@".contains(c))) {
        let token = token.trim_matches('.');
        if let Some(address) = valid_address(token) {
            match found {
                Some(prev) if !prev.eq_ignore_ascii_case(address) => return None,
                _ => found = Some(address),
            }
        }
    }
    found.map(str::to_owned)
}

fn valid_address(value: &str) -> Option<&str> {
    let address = value
        .trim()
        .trim_matches(['*', '<', '>', '`', '"', '\''])
        .trim_end_matches(['.', ':']);
    let (local, domain) = address.split_once('@')?;
    (!local.is_empty()
        && local
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".!#$%&'+-/=?^_`{|}~".contains(&c))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        }))
    .then_some(address)
}

/// Parses a tool call from a model reply. The agent is instructed to answer
/// with a single JSON object `{"tool":..,"account":..,"args":{..}}` (optionally
/// fenced in ```json) when it wants to use a tool. Returns `None` for ordinary
/// prose so normal replies are untouched.
pub fn parse_tool_call(reply: &str) -> Option<ToolCall> {
    let trimmed = reply.trim();
    // Claude models sometimes fall back to their native XML tool syntax
    // (`<invoke name=".."><parameter name="..">..</parameter></invoke>`)
    // instead of the JSON protocol. Treat it as the same call.
    if let Some(call) = parse_xml_tool_call(trimmed) {
        return Some(call);
    }
    // Take the first balanced {...} object. Using the first complete object
    // (rather than first '{' to last '}') tolerates a model that duplicates the
    // JSON — a failure we've seen — where `{..}{..}` would otherwise be invalid.
    let start = trimmed.find('{')?;
    let candidate = first_json_object(&trimmed[start..])?;
    let value: serde_json::Value = serde_json::from_str(candidate).ok()?;
    let object = value.as_object()?;
    let tool = object.get("tool")?.as_str()?.trim().to_owned();
    if tool.is_empty() {
        return None;
    }
    let account = object
        .get("account")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .filter(|account| !account.is_empty());
    let mut args = std::collections::BTreeMap::new();
    if let Some(map) = object.get("args").and_then(|value| value.as_object()) {
        for (key, value) in map {
            let text = match value {
                serde_json::Value::String(string) => string.clone(),
                other => other.to_string(),
            };
            args.insert(key.clone(), text);
        }
    }
    Some(ToolCall {
        tool,
        account,
        args,
    })
}

/// Byte offset where an XML-style tool call starts (`<invoke` or a
/// `<function_calls>` wrapper), if the reply contains one.
fn xml_tool_call_start(reply: &str) -> Option<usize> {
    let invoke = reply.find("<invoke ")?;
    Some(reply[..invoke].rfind("<function_calls>").unwrap_or(invoke))
}

/// Parses the first `<invoke name="tool">…</invoke>` block. Only the first
/// call is used, mirroring the JSON path (models sometimes duplicate it).
fn parse_xml_tool_call(reply: &str) -> Option<ToolCall> {
    let start = reply.find("<invoke ")?;
    let block = &reply[start..];
    let block = &block[..block.find("</invoke>")?];
    let (open, mut body) = block.split_once('>')?;
    let tool = xml_attr(open, "name")?.trim().to_owned();
    if tool.is_empty() {
        return None;
    }
    let mut account = None;
    let mut args = std::collections::BTreeMap::new();
    while let Some(pos) = body.find("<parameter ") {
        let rest = &body[pos..];
        let (open, rest) = rest.split_once('>')?;
        let end = rest.find("</parameter>")?;
        let key = xml_attr(open, "name")?.to_owned();
        let value = xml_unescape(rest[..end].trim());
        if key == "account" {
            account = Some(value).filter(|value| !value.is_empty());
        } else {
            args.insert(key, value);
        }
        body = &rest[end + "</parameter>".len()..];
    }
    Some(ToolCall {
        tool,
        account,
        args,
    })
}

fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let rest = &tag[tag.find(&format!("{name}=\""))? + name.len() + 2..];
    Some(&rest[..rest.find('"')?])
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Builds the "# Tools" section injected into the system prompt, describing the
/// tools available to this agent and the JSON protocol to call them. `accounts`
/// are the connected account labels the model can target. `routines` are the
/// agent's existing scheduled routines as `(title, cadence)` where `cadence` is
/// a human description (e.g. "every 1440 minute(s)" or "daily at 08:00, 12:00"),
/// so the model can update one instead of creating a duplicate.
pub fn tools_prompt(
    tools: &[crate::plugins::ToolSpec],
    accounts: &[String],
    routines: &[(String, String)],
) -> Option<String> {
    let mut prompt = String::from(
        "# Tools\nYou can use tools. To call one, reply with a JSON object:\n\
         {\"tool\":\"<name>\",\"account\":\"<email, optional>\",\"args\":{ ... }}\n\
         You may put ONE short sentence in the user's language before the JSON telling them \
         what you are about to do (e.g. \"Vou procurar o último e-mail da Xverum.\"), and when \
         you chain several tools you may share a brief interim finding the same way. Nothing \
         after the JSON. Skip that sentence when running a [routine:] prompt. If you say you \
         will check or do something with a tool, include the actual tool call in that same reply. \
         A final text reply means the run is over; never imply work will continue after it.\n\
         After a tool runs you receive its result; then reply to the user in plain language. \
         Call a tool only when it is actually needed. When the user asks for data a tool below \
         can fetch (email, calendar, tasks, notes), CALL the tool — do not claim you lack \
         access or ask the user to paste the data. If a tool returns an error, report that \
         specific error, not a generic \"unavailable\".\n\
         Be decisive: pick the most likely interpretation and act on it instead of asking a \
         clarifying question. If a search comes back empty or off-target, retry with a broader \
         query before giving up (up to 3 attempts), then read the best match.\n\n\
         Available tools:\n",
    );
    for tool in tools {
        let gate = if tool.write {
            " (requires user approval)"
        } else {
            ""
        };
        prompt.push_str(&format!("- {}: {}{}\n", tool.name, tool.description, gate));
    }
    if tools.iter().any(|tool| tool.name == "send_email") {
        prompt.push_str(
            "send_email IS available in this conversation — never say the email action is \
             unavailable. For a request to send, reply to, or revise an email (including a test \
             email to the user), emit a send_email JSON call with the complete recipient, \
             subject, and body, not a draft in prose. The UI \
             shows an editable preview; nothing is sent until the user clicks Send. Do not claim \
             that the email was sent until a tool result confirms it.\n",
        );
    }
    if tools.iter().any(|tool| tool.name == "browser_open") {
        prompt.push_str(
            "You have a real web browser (the user's Computer; they can watch it live). Pages \
             come back as text plus numbered interactive elements [n]; act on them with \
             browser_click/browser_type using that number, and call browser_read again after \
             the page changes. It keeps the user's logins. If a page asks you to sign in, solve \
             a captcha or enter a code, stop and ask the user to take control and do it — never \
             ask for their password. Use browser_submit (approval) for any click that buys, \
             sends, posts, deletes or submits.\n",
        );
    }
    // Scheduling is always available: the app runs the saved prompt on an
    // interval. It is a write tool (the user approves before it is saved).
    prompt.push_str(
        "- schedule_routine: save a recurring task you will run automatically on a schedule \
         (requires user approval)\n",
    );
    // Generated files land in the agent's Files tab (runs immediately).
    prompt.push_str(
        "- save_file: save a file the user can open from your Files tab (reports, exports, \
         CSV, Markdown…). args: {name, content}. Use it only when the user wants a file.\n",
    );
    // Desktop notifications are always available and run immediately: the app
    // shows a system notification badged with this agent's face.
    prompt.push_str(
        "- notify: show a desktop notification to the user (runs immediately). \
         args: {title, message}. Use it to alert the user of something time-sensitive, or when \
         a routine finds something worth surfacing even if the app is in the background. \
         After calling notify, do NOT also write a chat message announcing that you notified \
         the user (no \"Notification sent\" / \"Notificação enviada\"). Either answer their \
         actual question, or — if the notification was the whole point — reply with exactly \
         [NO_UPDATE] so nothing extra shows in the chat.\n",
    );
    // Agenda/schedule alerts render as a highlighted card in the chat.
    prompt.push_str(
        "- When you surface a time-sensitive agenda or schedule change (a moved, added or \
         cancelled meeting), start that reply with a marker on the first line: [alert:new] for a newly added \
         meeting, [alert:cancel] for a cancelled one, [alert] for a moved or changed one; then a \
         short title, then optional detail lines (e.g. old time -> new time). The app renders these \
         replies as a coloured card. Use it only when you are reporting a calendar \
         change you just found in a tool result; never when the user asked for something else \
         (an email, a summary, a search) — answer that request directly instead.\n",
    );
    if !tools.is_empty() {
        prompt.push_str(
            "\nArgument hints: search_notes{query}, read_note{id or title}, list_notes{}, \
             create_note{title,body,folder,tags} (folder/tags optional; tags comma-separated), \
             append_note{id or title,text}, edit_note{id or title,body}, \
             replace_in_note{id or title,old,new,all} (token-cheap surgical edit: send only the \
             exact snippet to change; prefer this over edit_note for small changes), \
             set_tags{id or title,tags}. In a note's body, write [[Note Title]] to create a \
             graph link to another note (that is how connections/backlinks are formed); \
             use #tag-style words or the tags arg for tags. \
             remember{text,tags} (save a durable fact to shared memory; runs immediately — do \
             this when you learn something lasting or the user asks you to remember it), \
             recall{query,tag} (expand a memory from the index into its full text). \
             search_email{query,max} — query uses Gmail search syntax, results come newest \
             first. For \"the last email from X\" use just from:X (a name or domain, e.g. \
             from:xverum) and read the first result; do NOT put dates like 8/11 or words \
             translated from the user's language into the query (emails are often in English); \
             use after:YYYY/MM/DD before:YYYY/MM/DD for dates, to:me for mail addressed to the \
             user. search_email only returns short previews cut mid-sentence: before you \
             summarize, quote, or answer about what an email says, call read_email{id} with the \
             id from the results (one call per email that matters) — never answer from a \
             preview or say the full text is unavailable. If the user says \'full email\', \'complete \
             email\', \'corpo completo\' or asks to see the email, call read_email even if an earlier \
             answer claimed it was unavailable; use the best matching id from the latest search/read \
             result and do not answer until that tool returns. send_email{to,cc,subject,body,reply_to} \
             — to REPLY to an email, set reply_to to that email's id (from search_email/\
             read_email): it is sent inside the same Gmail thread; to/subject may then be left \
             empty (they default to the original sender and \"Re: <subject>\"). cc is optional. \
             Answer what the email actually says (questions, requests, tone), after reading it \
             in full. list_events{max,days_back,query} \
             (days_back looks that many days into the past, default 7, for finished meetings; \
             query filters by title or attendee, e.g. 'Kauan' — use it to find one call), \
             read_notes{doc_id} (reads a meeting's attached notes doc, e.g. 'Anotações do \
             Gemini'/'Notes by Gemini' — never the Recording; for a past call use \
             list_events with days_back, then read_notes; use the doc_id shown \
             by list_events), create_event{summary,start,end} (RFC3339 times). \
             list_spaces{} (ClickUp: lists workspaces/spaces/folders/lists with their ids — \
             call this first to discover a list_id or task_id), list_tasks{list_id,max} \
             (list_id may be a ClickUp URL like .../v/li/<id>; each task shows status, \
             assignees, tags and dates — filter those yourself to answer 'mine', a team \
             or a date; never say you lack access before calling it), \
             search_tasks{query,max}, read_task{task_id}, create_task{list_id,name,description}, \
             comment_task{task_id,text}.\n",
        );
        prompt.push_str(
            "When your answer draws on a note you read, cite it in your reply with a \
             [[Note Title]] wikilink so the user can click through to it.\n",
        );
    }
    prompt.push_str(
        "schedule_routine args: {title, prompt, every_minutes, daily_hours} — 'prompt' is the \
         instruction to run each time. Choose ONE cadence: either every_minutes for a fixed \
         interval (e.g. 1440 daily, 60 hourly), OR daily_hours as a list of local hours 0-23 to \
         run at specific times of day (e.g. [8,12,16,18] runs at 08:00, 12:00, 16:00 and 18:00 \
         and nothing overnight). Prefer daily_hours when the user names clock times. To change \
         an existing routine (its cadence or instruction), call schedule_routine again with the \
         SAME title — it updates that routine instead of creating a new one. Only use a new \
         title for a genuinely new routine.\n",
    );
    if !routines.is_empty() {
        prompt.push_str("Existing routines (reuse the exact title to update one):\n");
        for (title, cadence) in routines {
            prompt.push_str(&format!("- \"{title}\" {cadence}\n"));
        }
    }
    if !accounts.is_empty() {
        prompt.push_str(&format!("Connected accounts: {}.\n", accounts.join(", ")));
    }
    Some(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_tool_calls_parse_like_json_and_stay_hidden() {
        let call = "<invoke name=\"search_email\">\n<parameter name=\"account\">rafael@driva.com.br</parameter>\n<parameter name=\"query\">from:coresignal.com &amp; x</parameter>\n<parameter name=\"max\">30</parameter>\n</invoke>";
        let reply = format!("Vou buscar os e-mails.\n\n{call}\n\n{call}");
        let parsed = parse_tool_call(&reply).expect("xml call");
        assert_eq!(parsed.tool, "search_email");
        assert_eq!(parsed.account.as_deref(), Some("rafael@driva.com.br"));
        assert_eq!(parsed.arg("query"), "from:coresignal.com & x");
        assert_eq!(parsed.arg("max"), "30");
        assert_eq!(tool_call_preamble(&reply), Some("Vou buscar os e-mails."));
        assert_eq!(
            visible_stream_text("Vou buscar.\n<inv").trim(),
            "Vou buscar."
        );
        assert_eq!(visible_stream_text("a < b"), "a < b");
    }

    #[test]
    fn stream_rejection_explains_unavailable_models() {
        let body = r#"{"error":{"message":"auth_not_found: no auth candidates (providers=codex, model=recife/x)"}}"#;
        let message = stream_rejection("americana/claude-sonnet-5-5", body);
        assert!(message.contains("americana/claude-sonnet-5-5"));
        assert!(message.contains("not available"));
        assert_eq!(
            stream_rejection("m", r#"{"error":{"message":"rate limited"}}"#),
            "rate limited"
        );
        assert_eq!(
            stream_rejection("m", ""),
            "the provider rejected the streaming request"
        );
    }

    #[test]
    fn sse_parser_skips_ping_comments_and_coalesces_deltas() {
        // Lemonade emits a `: ping` comment line before data; the parser must
        // ignore it and merge consecutive content deltas into one chunk.
        let mut buffer = String::from(
            ": ping\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n",
        );
        let mut text = String::new();
        let mut usage = None;
        match parse_sse_lines(&mut buffer, &mut text, &mut usage) {
            DrainResult::Delta(delta) => assert_eq!(delta, "Hello"),
            other => panic!("expected a coalesced delta, got {other:?}"),
        }
        assert_eq!(text, "Hello");
        assert!(usage.is_none());
    }

    #[test]
    fn sse_parser_captures_final_usage_then_reports_done() {
        // The final chunk carries usage (Driva-style); then `[DONE]` ends it.
        let mut buffer = String::from(
            "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\
             data: [DONE]\n",
        );
        let mut text = String::new();
        let mut usage = None;
        // First pass: no visible delta, but usage is captured; needs more.
        assert!(matches!(
            parse_sse_lines(&mut buffer, &mut text, &mut usage),
            DrainResult::Done
        ));
        let usage = usage.expect("usage should be captured from the final chunk");
        assert_eq!(usage.prompt_tokens, 10);
        assert_eq!(usage.completion_tokens, 2);
        assert_eq!(usage.total_tokens, 12);
    }

    #[test]
    fn sse_parser_waits_for_partial_lines() {
        // A half-received line must not be parsed until its newline arrives.
        let mut buffer = String::from("data: {\"choices\":[{\"delta\":{\"content\":\"hi");
        let mut text = String::new();
        let mut usage = None;
        assert!(matches!(
            parse_sse_lines(&mut buffer, &mut text, &mut usage),
            DrainResult::NeedMore
        ));
        assert!(text.is_empty());
        // Completing the line then yields the delta.
        buffer.push_str("\"}}]}\n");
        match parse_sse_lines(&mut buffer, &mut text, &mut usage) {
            DrainResult::Delta(delta) => assert_eq!(delta, "hi"),
            other => panic!("expected the completed delta, got {other:?}"),
        }
    }

    #[test]
    fn usage_parses_local_backend_speed_and_context_fill() {
        // A Lemonade/FastFlowLM-style usage object with generation speed and KV
        // occupancy folds into Usage (percentage → 0..1 fraction).
        let body = r#"{
            "choices":[{"message":{"content":"hi"}}],
            "usage":{
                "prompt_tokens":9,"completion_tokens":5,"total_tokens":14,
                "decoding_speed_tps":11.5,
                "kv_token_occupancy_rate_percentage":42.0,
                "prompt_tokens_details":{"cached_tokens":0}
            }
        }"#;
        let parsed: ChatResponse = serde_json::from_str(body).unwrap();
        let usage: Usage = parsed.usage.map(Usage::from).unwrap();
        assert_eq!(usage.completion_tokens, 5);
        assert_eq!(usage.decoding_tps, Some(11.5));
        assert_eq!(usage.context_used, Some(0.42));
    }

    #[test]
    fn usage_omits_local_fields_for_cloud_style_responses() {
        // A plain OpenAI usage object has neither field; both stay None.
        let body = r#"{"choices":[{"message":{"content":"ok"}}],
            "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
        let parsed: ChatResponse = serde_json::from_str(body).unwrap();
        let usage: Usage = parsed.usage.map(Usage::from).unwrap();
        assert_eq!(usage.decoding_tps, None);
        assert_eq!(usage.context_used, None);
    }

    #[test]
    fn inline_and_missing_env_credentials_resolve_predictably() {
        assert_eq!(Credential::None.resolve().unwrap(), None);
        assert_eq!(
            Credential::Inline {
                key: "sk-test".to_owned()
            }
            .resolve()
            .unwrap(),
            Some("sk-test".to_owned())
        );
        let missing = Credential::Env {
            var: "NOTIZ_DEFINITELY_UNSET_KEY".to_owned(),
        }
        .resolve();
        assert!(matches!(missing, Err(AgentError::MissingKey(_))));
    }

    #[test]
    fn store_seeds_defaults_then_round_trips_edits() {
        let dir = std::env::temp_dir().join(format!("notiz-agents-{}", Uuid::new_v4()));
        let store = AgentStore::at(dir.join("agents.json"));
        let seeded = store.load().unwrap();
        assert_eq!(seeded.providers.len(), 1);
        assert!(seeded.selected_agent.is_some());

        let mut edited = seeded.clone();
        edited.agents[0].name = "Renamed".to_owned();
        store.save(&edited).unwrap();
        let reloaded = store.load().unwrap();
        assert_eq!(reloaded.agents[0].name, "Renamed");
        assert_eq!(reloaded, edited);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn provider_builds_openai_compatible_urls() {
        let provider = Provider {
            id: Uuid::new_v4(),
            name: "x".to_owned(),
            base_url: "https://example.com/v1/".to_owned(),
            credential: Credential::None,
        };
        assert_eq!(
            provider.chat_url(),
            "https://example.com/v1/chat/completions"
        );
        assert_eq!(provider.models_url(), "https://example.com/v1/models");
    }

    #[test]
    fn is_local_detects_loopback_hosts_only() {
        let make = |url: &str| Provider {
            id: Uuid::nil(),
            name: "x".to_owned(),
            base_url: url.to_owned(),
            credential: Credential::None,
        };
        assert!(make("http://localhost:13305/api/v1").is_local());
        assert!(make("http://127.0.0.1:8317/v1").is_local());
        assert!(!make("http://ai-server.netbird.driva.io:8317/v1").is_local());
        assert!(!make("https://openrouter.ai/api/v1").is_local());
    }

    #[test]
    fn agent_files_stay_inside_the_files_folder() {
        let dir = std::env::temp_dir().join(format!("notiz-agentfiles-{}", Uuid::new_v4()));
        let store = AgentMemoryStore::at(&dir);
        let agent = Uuid::new_v4();
        assert!(store.list_files(agent).is_empty());
        let path = store.save_file(agent, "../../escape.md", b"# hi").unwrap();
        assert_eq!(path, store.files_dir(agent).join("escape.md"));
        assert!(store.save_file(agent, "  ", b"x").is_err());
        let files = store.list_files(agent);
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].name.as_str(), files[0].size), ("escape.md", 4));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn memory_store_persists_memory_and_complete_history() {
        let dir = std::env::temp_dir().join(format!("notiz-agentmem-{}", Uuid::new_v4()));
        let store = AgentMemoryStore::at(&dir);
        let agent = Uuid::new_v4();

        assert_eq!(store.load_memory(agent), "");
        store.save_memory(agent, "User prefers pt-BR.").unwrap();
        assert_eq!(store.load_memory(agent), "User prefers pt-BR.");

        // The full conversation is kept on disk (no 40-turn truncation), so a
        // user can scroll back through everything after reopening the agent.
        let mut history = Vec::new();
        for i in 0..5100 {
            history.push(ChatMessage {
                role: ChatRole::User,
                content: format!("msg {i}"),
                at: None,
                usage: None,
            });
        }
        store.save_history(agent, &history).unwrap();
        let reloaded = store.load_history(agent);
        assert_eq!(reloaded.len(), 5100);
        assert_eq!(reloaded.first().unwrap().content, "msg 0");
        assert_eq!(reloaded.last().unwrap().content, "msg 5099");

        store.forget(agent).unwrap();
        assert_eq!(store.load_memory(agent), "");
        assert!(store.load_history(agent).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn system_prompt_merges_role_and_memory() {
        assert!(compose_system_prompt("", "").is_none());
        let only_role = compose_system_prompt("Do X.", "").unwrap();
        assert_eq!(only_role.content, "Do X.");
        let merged = compose_system_prompt("Do X.", "Likes Rust.").unwrap();
        assert!(merged.content.starts_with("Do X."));
        assert!(merged.content.contains("# Memory"));
        assert!(merged.content.contains("Likes Rust."));
    }

    #[test]
    fn team_prompt_and_delegation_parsing() {
        let team = vec!["Mailer".to_owned(), "Mail Writer".to_owned()];
        let prompt = compose_system_prompt_with_team("Lead.", "", &team).unwrap();
        assert!(prompt.content.contains("# Team"));
        assert!(prompt.content.contains("Mailer"));

        // Longest match wins so "Mail Writer" is not shadowed by "Mailer".
        let (name, instruction) = parse_delegation("@Mail Writer draft the reply", &team).unwrap();
        assert_eq!(name, "Mail Writer");
        assert_eq!(instruction, "draft the reply");

        let (name, instruction) = parse_delegation("@mailer send it", &team).unwrap();
        assert_eq!(name, "Mailer");
        assert_eq!(instruction, "send it");

        assert!(parse_delegation("no mention here", &team).is_none());
    }

    #[test]
    fn tool_call_parsing_handles_prose_fences_and_accounts() {
        // Plain prose is not a tool call.
        assert!(parse_tool_call("Sure, let me help you with that.").is_none());

        // A bare JSON object.
        let call =
            parse_tool_call(r#"{"tool":"search_email","args":{"query":"from:boss","max":"5"}}"#)
                .unwrap();
        assert_eq!(call.tool, "search_email");
        assert_eq!(call.arg("query"), "from:boss");
        assert_eq!(call.arg("max"), "5");
        assert_eq!(call.account, None);

        // A fenced block with surrounding text and an account.
        let fenced = "Here you go:\n```json\n{\"tool\":\"send_email\",\"account\":\"me@driva.io\",\
                      \"args\":{\"to\":\"a@b.com\",\"subject\":\"Hi\",\"body\":\"Yo\"}}\n```";
        let call = parse_tool_call(fenced).unwrap();
        assert_eq!(call.tool, "send_email");
        assert_eq!(call.account.as_deref(), Some("me@driva.io"));
        assert_eq!(call.arg("to"), "a@b.com");

        // Missing/empty tool name is not a call.
        assert!(parse_tool_call(r#"{"tool":"","args":{}}"#).is_none());
    }

    #[test]
    fn tool_call_lead_in_is_shown_and_json_is_hidden_while_streaming() {
        let reply = "Vou procurar o último e-mail da Xverum.\n```json\n{\"tool\":\"search_email\",\"args\":{\"query\":\"from:xverum\"}}\n```";
        assert!(parse_tool_call(reply).is_some());
        assert_eq!(
            tool_call_preamble(reply),
            Some("Vou procurar o último e-mail da Xverum.")
        );
        assert_eq!(tool_call_preamble("{\"tool\":\"x\",\"args\":{}}"), None);
        assert_eq!(tool_call_preamble("plain answer"), None);

        // While streaming, the JSON (or its fence) is cut as soon as it starts.
        assert_eq!(visible_stream_text("Vou ver. {\"to"), "Vou ver. ");
        assert_eq!(visible_stream_text("Vou ver. {"), "Vou ver. ");
        assert_eq!(visible_stream_text("Vou ver.\n``"), "Vou ver.\n");
        assert_eq!(visible_stream_text("Vou ver.\n```json\n{"), "Vou ver.\n");
        assert_eq!(visible_stream_text("Vou ver.\n```js"), "Vou ver.\n");
        // Ordinary braces and code blocks in prose stay visible.
        assert_eq!(visible_stream_text("Use {x} here"), "Use {x} here");
        assert_eq!(
            visible_stream_text("```rust\nfn a() {}\n```"),
            "```rust\nfn a() {}\n```"
        );
    }

    #[test]
    fn parse_tool_call_handles_duplicated_json_and_array_args() {
        // The model sometimes emits the SAME object twice back to back; taking
        // the first balanced {...} must still parse it (previously `{..}{..}`
        // failed and silently fell through to prose — no routine confirmation).
        let dup = concat!(
            r#"{"tool":"schedule_routine","account":"a@b.com","args":{"title":"Resumo","daily_hours":[9,12,15,18]}}"#,
            r#"{"tool":"schedule_routine","account":"a@b.com","args":{"title":"Resumo","daily_hours":[9,12,15,18]}}"#,
        );
        let call = parse_tool_call(dup).expect("duplicated JSON should still parse");
        assert_eq!(call.tool, "schedule_routine");
        assert_eq!(call.account.as_deref(), Some("a@b.com"));
        assert_eq!(call.arg("title"), "Resumo");
        // A JSON array arg is preserved as its compact text so downstream code
        // (parse_daily_hours) can read the hours out of it.
        assert_eq!(call.arg("daily_hours"), "[9,12,15,18]");
    }

    #[test]
    fn parse_email_draft_recovers_prose_without_sending() {
        let reply = "Vou enviar agora. O destinatário deve ser **jorune@coresignal.com**, com esta mensagem:\n\n**Assunto:** Re: Inquiry | Driva\n\nHi Jorūnė,\n\nThursday at 11h works for me.\n\nBest,\nRafael";
        let call = parse_email_draft(reply).expect("prose draft should be recovered");
        assert_eq!(call.tool, "send_email");
        assert_eq!(call.arg("to"), "jorune@coresignal.com");
        assert_eq!(call.arg("subject"), "Re: Inquiry | Driva");
        assert!(call.arg("body").contains("Thursday at 11h"));
    }

    #[test]
    fn parse_email_draft_ignores_normal_prose() {
        assert!(parse_email_draft("The subject is useful and the recipient agreed.").is_none());
        // Two different addresses and no To: line is ambiguous.
        assert!(
            parse_email_draft("Copy a@x.com and b@y.com.\n**Assunto:** Oi\n**Corpo:** Olá")
                .is_none()
        );
    }

    #[test]
    fn parse_email_draft_recovers_a_test_email_with_body_label() {
        // The exact shape a model produced while wrongly claiming it could not send.
        let reply = "Vou enviar um e-mail de teste para **rafael@driva.com.br**.Não consegui \
                     enviar: a ação de e-mail não ficou disponível nesta conversa.  \n\n\
                     **Assunto:** E-mail de teste  \n\
                     **Corpo:** Este é um e-mail de teste enviado para mim mesmo.";
        let call = parse_email_draft(reply).expect("draft should be recovered");
        assert_eq!(call.arg("to"), "rafael@driva.com.br");
        assert_eq!(call.arg("subject"), "E-mail de teste");
        assert_eq!(
            call.arg("body"),
            "Este é um e-mail de teste enviado para mim mesmo."
        );
    }

    #[test]
    fn tools_prompt_lists_tools_and_marks_writes() {
        use crate::plugins;
        let gmail = plugins::spec(plugins::GMAIL_ID).unwrap();
        let prompt = tools_prompt(&gmail.tools, &["me@driva.io".to_owned()], &[]).unwrap();
        assert!(prompt.contains("search_email"));
        assert!(prompt.contains("send_email"));
        assert!(prompt.contains("requires user approval"));
        assert!(prompt.contains("me@driva.io"));
        // When tools are present, the model is told to cite notes it reads with
        // a clickable wikilink.
        assert!(prompt.contains("[[Note Title]]"));
        // schedule_routine is a built-in, so the prompt is non-empty even with
        // no plugin tools, and always advertises scheduling.
        let base = tools_prompt(&[], &[], &[]).unwrap();
        assert!(base.contains("schedule_routine"));
        assert!(!base.contains("search_email"));
    }

    #[test]
    fn tools_prompt_lists_existing_routines_for_in_place_updates() {
        // With no routines, the "Existing routines" block is absent.
        let none = tools_prompt(&[], &[], &[]).unwrap();
        assert!(!none.contains("Existing routines"));
        // The prompt tells the model to reuse a title to update, not duplicate.
        assert!(none.contains("SAME title"));
        // Listing a routine surfaces its exact title and cadence.
        let routines = vec![(
            "Morning email digest".to_owned(),
            "every 1440 minute(s)".to_owned(),
        )];
        let listed = tools_prompt(&[], &[], &routines).unwrap();
        assert!(listed.contains("Existing routines"));
        assert!(listed.contains("Morning email digest"));
        assert!(listed.contains("1440 minute(s)"));
    }

    #[test]
    fn daily_hours_schedule_picks_next_clock_time_and_skips_overnight() {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        // A routine at 08:00, 12:00, 16:00, 18:00 local — never overnight.
        let routine = Routine {
            id: Uuid::new_v4(),
            agent_id: Uuid::new_v4(),
            title: "Inbox sweep".to_owned(),
            prompt: "check email".to_owned(),
            every_minutes: 0,
            daily_hours: vec![8, 12, 16, 18],
            enabled: true,
            next_run: 0,
        };
        // From 09:30 local, the next slot is 12:00 the same day.
        let from = Local
            .with_ymd_and_hms(2026, 11, 9, 9, 30, 0)
            .single()
            .unwrap()
            .timestamp();
        let next = routine.next_slot_after(from);
        let next_dt = Local.timestamp_opt(next, 0).single().unwrap();
        assert_eq!(next_dt.hour(), 12);
        assert_eq!(next_dt.minute(), 0);

        // From 20:00 (after the last slot), it wraps to 08:00 next day — not
        // some overnight hour.
        let late = Local
            .with_ymd_and_hms(2026, 11, 9, 20, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let wrapped = Local
            .timestamp_opt(routine.next_slot_after(late), 0)
            .single()
            .unwrap();
        assert_eq!(wrapped.hour(), 8);
        assert_eq!(wrapped.day(), 10);

        // cadence_label reads back the chosen times.
        assert_eq!(
            routine.cadence_label(),
            "daily at 08:00, 12:00, 16:00, 18:00"
        );
    }
}
