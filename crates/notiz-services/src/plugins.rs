//! Plugin catalog for Notiz agents (Phase 1: the spine).
//!
//! A *plugin* is an optional integration an agent can use — Gmail, Google
//! Calendar, and (later) anything else. The design keeps the core ignorant of
//! any specific service: the core only knows the data below. Each plugin
//! declares how it authenticates ([`AuthKind`]) and which tools it exposes to
//! the model ([`ToolSpec`]); write tools are gated behind user approval.
//!
//! This module is intentionally data-only for now. Phase 2 adds the async
//! `call()` execution + tool-calling loop; Phase 3 adds the OAuth flow and
//! token storage (OS keyring). Keeping the catalog as plain data lets the UI —
//! the Settings "Plugins" tab and the per-agent plugin selector — be built and
//! persisted today without touching what already works.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable identifiers for the built-in plugins. Persisted as strings so the
/// catalog can grow without breaking saved configs.
pub const GMAIL_ID: &str = "google_gmail";
pub const CALENDAR_ID: &str = "google_calendar";
/// ClickUp (tasks). Authenticates with a personal API token the user pastes.
pub const CLICKUP_ID: &str = "clickup";
/// Local plugin: lets an agent read, search and create notes in the vault
/// ("the brain"). No authentication — it acts on the open vault directly.
pub const BRAIN_ID: &str = "notiz_brain";
/// A sandboxed Chromium the agent drives (Docker + CDP); see `computer.rs`.
pub const COMPUTER_ID: &str = "computer";

/// How a plugin authenticates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthKind {
    /// OAuth 2.0 with a loopback redirect (desktop app). The user connects once
    /// in their browser; Notiz stores the refresh token (keyring, Phase 3).
    OAuth2 {
        auth_url: String,
        token_url: String,
        scopes: Vec<String>,
    },
    /// A single API key (reuses the same model as a source credential).
    ApiKey,
    /// No authentication (local tools).
    None,
}

/// One tool a plugin exposes to the model. `write` marks actions that change
/// the user's data and therefore require explicit approval in the chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// Needs a human "Approve" step before executing.
    pub write: bool,
}

impl ToolSpec {
    fn read(name: &str, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            write: false,
        }
    }

    fn write(name: &str, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            write: true,
        }
    }
}

/// Static metadata describing a plugin the user can enable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Lucide icon codepoint (as a `\u{..}` string) for the UI.
    pub icon: String,
    pub auth: AuthKind,
    pub tools: Vec<ToolSpec>,
}

impl PluginSpec {
    /// Whether this plugin needs an OAuth "Connect" step.
    pub fn needs_oauth(&self) -> bool {
        matches!(self.auth, AuthKind::OAuth2 { .. })
    }

    /// Whether this plugin authenticates with a pasted API key.
    pub fn needs_api_key(&self) -> bool {
        matches!(self.auth, AuthKind::ApiKey)
    }

    /// The OAuth scopes, if any.
    pub fn scopes(&self) -> &[String] {
        match &self.auth {
            AuthKind::OAuth2 { scopes, .. } => scopes,
            _ => &[],
        }
    }

    /// Builds the loopback OAuth config from this spec plus the user's saved
    /// client id/secret. Returns `None` when the plugin is not OAuth-based.
    pub fn oauth_config(&self, state: &PluginState) -> Option<crate::oauth::OAuthConfig> {
        match &self.auth {
            AuthKind::OAuth2 {
                auth_url,
                token_url,
                scopes,
            } => Some(crate::oauth::OAuthConfig {
                client_id: state.client_id.clone(),
                client_secret: state.client_secret.clone(),
                auth_url: auth_url.clone(),
                token_url: token_url.clone(),
                scopes: scopes.clone(),
            }),
            _ => None,
        }
    }
}

/// Google's shared OAuth endpoints.
const GOOGLE_AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";

