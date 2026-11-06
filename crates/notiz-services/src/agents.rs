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

/// A scheduled routine: a saved prompt the agent runs automatically on an
/// interval (GrokBot-style). Created by the agent via the `schedule_routine`
/// tool after the user approves, and manageable from the agent's config panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub id: Uuid,
    pub agent_id: Uuid,
    /// Short human label for the routine, e.g. "Morning email digest".
    pub title: String,
    /// The prompt sent to the agent each time the routine fires.
    pub prompt: String,
    /// How often it runs, in minutes (e.g. 1440 = daily).
    pub every_minutes: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Unix epoch seconds of the next scheduled run.
    pub next_run: i64,
}

impl Routine {
    /// Advances `next_run` to the next slot at/after `now` (epoch secs),
    /// stepping by `every_minutes` so a missed run doesn't fire repeatedly.
    pub fn advance_past(&mut self, now: i64) {
        let step = self.every_minutes.max(1) * 60;
        if self.next_run <= now {
            let behind = now - self.next_run;
            let skips = behind / step + 1;
            self.next_run += skips * step;
        }
    }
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
        };
        Self {
            selected_agent: Some(agent.id),
            primary_agent: Some(agent.id),
            providers: vec![provider],
            agents: vec![agent],
            teams: Vec::new(),
            plugins: Vec::new(),
            routines: Vec::new(),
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
                self.plugin(&spec.id)
                    .is_some_and(|state| state.is_ready(spec))
            })
            .map(|spec| spec.id)
            .collect()
    }
}

/// A single chat message exchanged with the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Lists the model ids a provider advertises via `GET /v1/models`.
pub async fn list_models(provider: Provider) -> AgentResult<Vec<String>> {
    let client = reqwest::Client::new();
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

/// Sends a chat completion (non-streaming) and returns the assistant reply.
pub async fn complete(
    provider: Provider,
    model: String,
    messages: Vec<ChatMessage>,
) -> AgentResult<Completion> {
    let client = reqwest::Client::new();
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

/// A model reply plus the token accounting the endpoint reported (if any).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub content: String,
    pub usage: Option<Usage>,
}

/// Token counts for a single completion, as returned by an OpenAI-compatible
/// endpoint's `usage` object. Note a plain `/chat/completions` endpoint does
/// NOT expose subscription/plan quota — only per-call counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
}