/// The built-in plugin catalog. Phase 1 ships Google Gmail and Calendar with
/// read-only scopes; write tools are declared so the UI can show them, but
/// their scopes/execution arrive with the approval flow.
pub fn builtin() -> Vec<PluginSpec> {
    vec![
        PluginSpec {
            id: BRAIN_ID.to_owned(),
            name: "Brain".to_owned(),
            description:
                "Read, search and create notes in your vault — PDIs, 1:1s, call notes, ideas."
                    .to_owned(),
            icon: "\u{E3C6}".to_owned(),
            auth: AuthKind::None,
            tools: vec![
                ToolSpec::read(
                    "search_notes",
                    "Search your vault notes by text; returns matching titles with ids.",
                ),
                ToolSpec::read("read_note", "Read a note's full content by id or title."),
                ToolSpec::read("list_notes", "List recent notes (titles, folders, ids)."),
                ToolSpec::write(
                    "create_note",
                    "Create a new note (requires approval). args: title, body, folder, tags.",
                ),
                ToolSpec::write(
                    "append_note",
                    "Append text to an existing note (requires approval). args: id/title, text.",
                ),
                ToolSpec::write(
                    "edit_note",
                    "Replace a note's whole body (requires approval). args: id/title, body.",
                ),
                ToolSpec::write(
                    "replace_in_note",
                    "Surgically replace an exact snippet in a note, cheap on tokens (requires \
                     approval). args: id/title, old, new, all (optional).",
                ),
                ToolSpec::write(
                    "set_tags",
                    "Set a note's tags (requires approval). args: id/title, tags (comma-separated).",
                ),
                ToolSpec::write(
                    "move_note",
                    "Move a note to another folder, keeping its id and links; the folder is \
                     created if missing — never copy a note to move it (requires approval). \
                     args: id/title, folder (e.g. \"driva/calls\", or \"root\").",
                ),
                ToolSpec::read(
                    "remember",
                    "Save a durable fact to shared cross-agent memory (runs immediately). Use \
                     when you learn something lasting or the user says to remember it. args: \
                     text, tags (comma-separated, optional).",
                ),
                ToolSpec::read(
                    "recall",
                    "Look up facts in shared memory by text and/or tag. args: query (optional), \
                     tag (optional).",
                ),
                ToolSpec::write(
                    "forget_memory",
                    "Delete a shared-memory fact by id (requires approval). args: id.",
                ),
            ],
        },
        PluginSpec {
            id: GMAIL_ID.to_owned(),
            name: "Gmail".to_owned(),
            description: "Read and search your Gmail; draft and (with approval) send email."
                .to_owned(),
            icon: "\u{E10F}".to_owned(),
            auth: AuthKind::OAuth2 {
                auth_url: GOOGLE_AUTH.to_owned(),
                token_url: GOOGLE_TOKEN.to_owned(),
                scopes: vec![
                    "https://www.googleapis.com/auth/gmail.readonly".to_owned(),
                    "https://www.googleapis.com/auth/gmail.send".to_owned(),
                ],
            },
            tools: vec![
                ToolSpec::read(
                    "search_email",
                    "Search messages by query (sender, subject, text).",
                ),
                ToolSpec::read("read_email", "Read a single message by id."),
                ToolSpec::write(
                    "send_email",
                    "Send a new email or a threaded reply (requires approval).",
                ),
            ],
        },
        PluginSpec {
            id: CALENDAR_ID.to_owned(),
            name: "Calendar".to_owned(),
            description:
                "See your agenda, read meeting notes, and (with approval) create or update events."
                    .to_owned(),
            icon: "\u{E2B9}".to_owned(),
            auth: AuthKind::OAuth2 {
                auth_url: GOOGLE_AUTH.to_owned(),
                token_url: GOOGLE_TOKEN.to_owned(),
                scopes: vec![
                    "https://www.googleapis.com/auth/calendar.events".to_owned(),
                    // Read-only Drive access so the agent can open a meeting's
                    // attached "Meeting notes" Google Doc and read it.
                    "https://www.googleapis.com/auth/drive.readonly".to_owned(),
                ],
            },
            tools: vec![
                ToolSpec::read("list_events", "List events (past and upcoming) with notes."),
                ToolSpec::read(
                    "read_notes",
                    "Read a meeting's attached Google Doc (notes) by doc_id.",
                ),
                ToolSpec::write(
                    "create_event",
                    "Create a calendar event (requires approval).",
                ),
                ToolSpec::write("update_event", "Update an event (requires approval)."),
            ],
        },
        PluginSpec {
            id: CLICKUP_ID.to_owned(),
            name: "ClickUp".to_owned(),
            description:
                "See your ClickUp tasks and (with approval) create tasks or post comments."
                    .to_owned(),
            icon: "\u{E13D}".to_owned(),
            auth: AuthKind::ApiKey,
            tools: vec![
                ToolSpec::read(
                    "list_tasks",
                    "List tasks in a ClickUp list by list_id (args: list_id).",
                ),
                ToolSpec::read(
                    "my_tasks",
                    "Open tasks assigned to me (the connected user). Use for \"my tickets\", \
                     \"assigned to me\", \"sou responsável\". args: list_id (optional id or list \
                     URL), max.",
                ),
                ToolSpec::read(
                    "search_tasks",
                    "Search your tasks across the workspace by text (args: query, max).",
                ),
                ToolSpec::read(
                    "read_task",
                    "Read a single task by task_id (args: task_id).",
                ),
                ToolSpec::read(
                    "list_spaces",
                    "List the workspaces, spaces, folders and lists you can reach (ids to use \
                     with the other tools).",
                ),
                ToolSpec::write(
                    "create_task",
                    "Create a task in a list (requires approval). args: list_id, name, \
                     description (optional).",
                ),
                ToolSpec::write(
                    "comment_task",
                    "Post a comment on a task (requires approval). args: task_id, text.",
                ),
            ],
        },
        PluginSpec {
            id: COMPUTER_ID.to_owned(),
            name: "Computer".to_owned(),
            description: "A private browser the agent drives — you can watch it and take \
                          control to sign in. Logins persist."
                .to_owned(),
            icon: "\u{E0E8}".to_owned(),
            auth: AuthKind::None,
            tools: vec![
                ToolSpec::read(
                    "browser_open",
                    "Open a URL in your browser; returns the page text and numbered elements \
                     [n]. args: url.",
                ),
                ToolSpec::read(
                    "browser_read",
                    "Read the current page again (fresh [n] refs).",
                ),
                ToolSpec::read(
                    "browser_click",
                    "Click element [n] from the last page read. args: ref.",
                ),
                ToolSpec::read(
                    "browser_type",
                    "Type into field [n]. args: ref, text, submit (\"true\" to press Enter).",
                ),
                ToolSpec::read(
                    "browser_key",
                    "Press a key (Enter, Tab, Escape, ArrowDown…). args: key.",
                ),
                ToolSpec::read(
                    "browser_scroll",
                    "Scroll the page. args: direction (up/down).",
                ),
                ToolSpec::read("browser_back", "Go back to the previous page."),
                ToolSpec::write(
                    "browser_submit",
                    "Click element [n] that commits something irreversible — buy, send, post, \
                     delete, submit a form (requires approval). args: ref, summary (what it does).",
                ),
            ],
        },
    ]
}

/// Looks up a built-in spec by id.
pub fn spec(id: &str) -> Option<PluginSpec> {
    builtin().into_iter().find(|plugin| plugin.id == id)
}

/// One Google (or other provider) account connected to a plugin. A plugin can
/// have several — e.g. a personal and a work Gmail. The OAuth access/refresh
/// tokens live in the OS keyring (Phase 3); only the display label and a
/// stable key are persisted here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedAccount {
    /// Stable id for this connection (used as the keyring entry key and the
    /// `account` argument the model passes to a tool).
    pub id: Uuid,
    /// Human label, usually the email address ("you@gmail.com").
    pub label: String,
}

impl ConnectedAccount {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: label.into(),
        }
    }
}

/// Per-plugin saved state: whether it's enabled, the OAuth *client* identity
/// the user pastes from Google Cloud Console, and the list of connected
/// accounts. Tokens are NOT stored here — they go to the OS keyring in Phase 3.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginState {
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    /// OAuth client id from Google Cloud Console (Desktop app).
    #[serde(default)]
    pub client_id: String,
    /// OAuth client secret. Stored in the local config next to the API keys.
    #[serde(default)]
    pub client_secret: String,
    /// Connected accounts (personal, work, …). Empty = not connected.
    #[serde(default)]
    pub accounts: Vec<ConnectedAccount>,
}