impl From<WireUsage> for Usage {
    fn from(wire: WireUsage) -> Self {
        Usage {
            prompt_tokens: wire.prompt_tokens,
            completion_tokens: wire.completion_tokens,
            total_tokens: wire.total_tokens,
            cached_tokens: wire.prompt_tokens_details.cached_tokens,
        }
    }
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [WireMessage<'a>],
    stream: bool,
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

/// Per-agent persistent memory, kept in a hidden vault folder so it never shows
/// up among the user's notes but still lives alongside them (and syncs with
/// whatever syncs the vault).
///
/// Layout: `<vault>/.agents/<agent-id>/`
///   - `memory.md`   — long-term memory, Markdown, user- and agent-editable
///   - `history.json` — recent chat turns, trimmed to a bounded window
#[derive(Debug, Clone)]
pub struct AgentMemoryStore {
    root: PathBuf,
}

/// How many recent turns to keep on disk / replay into the model.
pub const HISTORY_WINDOW: usize = 40;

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

    /// Loads the recent chat history (empty when absent or unreadable).
    pub fn load_history(&self, agent: Uuid) -> Vec<ChatMessage> {
        std::fs::read_to_string(self.history_path(agent))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Persists the chat history, trimming to the most recent [`HISTORY_WINDOW`].
    pub fn save_history(&self, agent: Uuid, history: &[ChatMessage]) -> AgentResult<()> {
        let dir = self.agent_dir(agent);
        std::fs::create_dir_all(&dir)?;
        let trimmed: &[ChatMessage] = if history.len() > HISTORY_WINDOW {
            &history[history.len() - HISTORY_WINDOW..]
        } else {
            history
        };
        let raw = serde_json::to_string_pretty(trimmed)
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
}

/// Parses a tool call from a model reply. The agent is instructed to answer
/// with a single JSON object `{"tool":..,"account":..,"args":{..}}` (optionally
/// fenced in ```json) when it wants to use a tool. Returns `None` for ordinary
/// prose so normal replies are untouched.
pub fn parse_tool_call(reply: &str) -> Option<ToolCall> {
    let trimmed = reply.trim();
    // Accept a fenced block or a bare object; take the outermost {...}.
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let candidate = &trimmed[start..=end];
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

/// Builds the "# Tools" section injected into the system prompt, describing the
/// tools available to this agent and the JSON protocol to call them. `accounts`
/// are the connected account labels the model can target.
pub fn tools_prompt(tools: &[crate::plugins::ToolSpec], accounts: &[String]) -> Option<String> {
    let mut prompt = String::from(
        "# Tools\nYou can use tools. To call one, reply with ONLY a JSON object and nothing \
         else:\n{\"tool\":\"<name>\",\"account\":\"<email, optional>\",\"args\":{ ... }}\n\
         After a tool runs you receive its result; then reply to the user in plain language. \
         Call a tool only when it is actually needed.\n\nAvailable tools:\n",
    );
    for tool in tools {
        let gate = if tool.write {
            " (requires user approval)"
        } else {
            ""
        };
        prompt.push_str(&format!("- {}: {}{}\n", tool.name, tool.description, gate));
    }
    // Scheduling is always available: the app runs the saved prompt on an
    // interval. It is a write tool (the user approves before it is saved).
    prompt.push_str(
        "- schedule_routine: save a recurring task you will run automatically on a schedule \
         (requires user approval)\n",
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
             search_email{query,max}, read_email{id}, \
             send_email{to,subject,body}, list_events{max,days_back} (days_back looks that \
             many days into the past, default 7, for finished meetings), \
             read_notes{doc_id} (reads a meeting's attached notes doc; use the doc_id shown \
             by list_events), create_event{summary,start,end} (RFC3339 times).\n",
        );
    }
    prompt.push_str(
        "schedule_routine args: {title, prompt, every_minutes} where every_minutes is the \
         interval (e.g. 1440 for daily, 60 for hourly); 'prompt' is the instruction to run \
         each time.\n",
    );
    if !accounts.is_empty() {
        prompt.push_str(&format!("Connected accounts: {}.\n", accounts.join(", ")));
    }
    Some(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn memory_store_persists_memory_and_trims_history() {
        let dir = std::env::temp_dir().join(format!("notiz-agentmem-{}", Uuid::new_v4()));
        let store = AgentMemoryStore::at(&dir);
        let agent = Uuid::new_v4();

        assert_eq!(store.load_memory(agent), "");
        store.save_memory(agent, "User prefers pt-BR.").unwrap();
        assert_eq!(store.load_memory(agent), "User prefers pt-BR.");

        let mut history = Vec::new();
        for i in 0..(HISTORY_WINDOW + 5) {
            history.push(ChatMessage {
                role: ChatRole::User,
                content: format!("msg {i}"),
                at: None,
                usage: None,
            });
        }
        store.save_history(agent, &history).unwrap();
        let reloaded = store.load_history(agent);
        assert_eq!(reloaded.len(), HISTORY_WINDOW);
        assert_eq!(reloaded.last().unwrap().content, "msg 44");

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
    fn tools_prompt_lists_tools_and_marks_writes() {
        use crate::plugins;
        let gmail = plugins::spec(plugins::GMAIL_ID).unwrap();
        let prompt = tools_prompt(&gmail.tools, &["me@driva.io".to_owned()]).unwrap();
        assert!(prompt.contains("search_email"));
        assert!(prompt.contains("send_email"));
        assert!(prompt.contains("requires user approval"));
        assert!(prompt.contains("me@driva.io"));
        // schedule_routine is a built-in, so the prompt is non-empty even with
        // no plugin tools, and always advertises scheduling.
        let base = tools_prompt(&[], &[]).unwrap();
        assert!(base.contains("schedule_routine"));
        assert!(!base.contains("search_email"));
    }
}