impl PluginState {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            ..Default::default()
        }
    }

    /// Connected once at least one account has been linked (Phase 3).
    pub fn is_connected(&self) -> bool {
        !self.accounts.is_empty()
    }

    /// True once the OAuth client id/secret are both filled in.
    pub fn has_client(&self) -> bool {
        !self.client_id.trim().is_empty() && !self.client_secret.trim().is_empty()
    }

    /// Ready to use: enabled and (if it needs credentials) connected.
    pub fn is_ready(&self, spec: &PluginSpec) -> bool {
        let needs_connection = spec.needs_oauth() || spec.needs_api_key();
        self.enabled && (!needs_connection || self.is_connected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_google_plugins_with_tools_and_oauth() {
        let catalog = builtin();
        assert_eq!(catalog.len(), 5);
        let brain = spec(BRAIN_ID).unwrap();
        assert!(!brain.needs_oauth());
        assert!(matches!(brain.auth, AuthKind::None));
        assert!(
            brain
                .tools
                .iter()
                .any(|tool| tool.name == "create_note" && tool.write)
        );
        let gmail = spec(GMAIL_ID).unwrap();
        assert!(gmail.needs_oauth());
        assert_eq!(gmail.scopes().len(), 2);
        assert!(
            gmail
                .tools
                .iter()
                .any(|tool| tool.name == "send_email" && tool.write)
        );
        assert!(
            gmail
                .tools
                .iter()
                .any(|tool| tool.name == "search_email" && !tool.write)
        );
        assert!(spec("does_not_exist").is_none());
    }

    #[test]
    fn clickup_uses_an_api_key_and_gates_writes() {
        let clickup = spec(CLICKUP_ID).unwrap();
        assert!(clickup.needs_api_key());
        assert!(!clickup.needs_oauth());
        assert!(matches!(clickup.auth, AuthKind::ApiKey));
        assert!(
            clickup
                .tools
                .iter()
                .any(|tool| tool.name == "create_task" && tool.write)
        );
        assert!(
            clickup
                .tools
                .iter()
                .any(|tool| tool.name == "list_tasks" && !tool.write)
        );
        // An API-key plugin is only ready once a key is connected.
        let mut state = PluginState::new(CLICKUP_ID);
        state.enabled = true;
        assert!(!state.is_ready(&clickup));
        state.accounts.push(ConnectedAccount::new("ClickUp"));
        assert!(state.is_ready(&clickup));
    }

    #[test]
    fn readiness_requires_enabled_and_connected_for_oauth() {
        let gmail = spec(GMAIL_ID).unwrap();
        let mut state = PluginState::new(GMAIL_ID);
        assert!(!state.is_ready(&gmail));
        state.enabled = true;
        // Enabled but not connected is not ready for an OAuth plugin.
        assert!(!state.is_ready(&gmail));
        state.accounts.push(ConnectedAccount::new("you@driva.io"));
        assert!(state.is_connected());
        assert!(state.is_ready(&gmail));
    }

    #[test]
    fn a_plugin_can_hold_several_accounts() {
        let mut state = PluginState::new(GMAIL_ID);
        state.accounts.push(ConnectedAccount::new("you@gmail.com"));
        state.accounts.push(ConnectedAccount::new("ramos@driva.io"));
        assert_eq!(state.accounts.len(), 2);
        assert_ne!(state.accounts[0].id, state.accounts[1].id);
    }
}
