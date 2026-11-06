use std::{collections::HashSet, path::Path, time::Duration};

use iced::widget::{
    Space, button, checkbox, column, combo_box, container, markdown, mouse_area, opaque, pick_list,
    pin, row, scrollable, stack, text, text_editor, text_input, toggler, tooltip,
};
use iced::{
    Background, Border, Color, Element, Fill, Font, Padding, Subscription, Task, Theme, mouse,
    theme::Palette, time,
};
use notiz_core::{Backlink, KnowledgeGraph, Note, NoteSummary, renderable_markdown};
use notiz_services::{
    AppServices, AppSnapshot, DeleteResult, FolderMutationResult, MutationResult, NoteContext,
    NoteTemplate,
    agents::{
        Agent, AgentConfig, AgentMemoryStore, AgentStore, ChatMessage, ChatRole, Credential,
        Provider,
    },
    plugins::{self, ConnectedAccount},
};
use uuid::Uuid;

use crate::agent_face;
use crate::graph;
use crate::searchable_markdown;
use crate::selectable_preview;
use crate::theme::{
    self, BACKGROUND, BORDER, DANGER, DIM, INDIGO, INDIGO_LIGHT, MUTED, SIDEBAR, SUCCESS, SURFACE,
    TEXT,
};

const SIDEBAR_DEFAULT_WIDTH: f32 = 288.0;
const SIDEBAR_MIN_WIDTH: f32 = 232.0;
const SIDEBAR_MAX_WIDTH: f32 = 540.0;
const SIDEBAR_COLLAPSED_WIDTH: f32 = 52.0;
const SIDEBAR_RESIZE_WIDTH: f32 = 5.0;
/// Animation frame interval. ~8ms (≈120Hz) keeps motion smooth on high-refresh
/// displays while staying cheap; the per-frame step is rescaled by
/// [`ANIM_FRAME_SCALE`] so easing feels identical regardless of this rate.
const ANIM_TICK_MS: u64 = 8;
/// How many 60fps-frames one animation tick represents (8ms ÷ 16.667ms).
const ANIM_FRAME_SCALE: f32 = ANIM_TICK_MS as f32 / (1000.0 / 60.0);
const TREE_INDENT: f32 = 16.0;
const TREE_CHEVRON_WIDTH: f32 = 16.0;
const TREE_LEADING_WIDTH: f32 = 20.0;
const TREE_NOTE_ICON_WIDTH: f32 = 30.0;
const TREE_ACTION_WIDTH: f32 = 28.0;
const TREE_ROW_PADDING_X: u16 = 8;
const INSPECTOR_WIDTH: f32 = 288.0;
/// Fixed size for the Settings sheet so switching tabs doesn't resize it.
const SETTINGS_WIDTH: f32 = 560.0;
const SETTINGS_HEIGHT: f32 = 600.0;
const INSPECTOR_COLLAPSED_WIDTH: f32 = 52.0;
const AUTOSAVE_DELAY: Duration = Duration::from_millis(650);
const PREVIEW_DELAY: Duration = Duration::from_millis(140);
const UI_FONT: Font = Font::with_name("Inter");
const CODE_FONT: Font = Font::with_name("JetBrains Mono");

pub fn run(services: AppServices) -> iced::Result {
    iced::application(
        move || Notiz::new(services.clone()),
        Notiz::update,
        Notiz::view,
    )
    .title("Notiz")
    .theme(Notiz::theme)
    .subscription(Notiz::subscription)
    .font(iced_lucide::FONT_BYTES)
    .font(include_bytes!("../../../assets/fonts/inter-variable.ttf").as_slice())
    .font(include_bytes!("../../../assets/fonts/jetbrains-mono-variable.ttf").as_slice())
    .default_font(UI_FONT)
    .antialiasing(true)
    .window(iced::window::Settings {
        size: iced::Size::new(1360.0, 860.0),
        min_size: Some(iced::Size::new(880.0, 620.0)),
        position: iced::window::Position::Centered,
        exit_on_close_request: false,
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "dev.notiz.Notiz".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .run()
}

#[derive(Debug, Clone)]
struct LinkSuggestion {
    title: String,
    path: String,
    target: String,
}

#[derive(Debug)]
struct WikiLinkContext {
    line: usize,
    start: usize,
    end: usize,
    query: String,
    suffix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceMode {
    Editor,
    Preview,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeSort {
    Alphabetical,
    Updated,
    Manual,
}

impl TreeSort {
    fn label(self) -> &'static str {
        match self {
            Self::Alphabetical => "A–Z",
            Self::Updated => "Recent",
            Self::Manual => "Manual",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Alphabetical => "\u{E415}",
            Self::Updated => "\u{E1F5}",
            Self::Manual => "\u{E106}",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Alphabetical => Self::Updated,
            Self::Updated => Self::Manual,
            Self::Manual => Self::Alphabetical,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceTab {
    Note(Uuid),
    Graph,
}

#[derive(Debug, Clone)]
enum PaletteAction {
    CreateNote,
    CreateFolder,
    CreateFromTemplate(NoteTemplate),
    OpenTree,
    OpenGraph,
    ToggleInspector,
    SetMode(WorkspaceMode),
    Save,
    Refresh,
    OpenNote(Uuid),
}

struct PaletteEntry {
    label: String,
    hint: String,
    action: PaletteAction,
}

#[derive(Debug)]
struct PreviewBlock {
    start_line: usize,
    end_line: usize,
}

#[derive(Debug, Clone)]
struct PreviewSource {
    start_line: usize,
    end_line: usize,
    markdown: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct SearchHighlightSettings {
    query: String,
    /// The currently focused match as (line, start_byte, end_byte), painted
    /// more strongly than the other matches so the user sees where they are.
    active: Option<(usize, usize, usize)>,
}

#[derive(Debug, Clone)]
struct SearchHighlighter {
    query: String,
    active: Option<(usize, usize, usize)>,
    line: usize,
}

impl iced::advanced::text::Highlighter for SearchHighlighter {
    type Settings = SearchHighlightSettings;
    type Highlight = bool;
    type Iterator<'a> = std::vec::IntoIter<(std::ops::Range<usize>, bool)>;

    fn new(settings: &Self::Settings) -> Self {
        Self {
            query: settings.query.clone(),
            active: settings.active,
            line: 0,
        }
    }

    fn update(&mut self, settings: &Self::Settings) {
        self.query.clone_from(&settings.query);
        self.active = settings.active;
        self.line = 0;
    }

    fn change_line(&mut self, line: usize) {
        self.line = line;
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let current = self.line;
        self.line += 1;
        let active = self.active;
        searchable_markdown::case_insensitive_ranges(line, &self.query)
            .into_iter()
            .map(|range| {
                let is_active = active
                    .is_some_and(|(l, s, e)| l == current && s == range.start && e == range.end);
                (range, is_active)
            })
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn current_line(&self) -> usize {
        self.line
    }
}

#[derive(Debug, Clone, Copy)]
struct TabDrag {
    tab: WorkspaceTab,
    last_x: f32,
}

#[derive(Debug, Clone, Copy)]
struct TabReorderAnimation {
    first: WorkspaceTab,
    second: WorkspaceTab,
    progress: f32,
    target: f32,
    finish_after: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TreeItem {
    Folder(String),
    Note(Uuid),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TreeContextTarget {
    Root,
    Folder(String),
    Note(Uuid),
}

#[derive(Debug, Clone)]
struct TreeContextMenu {
    target: TreeContextTarget,
    x: f32,
    y: f32,
}

/// A destructive action that must be confirmed in a clean dialog first.
#[derive(Debug, Clone)]
enum ConfirmAction {
    DeleteAgent { id: Uuid, name: String },
    ClearChat { name: String },
}

#[derive(Debug, Clone)]
struct TreeDrag {
    item: TreeItem,
    origin_x: f32,
    active: bool,
}

#[derive(Debug, Clone)]
struct TreeHold {
    item: TreeItem,
    origin_x: f32,
    origin_y: f32,
}

#[derive(Debug, Clone)]
struct EditorSnapshot {
    text: String,
    cursor: text_editor::Position,
}

#[derive(Debug, Clone)]
enum Message {
    Initialized(Result<AppSnapshot, String>),
    SearchChanged(String),
    SearchFinished(String, Result<Vec<NoteSummary>, String>),
    CycleTreeSort,
    OpenFolderCreator(String),
    FolderNameChanged(String),
    CreateFolderRequested,
    FolderCreated(Result<AppSnapshot, String>),
    CreateNote,
    CreateNoteIn(String),
    NoteCreatorTitleChanged(String),
    CancelCreators,
    ConfirmCreateNote,
    CreateFromTemplate(NoteTemplate),
    Created(Result<MutationResult, String>),
    OpenNote(Uuid),
    OpenHome,
    OpenGraph,
    SelectTab(WorkspaceTab),
    CloseTab(WorkspaceTab),
    BeginTabDrag(WorkspaceTab),
    ActivateTabDrag(WorkspaceTab),
    EndTabDrag,
    Loaded(Uuid, Result<NoteContext, String>),
    TitleChanged(String),
    TagsChanged(String),
    EditorAction(text_editor::Action),
    MoveLinkSuggestion(i32),
    AcceptLinkSuggestion(usize),
    DismissLinkSuggestions,
    SetMode(WorkspaceMode),
    VimMode(WorkspaceMode),
    Undo,
    Redo,
    SaveRequested,
    AutosaveTick,
    Saved(Uuid, u64, Result<MutationResult, String>),
    HoverNote(Option<Uuid>),
    HoverFolder(Option<String>),
    HoverFolderNest(Option<String>),
    HoverRootDrop(bool),
    ToggleFolderExpanded(String),
    ToggleNoteSelection(Uuid),
    ToggleFolderSelection(String),
    OpenTreeContext(TreeContextTarget),
    DeleteTreeItem(TreeItem),
    DeleteSelection,
    SelectionDeleted(Vec<Uuid>, Vec<String>, Result<DeleteResult, String>),
    BeginTreeInteraction(TreeItem),
    ActivateTreeDrag(TreeItem),
    EndTreeInteraction,
    TreeNoteMoved(Uuid, Result<MutationResult, String>),
    TreeFolderMoved(String, Result<FolderMutationResult, String>),
    TreeOrderSaved(Result<AppSnapshot, String>),
    RefreshRequested,
    Refreshed(Result<AppSnapshot, String>),
    MarkdownLinkClicked(markdown::Uri),
    LinkResolved(Result<Option<Uuid>, String>),
    Graph(graph::Message),
    GraphPositionSaved(Result<(), String>),
    ResetGraphView,
    ToggleSidebar,
    ToggleInspector,
    SidebarResizeStart,
    SidebarCursorMoved(f32, f32),
    SidebarResizeEnd,
    TogglePalette,
    CloseOverlay,
    CloseWindow(iced::window::Id),
    PaletteQueryChanged(String),
    PaletteMove(i32),
    PaletteSubmit,
    PaletteExecute(PaletteAction),
    PreviewScrolled(f32),
    ToggleNoteSearch,
    NoteSearchChanged(String),
    NavigateNoteSearch(i32),
    PreviewPrepared(u64, Vec<PreviewSource>, selectable_preview::Document),
    ActivateWorkspaceMode(WorkspaceMode),
    FinishWorkspaceModePreparation(WorkspaceMode),
    ToggleVaultManager,
    VaultPathChanged(String),
    OpenVaultRequested,
    CreateVaultRequested,
    VaultSwitched(Result<(AppServices, AppSnapshot), String>),
    AnimationTick,
    ExternalTick,
    RevisionChecked(Result<u64, String>),
    // --- Agents / chat ---
    SetAppView(AppView),
    SelectChatAgent(Uuid),
    /// Expand/collapse a team folder in the agents rail.
    ToggleTeamFolder(Uuid),
    /// Enable/disable a scheduled routine (by id).
    ToggleRoutine(Uuid),
    /// Delete a scheduled routine (by id).
    RemoveRoutine(Uuid),
    /// Right-click a routine row: open its action menu at the cursor.
    OpenRoutineMenu(Uuid),
    /// Load a routine's prompt into the chat composer so the user can refine it
    /// and ask the agent to update it.
    EditRoutine(Uuid),
    /// A routine's timer elapsed: run its saved prompt against its agent.
    RunRoutine(Uuid),
    ChatInputChanged(String),
    SendChat,
    ChatReplied(Uuid, Result<notiz_services::agents::Completion, String>),
    /// A delegated teammate finished; fold its answer back to the lead agent.
    TeammateReplied(Result<notiz_services::agents::Completion, String>),
    /// A tool a delegated teammate asked for finished; continue its loop.
    TeammateToolFinished(Result<String, String>),
    /// Expand/collapse a handoff chip in the chat at the given log index.
    ToggleHandoff(usize),
    /// A tool's result came back; feed it to the model for a follow-up reply.
    ToolFinished(Uuid, Result<String, String>),
    /// Approve the pending write tool and execute it.
    ApproveTool,
    /// Reject the pending write tool; tell the model it was declined.
    RejectTool,
    ClearChat,
    /// Right-click an agent card: open its action menu at the cursor.
    OpenAgentMenu(Uuid),
    /// Select the agent and open its config sidebar (from the right-click menu).
    OpenAgentEditor(Uuid),
    /// Ask for confirmation before a destructive action (delete agent / clear chat).
    RequestConfirm(ConfirmAction),
    /// User confirmed the pending destructive action; carry it out.
    ConfirmYes,
    /// User dismissed the confirmation dialog.
    ConfirmNo,
    AgentEditorField(AgentField),
    AgentRoleAction(text_editor::Action),
    AgentEditorSelectProvider(ProviderOption),
    AgentEditorToggleMemory(bool),
    AgentEditorToggleDelegate(bool),
    AgentEditorIcon(String),
    AgentEditorColor(String),
    /// Assign the editor's agent to a team (or ungroup when `None`).
    AgentEditorTeam(Option<Uuid>),
    /// Assign the new-agent draft to a team.
    NewAgentTeam(Option<Uuid>),
    /// Teams management (Settings → Teams).
    TeamNameInput(String),
    CreateTeam,
    RenameTeam(Uuid, String),
    SetTeamLead(Uuid, Option<Uuid>),
    MoveTeam(Uuid, bool),
    DeleteTeam(Uuid),
    AgentEditorFetchModels,
    AgentEditorModelsFetched(Result<Vec<String>, String>),
    SaveAgentEditor,
    DeleteAgent(Uuid),
    ToggleAgentConfig,
    OpenNewAgent,
    CancelNewAgent,
    NewAgentName(String),
    NewAgentIcon(String),
    NewAgentColor(String),
    CreateAgent,
    // --- Sources / settings ---
    OpenSettings,
    CloseSettings,
    NewSource,
    EditSource(Uuid),
    DeleteSource(Uuid),
    SourceField(SourceField),
    SourceToggleEnv(bool),
    SaveSource,
    CancelSource,
    SettingsTab(SettingsTab),
    // --- Plugins ---
    TogglePlugin(String, bool),
    PluginClientId(String, String),
    PluginClientSecret(String, String),
    ConnectPlugin(String),
    /// Result of the OAuth loopback flow: (plugin id, Ok(account) | Err).
    PluginConnected(String, Result<ConnectedAccount, String>),
    DisconnectPlugin(String, Uuid),
    ToggleAgentPlugin(String, bool),
}

/// Identifies which draft field changed in the agent editor sheet.
#[derive(Debug, Clone)]
enum AgentField {
    Name(String),
    Model(String),
    Memory(String),
}

/// Identifies which draft field changed in the source (provider) editor.
#[derive(Debug, Clone)]
enum SourceField {
    Name(String),
    BaseUrl(String),
    KeyVar(String),
    InlineKey(String),
}

/// Which tab is shown in the Settings sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Sources,
    Plugins,
    Teams,
}

struct Notiz {
    services: AppServices,
    vault_path: String,
    notes: Vec<NoteSummary>,
    folders: Vec<String>,
    visible_notes: Vec<NoteSummary>,
    search: String,
    tree_sort: TreeSort,
    selected_folder: String,
    folder_creator_open: bool,
    folder_name: String,
    note_creator_open: bool,
    note_creator_title: String,
    note_creator_folder: String,
    hovered_note: Option<Uuid>,
    hovered_folder: Option<String>,
    selected_notes: HashSet<Uuid>,
    selected_folders: HashSet<String>,
    context_menu: Option<TreeContextMenu>,
    /// Open routine action menu (routine id + cursor anchor), shown on right-click.
    routine_menu: Option<(Uuid, f32, f32)>,
    /// Open agent action menu (agent id + cursor anchor), shown on right-click.
    agent_menu: Option<(Uuid, f32, f32)>,
    /// A pending destructive action awaiting a clean confirmation dialog.
    confirm: Option<ConfirmAction>,
    tree_hold: Option<TreeHold>,
    tree_drag: Option<TreeDrag>,
    tree_drop_target: Option<TreeItem>,
    tree_nest_target: Option<String>,
    tree_drag_progress: f32,
    collapsed_folders: HashSet<String>,
    active_note: Option<Note>,
    editor: text_editor::Content,
    undo_stack: Vec<EditorSnapshot>,
    redo_stack: Vec<EditorSnapshot>,
    last_snapshot_at: Option<std::time::Instant>,
    preview_blocks: Vec<PreviewBlock>,
    preview_document: selectable_preview::Document,
    title: String,
    tags: String,
    backlinks: Vec<Backlink>,
    graph: KnowledgeGraph,
    graph_selected: Option<Uuid>,
    graph_view_revision: u64,
    mode: WorkspaceMode,
    open_tabs: Vec<WorkspaceTab>,
    active_tab: Option<WorkspaceTab>,
    sidebar_width: f32,
    sidebar_target: f32,
    sidebar_expanded_width: f32,
    sidebar_collapsed: bool,
    sidebar_resizing: bool,
    inspector_collapsed: bool,
    inspector_width: f32,
    inspector_target: f32,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    selected_line: usize,
    link_suggestions: Vec<LinkSuggestion>,
    link_suggestion_selected: usize,
    link_popup_dismissed: bool,
    editor_scroll_ratio: f32,
    editor_scroll_target: f32,
    preview_scroll_ratio: f32,
    preview_scroll_target: f32,
    preview_scroll_programmatic: bool,
    cursor_x: f32,
    cursor_y: f32,
    tab_drag: Option<TabDrag>,
    tab_hold: Option<WorkspaceTab>,
    tab_reorder: Option<TabReorderAnimation>,
    dirty: bool,
    saving: bool,
    revision: u64,
    last_edit: Option<std::time::Instant>,
    preview_dirty: bool,
    preview_building: bool,
    preview_job_revision: u64,
    note_search_open: bool,
    note_search_query: String,
    note_search_matches: Vec<(usize, usize, usize)>,
    note_search_index: usize,
    workspace_loading: Option<WorkspaceMode>,
    workspace_mounting: bool,
    vault_manager_open: bool,
    vault_path_draft: String,
    busy: bool,
    status: String,
    vault_revision: u64,
    deferred_action: Option<Box<Message>>,
    external_checking: bool,
    // --- Agents / chat ---
    app_view: AppView,
    agent_store: AgentStore,
    agent_memory: AgentMemoryStore,
    agent_config: AgentConfig,
    chat_agent: Option<Uuid>,
    chat_messages: Vec<ChatMessage>,
    chat_input: String,
    chat_sending: bool,
    /// Short label shown in the thinking bubble while a tool runs (e.g.
    /// "Consulting Gmail…"); `None` means an ordinary completion is in flight.
    chat_activity: Option<String>,
    /// A write tool the model wants to run, waiting for the user's approval.
    pending_tool: Option<PendingTool>,
    /// Guards against runaway tool loops within a single user turn.
    tool_depth: u32,
    /// An in-flight delegation: the lead agent, the teammate it handed off to,
    /// and how deep the teammate's own tool loop has gone (so a delegated agent
    /// can run its own tools before its answer is folded back to the lead).
    delegation: Option<Delegation>,
    /// Chat log indices of handoff chips the user expanded to see the full
    /// request and the teammate's reply.
    expanded_handoffs: HashSet<usize>,
    /// Animation phase for the "thinking" indicator while a reply is in flight.
    chat_anim: u32,
    agent_editor: Option<AgentEditor>,
    agent_config_open: bool,
    /// Animated width of the right agent-config panel (0 when closed), so it
    /// slides in/out like the left sidebar instead of snapping.
    agent_config_width: f32,
    /// Team folders collapsed in the agents rail (by team id).
    collapsed_teams: HashSet<Uuid>,
    new_agent: Option<NewAgentDraft>,
    settings_open: bool,
    settings_tab: SettingsTab,
    source_editor: Option<SourceEditor>,
    /// Plugin id whose OAuth sign-in is currently in flight (browser open).
    connecting_plugin: Option<String>,
    /// Draft name for creating a team in Settings → Teams.
    team_name_input: String,
    /// Multiline editor backing the agent's "function / role" field.
    agent_role: text_editor::Content,
    /// Searchable model list for the agent editor's model picker.
    model_options: combo_box::State<String>,
}

/// Quick-create draft: a new agent only picks an icon, a name and a color.
/// A write tool the model asked to run, held until the user approves. Carries
/// everything needed to actually execute it on approval.
#[derive(Debug, Clone)]
struct PendingTool {
    agent_id: Uuid,
    plugin_id: String,
    account_id: Uuid,
    account_label: String,
    call: notiz_services::agents::ToolCall,
}

/// An in-flight handoff from a lead agent to one of its teammates. The teammate
/// runs its own completion/tool loop against `history`; when it finally
/// produces prose (not a tool call), that answer is folded back to the lead.
#[derive(Debug, Clone)]
struct Delegation {
    lead: Uuid,
    teammate: Uuid,
    /// The teammate's working transcript for this handoff (request, its tool
    /// calls and their results), kept here so the loop works even when the
    /// teammate has memory disabled.
    history: Vec<ChatMessage>,
    /// Depth guard for the teammate's own tool calls during this handoff.
    tool_depth: u32,
}

/// Its model/provider are configured afterwards from the right config panel.
#[derive(Debug, Clone)]
struct NewAgentDraft {
    name: String,
    icon: String,
    color: String,
    /// Team to add the new agent to, or `None` for ungrouped.
    team_id: Option<Uuid>,
}

impl Default for NewAgentDraft {
    fn default() -> Self {
        Self {
            name: "New agent".to_owned(),
            // A fresh face each time so new agents look distinct by default.
            icon: fastrand_face().to_string(),
            // White by default, per request; the user can recolor.
            color: "#ffffff".to_owned(),
            team_id: None,
        }
    }
}

/// Picks a pseudo-random face seed from the process clock, so each new agent
/// gets a different default mascot without pulling in an rng crate.
fn fastrand_face() -> u8 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % agent_face::FACE_STYLES as u32) as u8
}

/// Accent colors offered for agents.
const AGENT_COLORS: &[&str] = &[
    "#ffffff", "#6366f1", "#10b981", "#f59e0b", "#f43f5e", "#0ea5e9", "#8b5cf6", "#ec4899",
    "#14b8a6",
];

/// Parses a `#RRGGBB` string into a color, falling back to indigo.
fn agent_color(hex: &str) -> Color {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        )
    {
        return Color::from_rgb8(r, g, b);
    }
    INDIGO
}

/// Readable ink (black or white) to lay on top of an accent fill, so icons and
/// badges stay visible whatever color the user picked (e.g. a white accent).
fn on_accent(accent: Color) -> Color {
    let luma = 0.299 * accent.r + 0.587 * accent.g + 0.114 * accent.b;
    if luma > 0.6 {
        Color::from_rgb(0.10, 0.10, 0.14)
    } else {
        Color::WHITE
    }
}

/// Flattens a chat message into a clean one-line preview for the rail cards:
/// drops markdown emphasis/heading/list markers and collapses whitespace so the
/// card shows readable prose instead of raw `**bold**`, `#`, backticks, etc.
fn plain_preview(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    for raw in content.lines() {
        // Drop leading markdown markers: heading #, blockquote >, list bullets.
        let line = raw
            .trim()
            .trim_start_matches(['#', '>', '-', '*', '+', ' ']);
        for ch in line.chars() {
            // Strip inline emphasis/code markers; keep everything else.
            if !matches!(ch, '*' | '_' | '`' | '~') {
                out.push(ch);
            }
        }
        out.push(' ');
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Internal bookkeeping messages (raw tool-call JSON, tool results, decline
/// notes) that drive the agent loop but should not clutter the visible chat.
fn is_internal_message(message: &ChatMessage) -> bool {
    match message.role {
        ChatRole::User => {
            let trimmed = message.content.trim_start();
            trimmed.starts_with("[tool result]")
                || trimmed.starts_with("[tool error]")
                || trimmed.starts_with("[tool declined")
                || trimmed.starts_with("[teammate reply]")
                || trimmed.starts_with("[handoff")
                // A routine's prompt is injected as a User turn so the model
                // acts on it, but it isn't something the user typed — hide it so
                // the chat shows only the agent's scheduled reply.
                || trimmed.starts_with("[routine:")
        }
        ChatRole::Assistant => notiz_services::agents::parse_tool_call(&message.content).is_some(),
        ChatRole::System => true,
    }
}

/// If a message is a handoff marker (`[handoff to Name] instruction`), returns
/// `(name, instruction)`. These render as centered chips, not bubbles.
fn handoff_instruction(message: &ChatMessage) -> Option<(String, String)> {
    if message.role != ChatRole::User {
        return None;
    }
    let rest = message.content.trim_start().strip_prefix("[handoff to ")?;
    let (name, instruction) = rest.split_once(']')?;
    Some((name.trim().to_owned(), instruction.trim().to_owned()))
}

/// If a message is an inbound delegation in the teammate's own chat
/// (`(from Name) instruction`), returns `(name, instruction)`. Rendered as a
/// small "called by" chip so the teammate's chat shows who called it.
fn called_by(message: &ChatMessage) -> Option<(String, String)> {
    if message.role != ChatRole::User {
        return None;
    }
    let rest = message.content.trim_start().strip_prefix("(from ")?;
    let (name, instruction) = rest.split_once(')')?;
    Some((name.trim().to_owned(), instruction.trim().to_owned()))
}

/// The two top-level areas Notiz switches between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppView {
    Notes,
    Agents,
}

/// Draft state for the "new/edit agent" sheet. The connection itself lives in a
/// shared [`Provider`] ("source") managed in Settings; the agent only picks one.
#[derive(Debug, Clone, Default)]
struct AgentEditor {
    id: Option<Uuid>,
    name: String,
    /// The shared source this agent talks to.
    provider_id: Option<Uuid>,
    model: String,
    /// What the agent does (persona/function). Becomes the system prompt.
    role: String,
    /// Long-term memory markdown, editable from the config panel.
    memory: String,
    memory_enabled: bool,
    /// Face style seed "0".."7".
    icon: String,
    /// Accent color "#RRGGBB".
    color: String,
    /// Plugin ids this agent may use.
    enabled_plugins: Vec<String>,
    /// Team this agent belongs to, if any.
    team_id: Option<Uuid>,
    /// Whether this agent may delegate to teammates (orchestrate others).
    can_delegate: bool,
    models: Vec<String>,
    loading_models: bool,
    error: Option<String>,
    /// Whether the draft has unsaved changes. Starts clean when opened so the
    /// Save button stays disabled until the user actually edits something.
    dirty: bool,
}

/// Draft for creating/editing a shared source (provider) in Settings.
#[derive(Debug, Clone, Default)]
struct SourceEditor {
    id: Option<Uuid>,
    name: String,
    base_url: String,
    key_var: String,
    inline_key: String,
    use_env: bool,
}

impl SourceEditor {
    fn credential(&self) -> Credential {
        if self.use_env {
            Credential::Env {
                var: if self.key_var.trim().is_empty() {
                    "OPENAI_API_KEY".to_owned()
                } else {
                    self.key_var.trim().to_owned()
                },
            }
        } else if self.inline_key.trim().is_empty() {
            Credential::None
        } else {
            Credential::Inline {
                key: self.inline_key.trim().to_owned(),
            }
        }
    }
}

/// A `pick_list` option that shows a provider's name but carries its id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderOption {
    id: Uuid,
    name: String,
}

impl std::fmt::Display for ProviderOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// An agent choice for pick_lists (team lead, team assignment).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentOption {
    id: Uuid,
    name: String,
}

impl std::fmt::Display for AgentOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// A team choice for pick_lists, including the "No team" option (`id: None`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TeamOption {
    id: Option<Uuid>,
    name: String,
}

impl std::fmt::Display for TeamOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

impl Notiz {
    fn new(services: AppServices) -> (Self, Task<Message>) {
        let vault_path = services.vault_path().display().to_string();
        let initialize = service_task(
            services.clone(),
            |services| services.initialize(),
            Message::Initialized,
        );
        let agent_store =
            AgentStore::open_default().unwrap_or_else(|_| AgentStore::at("agents.json"));
        let agent_config = agent_store.load().unwrap_or_default();
        let agent_memory = AgentMemoryStore::for_vault(services.vault_path());
        let chat_agent = agent_config
            .selected_agent
            .or_else(|| agent_config.agents.first().map(|agent| agent.id));
        // Restore the selected agent's recent conversation from the hidden vault.
        let chat_messages = chat_agent
            .map(|id| agent_memory.load_history(id))
            .unwrap_or_default();
        (
            Self {
                services,
                vault_path: vault_path.clone(),
                notes: Vec::new(),
                folders: Vec::new(),
                visible_notes: Vec::new(),
                search: String::new(),
                tree_sort: TreeSort::Alphabetical,
                selected_folder: String::new(),
                folder_creator_open: false,
                folder_name: String::new(),
                note_creator_open: false,
                note_creator_title: String::new(),
                note_creator_folder: String::new(),
                hovered_note: None,
                hovered_folder: None,
                selected_notes: HashSet::new(),
                selected_folders: HashSet::new(),
                context_menu: None,
                routine_menu: None,
                agent_menu: None,
                confirm: None,
                tree_hold: None,
                tree_drag: None,
                tree_drop_target: None,
                tree_nest_target: None,
                tree_drag_progress: 0.0,
                collapsed_folders: HashSet::new(),
                active_note: None,
                editor: text_editor::Content::new(),
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
                last_snapshot_at: None,
                preview_blocks: build_preview_blocks(""),
                preview_document: selectable_preview::Document::parse("*Empty note.*"),
                title: String::new(),
                tags: String::new(),
                backlinks: Vec::new(),
                graph: KnowledgeGraph::default(),
                graph_selected: None,
                graph_view_revision: 0,
                mode: WorkspaceMode::Editor,
                open_tabs: Vec::new(),
                active_tab: None,
                sidebar_width: SIDEBAR_DEFAULT_WIDTH,
                sidebar_target: SIDEBAR_DEFAULT_WIDTH,
                sidebar_expanded_width: SIDEBAR_DEFAULT_WIDTH,
                sidebar_collapsed: false,
                sidebar_resizing: false,
                inspector_collapsed: true,
                inspector_width: INSPECTOR_COLLAPSED_WIDTH,
                inspector_target: INSPECTOR_COLLAPSED_WIDTH,
                palette_open: false,
                palette_query: String::new(),
                palette_selected: 0,
                selected_line: 0,
                link_suggestions: Vec::new(),
                link_suggestion_selected: 0,
                link_popup_dismissed: false,
                editor_scroll_ratio: 0.0,
                editor_scroll_target: 0.0,
                preview_scroll_ratio: 0.0,
                preview_scroll_target: 0.0,
                preview_scroll_programmatic: false,
                cursor_x: 0.0,
                cursor_y: 0.0,
                tab_drag: None,
                tab_hold: None,
                tab_reorder: None,
                dirty: false,
                saving: false,
                revision: 0,
                last_edit: None,
                preview_dirty: false,
                preview_building: false,
                preview_job_revision: 0,
                note_search_open: false,
                note_search_query: String::new(),
                note_search_matches: Vec::new(),
                note_search_index: 0,
                workspace_loading: None,
                workspace_mounting: false,
                vault_manager_open: false,
                vault_path_draft: vault_path.clone(),
                busy: true,
                status: "Preparing the vault…".into(),
                vault_revision: 0,
                deferred_action: None,
                external_checking: false,
                app_view: AppView::Agents,
                agent_store,
                agent_memory,
                agent_config,
                chat_agent,
                chat_messages,
                chat_input: String::new(),
                chat_sending: false,
                chat_activity: None,
                pending_tool: None,
                tool_depth: 0,
                delegation: None,
                expanded_handoffs: HashSet::new(),
                chat_anim: 0,
                agent_editor: None,
                agent_config_open: false,
                agent_config_width: 0.0,
                collapsed_teams: HashSet::new(),
                new_agent: None,
                settings_open: false,
                settings_tab: SettingsTab::Sources,
                source_editor: None,
                connecting_plugin: None,
                team_name_input: String::new(),
                agent_role: text_editor::Content::new(),
                model_options: combo_box::State::new(Vec::new()),
            },
            initialize,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Initialized(result) => match result {
                Ok(snapshot) => {
                    self.apply_snapshot(snapshot);
                    self.busy = false;
                    self.status = "Vault ready".into();
                }
                Err(error) => {
                    self.busy = false;
                    self.status = error;
                }
            },
            Message::SearchChanged(query) => {
                self.search = query.clone();
                if query.trim().is_empty() {
                    self.visible_notes = self.notes.clone();
                    return Task::none();
                }
                let services = self.services.clone();
                let sent_query = query.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || services.search(&query))
                            .await
                            .map_err(|error| error.to_string())?
                            .map_err(|error| error.to_string())
                    },
                    move |result| Message::SearchFinished(sent_query.clone(), result),
                );
            }
            Message::SearchFinished(query, result) => {
                if query == self.search {
                    match result {
                        Ok(notes) => self.visible_notes = notes,
                        Err(error) => self.status = error,
                    }
                }
            }
            Message::CycleTreeSort => {
                self.tree_sort = self.tree_sort.next();
                self.status = match self.tree_sort {
                    TreeSort::Alphabetical => "Tree sorted alphabetically".into(),
                    TreeSort::Updated => "Tree sorted by latest update".into(),
                    TreeSort::Manual => "Manual order · drag items to reorder".into(),
                };
            }
            Message::OpenFolderCreator(folder) => {
                if self.busy {
                    return Task::none();
                }
                self.palette_open = false;
                self.search.clear();
                self.visible_notes = self.notes.clone();
                reveal_folder(&mut self.collapsed_folders, &folder);
                self.context_menu = None;
                self.note_creator_open = false;
                self.note_creator_title.clear();
                self.folder_creator_open = true;
                self.selected_folder = folder;
                self.folder_name.clear();
                if self.sidebar_collapsed {
                    self.sidebar_collapsed = false;
                    self.sidebar_target = self.sidebar_expanded_width;
                }
                return iced::widget::operation::focus(folder_input_id());
            }
            Message::FolderNameChanged(name) => self.folder_name = name,
            Message::CreateFolderRequested => {
                let name = self.folder_name.trim();
                if name.is_empty() {
                    return Task::none();
                }
                let folder = if self.selected_folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{}/{name}", self.selected_folder)
                };
                self.status = "Creating folder…".into();
                return service_task(
                    self.services.clone(),
                    move |services| services.create_folder(&folder),
                    Message::FolderCreated,
                );
            }
            Message::FolderCreated(result) => match result {
                Ok(snapshot) => {
                    self.apply_snapshot(snapshot);
                    self.folder_creator_open = false;
                    self.folder_name.clear();
                    self.status = "Folder created".into();
                }
                Err(error) => self.status = error,
            },
            Message::CreateNote => {
                return self.update(Message::CreateNoteIn(self.selected_folder.clone()));
            }
            Message::CreateNoteIn(folder) => {
                if self.busy {
                    return Task::none();
                }
                self.search.clear();
                self.visible_notes = self.notes.clone();
                reveal_folder(&mut self.collapsed_folders, &folder);
                if self.sidebar_collapsed {
                    self.sidebar_collapsed = false;
                    self.sidebar_target = self.sidebar_expanded_width;
                }
                self.palette_open = false;
                self.context_menu = None;
                self.folder_creator_open = false;
                self.folder_name.clear();
                self.note_creator_open = true;
                self.note_creator_title.clear();
                self.note_creator_folder = folder;
                return iced::widget::operation::focus(note_creator_title_id());
            }
            Message::NoteCreatorTitleChanged(title) => self.note_creator_title = title,
            Message::CancelCreators => return self.update(Message::CloseOverlay),
            Message::ConfirmCreateNote => {
                if self.busy {
                    return Task::none();
                }
                if let Some(task) = self.save_before(Message::ConfirmCreateNote) {
                    return task;
                }
                let title = self.note_creator_title.trim();
                if title.is_empty() {
                    return Task::none();
                }
                self.busy = true;
                self.note_creator_open = false;
                self.status = "Creating note…".into();
                let folder = self.note_creator_folder.clone();
                let title = title.to_owned();
                return service_task(
                    self.services.clone(),
                    move |services| services.create_note_in(&title, &folder),
                    Message::Created,
                );
            }
            Message::CreateFromTemplate(template) => {
                if self.busy {
                    return Task::none();
                }
                if let Some(task) = self.save_before(Message::CreateFromTemplate(template)) {
                    return task;
                }
                self.palette_open = false;
                self.context_menu = None;
                self.note_creator_open = false;
                self.folder_creator_open = false;
                self.busy = true;
                self.status = format!("Opening {}…", template.label());
                return service_task(
                    self.services.clone(),
                    move |services| services.create_note_from_template(template),
                    Message::Created,
                );
            }
            Message::Created(result) => {
                self.busy = false;
                match result {
                    Ok(mutation) => {
                        self.apply_snapshot(mutation.snapshot);
                        self.open_note_tab(mutation.context.note.id);
                        self.apply_context(mutation.context);
                        self.mode = WorkspaceMode::Editor;
                        self.status = "Note created".into();
                        return iced::widget::operation::focus(note_editor_id());
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::OpenNote(id) => {
                if self.busy || self.active_note.as_ref().is_some_and(|note| note.id == id) {
                    if !self.busy {
                        self.open_note_tab(id);
                    }
                    return Task::none();
                }
                if let Some(task) = self.save_before(Message::OpenNote(id)) {
                    return task;
                }
                return self.load_note_task(id);
            }
            Message::Loaded(id, result) => {
                self.busy = false;
                match result {
                    Ok(context) if context.note.id == id => {
                        if self.active_tab == Some(WorkspaceTab::Note(id)) {
                            self.open_note_tab(id);
                            self.apply_context(context);
                            self.mode = WorkspaceMode::Preview;
                            self.status = "Note loaded".into();
                        }
                    }
                    Ok(_) => {}
                    Err(error) => self.status = error,
                }
            }
            Message::TitleChanged(title) => {
                if self.busy {
                    return Task::none();
                }
                self.title = title;
                self.mark_dirty();
            }
            Message::TagsChanged(tags) => {
                if self.busy {
                    return Task::none();
                }
                self.tags = tags;
                self.mark_dirty();
            }
            Message::EditorAction(action) => {
                let edited = action.is_edit();
                if edited && self.busy {
                    return Task::none();
                }
                if edited {
                    self.capture_undo_snapshot();
                }
                let scroll_lines = match &action {
                    text_editor::Action::Scroll { lines } => Some(*lines),
                    _ => None,
                };
                self.editor.perform(action);
                if edited {
                    self.link_popup_dismissed = false;
                }
                self.refresh_link_suggestions();
                if edited {
                    self.preview_dirty = true;
                    self.mark_dirty();
                }
                let line_count = self.editor.line_count().max(1);
                if let Some(lines) = scroll_lines {
                    self.editor_scroll_ratio = (self.editor_scroll_ratio
                        + lines as f32 / line_count as f32)
                        .clamp(0.0, 1.0);
                } else {
                    self.selected_line = self.editor.cursor().position.line;
                    self.editor_scroll_ratio = line_ratio(self.selected_line, line_count);
                }
                self.editor_scroll_target = self.editor_scroll_ratio;
                if self.mode == WorkspaceMode::Split {
                    let sync_line = if scroll_lines.is_some() {
                        (self.editor_scroll_ratio * line_count.saturating_sub(1) as f32).round()
                            as usize
                    } else {
                        self.selected_line
                    };
                    self.preview_scroll_target = self.preview_ratio_for_line(sync_line);
                }
            }
            Message::MoveLinkSuggestion(delta) => {
                if !self.link_suggestions.is_empty() {
                    self.link_suggestion_selected = (self.link_suggestion_selected as i32 + delta)
                        .rem_euclid(self.link_suggestions.len() as i32)
                        as usize;
                }
            }
            Message::DismissLinkSuggestions => {
                self.link_suggestions.clear();
                self.link_popup_dismissed = true;
            }
            Message::AcceptLinkSuggestion(index) => {
                if self.busy {
                    return Task::none();
                }
                let Some(suggestion) = self.link_suggestions.get(index).cloned() else {
                    return Task::none();
                };
                if complete_wikilink(&mut self.editor, &suggestion.target) {
                    self.preview_dirty = true;
                    self.mark_dirty();
                    self.link_suggestions.clear();
                    self.link_popup_dismissed = false;
                    return iced::widget::operation::focus(note_editor_id());
                }
            }
            Message::SetMode(mode) => {
                self.link_suggestions.clear();
                if mode != WorkspaceMode::Preview
                    && self.mode == WorkspaceMode::Preview
                    && (self.editor.line_count() > 350
                        || self
                            .active_note
                            .as_ref()
                            .is_some_and(|note| note.body.len() > 40_000))
                {
                    self.workspace_loading = Some(mode);
                    self.workspace_mounting = false;
                    return Task::perform(
                        async move {
                            tokio::time::sleep(Duration::from_millis(70)).await;
                            mode
                        },
                        Message::ActivateWorkspaceMode,
                    );
                }
                self.mode = mode;
                if mode != WorkspaceMode::Editor {
                    self.preview_scroll_target = self.preview_ratio_for_line(self.selected_line);
                }
            }
            Message::VimMode(mode) => {
                // Vim-like view switch (i/e = edit, r = read, s = split). The editor keeps focus
                // so Split keeps you typing in its editor pane, Preview just reads.
                let mut tasks = vec![self.update(Message::SetMode(mode))];
                if mode != WorkspaceMode::Preview {
                    tasks.push(iced::widget::operation::focus(note_editor_id()));
                }
                return Task::batch(tasks);
            }
            Message::Undo => return self.apply_history(true),
            Message::Redo => return self.apply_history(false),
            Message::ActivateWorkspaceMode(mode) => {
                if self.workspace_loading == Some(mode) {
                    self.mode = mode;
                    self.workspace_mounting = true;
                    if mode != WorkspaceMode::Editor {
                        self.preview_scroll_target =
                            self.preview_ratio_for_line(self.selected_line);
                    }
                    return Task::perform(
                        async move {
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            mode
                        },
                        Message::FinishWorkspaceModePreparation,
                    );
                }
            }
            Message::FinishWorkspaceModePreparation(mode) => {
                if self.workspace_loading == Some(mode) && self.workspace_mounting {
                    self.workspace_loading = None;
                    self.workspace_mounting = false;
                }
            }
            Message::SaveRequested => return self.save_task(),
            Message::AutosaveTick => {
                if self.preview_dirty
                    && !self.preview_building
                    && self
                        .last_edit
                        .is_some_and(|last_edit| last_edit.elapsed() >= PREVIEW_DELAY)
                {
                    return self.build_preview_task();
                }
                if self.dirty
                    && !self.saving
                    && self
                        .last_edit
                        .is_some_and(|last_edit| last_edit.elapsed() >= AUTOSAVE_DELAY)
                {
                    return self.save_task();
                }
            }
            Message::Saved(id, revision, result) => {
                self.saving = false;
                match result {
                    Ok(mutation) => {
                        self.apply_snapshot(mutation.snapshot);
                        if self.active_note.as_ref().is_some_and(|note| note.id == id) {
                            self.active_note = Some(mutation.context.note);
                            self.backlinks = mutation.context.backlinks;
                            if self.revision == revision {
                                self.dirty = false;
                                self.last_edit = None;
                            }
                        }
                        self.status = "Saved".into();
                        if let Some(action) = self.deferred_action.take() {
                            if let Some(task) = self.save_before(*action.clone()) {
                                return task;
                            }
                            return self.update(*action);
                        }
                    }
                    Err(error) => {
                        self.deferred_action = None;
                        self.dirty = true;
                        self.status = format!("Could not save: {error}");
                    }
                }
            }
            Message::HoverNote(note) => {
                self.hovered_note = note;
                if self.tree_drag.is_some() {
                    self.set_tree_drop_target(note.map(TreeItem::Note));
                }
            }
            Message::HoverFolder(folder) => {
                self.hovered_folder = folder.clone();
                if self.tree_drag.is_some() {
                    self.set_tree_drop_target(folder.map(TreeItem::Folder));
                }
            }
            Message::HoverFolderNest(folder) => {
                if self.tree_drag.is_some() {
                    self.tree_nest_target = folder;
                }
            }
            Message::HoverRootDrop(active) => {
                // Hovering the tree's free area means "drop at Root": clear any
                // row target so the whole background lights up as the drop zone.
                if self.tree_drag.is_some() && active {
                    self.tree_drop_target = None;
                    self.tree_nest_target = None;
                }
            }
            Message::ToggleFolderExpanded(folder) => {
                if !self.collapsed_folders.insert(folder.clone()) {
                    self.collapsed_folders.remove(&folder);
                }
            }
            Message::ToggleNoteSelection(id) => {
                if !self.selected_notes.insert(id) {
                    self.selected_notes.remove(&id);
                }
            }
            Message::ToggleFolderSelection(folder) => {
                if !self.selected_folders.insert(folder.clone()) {
                    self.selected_folders.remove(&folder);
                }
            }
            Message::OpenTreeContext(target) => {
                if let TreeContextTarget::Folder(folder) = &target {
                    self.selected_folder = folder.clone();
                } else if matches!(target, TreeContextTarget::Root) {
                    self.selected_folder.clear();
                }
                self.context_menu = Some(TreeContextMenu {
                    target,
                    x: self.cursor_x,
                    y: self.cursor_y,
                });
                self.folder_creator_open = false;
                self.palette_open = false;
            }
            Message::DeleteTreeItem(item) => {
                self.context_menu = None;
                self.selected_notes.clear();
                self.selected_folders.clear();
                match item {
                    TreeItem::Note(id) => {
                        self.selected_notes.insert(id);
                    }
                    TreeItem::Folder(folder) => {
                        self.selected_folders.insert(folder);
                    }
                }
                return self.update(Message::DeleteSelection);
            }
            Message::DeleteSelection => {
                if self.selected_notes.is_empty() && self.selected_folders.is_empty() {
                    return Task::none();
                }
                let folders = self.selected_folders.iter().cloned().collect::<Vec<_>>();
                let ids = self
                    .selected_notes
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.notes
                            .iter()
                            .find(|note| note.id == *id)
                            .is_none_or(|note| {
                                !folders
                                    .iter()
                                    .any(|folder| path_is_in_folder(&note.relative_path, folder))
                            })
                    })
                    .collect::<Vec<_>>();
                let services = self.services.clone();
                let pending = self
                    .active_note
                    .clone()
                    .filter(|note| {
                        self.dirty
                            && (self.selected_notes.contains(&note.id)
                                || folders
                                    .iter()
                                    .any(|folder| path_is_in_folder(&note.relative_path, folder)))
                    })
                    .map(|note| {
                        (
                            note,
                            self.title.clone(),
                            self.editor.text(),
                            self.tags.clone(),
                        )
                    });
                self.busy = true;
                self.status = format!(
                    "Moving {} selected items to Trash…",
                    ids.len() + folders.len()
                );
                let sent_ids = ids.clone();
                let sent_folders = folders.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            if let Some((note, title, body, tags)) = pending {
                                services.save_note(note, title, body, tags)?;
                            }
                            services.delete_items(&ids, &folders)
                        })
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())
                    },
                    move |result| {
                        Message::SelectionDeleted(sent_ids.clone(), sent_folders.clone(), result)
                    },
                );
            }
            Message::SelectionDeleted(ids, folders, result) => {
                self.busy = false;
                match result {
                    Ok(deleted) => {
                        let deleted_ids = ids.iter().copied().collect::<HashSet<_>>();
                        let deleted_tab_ids = self
                            .notes
                            .iter()
                            .filter(|note| {
                                deleted_ids.contains(&note.id)
                                    || folders.iter().any(|folder| {
                                        path_is_in_folder(&note.relative_path, folder)
                                    })
                            })
                            .map(|note| note.id)
                            .collect::<HashSet<_>>();
                        let active_deleted = self.active_note.as_ref().is_none_or(|note| {
                            deleted_ids.contains(&note.id)
                                || folders
                                    .iter()
                                    .any(|folder| path_is_in_folder(&note.relative_path, folder))
                        });
                        self.open_tabs.retain(|tab| {
                            !matches!(tab, WorkspaceTab::Note(id) if deleted_tab_ids.contains(id))
                        });
                        self.selected_notes.clear();
                        self.selected_folders.clear();
                        self.apply_snapshot(deleted.snapshot);
                        if active_deleted {
                            if let Some(context) = deleted.next {
                                self.open_note_tab(context.note.id);
                                self.apply_context(context);
                            } else {
                                self.clear_active_note();
                            }
                        }
                        self.status = format!(
                            "{} selected items moved to Trash",
                            ids.len() + folders.len()
                        );
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::BeginTreeInteraction(item) => {
                self.tree_hold = Some(TreeHold {
                    item: item.clone(),
                    origin_x: self.cursor_x,
                    origin_y: self.cursor_y,
                });
                self.tree_drag = None;
                self.tree_drop_target = None;
                self.tree_nest_target = None;
                return Task::perform(
                    async move {
                        tokio::time::sleep(Duration::from_millis(180)).await;
                    },
                    move |_| Message::ActivateTreeDrag(item),
                );
            }
            Message::ActivateTreeDrag(item) => {
                if let Some(origin_x) = self
                    .tree_hold
                    .as_ref()
                    .filter(|hold| hold.item == item)
                    .map(|hold| hold.origin_x)
                {
                    let target = self
                        .hovered_note
                        .map(TreeItem::Note)
                        .or_else(|| self.hovered_folder.clone().map(TreeItem::Folder));
                    self.set_tree_drop_target(target);
                    self.tree_drag = Some(TreeDrag {
                        item,
                        origin_x,
                        active: true,
                    });
                }
            }
            Message::EndTreeInteraction => return self.finish_tree_interaction(),
            Message::TreeNoteMoved(id, result) => match result {
                Ok(mutation) => {
                    self.apply_snapshot(mutation.snapshot);
                    if self.active_note.as_ref().is_some_and(|note| note.id == id) {
                        self.apply_context(mutation.context);
                    }
                    self.status = "Note moved".into();
                }
                Err(error) => self.status = error,
            },
            Message::TreeFolderMoved(source, result) => match result {
                Ok(mutation) => {
                    if self.selected_folder == source
                        || self.selected_folder.starts_with(&format!("{source}/"))
                    {
                        self.selected_folder = format!(
                            "{}{}",
                            mutation.folder,
                            self.selected_folder
                                .strip_prefix(&source)
                                .unwrap_or_default()
                        );
                    }
                    self.apply_snapshot(mutation.snapshot);
                    self.status = format!("Folder moved to {}", mutation.folder);
                    if let Some(id) = self.active_note.as_ref().map(|note| note.id) {
                        return self.load_note_task(id);
                    }
                }
                Err(error) => self.status = error,
            },
            Message::TreeOrderSaved(result) => match result {
                Ok(snapshot) => {
                    self.apply_snapshot(snapshot);
                    self.status = "Order updated".into();
                }
                Err(error) => self.status = error,
            },
            Message::RefreshRequested => {
                if self.dirty {
                    return self.save_task();
                }
                self.busy = true;
                self.status = "Reindexing Markdown…".into();
                return service_task(
                    self.services.clone(),
                    |services| services.refresh(),
                    Message::Refreshed,
                );
            }
            Message::Refreshed(result) => {
                self.busy = false;
                match result {
                    Ok(snapshot) => {
                        self.apply_snapshot(snapshot);
                        self.status = "Index updated".into();
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::MarkdownLinkClicked(uri) => {
                if let Some(target) = internal_link_target(&uri) {
                    let services = self.services.clone();
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || services.resolve_link(&target))
                                .await
                                .map_err(|error| error.to_string())?
                                .map_err(|error| error.to_string())
                        },
                        Message::LinkResolved,
                    );
                }
                self.status = format!("External link: {uri}");
            }
            Message::LinkResolved(result) => match result {
                Ok(Some(id)) => return self.update(Message::OpenNote(id)),
                Ok(None) => self.status = "No note matches this link yet".into(),
                Err(error) => self.status = error,
            },
            Message::Graph(graph::Message::SelectNode(id)) => {
                self.graph_selected = Some(id);
            }
            Message::Graph(graph::Message::NodeMoved(id, x, y)) => {
                if let Some(node) = self.graph.nodes.iter_mut().find(|node| node.id == id) {
                    node.x = x;
                    node.y = y;
                    self.graph_selected = Some(id);
                    return service_task(
                        self.services.clone(),
                        move |services| services.save_graph_node_position(id, x, y),
                        Message::GraphPositionSaved,
                    );
                }
            }
            Message::GraphPositionSaved(result) => {
                self.status = match result {
                    Ok(()) => "Node position saved".into(),
                    Err(error) => format!("Could not save position: {error}"),
                };
            }
            Message::ResetGraphView => {
                self.graph_view_revision = self.graph_view_revision.wrapping_add(1);
            }
            Message::Graph(graph::Message::OpenNote(id)) => {
                return self.update(Message::OpenNote(id));
            }
            Message::OpenHome => {
                if self.busy {
                    return Task::none();
                }
                if let Some(task) = self.save_before(Message::OpenHome) {
                    return task;
                }
                self.active_tab = None;
            }
            Message::OpenGraph => {
                self.open_tab(WorkspaceTab::Graph);
            }
            Message::SelectTab(tab) => {
                if self.active_tab == Some(tab) {
                    return Task::none();
                }
                return match tab {
                    WorkspaceTab::Graph => {
                        self.active_tab = Some(tab);
                        Task::none()
                    }
                    WorkspaceTab::Note(id) => self.update(Message::OpenNote(id)),
                };
            }
            Message::CloseTab(tab) => {
                if self.busy {
                    return Task::none();
                }
                if self.active_tab == Some(tab)
                    && let Some(task) = self.save_before(Message::CloseTab(tab))
                {
                    return task;
                }
                if self.tab_hold == Some(tab) {
                    self.tab_hold = None;
                }
                if self.tab_drag.is_some_and(|drag| drag.tab == tab) {
                    self.tab_drag = None;
                }
                if self
                    .tab_reorder
                    .is_some_and(|animation| animation.first == tab || animation.second == tab)
                {
                    self.tab_reorder = None;
                }
                let was_active = self.active_tab == Some(tab);
                self.open_tabs.retain(|open| *open != tab);
                if was_active {
                    let next = self.open_tabs.last().copied();
                    self.active_tab = next;
                    return match next {
                        Some(WorkspaceTab::Note(id)) => self.load_note_task(id),
                        Some(WorkspaceTab::Graph) | None => Task::none(),
                    };
                }
            }
            Message::BeginTabDrag(tab) => {
                let switch = self.update(Message::SelectTab(tab));
                self.tab_hold = Some(tab);
                self.tab_drag = None;
                let hold = Task::perform(
                    async move {
                        tokio::time::sleep(Duration::from_millis(180)).await;
                    },
                    move |_| Message::ActivateTabDrag(tab),
                );
                return Task::batch([switch, hold]);
            }
            Message::ActivateTabDrag(tab) => {
                if self.tab_hold == Some(tab) {
                    self.tab_drag = Some(TabDrag {
                        tab,
                        last_x: self.cursor_x,
                    });
                }
            }
            Message::EndTabDrag => {
                self.tab_hold = None;
                if self.tab_drag.take().is_some()
                    && let Some(animation) = self.tab_reorder.as_mut()
                {
                    animation.target = if animation.target >= 0.5 { 1.0 } else { 0.0 };
                    animation.finish_after = true;
                }
            }
            Message::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                if self.sidebar_collapsed {
                    self.sidebar_expanded_width = self
                        .sidebar_width
                        .max(SIDEBAR_MIN_WIDTH)
                        .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                    self.sidebar_target = SIDEBAR_COLLAPSED_WIDTH;
                } else {
                    self.sidebar_target = self
                        .sidebar_expanded_width
                        .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                }
            }
            Message::ToggleInspector => {
                self.inspector_collapsed = !self.inspector_collapsed;
                self.inspector_target = if self.inspector_collapsed {
                    INSPECTOR_COLLAPSED_WIDTH
                } else {
                    INSPECTOR_WIDTH
                };
            }
            Message::SidebarResizeStart => self.sidebar_resizing = true,
            Message::SidebarCursorMoved(x, y) => {
                self.cursor_x = x;
                self.cursor_y = y;
                if self.tree_drag.is_none()
                    && let Some(hold) = self.tree_hold.as_ref()
                    && ((x - hold.origin_x).powi(2) + (y - hold.origin_y).powi(2)).sqrt() >= 4.0
                {
                    return self.update(Message::ActivateTreeDrag(hold.item.clone()));
                }
                if self.sidebar_resizing && !self.sidebar_collapsed {
                    self.sidebar_width = x.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                    self.sidebar_target = self.sidebar_width;
                    self.sidebar_expanded_width = self.sidebar_width;
                }
                if let Some(drag) = self.tab_drag {
                    let delta = x - drag.last_x;
                    if let Some(animation) = self.tab_reorder {
                        let dragged_first = drag.tab == animation.first;
                        let other = if dragged_first {
                            animation.second
                        } else {
                            animation.first
                        };
                        let directional_delta = if dragged_first { delta } else { -delta };
                        let travel = self.tab_width(other) + 7.0;
                        if let Some(animation) = self.tab_reorder.as_mut() {
                            animation.target = (directional_delta / travel).clamp(0.0, 1.0);
                        }
                    } else if delta.abs() >= 24.0
                        && let Some(index) = self.open_tabs.iter().position(|tab| *tab == drag.tab)
                    {
                        let next = if delta > 0.0 {
                            (index + 1).min(self.open_tabs.len().saturating_sub(1))
                        } else {
                            index.saturating_sub(1)
                        };
                        if next != index {
                            let (first, second) = if index < next {
                                (self.open_tabs[index], self.open_tabs[next])
                            } else {
                                (self.open_tabs[next], self.open_tabs[index])
                            };
                            let travel = self.tab_width(self.open_tabs[next]) + 7.0;
                            self.tab_reorder = Some(TabReorderAnimation {
                                first,
                                second,
                                progress: 0.0,
                                target: (delta.abs() / travel).clamp(0.0, 1.0),
                                finish_after: false,
                            });
                        }
                    }
                }
            }
            Message::SidebarResizeEnd => {
                self.sidebar_resizing = false;
                if self.tab_drag.is_some() || self.tab_hold.is_some() {
                    return self.update(Message::EndTabDrag);
                }
                if self.tree_drag.is_some() || self.tree_hold.is_some() {
                    return self.update(Message::EndTreeInteraction);
                }
            }
            Message::TogglePalette => {
                self.palette_open = !self.palette_open;
                self.palette_query.clear();
                self.palette_selected = 0;
                if self.palette_open {
                    return iced::widget::operation::focus(palette_input_id());
                }
            }
            Message::CloseWindow(id) => {
                if self.busy {
                    return Task::none();
                }
                if let Some(task) = self.save_before(Message::CloseWindow(id)) {
                    return task;
                }
                return iced::window::close(id);
            }
            Message::CloseOverlay => {
                self.context_menu = None;
                self.routine_menu = None;
                self.agent_menu = None;
                self.folder_creator_open = false;
                self.folder_name.clear();
                self.note_creator_open = false;
                self.note_creator_title.clear();
                self.note_creator_folder.clear();
                self.palette_open = false;
                self.palette_query.clear();
                self.palette_selected = 0;
                self.vault_manager_open = false;
            }
            Message::ToggleVaultManager => {
                self.vault_manager_open = !self.vault_manager_open;
                self.palette_open = false;
                self.context_menu = None;
                self.note_creator_open = false;
                self.vault_path_draft = self.vault_path.clone();
                if self.vault_manager_open {
                    return iced::widget::operation::focus(vault_path_input_id());
                }
            }
            Message::VaultPathChanged(path) => self.vault_path_draft = path,
            Message::OpenVaultRequested | Message::CreateVaultRequested => {
                if self.busy || self.vault_path_draft.trim().is_empty() {
                    return Task::none();
                }
                let create = matches!(message, Message::CreateVaultRequested);
                if let Some(task) = self.save_before(message) {
                    return task;
                }
                self.busy = true;
                return self.switch_vault_task(create);
            }
            Message::VaultSwitched(result) => {
                self.busy = false;
                match result {
                    Ok((services, snapshot)) => {
                        self.services = services;
                        self.vault_path = self.services.vault_path().display().to_string();
                        self.vault_path_draft = self.vault_path.clone();
                        self.vault_manager_open = false;
                        self.reset_workspace_for_vault(snapshot);
                        self.status = "Vault ready".into();
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::PaletteQueryChanged(query) => {
                self.palette_query = query;
                self.palette_selected = 0;
            }
            Message::PaletteMove(delta) => {
                if self.palette_open {
                    let count = self.palette_entries().len();
                    if count > 0 {
                        self.palette_selected = if delta < 0 {
                            self.palette_selected.saturating_sub(1)
                        } else {
                            (self.palette_selected + 1).min(count - 1)
                        };
                    }
                }
            }
            Message::PaletteSubmit => {
                if self.palette_open {
                    let action = self
                        .palette_entries()
                        .get(self.palette_selected)
                        .map(|entry| entry.action.clone());
                    if let Some(action) = action {
                        return self.update(Message::PaletteExecute(action));
                    }
                }
            }
            Message::PaletteExecute(action) => {
                self.palette_open = false;
                self.palette_query.clear();
                self.palette_selected = 0;
                return match action {
                    PaletteAction::CreateNote => {
                        self.update(Message::CreateNoteIn(self.selected_folder.clone()))
                    }
                    PaletteAction::CreateFolder => {
                        self.update(Message::OpenFolderCreator(String::new()))
                    }
                    PaletteAction::OpenTree => {
                        if self.sidebar_collapsed {
                            self.sidebar_collapsed = false;
                            self.sidebar_target = self.sidebar_expanded_width;
                        }
                        Task::none()
                    }
                    PaletteAction::CreateFromTemplate(template) => {
                        self.update(Message::CreateFromTemplate(template))
                    }
                    PaletteAction::OpenGraph => self.update(Message::OpenGraph),
                    PaletteAction::ToggleInspector => {
                        self.inspector_collapsed = false;
                        self.inspector_target = INSPECTOR_WIDTH;
                        Task::none()
                    }
                    PaletteAction::SetMode(mode) => self.update(Message::SetMode(mode)),
                    PaletteAction::Save => self.update(Message::SaveRequested),
                    PaletteAction::Refresh => self.update(Message::RefreshRequested),
                    PaletteAction::OpenNote(id) => self.update(Message::OpenNote(id)),
                };
            }
            Message::PreviewScrolled(ratio) => {
                let ratio = ratio.clamp(0.0, 1.0);
                if self.preview_scroll_programmatic {
                    self.preview_scroll_programmatic = false;
                    self.preview_scroll_ratio = ratio;
                    return Task::none();
                }
                self.preview_scroll_target = ratio;
                if self.mode == WorkspaceMode::Split {
                    let line_count = self.editor.line_count().max(1);
                    let target_line = self.preview_line_for_ratio(ratio);
                    let target_editor_ratio = line_ratio(target_line, line_count);
                    let lines = ((target_editor_ratio - self.editor_scroll_ratio)
                        * line_count as f32)
                        .round() as i32;
                    if lines != 0 {
                        self.editor.perform(text_editor::Action::Scroll { lines });
                    }
                    self.editor_scroll_ratio = target_editor_ratio;
                    self.editor_scroll_target = target_editor_ratio;
                    self.selected_line = target_line;
                }
                self.preview_scroll_ratio = ratio;
            }
            Message::ToggleNoteSearch => {
                self.note_search_open = !self.note_search_open;
                if self.note_search_open {
                    return iced::widget::operation::focus(note_search_input_id());
                }
                self.note_search_query.clear();
                self.note_search_matches.clear();
                self.note_search_index = 0;
            }
            Message::NoteSearchChanged(query) => {
                self.note_search_query = query;
                self.refresh_note_search();
                if !self.note_search_matches.is_empty() {
                    return self.navigate_note_search(0);
                }
            }
            Message::NavigateNoteSearch(delta) => {
                return self.navigate_note_search(delta);
            }
            Message::PreviewPrepared(revision, sources, document) => {
                if revision == self.revision {
                    self.preview_job_revision = revision;
                    self.preview_blocks =
                        sources.into_iter().map(preview_block_from_source).collect();
                    self.preview_document = document;
                    self.preview_building = false;
                    self.preview_dirty = false;
                } else {
                    self.preview_building = false;
                }
            }
            Message::AnimationTick => {
                if self.chat_sending {
                    self.chat_anim = self.chat_anim.wrapping_add(1);
                }
                animate_ratio(
                    &mut self.tree_drag_progress,
                    if self.tree_drag.is_some() { 1.0 } else { 0.0 },
                    0.30 * ANIM_FRAME_SCALE,
                );
                if self.preview_building && self.preview_job_revision != self.revision {
                    self.preview_building = false;
                }
                // While the user is dragging the edge, track the pointer exactly;
                // otherwise ease toward the target. Speeds are scaled per frame so
                // the motion feels the same but runs smoother at 120Hz.
                if self.sidebar_resizing {
                    self.sidebar_width = self.sidebar_target;
                } else {
                    animate_value_dt(
                        &mut self.sidebar_width,
                        self.sidebar_target,
                        0.30,
                        ANIM_FRAME_SCALE,
                    );
                }
                animate_value_dt(
                    &mut self.inspector_width,
                    self.inspector_target,
                    0.28,
                    ANIM_FRAME_SCALE,
                );
                let agent_config_target = if self.agent_config_open && self.agent_editor.is_some() {
                    INSPECTOR_WIDTH
                } else {
                    0.0
                };
                animate_value_dt(
                    &mut self.agent_config_width,
                    agent_config_target,
                    0.28,
                    ANIM_FRAME_SCALE,
                );
                // Once the config panel has fully slid away, release its editor.
                if !self.agent_config_open && self.agent_config_width <= 1.0 {
                    self.agent_config_width = 0.0;
                    self.agent_editor = None;
                }
                let before = self.preview_scroll_ratio;
                animate_ratio(
                    &mut self.preview_scroll_ratio,
                    self.preview_scroll_target,
                    0.24 * ANIM_FRAME_SCALE,
                );
                if (before - self.preview_scroll_ratio).abs() > f32::EPSILON
                    && self.mode != WorkspaceMode::Editor
                {
                    self.preview_scroll_programmatic = true;
                    return snap_preview(self.preview_scroll_ratio);
                }
                if let Some(mut animation) = self.tab_reorder {
                    let distance = animation.target - animation.progress;
                    if distance.abs() < 0.004 {
                        animation.progress = animation.target;
                    } else {
                        animation.progress += distance * 0.38 * ANIM_FRAME_SCALE;
                    }
                    if animation.target >= 0.999 && animation.progress >= 0.985 {
                        let first = self
                            .open_tabs
                            .iter()
                            .position(|tab| *tab == animation.first);
                        let second = self
                            .open_tabs
                            .iter()
                            .position(|tab| *tab == animation.second);
                        if let (Some(first), Some(second)) = (first, second) {
                            let dragged_first = self
                                .tab_drag
                                .is_some_and(|drag| drag.tab == animation.first);
                            let travel = if dragged_first {
                                self.tab_width(animation.second) + 7.0
                            } else {
                                self.tab_width(animation.first) + 7.0
                            };
                            if let Some(drag) = self.tab_drag.as_mut() {
                                drag.last_x += if dragged_first { travel } else { -travel };
                            }
                            self.open_tabs.swap(first, second);
                        }
                        self.tab_reorder = None;
                    } else if animation.target <= 0.001
                        && animation.progress <= 0.015
                        && animation.finish_after
                    {
                        self.tab_reorder = None;
                    } else {
                        self.tab_reorder = Some(animation);
                    }
                }
            }
            Message::ExternalTick => {
                let routines = self.due_routines();
                if self.busy || self.dirty || self.saving || self.external_checking {
                    return routines;
                }
                self.external_checking = true;
                return Task::batch([
                    routines,
                    service_task(
                        self.services.clone(),
                        |services| services.vault_revision(),
                        Message::RevisionChecked,
                    ),
                ]);
            }
            Message::RevisionChecked(result) => {
                self.external_checking = false;
                match result {
                    Ok(revision) if revision != self.vault_revision => {
                        self.busy = true;
                        self.status = "External change detected; reindexing…".into();
                        return service_task(
                            self.services.clone(),
                            |services| services.refresh(),
                            Message::Refreshed,
                        );
                    }
                    Ok(_) => {}
                    Err(error) => self.status = error,
                }
            }
            Message::SetAppView(view) => {
                self.app_view = view;
                if view == AppView::Agents && self.chat_agent.is_none() {
                    self.chat_agent = self.agent_config.agents.first().map(|agent| agent.id);
                }
            }
            Message::SelectChatAgent(id) => {
                let switched = self.chat_agent != Some(id);
                if switched {
                    self.chat_messages = self.agent_memory.load_history(id);
                }
                self.chat_agent = Some(id);
                self.agent_config.selected_agent = Some(id);
                if self.agent_config_open {
                    let task = self.open_agent_editor(Some(id));
                    self.persist_agents();
                    // Opening an agent lands on its latest message.
                    return Task::batch([task, scroll_chat_to_bottom()]);
                }
                self.persist_agents();
                if switched {
                    return scroll_chat_to_bottom();
                }
            }
            Message::ToggleTeamFolder(team_id) => {
                if !self.collapsed_teams.insert(team_id) {
                    self.collapsed_teams.remove(&team_id);
                }
            }
            Message::ToggleRoutine(id) => {
                if let Some(routine) = self.agent_config.routines.iter_mut().find(|r| r.id == id) {
                    routine.enabled = !routine.enabled;
                    if routine.enabled {
                        // Re-arm from now so a long-disabled routine doesn't
                        // immediately fire for every missed slot.
                        routine.advance_past(chrono::Utc::now().timestamp());
                    }
                    self.persist_agents();
                }
            }
            Message::RemoveRoutine(id) => {
                self.routine_menu = None;
                self.agent_config.routines.retain(|r| r.id != id);
                self.persist_agents();
            }
            Message::OpenRoutineMenu(id) => {
                self.routine_menu = Some((id, self.cursor_x, self.cursor_y));
            }
            Message::EditRoutine(id) => {
                self.routine_menu = None;
                if let Some(routine) = self.agent_config.routines.iter().find(|r| r.id == id) {
                    // Drop the routine's current prompt into the composer so the
                    // user can tweak it and ask the agent to update the routine.
                    self.chat_input = format!(
                        "Update the routine \"{}\" ({}). New instructions:\n{}",
                        routine.title,
                        humanize_cadence(routine.every_minutes),
                        routine.prompt
                    );
                    return iced::widget::operation::focus(chat_input_id());
                }
            }
            Message::RunRoutine(id) => {
                return self.run_routine(id);
            }
            Message::ChatInputChanged(value) => self.chat_input = value,
            Message::SendChat => {
                let prompt = self.chat_input.trim().to_owned();
                if prompt.is_empty() || self.chat_sending {
                    return Task::none();
                }
                let Some(agent_id) = self.chat_agent else {
                    self.status = "Create an agent first".into();
                    return Task::none();
                };
                if self.agent_config.agent(agent_id).is_none() {
                    self.status = "Create an agent first".into();
                    return Task::none();
                }
                self.chat_input.clear();
                self.chat_messages
                    .push(ChatMessage::now(ChatRole::User, prompt));
                self.tool_depth = 0;
                self.persist_history(agent_id);
                return Task::batch([scroll_chat_to_bottom(), self.fire_completion(agent_id)]);
            }
            Message::ChatReplied(responder, result) => {
                self.chat_sending = false;
                self.chat_activity = None;
                match result {
                    Ok(completion) => {
                        let reply = completion.content;
                        let usage = completion.usage;
                        // A tool call? Route reads to auto-run, writes to approval.
                        if let Some(task) = self.handle_tool_reply(responder, &reply) {
                            return task;
                        }
                        // If this agent may delegate and its whole reply is a
                        // `@teammate …` handoff, run that teammate and fold its
                        // answer back to this (lead) agent — do NOT also show the
                        // raw `@teammate …` line as a chat bubble (that is what
                        // caused the duplicate); the handoff chip stands in for it.
                        let team = self.teammates_for(responder);
                        if let Some((name, instruction)) =
                            notiz_services::agents::parse_delegation(&reply, &team)
                            && let Some(target) = self
                                .agent_config
                                .agents
                                .iter()
                                .find(|a| a.name.eq_ignore_ascii_case(&name))
                                .map(|a| a.id)
                        {
                            return Task::batch([
                                scroll_chat_to_bottom(),
                                self.delegate_to(responder, target, instruction),
                            ]);
                        }
                        let mut message = ChatMessage::now(ChatRole::Assistant, reply.clone());
                        message.usage = usage;
                        self.chat_messages.push(message);
                        self.persist_history(responder);
                        return scroll_chat_to_bottom();
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::TeammateReplied(result) => {
                self.chat_sending = false;
                self.chat_activity = None;
                let Some(mut delegation) = self.delegation.take() else {
                    return Task::none();
                };
                let completion = match result {
                    Ok(completion) => completion,
                    Err(error) => {
                        self.status = error;
                        return Task::none();
                    }
                };
                let reply = completion.content;

                // The teammate may want to use its own tools (search email, read
                // notes, …). Run reads immediately and loop; this is why a
                // delegated Mailer can actually fetch the inbox instead of giving
                // up. Writes by a delegated agent are not auto-approved — they
                // fall through to prose and the lead/user sees the intent.
                if let Some(call) = notiz_services::agents::parse_tool_call(&reply) {
                    delegation
                        .history
                        .push(ChatMessage::now(ChatRole::Assistant, reply.clone()));
                    if let Some(task) = self.run_teammate_tool(&mut delegation, &call) {
                        self.delegation = Some(delegation);
                        return task;
                    }
                    // Not a runnable read tool: record the failure and let the
                    // teammate try again (bounded by tool_depth below).
                }

                // Prose answer: save to the teammate's own history (so its chat
                // shows the call-and-response) and fold back to the lead.
                if self
                    .agent_config
                    .agent(delegation.teammate)
                    .is_some_and(|a| a.memory_enabled)
                {
                    let mut history = self.agent_memory.load_history(delegation.teammate);
                    history.push(ChatMessage::now(ChatRole::Assistant, reply.clone()));
                    let _ = self
                        .agent_memory
                        .save_history(delegation.teammate, &history);
                }
                let lead = delegation.lead;
                self.chat_messages.push(ChatMessage {
                    role: ChatRole::User,
                    content: format!("[teammate reply]\n{reply}"),
                    at: None,
                    usage: None,
                });
                self.persist_history(lead);
                return Task::batch([scroll_chat_to_bottom(), self.fire_completion(lead)]);
            }
            Message::TeammateToolFinished(result) => {
                self.chat_sending = false;
                let Some(mut delegation) = self.delegation.take() else {
                    return Task::none();
                };
                let summary = match result {
                    Ok(output) => output,
                    Err(error) => format!("Tool error: {error}"),
                };
                delegation.history.push(ChatMessage::now(
                    ChatRole::User,
                    format!("[tool result]\n{summary}"),
                ));
                self.delegation = Some(delegation);
                return self.fire_teammate();
            }
            Message::ToolFinished(agent_id, result) => {
                let summary = match result {
                    Ok(output) => output,
                    Err(error) => format!("Tool error: {error}"),
                };
                // Feed the tool result back as context and let the model continue.
                self.chat_messages.push(ChatMessage {
                    role: ChatRole::User,
                    content: format!("[tool result]\n{summary}"),
                    at: None,
                    usage: None,
                });
                self.persist_history(agent_id);
                return self.fire_completion(agent_id);
            }
            Message::ApproveTool => {
                if let Some(pending) = self.pending_tool.take() {
                    if pending.plugin_id == "schedule_routine" {
                        return self.save_routine_from(pending);
                    }
                    return self.execute_tool(pending);
                }
            }
            Message::RejectTool => {
                if let Some(pending) = self.pending_tool.take() {
                    self.chat_messages.push(ChatMessage {
                        role: ChatRole::User,
                        content: "[tool declined by user]".to_owned(),
                        at: None,
                        usage: None,
                    });
                    self.persist_history(pending.agent_id);
                    return self.fire_completion(pending.agent_id);
                }
            }
            Message::ToggleHandoff(index) => {
                if !self.expanded_handoffs.remove(&index) {
                    self.expanded_handoffs.insert(index);
                }
            }
            Message::ClearChat => {
                self.chat_messages.clear();
                self.pending_tool = None;
                self.chat_activity = None;
                self.expanded_handoffs.clear();
                if let Some(id) = self.chat_agent {
                    let _ = self.agent_memory.save_history(id, &[]);
                }
            }
            Message::OpenAgentMenu(id) => {
                self.agent_menu = Some((id, self.cursor_x, self.cursor_y));
            }
            Message::OpenAgentEditor(id) => {
                self.agent_menu = None;
                self.chat_agent = Some(id);
                self.agent_config.selected_agent = Some(id);
                self.chat_messages = self.agent_memory.load_history(id);
                self.agent_config_open = true;
                return self.open_agent_editor(Some(id));
            }
            Message::RequestConfirm(action) => {
                self.agent_menu = None;
                self.confirm = Some(action);
            }
            Message::ConfirmNo => {
                self.confirm = None;
            }
            Message::ConfirmYes => {
                if let Some(action) = self.confirm.take() {
                    match action {
                        ConfirmAction::DeleteAgent { id, .. } => {
                            return self.update(Message::DeleteAgent(id));
                        }
                        ConfirmAction::ClearChat { .. } => {
                            return self.update(Message::ClearChat);
                        }
                    }
                }
            }
            Message::AgentEditorField(field) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    match field {
                        AgentField::Name(value) => editor.name = value,
                        AgentField::Model(value) => editor.model = value,
                        AgentField::Memory(value) => editor.memory = value,
                    }
                    editor.dirty = true;
                }
            }
            Message::AgentRoleAction(action) => {
                let edit = action.is_edit();
                self.agent_role.perform(action);
                if edit && let Some(editor) = self.agent_editor.as_mut() {
                    editor.dirty = true;
                }
            }
            Message::AgentEditorSelectProvider(option) => {
                let provider = if let Some(editor) = self.agent_editor.as_mut() {
                    editor.provider_id = Some(option.id);
                    editor.models.clear();
                    editor.loading_models = true;
                    editor.error = None;
                    editor.dirty = true;
                    self.model_options = combo_box::State::new(Vec::new());
                    self.agent_config.provider(option.id).cloned()
                } else {
                    None
                };
                if let Some(provider) = provider {
                    return Task::perform(
                        notiz_services::agents::list_models(provider),
                        |result| {
                            Message::AgentEditorModelsFetched(
                                result.map_err(|error| error.to_string()),
                            )
                        },
                    );
                }
            }
            Message::AgentEditorToggleMemory(enabled) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.memory_enabled = enabled;
                    editor.dirty = true;
                }
            }
            Message::AgentEditorToggleDelegate(enabled) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.can_delegate = enabled;
                    editor.dirty = true;
                }
            }
            Message::AgentEditorIcon(seed) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.icon = seed;
                    editor.dirty = true;
                }
            }
            Message::AgentEditorColor(hex) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.color = hex;
                    editor.dirty = true;
                }
            }
            Message::AgentEditorTeam(team_id) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.team_id = team_id;
                    editor.dirty = true;
                }
            }
            Message::NewAgentTeam(team_id) => {
                if let Some(draft) = self.new_agent.as_mut() {
                    draft.team_id = team_id;
                }
            }
            Message::TeamNameInput(value) => self.team_name_input = value,
            Message::CreateTeam => {
                let name = self.team_name_input.trim();
                if !name.is_empty() {
                    self.agent_config.teams.push(notiz_services::agents::Team {
                        id: Uuid::new_v4(),
                        name: name.to_owned(),
                        lead: None,
                    });
                    self.team_name_input.clear();
                    self.persist_agents();
                }
            }
            Message::RenameTeam(id, value) => {
                if let Some(team) = self.agent_config.teams.iter_mut().find(|t| t.id == id) {
                    team.name = value;
                    self.persist_agents();
                }
            }
            Message::SetTeamLead(id, lead) => {
                if let Some(team) = self.agent_config.teams.iter_mut().find(|t| t.id == id) {
                    team.lead = lead;
                    self.persist_agents();
                }
            }
            Message::MoveTeam(id, up) => {
                if let Some(index) = self.agent_config.teams.iter().position(|t| t.id == id) {
                    let target = if up {
                        index.checked_sub(1)
                    } else if index + 1 < self.agent_config.teams.len() {
                        Some(index + 1)
                    } else {
                        None
                    };
                    if let Some(target) = target {
                        self.agent_config.teams.swap(index, target);
                        self.persist_agents();
                    }
                }
            }
            Message::DeleteTeam(id) => {
                self.agent_config.teams.retain(|t| t.id != id);
                for agent in &mut self.agent_config.agents {
                    if agent.team_id == Some(id) {
                        agent.team_id = None;
                    }
                }
                self.persist_agents();
            }
            Message::AgentEditorFetchModels => {
                let provider = self
                    .agent_editor
                    .as_ref()
                    .and_then(|editor| editor.provider_id)
                    .and_then(|id| self.agent_config.provider(id))
                    .cloned();
                if let (Some(editor), Some(provider)) = (self.agent_editor.as_mut(), provider) {
                    editor.loading_models = true;
                    editor.error = None;
                    return Task::perform(
                        notiz_services::agents::list_models(provider),
                        |result| {
                            Message::AgentEditorModelsFetched(
                                result.map_err(|error| error.to_string()),
                            )
                        },
                    );
                } else if let Some(editor) = self.agent_editor.as_mut() {
                    editor.error = Some("Pick a source first (manage sources in Settings).".into());
                }
            }
            Message::AgentEditorModelsFetched(result) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.loading_models = false;
                    match result {
                        Ok(models) => {
                            if editor.model.is_empty() {
                                editor.model = models.first().cloned().unwrap_or_default();
                            }
                            self.model_options = combo_box::State::new(models.clone());
                            editor.models = models;
                        }
                        Err(error) => editor.error = Some(error),
                    }
                }
            }
            Message::SaveAgentEditor => {
                if let Some(mut editor) = self.agent_editor.take() {
                    editor.role = self.agent_role.text();
                    let agent_id = editor.id;
                    self.commit_agent_editor(editor);
                    self.persist_agents();
                    // Keep the config panel open on the saved agent.
                    if self.agent_config_open {
                        let id = agent_id.or(self.chat_agent);
                        return self.open_agent_editor(id);
                    }
                }
            }
            Message::DeleteAgent(id) => {
                self.agent_config.agents.retain(|agent| agent.id != id);
                let _ = self.agent_memory.forget(id);
                if self.chat_agent == Some(id) {
                    self.chat_agent = self.agent_config.agents.first().map(|agent| agent.id);
                    self.agent_config.selected_agent = self.chat_agent;
                    self.chat_messages = self
                        .chat_agent
                        .map(|id| self.agent_memory.load_history(id))
                        .unwrap_or_default();
                }
                self.agent_editor = None;
                self.agent_config_open = false;
                self.persist_agents();
            }
            Message::ToggleAgentConfig => {
                self.agent_config_open = !self.agent_config_open;
                if self.agent_config_open {
                    return self.open_agent_editor(self.chat_agent);
                }
                // Keep the editor alive so the panel can slide out; the tick
                // drops it once the animated width reaches zero.
            }
            Message::OpenNewAgent => self.new_agent = Some(NewAgentDraft::default()),
            Message::CancelNewAgent => self.new_agent = None,
            Message::NewAgentName(value) => {
                if let Some(draft) = self.new_agent.as_mut() {
                    draft.name = value;
                }
            }
            Message::NewAgentIcon(icon) => {
                if let Some(draft) = self.new_agent.as_mut() {
                    draft.icon = icon;
                }
            }
            Message::NewAgentColor(color) => {
                if let Some(draft) = self.new_agent.as_mut() {
                    draft.color = color;
                }
            }
            Message::CreateAgent => {
                if let Some(draft) = self.new_agent.take() {
                    // Reuse the first existing provider (seeded Driva) so the new
                    // agent can chat immediately; the model is tuned afterwards.
                    let provider_id = self
                        .agent_config
                        .providers
                        .first()
                        .map(|provider| provider.id);
                    let (provider_id, model) = match provider_id {
                        Some(id) => (id, "gpt-6.1-terra".to_owned()),
                        None => {
                            let provider = Provider {
                                id: Uuid::new_v4(),
                                name: "Driva".to_owned(),
                                base_url: "http://ai-server.netbird.driva.io:8317/v1".to_owned(),
                                credential: Credential::Env {
                                    var: "OPENAI_API_KEY".to_owned(),
                                },
                            };
                            let id = provider.id;
                            self.agent_config.providers.push(provider);
                            (id, "gpt-6.1-terra".to_owned())
                        }
                    };
                    let name = if draft.name.trim().is_empty() {
                        "Agent".to_owned()
                    } else {
                        draft.name.trim().to_owned()
                    };
                    let agent = Agent {
                        id: Uuid::new_v4(),
                        name,
                        provider_id,
                        model,
                        role: "You are a concise, helpful assistant.".to_owned(),
                        icon: draft.icon,
                        color: draft.color,
                        memory_enabled: true,
                        // Brain (notes + shared memory) is on by default so a
                        // new agent can remember/recall out of the box; the user
                        // can turn it off in the agent's plugins.
                        enabled_plugins: vec![plugins::BRAIN_ID.to_owned()],
                        team_id: draft.team_id,
                        can_delegate: false,
                    };
                    let id = agent.id;
                    self.agent_config.agents.push(agent);
                    self.chat_agent = Some(id);
                    self.agent_config.selected_agent = Some(id);
                    self.chat_messages.clear();
                    self.agent_config_open = true;
                    let task = self.open_agent_editor(Some(id));
                    self.persist_agents();
                    return task;
                }
            }
            Message::OpenSettings => {
                self.settings_open = true;
                self.source_editor = None;
            }
            Message::CloseSettings => {
                self.settings_open = false;
                self.source_editor = None;
            }
            Message::NewSource => {
                self.source_editor = Some(SourceEditor {
                    use_env: true,
                    key_var: "OPENAI_API_KEY".to_owned(),
                    ..SourceEditor::default()
                });
            }
            Message::EditSource(id) => {
                if let Some(provider) = self.agent_config.provider(id) {
                    let (key_var, inline_key, use_env) = match &provider.credential {
                        Credential::Env { var } => (var.clone(), String::new(), true),
                        Credential::Inline { key } => {
                            ("OPENAI_API_KEY".to_owned(), key.clone(), false)
                        }
                        Credential::None => ("OPENAI_API_KEY".to_owned(), String::new(), false),
                    };
                    self.source_editor = Some(SourceEditor {
                        id: Some(id),
                        name: provider.name.clone(),
                        base_url: provider.base_url.clone(),
                        key_var,
                        inline_key,
                        use_env,
                    });
                }
            }
            Message::DeleteSource(id) => {
                self.agent_config.providers.retain(|p| p.id != id);
                self.source_editor = None;
                self.persist_agents();
            }
            Message::SourceField(field) => {
                if let Some(editor) = self.source_editor.as_mut() {
                    match field {
                        SourceField::Name(value) => editor.name = value,
                        SourceField::BaseUrl(value) => editor.base_url = value,
                        SourceField::KeyVar(value) => editor.key_var = value,
                        SourceField::InlineKey(value) => editor.inline_key = value,
                    }
                }
            }
            Message::SourceToggleEnv(use_env) => {
                if let Some(editor) = self.source_editor.as_mut() {
                    editor.use_env = use_env;
                }
            }
            Message::CancelSource => self.source_editor = None,
            Message::SaveSource => {
                if let Some(editor) = self.source_editor.take() {
                    let credential = editor.credential();
                    let name = if editor.name.trim().is_empty() {
                        "Source".to_owned()
                    } else {
                        editor.name.trim().to_owned()
                    };
                    let base_url = editor.base_url.trim().to_owned();
                    if let Some(id) = editor.id {
                        if let Some(provider) =
                            self.agent_config.providers.iter_mut().find(|p| p.id == id)
                        {
                            provider.name = name;
                            provider.base_url = base_url;
                            provider.credential = credential;
                        }
                    } else {
                        self.agent_config.providers.push(Provider {
                            id: Uuid::new_v4(),
                            name,
                            base_url,
                            credential,
                        });
                    }
                    self.persist_agents();
                }
            }
            Message::SettingsTab(tab) => {
                self.settings_tab = tab;
                self.source_editor = None;
            }
            Message::TogglePlugin(id, on) => {
                self.agent_config.plugin_mut(&id).enabled = on;
                self.persist_agents();
            }
            Message::PluginClientId(id, value) => {
                self.agent_config.plugin_mut(&id).client_id = value;
                self.persist_agents();
            }
            Message::PluginClientSecret(id, value) => {
                self.agent_config.plugin_mut(&id).client_secret = value;
                self.persist_agents();
            }
            Message::ConnectPlugin(id) => {
                // Build the OAuth config from the spec + the client id/secret the
                // user pasted, then run the loopback flow in the background. The
                // browser opens; we wait for the redirect and token exchange.
                let state = self.agent_config.plugin_mut(&id).clone();
                if !state.has_client() {
                    self.status =
                        "Add the OAuth client id and secret from Google Cloud first.".to_owned();
                } else if let Some(config) =
                    plugins::spec(&id).and_then(|spec| spec.oauth_config(&state))
                {
                    self.persist_agents();
                    self.connecting_plugin = Some(id.clone());
                    self.status = "Opening your browser to sign in…".to_owned();
                    let plugin_id = id.clone();
                    return Task::perform(notiz_services::oauth::connect(config), move |result| {
                        Message::PluginConnected(
                            plugin_id.clone(),
                            result
                                .map(|conn| ConnectedAccount {
                                    id: conn.account_id,
                                    label: conn.label,
                                })
                                .map_err(|error| error.to_string()),
                        )
                    });
                }
                self.persist_agents();
            }
            Message::PluginConnected(id, result) => {
                if self.connecting_plugin.as_deref() == Some(id.as_str()) {
                    self.connecting_plugin = None;
                }
                match result {
                    Ok(account) => {
                        let label = account.label.clone();
                        let state = self.agent_config.plugin_mut(&id);
                        // Replace an existing connection with the same label.
                        state.accounts.retain(|a| a.label != account.label);
                        state.accounts.push(account);
                        self.status = format!("Connected {label}.");
                        self.persist_agents();
                    }
                    Err(error) => self.status = format!("Sign-in failed: {error}"),
                }
            }
            Message::DisconnectPlugin(id, account) => {
                notiz_services::oauth::forget_refresh_token(account);
                self.agent_config
                    .plugin_mut(&id)
                    .accounts
                    .retain(|existing| existing.id != account);
                self.persist_agents();
            }
            Message::ToggleAgentPlugin(id, on) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.enabled_plugins.retain(|existing| existing != &id);
                    if on {
                        editor.enabled_plugins.push(id);
                    }
                    editor.dirty = true;
                }
            }
        }
        Task::none()
    }

    fn persist_agents(&mut self) {
        if let Err(error) = self.agent_store.save(&self.agent_config) {
            self.status = format!("Could not save agents: {error}");
        }
    }

    /// Names of the other agents this agent may delegate to. Only agents with
    /// the `can_delegate` permission get teammates; peers without it return an
    /// empty list, so delegation can't loop back into a chain.
    fn teammates_for(&self, agent_id: Uuid) -> Vec<String> {
        if !self
            .agent_config
            .agent(agent_id)
            .is_some_and(|a| a.can_delegate)
        {
            return Vec::new();
        }
        self.agent_config
            .agents
            .iter()
            .filter(|a| a.id != agent_id)
            .map(|a| a.name.clone())
            .collect()
    }

    /// A one-line preview of an agent's last reply, for the rail cards. If the
    /// agent's latest turn is a tool call, shows a friendly "Using <tool>…"
    /// instead of the raw JSON; otherwise strips markdown so the card shows
    /// clean prose, not raw syntax.
    fn agent_preview(&self, agent_id: Uuid) -> String {
        let history = self.agent_memory.load_history(agent_id);
        // If the most recent assistant turn is a tool call, surface the action.
        if let Some(last) = history.iter().rev().find(|m| m.role == ChatRole::Assistant)
            && let Some(call) = notiz_services::agents::parse_tool_call(&last.content)
        {
            return format!("Using {}…", call.tool.replace('_', " "));
        }
        history
            .into_iter()
            .rev()
            .find(|m| {
                m.role == ChatRole::Assistant
                    && notiz_services::agents::parse_tool_call(&m.content).is_none()
            })
            .map(|m| plain_preview(&m.content))
            .unwrap_or_default()
    }

    /// Persists chat history for `agent` when it has memory enabled.
    fn persist_history(&self, agent_id: Uuid) {
        if self
            .agent_config
            .agent(agent_id)
            .is_some_and(|agent| agent.memory_enabled)
        {
            let _ = self
                .agent_memory
                .save_history(agent_id, &self.chat_messages);
        }
    }

    /// The shared cross-agent memory block for the system prompt, or `None`
    /// when `agent` doesn't have the Brain plugin enabled (memory lives in the
    /// Brain plugin; disabling it turns off remember/recall). When enabled, the
    /// block always advertises `remember`/`recall` and appends a compact index
    /// of existing facts (with dates) when there are any.
    fn shared_memory_prompt(&self, agent: &Agent) -> Option<String> {
        let ready = self.agent_config.ready_plugins();
        if !agent
            .enabled_plugins
            .iter()
            .any(|id| id == plugins::BRAIN_ID)
            || !ready.iter().any(|id| id == plugins::BRAIN_ID)
        {
            return None;
        }
        let index =
            notiz_services::shared_memory::SharedMemoryStore::for_vault(self.services.vault_path())
                .index();
        let mut block = String::from(
            "# Shared Memory\nYou have a persistent memory shared with all agents. When you \
             learn a durable fact (a user preference, decision, or lasting project fact), or the \
             user asks you to remember something, save it by replying with ONLY the JSON \
             {\"tool\":\"remember\",\"args\":{\"text\":\"…\",\"tags\":\"comma,separated\"}}. \
             Read saved facts with {\"tool\":\"recall\",\"args\":{\"query\":\"…\"}} or by tag. \
             Do not save whole conversations — only durable facts.",
        );
        if !index.trim().is_empty() {
            block.push_str("\nSaved facts (date · [tags] · summary; recall to read in full):\n");
            block.push_str(&index);
        }
        Some(block)
    }

    /// Builds the full message list (system prompt + tools + transcript) and
    /// fires a completion for `agent_id`, setting the "thinking" state.
    fn fire_completion(&mut self, agent_id: Uuid) -> Task<Message> {
        let Some(agent) = self.agent_config.agent(agent_id).cloned() else {
            return Task::none();
        };
        let Some(provider) = self.agent_config.provider(agent.provider_id).cloned() else {
            self.status = "This agent has no provider".into();
            return Task::none();
        };
        let memory = if agent.memory_enabled {
            self.agent_memory.load_memory(agent_id)
        } else {
            String::new()
        };
        let team = self.teammates_for(agent_id);
        self.chat_sending = true;

        let mut messages = Vec::new();
        if let Some(mut system) =
            notiz_services::agents::compose_system_prompt_with_team(&agent.role, &memory, &team)
        {
            if let Some(tools) = self.tools_prompt_for(&agent) {
                system.content.push_str("\n\n");
                system.content.push_str(&tools);
            }
            if let Some(shared) = self.shared_memory_prompt(&agent) {
                system.content.push_str("\n\n");
                system.content.push_str(&shared);
            }
            messages.push(system);
        } else if let Some(tools) = self.tools_prompt_for(&agent) {
            let mut content = tools;
            if let Some(shared) = self.shared_memory_prompt(&agent) {
                content.push_str("\n\n");
                content.push_str(&shared);
            }
            messages.push(ChatMessage {
                role: ChatRole::System,
                content,
                at: None,
                usage: None,
            });
        } else if let Some(shared) = self.shared_memory_prompt(&agent) {
            messages.push(ChatMessage {
                role: ChatRole::System,
                content: shared,
                at: None,
                usage: None,
            });
        }
        messages.extend(self.chat_messages.iter().cloned());
        let model = agent.model.clone();
        Task::perform(
            notiz_services::agents::complete(provider, model, messages),
            move |result| Message::ChatReplied(agent_id, result.map_err(|error| error.to_string())),
        )
    }

    /// The "# Tools" prompt for this agent, listing the tools of every plugin it
    /// has enabled that is also ready globally, plus connected account labels.
    fn tools_prompt_for(&self, agent: &Agent) -> Option<String> {
        let ready = self.agent_config.ready_plugins();
        let mut tools = Vec::new();
        let mut accounts = Vec::new();
        for id in &agent.enabled_plugins {
            if !ready.contains(id) {
                continue;
            }
            if let Some(spec) = plugins::spec(id) {
                tools.extend(spec.tools);
            }
            if let Some(state) = self.agent_config.plugin(id) {
                accounts.extend(state.accounts.iter().map(|account| account.label.clone()));
            }
        }
        notiz_services::agents::tools_prompt(&tools, &accounts)
    }

    /// Inspects a model reply for a tool call. Returns a task when a tool is
    /// being run (read) or when an approval card is shown (write); `None` means
    /// the reply is ordinary prose to display.
    fn handle_tool_reply(&mut self, agent_id: Uuid, reply: &str) -> Option<Task<Message>> {
        let call = notiz_services::agents::parse_tool_call(reply)?;
        // Record the intent so the transcript shows what the agent did.
        self.chat_messages.push(ChatMessage {
            role: ChatRole::Assistant,
            content: reply.to_owned(),
            at: None,
            usage: None,
        });
        self.persist_history(agent_id);

        // `schedule_routine` is a built-in (not a plugin) write tool: it saves a
        // recurring prompt. Show the approval card and let ApproveTool persist it.
        if call.tool == "schedule_routine" {
            self.chat_sending = false;
            self.pending_tool = Some(PendingTool {
                agent_id,
                plugin_id: "schedule_routine".to_owned(),
                account_id: Uuid::nil(),
                account_label: String::new(),
                call,
            });
            return Some(Task::none());
        }

        // Find which enabled plugin owns this tool and whether it is a write.
        let agent = self.agent_config.agent(agent_id)?.clone();
        let ready = self.agent_config.ready_plugins();
        let mut owner: Option<(plugins::PluginSpec, bool)> = None;
        for id in &agent.enabled_plugins {
            if !ready.contains(id) {
                continue;
            }
            if let Some(spec) = plugins::spec(id)
                && let Some(tool) = spec.tools.iter().find(|tool| tool.name == call.tool)
            {
                let write = tool.write;
                owner = Some((spec, write));
                break;
            }
        }
        let Some((spec, write)) = owner else {
            // The model named a tool the agent can't use; tell it so it recovers.
            self.chat_messages.push(ChatMessage {
                role: ChatRole::User,
                content: format!("[tool error] '{}' is not available.", call.tool),
                at: None,
                usage: None,
            });
            self.persist_history(agent_id);
            return Some(self.fire_completion(agent_id));
        };

        // The Brain plugin is local (no account/OAuth): it acts on the vault
        // directly. Read tools run now; writes wait for the user's Approve.
        if spec.id == plugins::BRAIN_ID {
            let pending = PendingTool {
                agent_id,
                plugin_id: spec.id.clone(),
                account_id: Uuid::nil(),
                account_label: String::new(),
                call,
            };
            if write {
                self.chat_sending = false;
                self.pending_tool = Some(pending);
                return Some(Task::none());
            }
            self.tool_depth += 1;
            if self.tool_depth > 6 {
                self.chat_sending = false;
                return Some(Task::none());
            }
            return Some(self.execute_tool(pending));
        }

        // Resolve the account (named, else the plugin's only one).
        let Some(state) = self.agent_config.plugin(&spec.id) else {
            return Some(self.fire_completion(agent_id));
        };
        let account = match &call.account {
            Some(label) => state
                .accounts
                .iter()
                .find(|account| account.label.eq_ignore_ascii_case(label))
                .or_else(|| state.accounts.first()),
            None => state.accounts.first(),
        };
        let Some(account) = account.cloned() else {
            self.chat_messages.push(ChatMessage {
                role: ChatRole::User,
                content: "[tool error] no connected account.".to_owned(),
                at: None,
                usage: None,
            });
            self.persist_history(agent_id);
            return Some(self.fire_completion(agent_id));
        };

        let pending = PendingTool {
            agent_id,
            plugin_id: spec.id.clone(),
            account_id: account.id,
            account_label: account.label.clone(),
            call,
        };

        if write {
            // Write tools wait for the user's Approve in the chat.
            self.chat_sending = false;
            self.pending_tool = Some(pending);
            Some(Task::none())
        } else {
            // Read tools run immediately, bounded to avoid runaway loops.
            self.tool_depth += 1;
            if self.tool_depth > 6 {
                self.chat_sending = false;
                return Some(Task::none());
            }
            Some(self.execute_tool(pending))
        }
    }

    /// Saves an approved `schedule_routine` call as a persisted routine, then
    /// lets the agent acknowledge it in the chat.
    fn save_routine_from(&mut self, pending: PendingTool) -> Task<Message> {
        let title = {
            let raw = pending.call.arg("title").trim();
            if raw.is_empty() {
                "Routine".to_owned()
            } else {
                raw.to_owned()
            }
        };
        let prompt = pending.call.arg("prompt").trim().to_owned();
        let every_minutes = pending
            .call
            .arg("every_minutes")
            .trim()
            .parse::<i64>()
            .unwrap_or(1440)
            .max(1);
        let now = chrono::Utc::now().timestamp();
        let routine = notiz_services::agents::Routine {
            id: Uuid::new_v4(),
            agent_id: pending.agent_id,
            title: title.clone(),
            prompt,
            every_minutes,
            enabled: true,
            next_run: now + every_minutes * 60,
        };
        self.agent_config.routines.push(routine);
        self.persist_agents();
        // Feed a confirmation back so the agent closes the loop in prose.
        self.chat_messages.push(ChatMessage {
            role: ChatRole::User,
            content: format!(
                "[tool result]\nRoutine '{title}' saved; it will run every {every_minutes} minute(s)."
            ),
            at: None,
            usage: None,
        });
        self.persist_history(pending.agent_id);
        self.fire_completion(pending.agent_id)
    }

    /// Checks all enabled routines and fires any whose time has come. Called on
    /// the periodic tick; returns a task that runs the first due routine.
    fn due_routines(&mut self) -> Task<Message> {
        let now = chrono::Utc::now().timestamp();
        let due: Vec<Uuid> = self
            .agent_config
            .routines
            .iter()
            .filter(|r| r.enabled && r.next_run <= now)
            .map(|r| r.id)
            .collect();
        if due.is_empty() {
            return Task::none();
        }
        // Advance every due routine's next slot up front so we don't re-fire.
        for id in &due {
            if let Some(r) = self.agent_config.routines.iter_mut().find(|r| r.id == *id) {
                r.advance_past(now);
            }
        }
        self.persist_agents();
        if self.chat_sending {
            return Task::none();
        }
        // Run the first due routine; the rest catch up on later ticks.
        Task::done(Message::RunRoutine(due[0]))
    }

    /// Runs a routine's saved prompt as if the user had sent it to the agent,
    /// switching the chat to that agent so the result is visible.
    fn run_routine(&mut self, id: Uuid) -> Task<Message> {
        let Some(routine) = self.agent_config.routines.iter().find(|r| r.id == id) else {
            return Task::none();
        };
        let agent_id = routine.agent_id;
        let prompt = routine.prompt.clone();
        let title = routine.title.clone();
        if self.agent_config.agent(agent_id).is_none() || self.chat_sending {
            return Task::none();
        }
        if self.chat_agent != Some(agent_id) {
            self.chat_messages = self.agent_memory.load_history(agent_id);
            self.chat_agent = Some(agent_id);
            self.agent_config.selected_agent = Some(agent_id);
        }
        self.chat_messages.push(ChatMessage::now(
            ChatRole::User,
            format!("[routine: {title}]\n{prompt}"),
        ));
        self.tool_depth = 0;
        self.persist_history(agent_id);
        Task::batch([scroll_chat_to_bottom(), self.fire_completion(agent_id)])
    }

    /// Executes a (read or already-approved write) tool and routes its result
    /// back into the conversation.
    fn execute_tool(&mut self, pending: PendingTool) -> Task<Message> {
        let agent_id = pending.agent_id;
        // Brain tools act on the local vault — run them synchronously, refresh
        // the note tree when they change it, then continue the conversation.
        if pending.plugin_id == plugins::BRAIN_ID {
            let output = notiz_services::brain::run_tool(&self.services, &pending.call);
            let changed = matches!(
                pending.call.tool.as_str(),
                "create_note" | "append_note" | "edit_note" | "replace_in_note" | "set_tags"
            );
            if changed && let Ok(snapshot) = self.services.refresh() {
                self.apply_snapshot(snapshot);
            }
            return Task::done(Message::ToolFinished(agent_id, Ok(output)));
        }
        let Some(state) = self.agent_config.plugin(&pending.plugin_id) else {
            return Task::none();
        };
        let Some(spec) = plugins::spec(&pending.plugin_id) else {
            return Task::none();
        };
        let Some(config) = spec.oauth_config(state) else {
            return Task::none();
        };
        self.chat_sending = true;
        self.chat_activity = Some(format!("Consulting {}…", spec.name));
        Task::perform(
            notiz_services::google::run_tool(config, pending.account_id, pending.call),
            move |result| {
                Message::ToolFinished(agent_id, result.map_err(|error| error.to_string()))
            },
        )
    }

    /// Hands a task from `lead` to a teammate `target`: shows the handoff in the
    /// lead's chat, records the exchange in the teammate's own history (so its
    /// chat shows it was called by the lead), and fires the teammate's
    /// completion. The reply returns via [`Message::TeammateReplied`] so the
    /// lead can fold it into a final answer.
    fn delegate_to(&mut self, lead: Uuid, target: Uuid, instruction: String) -> Task<Message> {
        let Some(agent) = self.agent_config.agent(target).cloned() else {
            return Task::none();
        };
        if self.agent_config.provider(agent.provider_id).is_none() {
            return Task::none();
        }
        let lead_name = self
            .agent_config
            .agent(lead)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "a teammate".to_owned());

        // Shown in the lead's chat as a compact, expandable handoff chip.
        self.chat_messages.push(ChatMessage::now(
            ChatRole::User,
            format!("[handoff to {}] {instruction}", agent.name),
        ));
        self.persist_history(lead);

        // The teammate's working transcript for this handoff starts from its own
        // saved history plus the lead's request, framed as coming from the lead.
        let request = format!("(from {lead_name}) {instruction}");
        let mut history = self.agent_memory.load_history(target);
        history.push(ChatMessage::now(ChatRole::User, request));
        if agent.memory_enabled {
            let _ = self.agent_memory.save_history(target, &history);
        }

        self.delegation = Some(Delegation {
            lead,
            teammate: target,
            history,
            tool_depth: 0,
        });
        self.fire_teammate()
    }

    /// Fires a completion for the current delegation's teammate using its
    /// working transcript. Reused after each of the teammate's own tool calls,
    /// so a delegated agent can search email, read notes, etc. before answering.
    fn fire_teammate(&mut self) -> Task<Message> {
        let Some(delegation) = self.delegation.clone() else {
            return Task::none();
        };
        let Some(agent) = self.agent_config.agent(delegation.teammate).cloned() else {
            return Task::none();
        };
        let Some(provider) = self.agent_config.provider(agent.provider_id).cloned() else {
            return Task::none();
        };
        let memory = if agent.memory_enabled {
            self.agent_memory.load_memory(delegation.teammate)
        } else {
            String::new()
        };
        self.chat_sending = true;

        let mut messages = Vec::new();
        if let Some(mut system) =
            notiz_services::agents::compose_system_prompt_with_team(&agent.role, &memory, &[])
        {
            if let Some(tools) = self.tools_prompt_for(&agent) {
                system.content.push_str("\n\n");
                system.content.push_str(&tools);
            }
            if let Some(shared) = self.shared_memory_prompt(&agent) {
                system.content.push_str("\n\n");
                system.content.push_str(&shared);
            }
            messages.push(system);
        }
        messages.extend(delegation.history.iter().cloned());

        let model = agent.model.clone();
        Task::perform(
            notiz_services::agents::complete(provider, model, messages),
            |result| Message::TeammateReplied(result.map_err(|error| error.to_string())),
        )
    }

    /// Runs a read tool a delegated teammate asked for and returns a task that
    /// continues its loop, or `None` when the call isn't a runnable read (write,
    /// unknown tool, no account) — in which case the caller treats the reply as
    /// prose. Mirrors [`Self::handle_tool_reply`] but for the delegation loop.
    fn run_teammate_tool(
        &mut self,
        delegation: &mut Delegation,
        call: &notiz_services::agents::ToolCall,
    ) -> Option<Task<Message>> {
        delegation.tool_depth += 1;
        if delegation.tool_depth > 6 {
            return None;
        }
        let agent = self.agent_config.agent(delegation.teammate)?.clone();
        let ready = self.agent_config.ready_plugins();
        // Find the enabled plugin that owns this tool and whether it's a write.
        let mut owner: Option<(plugins::PluginSpec, bool)> = None;
        for id in &agent.enabled_plugins {
            if !ready.contains(id) {
                continue;
            }
            if let Some(spec) = plugins::spec(id)
                && let Some(write) = spec
                    .tools
                    .iter()
                    .find(|tool| tool.name == call.tool)
                    .map(|tool| tool.write)
            {
                owner = Some((spec, write));
                break;
            }
        }
        let (spec, write) = owner?;
        // A delegated agent's writes are not auto-approved; let it fall to prose.
        if write {
            return None;
        }

        // Brain reads act on the local vault synchronously.
        if spec.id == plugins::BRAIN_ID {
            let output = notiz_services::brain::run_tool(&self.services, call);
            return Some(Task::done(Message::TeammateToolFinished(Ok(output))));
        }

        // Google reads need a connected account.
        let state = self.agent_config.plugin(&spec.id)?;
        let config = spec.oauth_config(state)?;
        let account = match &call.account {
            Some(label) => state
                .accounts
                .iter()
                .find(|a| a.label.eq_ignore_ascii_case(label))
                .or_else(|| state.accounts.first()),
            None => state.accounts.first(),
        }?
        .clone();
        self.chat_sending = true;
        self.chat_activity = Some(format!("Consulting {}…", spec.name));
        Some(Task::perform(
            notiz_services::google::run_tool(config, account.id, call.clone()),
            |result| Message::TeammateToolFinished(result.map_err(|error| error.to_string())),
        ))
    }

    /// Opens the agent editor for `id`: builds the draft, mirrors the role into
    /// the multiline editor, resets the model combo box, and kicks off a model
    /// fetch so the dropdown autocompletes without a manual button.
    fn open_agent_editor(&mut self, id: Option<Uuid>) -> Task<Message> {
        let editor = self.build_agent_editor(id);
        self.agent_role = text_editor::Content::with_text(&editor.role);
        self.model_options = combo_box::State::new(Vec::new());
        let provider = editor
            .provider_id
            .and_then(|id| self.agent_config.provider(id))
            .cloned();
        self.agent_editor = Some(editor);
        if let Some(provider) = provider {
            if let Some(ed) = self.agent_editor.as_mut() {
                ed.loading_models = true;
            }
            Task::perform(notiz_services::agents::list_models(provider), |result| {
                Message::AgentEditorModelsFetched(result.map_err(|error| error.to_string()))
            })
        } else {
            Task::none()
        }
    }

    /// Builds the editor draft, pre-filled when editing an existing agent.
    fn build_agent_editor(&self, id: Option<Uuid>) -> AgentEditor {
        if let Some(agent) = id.and_then(|id| self.agent_config.agent(id)) {
            AgentEditor {
                id,
                name: agent.name.clone(),
                provider_id: Some(agent.provider_id),
                model: agent.model.clone(),
                role: agent.role.clone(),
                memory: self.agent_memory.load_memory(agent.id),
                memory_enabled: agent.memory_enabled,
                icon: agent.icon.clone(),
                color: agent.color.clone(),
                enabled_plugins: agent.enabled_plugins.clone(),
                team_id: agent.team_id,
                can_delegate: agent.can_delegate,
                models: Vec::new(),
                loading_models: false,
                error: None,
                // Existing agent opens clean; a brand-new draft is dirty so it
                // can be saved immediately.
                dirty: false,
            }
        } else {
            AgentEditor {
                id: None,
                name: "New agent".to_owned(),
                provider_id: self.agent_config.providers.first().map(|p| p.id),
                model: String::new(),
                role: "You are a concise, helpful assistant.".to_owned(),
                memory: String::new(),
                memory_enabled: true,
                icon: "0".to_owned(),
                color: AGENT_COLORS[0].to_owned(),
                enabled_plugins: vec![plugins::BRAIN_ID.to_owned()],
                team_id: None,
                can_delegate: false,
                models: Vec::new(),
                loading_models: false,
                error: None,
                dirty: true,
            }
        }
    }

    /// Writes the editor draft back into the config. The source (provider) is
    /// chosen from the shared list, not edited here.
    fn commit_agent_editor(&mut self, editor: AgentEditor) {
        let Some(provider_id) = editor
            .provider_id
            .or_else(|| self.agent_config.providers.first().map(|p| p.id))
        else {
            self.status = "Add a source in Settings before creating an agent.".to_owned();
            return;
        };
        let name = if editor.name.trim().is_empty() {
            "Agent".to_owned()
        } else {
            editor.name.trim().to_owned()
        };
        if let Some(id) = editor.id {
            if let Some(agent) = self.agent_config.agents.iter_mut().find(|a| a.id == id) {
                agent.name = name;
                agent.provider_id = provider_id;
                agent.model = editor.model.trim().to_owned();
                agent.role = editor.role.clone();
                agent.memory_enabled = editor.memory_enabled;
                agent.icon = editor.icon.clone();
                agent.color = editor.color.clone();
                agent.enabled_plugins = editor.enabled_plugins.clone();
                agent.team_id = editor.team_id;
                agent.can_delegate = editor.can_delegate;
            }
            let _ = self.agent_memory.save_memory(id, &editor.memory);
        } else {
            let agent = Agent {
                id: Uuid::new_v4(),
                name,
                provider_id,
                model: editor.model.trim().to_owned(),
                role: editor.role.clone(),
                icon: editor.icon.clone(),
                color: editor.color.clone(),
                memory_enabled: editor.memory_enabled,
                enabled_plugins: editor.enabled_plugins.clone(),
                team_id: editor.team_id,
                can_delegate: editor.can_delegate,
            };
            let id = agent.id;
            self.agent_config.agents.push(agent);
            self.chat_agent = Some(id);
            self.agent_config.selected_agent = Some(id);
            let _ = self.agent_memory.save_memory(id, &editor.memory);
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let resize_handle: Element<'_, Message> = if self.sidebar_collapsed {
            Space::new().width(0).into()
        } else {
            mouse_area(
                container(Space::new())
                    .width(SIDEBAR_RESIZE_WIDTH)
                    .height(Fill)
                    .style(move |_| {
                        theme::panel(
                            if self.sidebar_resizing {
                                INDIGO_LIGHT
                            } else {
                                Color::TRANSPARENT
                            },
                            Color::TRANSPARENT,
                            0.0,
                        )
                    }),
            )
            .on_press(Message::SidebarResizeStart)
            .interaction(mouse::Interaction::ResizingHorizontally)
            .into()
        };
        let base: Element<'_, Message> = if self.app_view == AppView::Agents {
            container(self.agents_view())
                .width(Fill)
                .height(Fill)
                .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
                .into()
        } else {
            container(
                row![
                    self.sidebar(),
                    resize_handle,
                    self.main_workspace(),
                    self.inspector_panel()
                ]
                .width(Fill)
                .height(Fill),
            )
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
            .into()
        };

        if !self.palette_open && !self.vault_manager_open {
            if let Some(menu) = &self.context_menu {
                let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                    .on_press(Message::CloseOverlay)
                    .on_right_press(Message::CloseOverlay);
                let x = menu.x.clamp(8.0, 1120.0);
                let y = menu.y.clamp(8.0, 690.0);
                let overlay = pin(opaque(self.tree_context_menu(&menu.target))).x(x).y(y);
                return stack![base, backdrop, overlay].into();
            }
            if let Some(ghost) = self.tree_drag_ghost() {
                return stack![base, ghost].into();
            }
            return base;
        }

        let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill).style(|_| {
            theme::panel(
                Color::from_rgba(0.0, 0.0, 0.0, 0.64),
                Color::TRANSPARENT,
                0.0,
            )
        }))
        .on_press(Message::CloseOverlay)
        .on_right_press(Message::CloseOverlay);
        let overlay_content = if self.vault_manager_open {
            self.vault_manager()
        } else {
            self.command_palette()
        };
        let overlay = container(opaque(overlay_content))
            .width(Fill)
            .height(Fill)
            .align_x(iced::alignment::Horizontal::Center)
            .align_y(iced::alignment::Vertical::Top)
            .padding(Padding {
                top: 92.0,
                right: 18.0,
                bottom: 18.0,
                left: 18.0,
            });
        stack![base, backdrop, overlay].into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        if self.sidebar_width < 170.0 {
            return container(
                column![
                    self.rail_button("\u{E21D}", "Expand panel", Message::ToggleSidebar),
                    self.rail_button("\u{E0F5}", "Home", Message::OpenHome),
                    self.rail_button("\u{E0C9}", "New note · Ctrl+N", Message::CreateNote),
                    self.rail_button("\u{E151}", "Commands · Ctrl+K", Message::TogglePalette),
                    self.rail_button("\u{E125}", "Graph", Message::OpenGraph),
                    Space::new().height(Fill),
                    self.rail_button("\u{E0D7}", "Switch vault", Message::ToggleVaultManager),
                ]
                .spacing(6)
                .align_x(iced::Alignment::Center)
                .padding([12, 6]),
            )
            .width(self.sidebar_width)
            .height(Fill)
            .style(|_| theme::panel(SIDEBAR, Color::TRANSPARENT, 0.0))
            .into();
        }

        let header = row![
            self.view_toggle(),
            Space::new().width(Fill),
            self.soft_icon_button("\u{E09A}", "Commands · Ctrl+K", Message::TogglePalette),
            self.soft_icon_button(
                "\u{E081}",
                "New note or folder",
                Message::OpenTreeContext(TreeContextTarget::Root)
            ),
            self.bare_icon_button("\u{E21C}", "Collapse panel", Message::ToggleSidebar),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);

        let vault_name = Path::new(&self.vault_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Vault");
        let footer = tooltip(
            button(
                row![
                    lucide_icon("\u{E0D7}").size(16).color(MUTED),
                    column![
                        text(shorten(vault_name, 28)).size(12).color(TEXT),
                        text(format!("{} notes · local", self.notes.len()))
                            .size(10)
                            .color(DIM),
                    ]
                    .spacing(3)
                    .width(Fill),
                    lucide_icon("\u{E06D}").size(14).color(DIM),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            )
            .on_press(Message::ToggleVaultManager)
            .padding([12, 10])
            .width(Fill)
            .style(theme::ghost_button),
            text(&self.vault_path).size(11),
            tooltip::Position::Top,
        );

        let navigation = column![
            self.navigation_button(
                "\u{E0F5}",
                "Home",
                Message::OpenHome,
                self.active_tab.is_none()
            ),
            self.navigation_button(
                "\u{E125}",
                "Graph",
                Message::OpenGraph,
                self.active_tab == Some(WorkspaceTab::Graph)
            ),
        ]
        .spacing(2);
        container(
            column![header, navigation, self.tree_panel(), footer]
                .spacing(14)
                .padding([12, 10]),
        )
        .width(self.sidebar_width)
        .height(Fill)
        .style(|_| theme::panel(SIDEBAR, Color::TRANSPARENT, 0.0))
        .into()
    }

    /// Full-window Agents area: a slim rail of agent avatars, a centered chat,
    /// and an optional right config panel for the active agent.
    fn agents_view(&self) -> Element<'_, Message> {
        let mut layout = row![self.agents_rail(), self.chat_panel()]
            .width(Fill)
            .height(Fill);
        // Slide the config panel in/out: render it while the animated width is
        // meaningful, clipped to that width so it reveals smoothly.
        if self.agent_config_width > 1.0
            && self.chat_agent.is_some()
            && let Some(editor) = &self.agent_editor
        {
            layout = layout.push(
                container(self.agent_config_panel(editor))
                    .width(self.agent_config_width)
                    .height(Fill)
                    .clip(true),
            );
        }
        let base: Element<'_, Message> = layout.into();
        if let Some(action) = &self.confirm {
            let backdrop =
                mouse_area(container(Space::new()).width(Fill).height(Fill).style(|_| {
                    theme::panel(
                        Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                        Color::TRANSPARENT,
                        0.0,
                    )
                }))
                .on_press(Message::ConfirmNo);
            let dialog = container(self.confirm_dialog(action))
                .width(Fill)
                .height(Fill)
                .center_x(Fill)
                .center_y(Fill)
                .padding(40);
            return stack![base, backdrop, opaque(dialog)].into();
        }
        if let Some((id, x, y)) = self.agent_menu {
            let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                .on_press(Message::CloseOverlay)
                .on_right_press(Message::CloseOverlay);
            let x = x.clamp(8.0, 1120.0);
            let y = y.clamp(8.0, 720.0);
            let overlay = pin(opaque(self.agent_context_menu(id))).x(x).y(y);
            return stack![base, backdrop, overlay].into();
        }
        if let Some((id, x, y)) = self.routine_menu {
            let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                .on_press(Message::CloseOverlay)
                .on_right_press(Message::CloseOverlay);
            let x = x.clamp(8.0, 1120.0);
            let y = y.clamp(8.0, 720.0);
            let overlay = pin(opaque(self.routine_context_menu(id))).x(x).y(y);
            return stack![base, backdrop, overlay].into();
        }
        if self.settings_open {
            let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                .on_press(Message::CloseSettings);
            let sheet = container(self.settings_sheet())
                .width(Fill)
                .height(Fill)
                .center_x(Fill)
                .center_y(Fill)
                .padding(40);
            return stack![base, backdrop, opaque(sheet)].into();
        }
        if let Some(draft) = &self.new_agent {
            let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                .on_press(Message::CancelNewAgent);
            let sheet = container(self.new_agent_sheet(draft))
                .width(Fill)
                .height(Fill)
                .center_x(Fill)
                .center_y(Fill)
                .padding(40);
            stack![base, backdrop, opaque(sheet)].into()
        } else {
            base
        }
    }

    /// Slim left rail: Notes/Agents toggle, add button, the lead agent shown
    /// large with a star badge, and the rest as cards with a message preview.
    fn agents_rail(&self) -> Element<'_, Message> {
        let header = row![
            self.view_toggle(),
            Space::new().width(Fill),
            self.soft_icon_button("\u{E081}", "New agent", Message::OpenNewAgent),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);

        let mut body = column![].spacing(14);
        if self.agent_config.agents.is_empty() {
            body = body.push(
                container(
                    text("Create an agent to connect OpenRouter, Grok or a custom endpoint.")
                        .size(11)
                        .color(DIM),
                )
                .padding(12)
                .width(Fill)
                .style(|_| theme::panel(SURFACE, BORDER, 12.0)),
            );
        }

        let primary_id = self.agent_config.primary().map(|a| a.id);

        // Lead agent: large centered face with a star badge, like the reference.
        if let Some(agent) = self.agent_config.primary() {
            let accent = agent_color(&agent.color);
            let selected = self.chat_agent == Some(agent.id);
            let face = agent_face::face(agent_face::seed_from(&agent.icon), accent, 84.0);
            let badge = container(
                container(lucide_icon("\u{E33F}").size(11).color(on_accent(accent)))
                    .width(24)
                    .height(24)
                    .center_x(24)
                    .center_y(24)
                    .style(move |_| theme::badge(accent)),
            )
            .width(92)
            .height(92)
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::alignment::Vertical::Bottom);
            let avatar = stack![
                container(face)
                    .width(92)
                    .height(92)
                    .center_x(92)
                    .center_y(92),
                badge
            ];
            let hero = button(
                column![
                    avatar,
                    text(agent.name.clone()).size(15).color(TEXT),
                    text("Lead agent").size(11).color(DIM),
                ]
                .spacing(5)
                .width(Fill)
                .align_x(iced::Alignment::Center),
            )
            .on_press(Message::SelectChatAgent(agent.id))
            .padding([16, 12])
            .width(Fill)
            .style(move |_theme, status| theme::agent_card(accent, selected, status));
            body = body.push(hero);
        }

        // Non-lead agents, grouped: each team shows as a collapsible "folder"
        // of agents; agents without a team are listed flat below the teams.
        let mut cards = column![].spacing(6);
        for team in &self.agent_config.teams {
            let members: Vec<&Agent> = self
                .agent_config
                .agents
                .iter()
                .filter(|agent| agent.team_id == Some(team.id) && Some(agent.id) != primary_id)
                .collect();
            if members.is_empty() {
                continue;
            }
            let collapsed = self.collapsed_teams.contains(&team.id);
            let chevron = if collapsed { "\u{E06F}" } else { "\u{E06D}" };
            let folder_header = button(
                row![
                    lucide_icon(chevron).size(12).color(DIM),
                    lucide_icon("\u{E1BE}").size(14).color(MUTED),
                    text(team.name.clone()).size(12).color(TEXT).width(Fill),
                    text(format!("{}", members.len())).size(11).color(DIM),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            )
            .on_press(Message::ToggleTeamFolder(team.id))
            .padding([7, 8])
            .width(Fill)
            .style(theme::ghost_button);
            cards = cards.push(folder_header);
            if !collapsed {
                // Members are indented under the folder header.
                let mut nested = column![].spacing(6);
                for agent in members {
                    nested = nested.push(self.agent_rail_card(agent));
                }
                cards = cards.push(row![Space::new().width(14.0), nested]);
            }
        }
        // Ungrouped agents (no team) after the folders.
        for agent in &self.agent_config.agents {
            if Some(agent.id) == primary_id || agent.team_id.is_some() {
                continue;
            }
            cards = cards.push(self.agent_rail_card(agent));
        }
        body = body.push(cards);

        // Footer: shared settings (sources, later teams) live at the bottom of
        // the rail, mirroring the notes sidebar's vault footer.
        let footer = button(
            row![
                lucide_icon("\u{E09D}").size(15).color(MUTED),
                text("Settings").size(12).color(TEXT).width(Fill),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center),
        )
        .on_press(Message::OpenSettings)
        .padding([11, 10])
        .width(Fill)
        .style(theme::ghost_button);

        container(
            column![
                header,
                scrollable(body).height(Fill).style(theme::scrollbar),
                footer
            ]
            .spacing(14)
            .padding([12, 10]),
        )
        .width(self.sidebar_width)
        .height(Fill)
        .style(|_| theme::panel(SIDEBAR, Color::TRANSPARENT, 0.0))
        .into()
    }

    /// A single non-lead agent card for the rail: face + name + preview line.
    fn agent_rail_card(&self, agent: &Agent) -> Element<'_, Message> {
        let selected = self.chat_agent == Some(agent.id);
        let accent = agent_color(&agent.color);
        let avatar = container(agent_face::face(
            agent_face::seed_from(&agent.icon),
            accent,
            34.0,
        ))
        .width(34)
        .height(34);
        let preview = self.agent_preview(agent.id);
        let mut titled =
            column![
                text(agent.name.clone())
                    .size(13)
                    .color(if selected { TEXT } else { MUTED }),
            ]
            .spacing(2)
            .width(Fill)
            .clip(true);
        if !preview.is_empty() {
            titled = titled.push(
                text(preview)
                    .size(11)
                    .color(DIM)
                    .wrapping(iced::widget::text::Wrapping::None),
            );
        }
        let card = button(
            row![avatar, titled]
                .spacing(10)
                .align_y(iced::Alignment::Center),
        )
        .on_press(Message::SelectChatAgent(agent.id))
        .padding([8, 10])
        .width(Fill)
        .clip(true)
        .style(move |_theme, status| theme::agent_card(accent, selected, status));
        mouse_area(card)
            .on_right_press(Message::OpenAgentMenu(agent.id))
            .into()
    }

    /// The centered conversation. Its only chrome is a clickable pill at the top
    /// showing the active agent; clicking it opens the right config panel.
    /// A compact badge in the chat top bar showing the accumulated token usage
    /// for the loaded conversation. Sums the per-call `usage` the endpoint
    /// reported (per-call only — there is no plan/pool quota available). Hover
    /// for the input/output split.
    fn session_usage_badge(&self) -> Element<'_, Message> {
        let mut prompt = 0u64;
        let mut completion = 0u64;
        let mut cached = 0u64;
        for message in &self.chat_messages {
            if let Some(usage) = message.usage {
                prompt += usage.prompt_tokens as u64;
                completion += usage.completion_tokens as u64;
                cached += usage.cached_tokens as u64;
            }
        }
        let total = prompt + completion;
        if total == 0 {
            return Space::new().width(0).into();
        }
        let badge = container(
            row![
                lucide_icon("\u{E097}").size(12).color(DIM),
                text(compact_count(total)).size(11).color(MUTED),
            ]
            .spacing(5)
            .align_y(iced::Alignment::Center),
        )
        .padding([5, 9])
        .style(|_| theme::panel(SURFACE, BORDER, 9.0));
        let mut detail = format!(
            "Session usage · {} tokens\n{} in / {} out",
            total, prompt, completion
        );
        if cached > 0 {
            detail.push_str(&format!("\n{cached} in cached (discounted)"));
        }
        tooltip(
            badge,
            container(text(detail).size(11).color(TEXT))
                .padding([5, 9])
                .style(|_| theme::panel(SURFACE, BORDER, 8.0)),
            tooltip::Position::Bottom,
        )
        .gap(4)
        .into()
    }

    fn chat_panel(&self) -> Element<'_, Message> {
        let active = self.chat_agent.and_then(|id| self.agent_config.agent(id));
        let pill: Element<'_, Message> = match active {
            Some(agent) => {
                let accent = agent_color(&agent.color);
                button(
                    row![
                        container(agent_face::face(
                            agent_face::seed_from(&agent.icon),
                            accent,
                            22.0,
                        ))
                        .width(22)
                        .height(22),
                        text(agent.name.clone()).size(13).color(TEXT),
                        lucide_icon("\u{E06D}").size(12).color(DIM),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
                .on_press(Message::ToggleAgentConfig)
                .padding([7, 14])
                .style(theme::soft_icon_button)
                .into()
            }
            None => text("No agent selected").size(13).color(DIM).into(),
        };
        let top_bar = container(
            row![
                Space::new().width(Fill),
                pill,
                Space::new().width(Fill),
                self.session_usage_badge(),
                self.soft_icon_button(
                    "\u{E18E}",
                    "Clear conversation",
                    Message::RequestConfirm(ConfirmAction::ClearChat {
                        name: active.map(|a| a.name.clone()).unwrap_or_default(),
                    }),
                ),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        )
        .padding([12, 16])
        .width(Fill);

        let mut log = column![].spacing(14).width(Fill);
        if self.chat_messages.is_empty() {
            // Suggested actions, GrokBot-style: one tap fills a useful prompt.
            let quick = |label: &'static str, prompt: &'static str| {
                button(text(label).size(13).color(TEXT))
                    .on_press(Message::ChatInputChanged(prompt.to_owned()))
                    .padding([9, 14])
                    .style(theme::ghost_button)
            };
            let actions = column![
                quick(
                    "Summarize my notes",
                    "Summarize the key themes across my recent notes."
                ),
                quick(
                    "Draft a daily note",
                    "Help me draft today's daily note with sections for goals, log and ideas."
                ),
                quick("Brainstorm ideas", "Brainstorm ideas about "),
            ]
            .spacing(8)
            .width(320.0);
            log = log.push(
                container(
                    column![
                        text("How can I help?").size(17).color(TEXT),
                        text("Pick an action or just start typing.")
                            .size(13)
                            .color(DIM),
                        actions,
                    ]
                    .spacing(14)
                    .align_x(iced::Alignment::Center),
                )
                .center_x(Fill)
                .padding(40),
            );
        }
        // Render visible messages, inserting a centered date separator whenever
        // the day changes (WhatsApp-style); each bubble carries its own time.
        let mut last_day: Option<String> = None;
        for (index, message) in self.chat_messages.iter().enumerate() {
            // A handoff to a teammate renders as a centered, expandable chip
            // (not the raw "[handoff …]" text, and not a user bubble).
            if let Some(instruction) = handoff_instruction(message) {
                log = log.push(self.handoff_chip(index, instruction));
                continue;
            }
            // In the teammate's own chat, an inbound delegation renders as a
            // small "called by <lead>" chip above the request bubble, so it is
            // clear this turn came from another agent (not the user).
            if let Some((caller, instruction)) = called_by(message) {
                log = log.push(self.called_by_chip(&caller));
                log = log.push(self.chat_bubble(&ChatMessage {
                    role: ChatRole::User,
                    content: instruction,
                    at: message.at,
                    usage: None,
                }));
                continue;
            }
            if is_internal_message(message) {
                continue;
            }
            if let Some(at) = message.at {
                let day = format_chat_day(at);
                if last_day.as_deref() != Some(day.as_str()) {
                    log = log.push(date_separator(day.clone()));
                    last_day = Some(day);
                }
            }
            log = log.push(self.chat_bubble(message));
        }
        if let Some(pending) = &self.pending_tool {
            log = log.push(self.approval_card(pending));
        }
        if self.chat_sending {
            log = log.push(self.thinking_bubble(active));
        }
        // Center the conversation column with a comfortable max width.
        let centered_log = container(container(log).max_width(860.0).width(Fill))
            .center_x(Fill)
            .padding([8, 24]);

        let can_send = active.is_some() && !self.chat_sending;
        let mut input = text_input("Message the agent…", &self.chat_input)
            .id(chat_input_id())
            .on_input(Message::ChatInputChanged)
            .padding([12, 18])
            .size(15)
            .style(theme::pill_input);
        if can_send {
            input = input.on_submit(Message::SendChat);
        }
        let mut send = button(lucide_icon("\u{E102}").size(15))
            .padding([10, 14])
            .style(theme::primary_button);
        if can_send {
            send = send.on_press(Message::SendChat);
        }
        let composer = container(
            container(
                row![input, send]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
            )
            .max_width(860.0)
            .width(Fill),
        )
        .center_x(Fill)
        .padding([10, 24]);

        container(column![
            top_bar,
            scrollable(centered_log)
                .id(chat_scroll_id())
                .height(Fill)
                .style(theme::scrollbar),
            composer
        ])
        .width(Fill)
        .height(Fill)
        .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
        .into()
    }

    /// A small centered "called by <lead>" chip shown above an inbound
    /// delegation in the teammate's own chat, with the caller's face.
    fn called_by_chip(&self, caller: &str) -> Element<'_, Message> {
        let agent = self
            .agent_config
            .agents
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(caller));
        let mut chip = row![lucide_icon("\u{E134}").size(12).color(INDIGO)] // phone-call
            .spacing(6)
            .align_y(iced::Alignment::Center);
        if let Some(a) = agent {
            chip = chip.push(agent_face::face(
                agent_face::seed_from(&a.icon),
                agent_color(&a.color),
                18.0,
            ));
        }
        chip = chip.push(text(format!("called by {caller}")).size(11).color(MUTED));
        container(
            container(chip)
                .padding([4, 10])
                .style(|_| theme::panel(SURFACE, BORDER, 10.0)),
        )
        .center_x(Fill)
        .into()
    }

    /// A centered, collapsible chip standing in for a delegation. Collapsed it
    /// reads "Calling <teammate> · <short request>"; expanded it shows the full
    /// request and the teammate's prose reply. `index` is the chat-log position,
    /// the toggle key.
    fn handoff_chip(&self, index: usize, handoff: (String, String)) -> Element<'_, Message> {
        let (teammate_name, instruction) = handoff;
        let expanded = self.expanded_handoffs.contains(&index);
        let caret = if expanded { "\u{E13A}" } else { "\u{E13C}" }; // chevron down/right

        let mut header = row![
            lucide_icon("\u{E134}").size(13).color(INDIGO), // phone-call = agent calls agent
            text(format!("Calling {teammate_name}"))
                .size(12)
                .color(TEXT),
        ]
        .spacing(7)
        .align_y(iced::Alignment::Center);
        if !expanded {
            header = header.push(
                text(format!("· {}", truncate_inline(&instruction, 48)))
                    .size(12)
                    .color(MUTED),
            );
        }
        header = header.push(lucide_icon(caret).size(13).color(DIM));

        let mut inner = column![
            button(header)
                .on_press(Message::ToggleHandoff(index))
                .padding([6, 11])
                .style(theme::ghost_button)
        ]
        .spacing(6);

        if expanded {
            // The teammate's reply is the next `[teammate reply]` message; it is
            // always prose (tool-call turns are consumed by the delegation loop).
            // Guard anyway: if it somehow parses as a tool call, show a note.
            let reply = self
                .chat_messages
                .get(index + 1..)
                .and_then(|rest| {
                    rest.iter().find_map(|m| {
                        m.content
                            .trim_start()
                            .strip_prefix("[teammate reply]")
                            .map(|body| body.trim().to_owned())
                    })
                })
                .map(|body| {
                    if notiz_services::agents::parse_tool_call(&body).is_some() {
                        "(the teammate used a tool; its answer is above)".to_owned()
                    } else {
                        body
                    }
                })
                .unwrap_or_else(|| "Working…".to_owned());
            inner = inner.push(
                container(
                    column![
                        text("Request").size(10).color(DIM),
                        text(instruction).size(13).color(TEXT),
                        Space::new().height(4),
                        text("Reply").size(10).color(DIM),
                        text(reply).size(13).color(MUTED),
                    ]
                    .spacing(3),
                )
                .padding([8, 12])
                .max_width(560.0)
                .style(|_| theme::panel(SURFACE, BORDER, 10.0)),
            );
        }

        container(
            container(inner)
                .padding(2)
                .style(|_| theme::panel(SURFACE, BORDER, 12.0)),
        )
        .center_x(Fill)
        .into()
    }

    fn chat_bubble(&self, message: &ChatMessage) -> Element<'_, Message> {
        let user = message.role == ChatRole::User;
        // A small HH:MM caption under each bubble, aligned to the bubble side.
        let time_caption = message
            .at
            .map(|at| text(format_chat_time(at)).size(10).color(DIM));
        if user {
            // The user's own text: dark ink on the light peach bubble. Plain
            // selectable text is enough (people rarely write markdown here).
            let body = iced_selection::text(message.content.clone())
                .size(15)
                .line_height(1.5)
                .style(move |_: &iced::Theme| iced_selection::text::Style {
                    color: Some(BACKGROUND),
                    selection: Color::from_rgba(0.10, 0.10, 0.14, 0.34),
                });
            let bubble = container(body)
                .padding([11, 15])
                .max_width(720.0)
                .style(move |_| theme::panel(INDIGO, BORDER, 14.0));
            let mut stack = column![bubble].spacing(3).align_x(iced::Alignment::End);
            if let Some(caption) = time_caption {
                stack = stack.push(caption);
            }
            return row![Space::new().width(Fill), stack].width(Fill).into();
        }
        // Agent replies are Markdown: render bold/links/lists/tables instead of
        // showing the raw syntax. Reuses the note preview's selectable renderer.
        // The renderer lays out with width(Fill), so the bubble must have a
        // definite width (Fill capped by max_width) — otherwise Fill collapses
        // to the minimum inside a shrink container and the reply looks narrow.
        let document = selectable_preview::Document::parse(&message.content).view("");
        let bubble = container(document.map(Message::MarkdownLinkClicked))
            .padding([11, 15])
            .width(Fill)
            .max_width(740.0)
            .style(move |_| theme::panel(SURFACE, BORDER, 14.0));
        // Hover the bubble to see the token accounting for this turn, when the
        // endpoint reported it (per-call only; no plan quota is available).
        let bubble: Element<'_, Message> = match message.usage {
            Some(usage) => tooltip(
                bubble,
                container(text(format_usage(&usage)).size(11).color(TEXT))
                    .padding([5, 9])
                    .style(|_| theme::panel(SURFACE, BORDER, 8.0)),
                tooltip::Position::Top,
            )
            .gap(4)
            .into(),
            None => bubble.into(),
        };
        let mut stack = column![bubble]
            .spacing(3)
            .width(Fill)
            .align_x(iced::Alignment::Start);
        if let Some(caption) = time_caption {
            stack = stack.push(caption);
        }
        stack.into()
    }

    /// A left-aligned bubble with the agent face and animated dots shown while
    /// a reply is in flight (also reused for tool activity later).
    fn thinking_bubble<'a>(&self, agent: Option<&'a Agent>) -> Element<'a, Message> {
        // Three dots whose brightness pulses smoothly in a travelling wave,
        // rather than snapping on/off — much calmer to watch. `chat_anim` ticks
        // at ~120Hz; a full wave takes ~1.4s.
        let phase = self.chat_anim as f32 * (std::f32::consts::TAU / 170.0);
        let mut dots = row![].spacing(5).align_y(iced::Alignment::Center);
        for i in 0..3 {
            // Offset each dot a third of the wave so the glow travels left→right.
            let wave = (phase - i as f32 * (std::f32::consts::TAU / 3.0)).sin();
            // Map sine (-1..1) to a gentle brightness band (0.3..0.85).
            let t = (wave + 1.0) / 2.0;
            let alpha = 0.3 + 0.55 * t;
            let color = Color { a: alpha, ..MUTED };
            dots = dots.push(text("●").size(9).color(color));
        }
        let mut inner = row![].spacing(10).align_y(iced::Alignment::Center);
        if let Some(agent) = agent {
            inner = inner.push(container(agent_face::face(
                agent_face::seed_from(&agent.icon),
                agent_color(&agent.color),
                22.0,
            )));
        }
        inner = inner.push(dots);
        if let Some(activity) = &self.chat_activity {
            inner = inner.push(text(activity.clone()).size(12).color(MUTED));
        }
        let bubble = container(inner)
            .padding([11, 15])
            .style(move |_| theme::panel(SURFACE, BORDER, 14.0));
        row![bubble, Space::new().width(Fill)].width(Fill).into()
    }

    /// An approval card for a pending write tool. Email sends get a rich "Mail"
    /// layout (header + recipient + body); other tools fall back to a labeled
    /// argument list. The real API call fires only when the user approves
    /// (see [`Message::ApproveTool`]).
    fn approval_card<'a>(&self, pending: &'a PendingTool) -> Element<'a, Message> {
        let body: Element<'a, Message> = if pending.call.tool == "send_email" {
            self.email_preview(pending)
        } else if pending.call.tool == "schedule_routine" {
            self.routine_preview(pending)
        } else {
            let title = match pending.call.tool.as_str() {
                "create_event" => "Create calendar event",
                "update_event" => "Update calendar event",
                other => other,
            };
            let mut details = column![
                row![
                    lucide_icon("\u{E33D}").size(14).color(INDIGO),
                    text(title).size(14).color(TEXT),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
                text(format!("via {}", pending.account_label))
                    .size(11)
                    .color(DIM),
            ]
            .spacing(6);
            for (key, value) in &pending.call.args {
                details = details.push(
                    row![
                        text(format!("{key}:")).size(12).color(MUTED).width(80.0),
                        text(value.clone()).size(12).color(TEXT).width(Fill),
                    ]
                    .spacing(8),
                );
            }
            details.into()
        };
        let send_label = if pending.call.tool == "send_email" {
            "Send"
        } else if pending.call.tool == "schedule_routine" {
            "Save routine"
        } else {
            "Approve"
        };
        let buttons = row![
            button(text(send_label).size(13))
                .on_press(Message::ApproveTool)
                .padding([8, 18])
                .style(theme::primary_button),
            button(text("Discard").size(13))
                .on_press(Message::RejectTool)
                .padding([8, 16])
                .style(theme::ghost_button),
        ]
        .spacing(8);
        let card = container(column![body, buttons].spacing(14))
            .padding(18)
            .max_width(560.0)
            .style(move |_| theme::panel(SURFACE, INDIGO, 14.0));
        row![card, Space::new().width(Fill)].width(Fill).into()
    }

    /// The email draft laid out like a mail client, shown before sending.
    fn email_preview<'a>(&self, pending: &'a PendingTool) -> Element<'a, Message> {
        let arg = |key: &str| pending.call.arg(key);
        let divider = || {
            container(Space::new().height(1.0).width(Fill)).style(|_| container::Style {
                background: Some(Background::Color(BORDER)),
                ..container::Style::default()
            })
        };
        let header = row![
            lucide_icon("\u{E33D}").size(15).color(MUTED),
            text("Mail").size(13).color(TEXT),
            text("· Draft reply").size(12).color(DIM),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        let field = |label: &'static str, value: String| {
            row![
                text(label).size(12).color(DIM).width(44.0),
                text(value).size(13).color(TEXT).width(Fill),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center)
        };
        // The body is selectable so the user can copy it before sending.
        let body = iced_selection::text(arg("body").to_owned())
            .size(14)
            .line_height(1.55)
            .style(|_: &iced::Theme| iced_selection::text::Style {
                color: Some(TEXT),
                selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
            });
        column![
            header,
            text(arg("subject").to_owned()).size(16).color(TEXT),
            field("From", pending.account_label.clone()),
            field("To", arg("to").to_owned()),
            divider(),
            body,
        ]
        .spacing(10)
        .into()
    }

    /// Approval preview for a `schedule_routine` call: title, cadence, and the
    /// prompt that will run automatically.
    fn routine_preview<'a>(&self, pending: &'a PendingTool) -> Element<'a, Message> {
        let title = {
            let raw = pending.call.arg("title").trim();
            if raw.is_empty() {
                "Routine".to_owned()
            } else {
                raw.to_owned()
            }
        };
        let every = pending
            .call
            .arg("every_minutes")
            .trim()
            .parse::<i64>()
            .unwrap_or(1440)
            .max(1);
        let header = row![
            lucide_icon("\u{E1E0}").size(15).color(INDIGO),
            text("Schedule routine").size(14).color(TEXT),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        let body = iced_selection::text(pending.call.arg("prompt").to_owned())
            .size(13)
            .line_height(1.5)
            .style(|_: &iced::Theme| iced_selection::text::Style {
                color: Some(TEXT),
                selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
            });
        column![
            header,
            text(title).size(16).color(TEXT),
            text(format!("Runs {}", humanize_cadence(every)))
                .size(12)
                .color(DIM),
            body,
        ]
        .spacing(8)
        .into()
    }

    /// Right-hand config panel (connection + model) for the active agent,
    /// mirroring the notes inspector width.
    fn agent_config_panel<'a>(&'a self, editor: &'a AgentEditor) -> Element<'a, Message> {
        let field = |label: &'static str, input: Element<'a, Message>| {
            column![text(label).size(11).color(DIM), input].spacing(5)
        };
        let text_field = |value: &str, placeholder: &'static str, map: fn(String) -> AgentField| {
            text_input(placeholder, value)
                .on_input(move |value| Message::AgentEditorField(map(value)))
                .padding(10)
                .size(13)
                .style(theme::input)
        };

        // Source picker: choose one of the shared providers managed in Settings.
        let options: Vec<ProviderOption> = self
            .agent_config
            .providers
            .iter()
            .map(|p| ProviderOption {
                id: p.id,
                name: p.name.clone(),
            })
            .collect();
        let selected_option = editor
            .provider_id
            .and_then(|id| options.iter().find(|o| o.id == id).cloned());
        let source: Element<'a, Message> = if options.is_empty() {
            button(text("Add a source in Settings").size(12))
                .on_press(Message::OpenSettings)
                .padding([8, 12])
                .style(theme::ghost_button)
                .into()
        } else {
            pick_list(options, selected_option, Message::AgentEditorSelectProvider)
                .padding(10)
                .text_size(13)
                .style(theme::pick_list)
                .into()
        };

        // Model picker: a searchable combo box fed by the fetched model list,
        // with a typed fallback so custom model ids still work offline.
        let selected_model = if editor.model.is_empty() {
            None
        } else {
            Some(editor.model.clone())
        };
        let models: Element<'a, Message> = if editor.models.is_empty() {
            let hint = if editor.loading_models {
                "Loading models…"
            } else {
                "model id (e.g. gpt-4o-mini)"
            };
            text_field(&editor.model, hint, AgentField::Model).into()
        } else {
            combo_box(
                &self.model_options,
                "Search models…",
                selected_model.as_ref(),
                |model| Message::AgentEditorField(AgentField::Model(model)),
            )
            .on_input(|value| Message::AgentEditorField(AgentField::Model(value)))
            .padding(10)
            .size(13.0)
            .into()
        };

        let header = row![
            text("Agent settings").size(14).color(TEXT).width(Fill),
            self.soft_icon_button("\u{E1B2}", "Close", Message::ToggleAgentConfig),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center);

        let mut actions = row![Space::new().width(Fill)].spacing(8);
        if let Some(id) = editor.id {
            let name = editor.name.clone();
            actions = actions.push(
                button(lucide_icon("\u{E18E}").size(14))
                    .on_press(Message::RequestConfirm(ConfirmAction::DeleteAgent {
                        id,
                        name,
                    }))
                    .padding([9, 12])
                    .style(theme::danger_button),
            );
        }
        actions = actions.push(
            button(text(if editor.dirty { "Save" } else { "Saved" }).size(13))
                .on_press_maybe(editor.dirty.then_some(Message::SaveAgentEditor))
                .padding([9, 18])
                .style(theme::primary_button),
        );

        let model_row = row![
            container(models).width(Fill),
            self.soft_icon_button(
                "\u{E145}",
                if editor.loading_models {
                    "Loading models…"
                } else {
                    "Refresh models"
                },
                Message::AgentEditorFetchModels,
            ),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);

        let role_editor = text_editor(&self.agent_role)
            .placeholder(
                "What does this agent do? e.g. a Rust pair-programmer who favors small diffs.",
            )
            .on_action(Message::AgentRoleAction)
            .padding(10)
            .size(13)
            .height(120.0)
            .style(theme::text_editor);

        let mut body = column![
            header,
            field(
                "Name",
                text_field(&editor.name, "My assistant", AgentField::Name).into()
            ),
            field("Source", source),
            field("Model", model_row.into()),
            field("Function / role", role_editor.into()),
            field(
                "Memory",
                column![
                    text_field(
                        &editor.memory,
                        "Durable facts the agent should remember…",
                        AgentField::Memory
                    ),
                    row![
                        checkbox(editor.memory_enabled)
                            .on_toggle(Message::AgentEditorToggleMemory)
                            .size(16),
                        text("Remember conversations in the hidden vault")
                            .size(11)
                            .color(MUTED),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                ]
                .spacing(6)
                .into(),
            ),
            field(
                "Delegation",
                row![
                    checkbox(editor.can_delegate)
                        .on_toggle(Message::AgentEditorToggleDelegate)
                        .size(16),
                    text("Let this agent delegate to teammates and fold their answers back")
                        .size(11)
                        .color(MUTED),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into(),
            ),
        ]
        .spacing(13);

        // Appearance: face style + accent color, editable per agent.
        let mut faces = row![].spacing(8);
        for seed in 0..agent_face::FACE_STYLES {
            let value = seed.to_string();
            let selected = agent_face::seed_from(&editor.icon) as usize == seed;
            faces = faces.push(
                button(
                    container(agent_face::face(
                        seed as u8,
                        agent_color(&editor.color),
                        40.0,
                    ))
                    .width(40)
                    .height(40),
                )
                .on_press(Message::AgentEditorIcon(value))
                .padding(5)
                .style(move |_theme, _status| theme::segment_button(selected)),
            );
        }
        let faces = scrollable(faces)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(5).scroller_width(5),
            ))
            .style(theme::scrollbar)
            .width(Fill);
        let mut colors = row![].spacing(8);
        for hex in AGENT_COLORS {
            let selected = editor.color == *hex;
            let color = agent_color(hex);
            colors = colors.push(
                button(
                    container(Space::new())
                        .width(20)
                        .height(20)
                        .style(move |_| theme::swatch(color, selected)),
                )
                .on_press(Message::AgentEditorColor((*hex).to_owned()))
                .padding(2)
                .style(theme::transparent_button),
            );
        }
        let face_field = field("Face", faces.into());
        let color_field = field("Color", colors.into());

        // Team assignment: a dropdown over the teams managed in Settings, plus a
        // shortcut to open team management. The "lead" concept now lives in the
        // team, not on individual agents.
        let team_options: Vec<TeamOption> = std::iter::once(TeamOption {
            id: None,
            name: "No team".to_owned(),
        })
        .chain(self.agent_config.teams.iter().map(|t| TeamOption {
            id: Some(t.id),
            name: t.name.clone(),
        }))
        .collect();
        let selected_team = team_options
            .iter()
            .find(|o| o.id == editor.team_id)
            .cloned();
        let team_picker = pick_list(team_options, selected_team, |option: TeamOption| {
            Message::AgentEditorTeam(option.id)
        })
        .padding(10)
        .text_size(13)
        .style(theme::pick_list);
        let team_row = row![
            container(team_picker).width(Fill),
            button(text("Manage").size(12))
                .on_press(Message::SettingsTab(SettingsTab::Teams))
                .padding([9, 12])
                .style(theme::ghost_button),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let team_field = field("Team", team_row.into());

        // Per-agent plugin access: only plugins that are enabled + connected
        // globally can be granted here. A link jumps to the Plugins settings.
        let ready = self.agent_config.ready_plugins();
        let plugins_body: Element<'a, Message> = if ready.is_empty() {
            button(
                text("No plugins connected — open Plugins settings")
                    .size(12)
                    .color(MUTED),
            )
            .on_press(Message::SettingsTab(SettingsTab::Plugins))
            .padding([6, 8])
            .style(theme::ghost_button)
            .into()
        } else {
            // Click a tile (big icon + name) to grant/revoke — no checkbox.
            let mut tiles = row![].spacing(8);
            for id in &ready {
                if let Some(spec) = plugins::spec(id) {
                    let granted = editor.enabled_plugins.iter().any(|existing| existing == id);
                    let pid = id.clone();
                    let accent = if granted { plugin_brand(id) } else { MUTED };
                    let tile = column![
                        plugin_glyph(id, 26.0, accent),
                        text(spec.name)
                            .size(11)
                            .color(if granted { TEXT } else { MUTED }),
                    ]
                    .spacing(6)
                    .align_x(iced::Alignment::Center);
                    tiles = tiles.push(
                        button(container(tile).center_x(Fill).padding([10, 8]))
                            .width(96.0)
                            .on_press(Message::ToggleAgentPlugin(pid, !granted))
                            .style(move |theme, status| plugin_tile_button(theme, status, granted)),
                    );
                }
            }
            tiles.into()
        };
        let plugins_field = field("Plugins", plugins_body);

        // Scheduled routines: the agent creates these (with your approval); you
        // can pause or delete them here. Each runs its saved prompt on a timer.
        let routines_field: Option<Element<'a, Message>> = editor.id.map(|agent_id| {
            let routines = self.agent_config.routines_for(agent_id);
            let routines_body: Element<'a, Message> = if routines.is_empty() {
                text("No routines yet — ask this agent to schedule one.")
                    .size(12)
                    .color(DIM)
                    .into()
            } else {
                let mut list = column![].spacing(8);
                for routine in routines {
                    let id = routine.id;
                    let enabled = routine.enabled;
                    let info = column![
                        text(routine.title.clone()).size(13).color(if enabled {
                            TEXT
                        } else {
                            MUTED
                        }),
                        text(humanize_cadence(routine.every_minutes))
                            .size(11)
                            .color(DIM),
                    ]
                    .spacing(2)
                    .width(Fill);
                    // A real on/off switch reads far better than the old glyph.
                    let switch = toggler(enabled)
                        .on_toggle(move |_| Message::ToggleRoutine(id))
                        .size(18);
                    // Pause/Edit/Delete live in the right-click menu now.
                    let row = container(
                        row![info, switch]
                            .spacing(10)
                            .align_y(iced::Alignment::Center),
                    )
                    .padding([8, 10])
                    .style(|_| theme::panel(SURFACE, BORDER, 10.0));
                    list = list.push(mouse_area(row).on_right_press(Message::OpenRoutineMenu(id)));
                }
                list.into()
            };
            field("Routines", routines_body).into()
        });

        // Section order: identity/behaviour first, then memory + routines (the
        // "brain"), then team, then appearance (faces/color) last.
        if let Some(routines_field) = routines_field {
            body = body.push(routines_field);
        }
        body = body.push(plugins_field);
        body = body.push(team_field);
        body = body.push(face_field);
        body = body.push(color_field);

        if let Some(error) = &editor.error {
            body = body.push(text(error.clone()).size(11).color(DANGER));
        }

        container(
            column![
                scrollable(body).height(Fill).style(theme::scrollbar),
                actions
            ]
            .spacing(12)
            .padding([14, 14]),
        )
        .width(INSPECTOR_WIDTH)
        .height(Fill)
        .style(|_| theme::panel(SIDEBAR, BORDER, 0.0))
        .into()
    }

    /// Settings → Teams: create teams, order them, pick a lead, and see members.
    /// Agents are assigned to a team from the agent's own settings panel.
    fn teams_settings(&self) -> Element<'_, Message> {
        let intro = text(
            "Teams group your agents. A team's lead can delegate to its \
             teammates. Reorder with the arrows; assign an agent to a team from \
             that agent's settings.",
        )
        .size(12)
        .color(MUTED);

        let creator = row![
            text_input("New team name", &self.team_name_input)
                .on_input(Message::TeamNameInput)
                .on_submit(Message::CreateTeam)
                .padding(10)
                .size(13)
                .style(theme::input),
            button(text("Add team").size(13))
                .on_press(Message::CreateTeam)
                .padding([9, 16])
                .style(theme::primary_button),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let arrow = |icon: &'static str, msg: Option<Message>| {
            let mut b = button(container(lucide_icon(icon).size(14)).center(Fill))
                .width(32)
                .height(32)
                .padding(0)
                .style(theme::soft_icon_button);
            if let Some(msg) = msg {
                b = b.on_press(msg);
            }
            b
        };

        let mut list = column![].spacing(10);
        if self.agent_config.teams.is_empty() {
            list = list.push(text("No teams yet.").size(12).color(DIM));
        }
        let team_count = self.agent_config.teams.len();
        for (index, team) in self.agent_config.teams.iter().enumerate() {
            let members = self.agent_config.team_members(team.id);
            let lead_options: Vec<AgentOption> = members
                .iter()
                .map(|a| AgentOption {
                    id: a.id,
                    name: a.name.clone(),
                })
                .collect();
            let selected_lead = team
                .lead
                .and_then(|id| lead_options.iter().find(|o| o.id == id).cloned());
            let team_id = team.id;
            let lead_picker: Element<'_, Message> = if lead_options.is_empty() {
                text("Add members from an agent's settings")
                    .size(11)
                    .color(DIM)
                    .into()
            } else {
                pick_list(lead_options, selected_lead, move |option: AgentOption| {
                    Message::SetTeamLead(team_id, Some(option.id))
                })
                .placeholder("Pick a lead")
                .padding(8)
                .text_size(12)
                .style(theme::pick_list)
                .into()
            };

            let member_names = if members.is_empty() {
                "No members".to_owned()
            } else {
                members
                    .iter()
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            };

            let up = arrow(
                "\u{E0A2}",
                (index > 0).then_some(Message::MoveTeam(team_id, true)),
            );
            let down = arrow(
                "\u{E09B}",
                (index + 1 < team_count).then_some(Message::MoveTeam(team_id, false)),
            );

            list = list.push(
                container(
                    column![
                        row![
                            text_input("Team name", &team.name)
                                .on_input(move |value| Message::RenameTeam(team_id, value))
                                .padding(8)
                                .size(13)
                                .style(theme::input),
                            up,
                            down,
                            self.soft_icon_button(
                                "\u{E18E}",
                                "Delete team",
                                Message::DeleteTeam(team_id)
                            ),
                        ]
                        .spacing(6)
                        .align_y(iced::Alignment::Center),
                        row![text("Lead").size(11).color(DIM).width(60), lead_picker]
                            .spacing(8)
                            .align_y(iced::Alignment::Center),
                        text(format!("Members: {member_names}"))
                            .size(11)
                            .color(MUTED),
                    ]
                    .spacing(8),
                )
                .padding(12)
                .style(|_| theme::panel(SURFACE, BORDER, 12.0)),
            );
        }

        column![intro, creator, list].spacing(14).into()
    }

    /// Settings sheet: manage shared sources (providers). Each source is an
    /// OpenAI-compatible endpoint with a base URL and an API key (from an env
    /// var like `OPENAI_API_KEY`, or pasted inline). Agents then pick a source.
    fn settings_sheet<'a>(&'a self) -> Element<'a, Message> {
        let header = row![
            lucide_icon("\u{E09D}").size(16).color(TEXT),
            text("Settings").size(15).color(TEXT).width(Fill),
            self.soft_icon_button("\u{E1B2}", "Close", Message::CloseSettings),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let tab = |label: &'static str, which: SettingsTab| {
            let active = self.settings_tab == which;
            button(text(label).size(12))
                .on_press(Message::SettingsTab(which))
                .padding([7, 14])
                .style(move |_theme, _status| theme::segment_button(active))
        };
        let tabs = row![
            tab("Sources", SettingsTab::Sources),
            tab("Plugins", SettingsTab::Plugins),
            tab("Teams", SettingsTab::Teams),
        ]
        .spacing(6);

        let mut body = column![header, tabs].spacing(14);

        if self.settings_tab == SettingsTab::Plugins {
            body = body.push(self.plugins_settings());
            return container(scrollable(body).height(Fill).style(theme::scrollbar))
                .width(SETTINGS_WIDTH)
                .height(SETTINGS_HEIGHT)
                .padding(18)
                .style(|_| theme::panel(SIDEBAR, BORDER, 16.0))
                .into();
        }

        if self.settings_tab == SettingsTab::Teams {
            body = body.push(self.teams_settings());
            return container(scrollable(body).height(Fill).style(theme::scrollbar))
                .width(SETTINGS_WIDTH)
                .height(SETTINGS_HEIGHT)
                .padding(18)
                .style(|_| theme::panel(SIDEBAR, BORDER, 16.0))
                .into();
        }

        let intro = text(
            "A source is a connection to an OpenAI-compatible endpoint \
             (OpenRouter, Grok, the Driva gateway, a local server). Agents pick \
             a source and a model.",
        )
        .size(12)
        .color(MUTED);

        let mut list = column![].spacing(8);
        if self.agent_config.providers.is_empty() {
            list = list.push(text("No sources yet.").size(12).color(DIM));
        }
        for provider in &self.agent_config.providers {
            let key_label = match &provider.credential {
                Credential::Env { var } => format!("env: {var}"),
                Credential::Inline { .. } => "inline key".to_owned(),
                Credential::None => "no key".to_owned(),
            };
            list = list.push(
                container(
                    row![
                        column![
                            text(provider.name.clone()).size(13).color(TEXT),
                            text(provider.base_url.clone()).size(11).color(DIM),
                            text(key_label).size(10).color(DIM),
                        ]
                        .spacing(2)
                        .width(Fill),
                        self.soft_icon_button(
                            "\u{E1C6}",
                            "Edit source",
                            Message::EditSource(provider.id)
                        ),
                        self.soft_icon_button(
                            "\u{E18E}",
                            "Delete source",
                            Message::DeleteSource(provider.id)
                        ),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
                .padding(12)
                .width(Fill)
                .style(|_| theme::panel(SURFACE, BORDER, 10.0)),
            );
        }

        let mut body = body.push(intro).push(list);

        if let Some(editor) = &self.source_editor {
            let field = |label: &'static str, input: Element<'a, Message>| {
                column![text(label).size(11).color(DIM), input].spacing(5)
            };
            let text_field =
                |value: &str, placeholder: &'static str, map: fn(String) -> SourceField| {
                    text_input(placeholder, value)
                        .on_input(move |value| Message::SourceField(map(value)))
                        .padding(10)
                        .size(13)
                        .style(theme::input)
                };
            let credential: Element<'_, Message> = if editor.use_env {
                text_field(&editor.key_var, "OPENAI_API_KEY", SourceField::KeyVar).into()
            } else {
                text_input("Paste API key", &editor.inline_key)
                    .on_input(|value| Message::SourceField(SourceField::InlineKey(value)))
                    .secure(true)
                    .padding(10)
                    .size(13)
                    .style(theme::input)
                    .into()
            };
            let env_toggle = row![
                checkbox(editor.use_env)
                    .on_toggle(Message::SourceToggleEnv)
                    .size(16),
                text("Key from environment variable").size(12).color(MUTED),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center);
            let form = column![
                text(if editor.id.is_some() {
                    "Edit source"
                } else {
                    "New source"
                })
                .size(13)
                .color(TEXT),
                field(
                    "Name",
                    text_field(&editor.name, "OpenRouter", SourceField::Name).into()
                ),
                field(
                    "Base URL",
                    text_field(
                        &editor.base_url,
                        "https://openrouter.ai/api/v1",
                        SourceField::BaseUrl
                    )
                    .into(),
                ),
                env_toggle,
                field("API key", credential),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(12))
                        .on_press(Message::CancelSource)
                        .padding([8, 14])
                        .style(theme::ghost_button),
                    button(text("Save source").size(12))
                        .on_press(Message::SaveSource)
                        .padding([8, 16])
                        .style(theme::primary_button),
                ]
                .spacing(8),
            ]
            .spacing(12);
            body = body.push(
                container(form)
                    .padding(14)
                    .width(Fill)
                    .style(|_| theme::panel(BACKGROUND, BORDER, 12.0)),
            );
        } else {
            body = body.push(
                button(
                    row![
                        lucide_icon("\u{E081}").size(13),
                        text("Add source").size(12)
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                )
                .on_press(Message::NewSource)
                .padding([9, 14])
                .style(theme::ghost_button),
            );
        }

        container(scrollable(body).height(Fill).style(theme::scrollbar))
            .width(SETTINGS_WIDTH)
            .height(SETTINGS_HEIGHT)
            .padding(18)
            .style(|_| theme::panel(SIDEBAR, BORDER, 16.0))
            .into()
    }

    /// The Plugins tab of Settings: enable integrations and paste their OAuth
    /// client credentials. Execution/sign-in arrives in later phases; this is
    /// the activation + credential surface.
    fn plugins_settings(&self) -> Element<'_, Message> {
        let intro = text(
            "Plugins give an agent new abilities (read email, see your calendar). \
             Enable one, paste its OAuth client from Google Cloud, then connect. \
             Grant it to specific agents in each agent's settings.",
        )
        .size(12)
        .color(MUTED);

        let mut list = column![].spacing(10);
        for spec in plugins::builtin() {
            let state = self
                .agent_config
                .plugin(&spec.id)
                .cloned()
                .unwrap_or_else(|| notiz_services::plugins::PluginState::new(&spec.id));
            let id = spec.id.clone();
            let enabled = state.enabled;

            let head = row![
                plugin_glyph(&spec.id, 18.0, INDIGO),
                column![
                    text(spec.name.clone()).size(13).color(TEXT),
                    text(spec.description.clone()).size(11).color(DIM),
                ]
                .spacing(2)
                .width(Fill),
                checkbox(enabled)
                    .on_toggle({
                        let id = id.clone();
                        move |on| Message::TogglePlugin(id.clone(), on)
                    })
                    .size(18),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center);

            let mut card = column![head].spacing(10);

            if enabled && spec.needs_oauth() {
                let id_input = text_input("OAuth client id", &state.client_id)
                    .on_input({
                        let id = id.clone();
                        move |value| Message::PluginClientId(id.clone(), value)
                    })
                    .padding(9)
                    .size(12)
                    .style(theme::input);
                let secret_input = text_input("OAuth client secret", &state.client_secret)
                    .on_input({
                        let id = id.clone();
                        move |value| Message::PluginClientSecret(id.clone(), value)
                    })
                    .secure(true)
                    .padding(9)
                    .size(12)
                    .style(theme::input);

                // Connected accounts (personal, work, …), each removable.
                let mut accounts = column![].spacing(6);
                for account in &state.accounts {
                    let pid = id.clone();
                    let aid = account.id;
                    accounts = accounts.push(
                        row![
                            lucide_icon("\u{E124}").size(12).color(SUCCESS),
                            text(account.label.clone()).size(12).color(TEXT).width(Fill),
                            button(text("Disconnect").size(11))
                                .on_press(Message::DisconnectPlugin(pid, aid))
                                .padding([5, 10])
                                .style(theme::ghost_button),
                        ]
                        .spacing(8)
                        .align_y(iced::Alignment::Center),
                    );
                }

                let connecting = self.connecting_plugin.as_deref() == Some(id.as_str());
                let connect_label = if connecting {
                    "Waiting for browser…"
                } else if state.is_connected() {
                    "Connect another account"
                } else {
                    "Connect account"
                };
                let mut connect_button = button(
                    row![
                        lucide_icon("\u{E081}").size(12),
                        text(connect_label).size(12)
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                )
                .padding([7, 14])
                .style(theme::primary_button);
                if !connecting && state.has_client() {
                    connect_button = connect_button.on_press(Message::ConnectPlugin(id.clone()));
                }
                let connect = row![
                    text(format!("Scopes: {}", spec.scopes().join(", ")))
                        .size(10)
                        .color(DIM)
                        .width(Fill),
                    connect_button,
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center);

                card = card.push(id_input).push(secret_input);
                if state.is_connected() {
                    card = card.push(accounts);
                }
                card = card.push(connect);
            }

            list = list.push(
                container(card)
                    .padding(14)
                    .width(Fill)
                    .style(|_| theme::panel(SURFACE, BORDER, 12.0)),
            );
        }

        column![intro, list].spacing(14).into()
    }

    /// Quick create sheet: icon, name and color only.
    fn new_agent_sheet<'a>(&'a self, draft: &'a NewAgentDraft) -> Element<'a, Message> {
        let preview = container(agent_face::face(
            agent_face::seed_from(&draft.icon),
            agent_color(&draft.color),
            54.0,
        ))
        .width(58)
        .height(58)
        .center_x(58)
        .center_y(58)
        .style(|_| theme::panel(SURFACE, BORDER, 14.0));

        let mut icons = row![].spacing(8);
        for seed in 0..agent_face::FACE_STYLES {
            let value = seed.to_string();
            let selected = agent_face::seed_from(&draft.icon) as usize == seed;
            icons = icons.push(
                button(
                    container(agent_face::face(
                        seed as u8,
                        agent_color(&draft.color),
                        40.0,
                    ))
                    .width(40)
                    .height(40),
                )
                .on_press(Message::NewAgentIcon(value))
                .padding(5)
                .style(move |_theme, _status| theme::segment_button(selected)),
            );
        }
        let icons = scrollable(icons)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(5).scroller_width(5),
            ))
            .style(theme::scrollbar)
            .width(Fill);

        let mut colors = row![].spacing(8);
        for hex in AGENT_COLORS {
            let selected = draft.color == *hex;
            let color = agent_color(hex);
            colors = colors.push(
                button(
                    container(Space::new())
                        .width(22)
                        .height(22)
                        .style(move |_| theme::swatch(color, selected)),
                )
                .on_press(Message::NewAgentColor((*hex).to_owned()))
                .padding(2)
                .style(theme::transparent_button),
            );
        }

        let team_options: Vec<TeamOption> = std::iter::once(TeamOption {
            id: None,
            name: "No team".to_owned(),
        })
        .chain(self.agent_config.teams.iter().map(|t| TeamOption {
            id: Some(t.id),
            name: t.name.clone(),
        }))
        .collect();
        let selected_team = team_options.iter().find(|o| o.id == draft.team_id).cloned();
        let team_picker = pick_list(team_options, selected_team, |option: TeamOption| {
            Message::NewAgentTeam(option.id)
        })
        .padding(10)
        .text_size(13)
        .style(theme::pick_list);

        let body = column![
            text("New agent").size(16).color(TEXT),
            row![
                preview,
                text_input("Agent name", &draft.name)
                    .on_input(Message::NewAgentName)
                    .on_submit(Message::CreateAgent)
                    .padding(10)
                    .size(14)
                    .style(theme::input)
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center),
            column![text("Icon").size(11).color(DIM), icons].spacing(6),
            column![text("Color").size(11).color(DIM), colors].spacing(6),
            column![text("Team").size(11).color(DIM), team_picker].spacing(6),
            row![
                Space::new().width(Fill),
                button(text("Cancel").size(13))
                    .on_press(Message::CancelNewAgent)
                    .padding([9, 14])
                    .style(theme::ghost_button),
                button(text("Create").size(13))
                    .on_press(Message::CreateAgent)
                    .padding([9, 18])
                    .style(theme::primary_button),
            ]
            .spacing(8),
        ]
        .spacing(16);

        container(body)
            .width(420.0)
            .padding(22)
            .style(|_| theme::panel(SIDEBAR, BORDER, 16.0))
            .into()
    }

    fn rail_button<'a>(
        &self,
        icon: &'static str,
        label: &'a str,
        action: Message,
    ) -> Element<'a, Message> {
        tooltip(
            button(container(lucide_icon(icon).size(15)).center(Fill))
                .on_press(action)
                .width(40)
                .height(40)
                .padding(0)
                .style(theme::soft_icon_button),
            text(label).size(11),
            tooltip::Position::Right,
        )
        .into()
    }

    /// Segmented Notes/Agents switch shown at the top of the sidebar.
    fn view_toggle(&self) -> Element<'_, Message> {
        let notes = {
            let active = self.app_view == AppView::Notes;
            button(
                row![lucide_icon("\u{E0CC}").size(13), text("Notes").size(12)]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
            )
            .on_press(Message::SetAppView(AppView::Notes))
            .padding([5, 10])
            .style(move |_theme, _status| theme::segment_button(active))
        };
        let active = self.app_view == AppView::Agents;
        // The Agents tab wears the lead agent's face, so the toggle reflects who
        // is in charge.
        let agents_icon: Element<'_, Message> = match self.agent_config.primary() {
            Some(agent) => container(agent_face::face(
                agent_face::seed_from(&agent.icon),
                agent_color(&agent.color),
                16.0,
            ))
            .width(16)
            .height(16)
            .into(),
            None => lucide_icon("\u{E125}").size(13).into(),
        };
        let agents = button(
            row![agents_icon, text("Agents").size(12)]
                .spacing(6)
                .align_y(iced::Alignment::Center),
        )
        .on_press(Message::SetAppView(AppView::Agents))
        .padding([5, 10])
        .style(move |_theme, _status| theme::segment_button(active));
        container(row![agents, notes].spacing(3))
            .padding(3)
            .style(|_| theme::panel(SURFACE, Color::TRANSPARENT, 10.0))
            .into()
    }

    fn icon_button<'a>(
        &self,
        icon: &'static str,
        label: &'a str,
        action: Message,
    ) -> Element<'a, Message> {
        tooltip(
            button(container(lucide_icon(icon).size(16)).center(Fill))
                .on_press(action)
                .width(30)
                .height(30)
                .padding(0)
                .style(theme::ghost_button),
            text(label).size(11),
            tooltip::Position::Bottom,
        )
        .into()
    }

    /// A roomy, pill-shaped icon button with a persistent soft background — used
    /// for the primary sidebar controls so they feel calm and clickable.
    fn soft_icon_button<'a>(
        &self,
        icon: &'static str,
        label: &'a str,
        action: Message,
    ) -> Element<'a, Message> {
        tooltip(
            button(container(lucide_icon(icon).size(15)).center(Fill))
                .on_press(action)
                .width(32)
                .height(32)
                .padding(0)
                .style(theme::soft_icon_button),
            text(label).size(11),
            tooltip::Position::Bottom,
        )
        .into()
    }

    /// Like [`soft_icon_button`] but without the surrounding filled bubble —
    /// just the glyph on a transparent, borderless button. Used for the
    /// collapse-panel control so it reads as secondary next to the filled ones.
    fn bare_icon_button<'a>(
        &self,
        icon: &'static str,
        label: &'a str,
        action: Message,
    ) -> Element<'a, Message> {
        tooltip(
            button(container(lucide_icon(icon).size(15)).center(Fill))
                .on_press(action)
                .width(32)
                .height(32)
                .padding(0)
                .style(theme::ghost_icon_button),
            text(label).size(11),
            tooltip::Position::Bottom,
        )
        .into()
    }

    fn navigation_button<'a>(
        &self,
        icon: &'static str,
        label: &'a str,
        action: Message,
        active: bool,
    ) -> Element<'a, Message> {
        button(
            row![lucide_icon(icon).size(16), text(label).size(13)]
                .spacing(10)
                .align_y(iced::Alignment::Center),
        )
        .on_press(action)
        .width(Fill)
        .padding([9, 10])
        .style(move |_, status| theme::note_button(active, status))
        .into()
    }

    fn tree_drag_ghost(&self) -> Option<Element<'_, Message>> {
        let drag = self.tree_drag.as_ref().filter(|drag| drag.active)?;
        let (icon, label) = match &drag.item {
            TreeItem::Note(id) => (
                "\u{E0CC}",
                self.notes
                    .iter()
                    .find(|note| note.id == *id)
                    .map(|note| note.title.clone())
                    .unwrap_or_else(|| "Note".into()),
            ),
            TreeItem::Folder(folder) => (
                "\u{E0D7}",
                Path::new(folder)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(folder)
                    .to_owned(),
            ),
        };
        let chip = container(
            row![
                lucide_icon(icon).size(14).color(INDIGO_LIGHT),
                text(shorten(&label, 32)).size(13).color(TEXT),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        )
        .padding([7, 11])
        .style(|_| theme::panel(SURFACE, INDIGO_LIGHT, 8.0));
        Some(
            pin(opaque(chip))
                .x((self.cursor_x + 14.0).max(0.0))
                .y((self.cursor_y + 12.0).max(0.0))
                .into(),
        )
    }

    fn tree_panel(&self) -> Element<'_, Message> {
        let search = text_input("Search notes…", &self.search)
            .id(search_input_id())
            .on_input(Message::SearchChanged)
            .padding([10, 12])
            .size(14)
            .width(Fill)
            .style(theme::input);

        let mut actions = row![tooltip(
            button(
                container(
                    row![
                        lucide_icon(self.tree_sort.icon()).size(13),
                        text(self.tree_sort.label()).size(11),
                    ]
                    .spacing(5)
                    .align_y(iced::Alignment::Center)
                )
                .center_y(Fill)
            )
            .on_press(Message::CycleTreeSort)
            .height(30)
            .padding([0, 9])
            .style(theme::ghost_button),
            text("Toggle sort order").size(11),
            tooltip::Position::Bottom,
        ),]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        if !self.selected_notes.is_empty() || !self.selected_folders.is_empty() {
            let count = self.selected_notes.len() + self.selected_folders.len();
            actions = actions.push(tooltip(
                button(
                    container(
                        row![
                            lucide_icon("\u{E18E}").size(14),
                            text(count.to_string()).size(11),
                        ]
                        .spacing(5)
                        .align_y(iced::Alignment::Center),
                    )
                    .center_y(Fill),
                )
                .on_press(Message::DeleteSelection)
                .height(30)
                .padding([0, 9])
                .style(theme::danger_button),
                text("Delete selection").size(11),
                tooltip::Position::Bottom,
            ));
        }
        let tree_header = row![
            text("FILES").size(11).color(DIM),
            Space::new().width(Fill),
            actions,
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);

        let ordered_notes = self.ordered_visible_notes();
        let ordered_folders = self.preview_folder_order();
        let mut list = column![].spacing(2).width(Fill);
        if self.folder_creator_open && self.selected_folder.is_empty() {
            list = list.push(self.tree_creator_input(0, true));
        }
        if self.note_creator_open && self.note_creator_folder.is_empty() {
            list = list.push(self.tree_creator_input(0, false));
        }
        for note in ordered_notes
            .iter()
            .copied()
            .filter(|note| note_folder(&note.relative_path).is_empty())
        {
            // Root notes sit flush left; only notes inside a folder are indented.
            list = list.push(self.note_card(note, 0.0));
        }

        for folder in &ordered_folders {
            if !self.folder_row_visible(folder) {
                continue;
            }
            let selected = self.selected_folder == *folder;
            let expanded = !self.collapsed_folders.contains(folder);
            let depth = folder.split('/').count().saturating_sub(1);
            let label = Path::new(folder)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(folder)
                .to_owned();
            let checked = self.selected_folders.contains(folder);
            let hovered = self.hovered_folder.as_deref() == Some(folder.as_str());
            let dragging = self
                .tree_drag
                .as_ref()
                .is_some_and(|drag| drag.active && drag.item == TreeItem::Folder(folder.clone()));
            let drop_target = self.tree_drop_target == Some(TreeItem::Folder(folder.clone()));
            let folder_indicator: Element<'_, Message> = if hovered || checked {
                let folder = folder.clone();
                checkbox(checked)
                    .on_toggle(move |_| Message::ToggleFolderSelection(folder.clone()))
                    .size(16)
                    .into()
            } else {
                lucide_icon(if expanded { "\u{E247}" } else { "\u{E0D7}" })
                    .size(16)
                    .color(if expanded { INDIGO_LIGHT } else { MUTED })
                    .into()
            };
            let folder = folder.clone();
            let folder_selector = container(folder_indicator)
                .width(TREE_LEADING_WIDTH)
                .height(24)
                .center_y(24)
                .align_x(iced::alignment::Horizontal::Center);
            let folder_body = mouse_area(
                row![
                    text(label)
                        .size(14)
                        .color(TEXT)
                        .wrapping(iced::widget::text::Wrapping::None),
                    Space::new().width(Fill),
                ]
                .spacing(7)
                .align_y(iced::Alignment::Center)
                .width(Fill),
            )
            .on_enter(Message::HoverFolderNest(Some(folder.clone())))
            .on_exit(Message::HoverFolderNest(None))
            .on_press(Message::BeginTreeInteraction(TreeItem::Folder(
                folder.clone(),
            )))
            .on_release(Message::EndTreeInteraction)
            .on_right_press(Message::OpenTreeContext(TreeContextTarget::Folder(
                folder.clone(),
            )))
            .interaction(if dragging {
                mouse::Interaction::Grabbing
            } else {
                mouse::Interaction::Pointer
            });
            let folder_chevron = container(
                lucide_icon(if expanded { "\u{E06D}" } else { "\u{E06F}" })
                    .size(13)
                    .color(if expanded { INDIGO_LIGHT } else { MUTED }),
            )
            .width(TREE_CHEVRON_WIDTH)
            .height(26)
            .center_y(26)
            .align_x(iced::alignment::Horizontal::Center);
            let add_note: Element<'_, Message> = container(if hovered {
                let folder_for_menu = folder.clone();
                button(container(lucide_icon("\u{E081}").size(15)).center(Fill))
                    .on_press(Message::OpenTreeContext(TreeContextTarget::Folder(
                        folder_for_menu,
                    )))
                    .width(TREE_ACTION_WIDTH)
                    .height(26)
                    .padding(0)
                    .style(theme::ghost_button)
                    .into()
            } else {
                let empty: Element<'_, Message> =
                    Space::new().width(TREE_ACTION_WIDTH).height(26).into();
                empty
            })
            .width(TREE_ACTION_WIDTH)
            .height(26)
            .into();
            let folder_row = container(
                row![
                    Space::new().width(depth as f32 * TREE_INDENT),
                    folder_chevron,
                    folder_selector,
                    folder_body,
                    add_note,
                ]
                .spacing(2)
                .align_y(iced::Alignment::Center),
            )
            .width(Fill)
            .padding([5, TREE_ROW_PADDING_X])
            .style(move |_| {
                theme::folder_surface(
                    selected,
                    expanded,
                    hovered,
                    dragging || drop_target,
                    self.tree_drag_progress,
                )
            });
            list = list.push(
                mouse_area(folder_row)
                    .on_enter(Message::HoverFolder(Some(folder.clone())))
                    .on_exit(Message::HoverFolder(None)),
            );
            if self.folder_creator_open && self.selected_folder == *folder {
                list = list.push(self.tree_creator_input(depth + 1, true));
            }
            if self.note_creator_open && self.note_creator_folder == *folder {
                list = list.push(self.tree_creator_input(depth + 1, false));
            }
            if expanded {
                for note in ordered_notes
                    .iter()
                    .copied()
                    .filter(|note| note_folder(&note.relative_path) == *folder)
                {
                    // Indent one level past the folder so the note icon sits just
                    // under the folder icon — clean and without wasting width.
                    let note_indent = (depth + 1) as f32 * TREE_INDENT;
                    list = list.push(self.note_card(note, note_indent));
                }
            }
        }

        let drag_hint: Element<'_, Message> = if self.tree_drag.is_some() {
            container(
                text("Drop on a sibling to reorder · push right to nest · drop in free space for Root")
                    .size(10)
                    .color(DIM),
            )
            .padding([7, 8])
            .into()
        } else {
            Space::new().height(0).into()
        };

        // The whole free area of the tree is the Root drop zone: it lights up
        // whenever a drag is in progress and the cursor is not over a row.
        let root_active = self.tree_drag.is_some() && self.tree_drop_target.is_none();
        let tree_body = container(scrollable(list).height(Fill).style(theme::scrollbar))
            .height(Fill)
            .padding(2)
            .style(move |_| {
                if root_active {
                    theme::panel(SURFACE, INDIGO, 8.0)
                } else {
                    theme::panel(Color::TRANSPARENT, Color::TRANSPARENT, 8.0)
                }
            });

        column![
            search,
            container(tree_header).padding([0, TREE_ROW_PADDING_X]),
            mouse_area(tree_body)
                .on_enter(Message::HoverRootDrop(true))
                .on_right_press(Message::OpenTreeContext(TreeContextTarget::Root)),
            drag_hint,
        ]
        .spacing(10)
        .height(Fill)
        .into()
    }

    fn note_card<'a>(&'a self, note: &'a NoteSummary, indent: f32) -> Element<'a, Message> {
        let active = self
            .active_tab
            .is_some_and(|tab| tab == WorkspaceTab::Note(note.id));
        let selected = self.selected_notes.contains(&note.id);
        let hovered = self.hovered_note == Some(note.id);
        let dragging = self
            .tree_drag
            .as_ref()
            .is_some_and(|drag| drag.active && drag.item == TreeItem::Note(note.id));
        let drop_target = self.tree_drop_target == Some(TreeItem::Note(note.id));
        let selector: Element<'_, Message> = if hovered || selected {
            let id = note.id;
            checkbox(selected)
                .on_toggle(move |_| Message::ToggleNoteSelection(id))
                .size(18)
                .into()
        } else {
            lucide_icon("\u{E0CC}")
                .size(22)
                .color(if active { INDIGO } else { MUTED })
                .into()
        };
        let selector = container(selector)
            .width(TREE_NOTE_ICON_WIDTH)
            .height(24)
            .center_y(24)
            .align_x(iced::alignment::Horizontal::Center);
        // Title on top, a dim one-line preview of the body underneath — a bigger,
        // card-like row that mirrors the reference sidebar.
        let mut summary = column![
            text(&note.title)
                .size(14)
                .color(TEXT)
                .width(Fill)
                .wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(2)
        .width(Fill);
        let preview = note.excerpt.trim();
        if !preview.is_empty() {
            summary = summary.push(
                text(shorten(preview, 48))
                    .size(12)
                    .color(DIM)
                    .width(Fill)
                    .wrapping(iced::widget::text::Wrapping::None),
            );
        }
        let card = container(
            row![
                Space::new().width(indent),
                selector,
                mouse_area(summary)
                    .on_press(Message::BeginTreeInteraction(TreeItem::Note(note.id)))
                    .on_release(Message::EndTreeInteraction)
                    .on_right_press(Message::OpenTreeContext(TreeContextTarget::Note(note.id)))
                    .interaction(if dragging {
                        mouse::Interaction::Grabbing
                    } else {
                        mouse::Interaction::Pointer
                    }),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        )
        .width(Fill)
        .padding([8, TREE_ROW_PADDING_X])
        .style(move |_| {
            theme::note_surface(
                active,
                indent > TREE_CHEVRON_WIDTH,
                hovered,
                dragging || drop_target,
                self.tree_drag_progress,
            )
        });
        // Outer area only tracks hover, so clicking the checkbox toggles the
        // selection without also opening or dragging the note.
        mouse_area(card)
            .on_enter(Message::HoverNote(Some(note.id)))
            .on_exit(Message::HoverNote(None))
            .into()
    }

    fn inspector_panel(&self) -> Element<'_, Message> {
        if !matches!(self.active_tab, Some(WorkspaceTab::Note(_))) {
            return Space::new().width(0).into();
        }
        if self.inspector_width < 160.0 {
            return container(
                column![
                    self.icon_button("\u{E434}", "Expand context", Message::ToggleInspector),
                    lucide_icon("\u{E102}").size(16).color(DIM),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center)
                .padding([12, 6]),
            )
            .width(self.inspector_width)
            .height(Fill)
            .style(|_| theme::panel(SIDEBAR, Color::TRANSPARENT, 0.0))
            .into();
        }

        let mut backlinks = column![].spacing(6).width(Fill);
        if self.backlinks.is_empty() {
            backlinks = backlinks.push(text("No backlinks.").size(12).color(DIM));
        } else {
            for backlink in &self.backlinks {
                backlinks = backlinks.push(
                    button(
                        column![
                            text(&backlink.source_title).size(13).color(TEXT),
                            text(&backlink.source_path).size(11).color(DIM),
                        ]
                        .spacing(3),
                    )
                    .on_press(Message::OpenNote(backlink.source_id))
                    .padding([8, 9])
                    .width(Fill)
                    .style(theme::ghost_button),
                );
            }
        }

        let active_id = self.active_note.as_ref().map(|note| note.id);
        let outgoing_edges = self
            .graph
            .edges
            .iter()
            .filter(|edge| Some(edge.source) == active_id)
            .collect::<Vec<_>>();
        let mut outgoing = column![].spacing(6).width(Fill);
        if outgoing_edges.is_empty() {
            outgoing = outgoing.push(text("No outgoing links.").size(12).color(DIM));
        } else {
            for edge in &outgoing_edges {
                if let Some(target) = edge.target
                    && let Some(node) = self.graph.nodes.iter().find(|node| node.id == target)
                {
                    outgoing = outgoing.push(
                        button(
                            column![
                                text(&node.title).size(13).color(TEXT),
                                text(&node.relative_path).size(11).color(DIM),
                            ]
                            .spacing(3),
                        )
                        .on_press(Message::OpenNote(target))
                        .padding([8, 9])
                        .width(Fill)
                        .style(theme::ghost_button),
                    );
                } else if let Some(target) = &edge.unresolved_target {
                    outgoing = outgoing.push(
                        container(
                            column![
                                text(target).size(13).color(MUTED),
                                text("unresolved link").size(11).color(DIM),
                            ]
                            .spacing(3),
                        )
                        .padding([8, 9]),
                    );
                }
            }
        }

        let mut tags = column![].spacing(5).width(Fill);
        if let Some(note) = &self.active_note {
            if note.tags.is_empty() {
                tags = tags.push(text("No tags.").size(12).color(DIM));
            } else {
                for tag in &note.tags {
                    tags = tags.push(
                        container(text(format!("#{tag}")).size(12).color(INDIGO_LIGHT))
                            .padding([6, 8])
                            .width(Fill)
                            .style(|_| {
                                theme::panel(
                                    Color::from_rgba(1.0, 0.78, 0.60, 0.10),
                                    Color::TRANSPARENT,
                                    7.0,
                                )
                            }),
                    );
                }
            }
        }

        let body = column![
            row![
                lucide_icon("\u{E102}").size(14).color(MUTED),
                text(format!("BACKLINKS · {}", self.backlinks.len()))
                    .size(11)
                    .color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
            backlinks,
            row![
                lucide_icon("\u{E102}").size(14).color(MUTED),
                text(format!("OUTGOING LINKS · {}", outgoing_edges.len()))
                    .size(11)
                    .color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
            outgoing,
            row![
                lucide_icon("\u{E35C}").size(14).color(MUTED),
                text("TAGS").size(11).color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
            tags,
        ]
        .spacing(10)
        .width(Fill);

        container(
            column![
                row![
                    text("Context").size(20).color(TEXT).width(Fill),
                    self.icon_button("\u{E432}", "Collapse context", Message::ToggleInspector),
                ]
                .spacing(2)
                .align_y(iced::Alignment::Center),
                scrollable(body).height(Fill).style(theme::scrollbar),
            ]
            .spacing(14)
            .padding([12, 10]),
        )
        .width(self.inspector_width)
        .height(Fill)
        .style(|_| theme::panel(SIDEBAR, Color::TRANSPARENT, 0.0))
        .into()
    }

    fn home_workspace(&self) -> Element<'_, Message> {
        let mut recent = column![text("PICK UP WHERE YOU LEFT OFF").size(11).color(DIM)].spacing(8);
        let mut notes = self.notes.iter().collect::<Vec<_>>();
        notes.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
        for note in notes.into_iter().take(7) {
            recent = recent.push(
                button(
                    row![
                        lucide_icon("\u{E0CC}").size(16).color(INDIGO),
                        column![
                            text(&note.title).size(14).color(TEXT),
                            text(&note.relative_path).size(11).color(DIM),
                        ]
                        .spacing(3)
                        .width(Fill),
                        text(note.updated_at.format("%d/%m").to_string())
                            .size(11)
                            .color(DIM),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                )
                .on_press(Message::OpenNote(note.id))
                .width(Fill)
                .padding([12, 14])
                .style(theme::ghost_button),
            );
        }
        if self.notes.is_empty() {
            recent = recent.push(
                text("Your recent notes will appear here.")
                    .size(13)
                    .color(MUTED),
            );
        }
        let content = column![
            text("Your ideas, connected.").size(30).color(TEXT),
            text("A space to write, organize, and find your notes.")
                .size(14)
                .color(MUTED),
            Space::new().height(12),
            row![
                button(
                    row![lucide_icon("\u{E0C9}").size(16), text("New note").size(13)]
                        .spacing(8)
                        .align_y(iced::Alignment::Center)
                )
                .on_press(Message::CreateNoteIn(String::new()))
                .padding([10, 14])
                .style(theme::primary_button),
                button(
                    row![
                        lucide_icon("\u{E151}").size(16),
                        text("Search or run a command").size(13)
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center)
                )
                .on_press(Message::TogglePalette)
                .padding([10, 14])
                .style(theme::ghost_button),
            ]
            .spacing(8),
            Space::new().height(24),
            recent,
            Space::new().height(16),
            text("Connect notes with [[links]] · Ctrl+N to create · Ctrl+K to search")
                .size(11)
                .color(DIM),
        ]
        .spacing(10)
        .max_width(740)
        .padding([40, 32]);
        column![
            scrollable(
                container(content)
                    .width(Fill)
                    .align_x(iced::Alignment::Center)
            )
            .height(Fill)
            .style(theme::scrollbar),
            container(self.status_bar()).padding([8, 16]).width(Fill),
        ]
        .height(Fill)
        .into()
    }

    fn main_workspace(&self) -> Element<'_, Message> {
        let content = match self.active_tab {
            Some(WorkspaceTab::Graph) => self.graph_workspace(),
            Some(WorkspaceTab::Note(_)) => self.note_workspace(),
            None => self.home_workspace(),
        };
        container(column![self.tab_bar(), content])
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
            .into()
    }

    fn tab_bar(&self) -> Element<'_, Message> {
        let mut tabs = row![tooltip(
            button(lucide_icon("\u{E0F5}").size(16).color(INDIGO))
                .on_press(Message::OpenHome)
                .width(34)
                .height(38)
                .padding(8)
                .style(theme::ghost_button),
            text("Home").size(12),
            tooltip::Position::Bottom,
        )]
        .spacing(7)
        .align_y(iced::Alignment::Center);
        let mut index = 0;
        while index < self.open_tabs.len() {
            if let Some(animation) = self.tab_reorder
                && self.open_tabs[index] == animation.first
                && self.open_tabs.get(index + 1) == Some(&animation.second)
            {
                let first_width = self.tab_width(animation.first);
                let second_width = self.tab_width(animation.second);
                let eased = 1.0 - (1.0 - animation.progress).powi(3);
                let first_x = eased * (second_width + 7.0);
                let second_x = (1.0 - eased) * (first_width + 7.0);
                let first_dragging = self
                    .tab_drag
                    .is_some_and(|drag| drag.tab == animation.first);
                let second_dragging = self
                    .tab_drag
                    .is_some_and(|drag| drag.tab == animation.second);
                let first_layer = row![
                    Space::new().width(first_x),
                    self.tab_element(animation.first, first_dragging, first_width),
                ];
                let second_layer = row![
                    Space::new().width(second_x),
                    self.tab_element(animation.second, second_dragging, second_width),
                ];
                let pair: Element<'_, Message> = if first_dragging {
                    stack![second_layer, first_layer]
                        .width(first_width + second_width + 7.0)
                        .height(40)
                        .into()
                } else {
                    stack![first_layer, second_layer]
                        .width(first_width + second_width + 7.0)
                        .height(40)
                        .into()
                };
                tabs = tabs.push(pair);
                index += 2;
                continue;
            }
            let tab = self.open_tabs[index];
            let dragging = self.tab_drag.is_some_and(|drag| drag.tab == tab);
            tabs = tabs.push(self.tab_element(tab, dragging, self.tab_width(tab)));
            index += 1;
        }
        tabs = tabs.push(
            button(
                container(lucide_icon("\u{E13D}").size(17).color(MUTED))
                    .width(Fill)
                    .height(Fill)
                    .center(Fill),
            )
            .on_press(Message::CreateNote)
            .width(38)
            .height(38)
            .padding(0)
            .style(theme::ghost_button),
        );
        container(
            scrollable(tabs).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::hidden(),
            )),
        )
        .width(Fill)
        .height(52)
        .padding([6, 10])
        .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
        .into()
    }

    fn tab_element(&self, tab: WorkspaceTab, dragging: bool, width: f32) -> Element<'_, Message> {
        let active = self.active_tab == Some(tab);
        let label = self.tab_label(tab);
        let icon = match tab {
            WorkspaceTab::Note(_) => "\u{E0CC}",
            WorkspaceTab::Graph => "\u{E125}",
        };
        let tab_content = container(
            row![
                container(
                    row![
                        lucide_icon(icon)
                            .size(15)
                            .color(if active { INDIGO_LIGHT } else { DIM }),
                        text(label)
                            .size(12)
                            .color(if active { TEXT } else { MUTED }),
                    ]
                    .spacing(7)
                    .height(Fill)
                    .align_y(iced::Alignment::Center),
                )
                .height(Fill)
                .padding([0, 6])
                .align_y(iced::alignment::Vertical::Center),
                Space::new().width(Fill),
                button(
                    container(lucide_icon("\u{E1B2}").size(13).color(MUTED))
                        .width(Fill)
                        .height(Fill)
                        .center(Fill),
                )
                .on_press(Message::CloseTab(tab))
                .width(26)
                .height(26)
                .padding(0)
                .style(theme::transparent_button),
            ]
            .spacing(3)
            .height(Fill)
            .align_y(iced::Alignment::Center),
        )
        .width(width)
        .height(38)
        .padding([0, 3])
        .style(move |_| theme::tab_surface(active, dragging));
        mouse_area(tab_content)
            .on_press(Message::BeginTabDrag(tab))
            .on_release(Message::EndTabDrag)
            .interaction(if dragging {
                mouse::Interaction::Grabbing
            } else {
                mouse::Interaction::Pointer
            })
            .into()
    }

    fn tab_label(&self, tab: WorkspaceTab) -> &str {
        match tab {
            WorkspaceTab::Note(id) => self
                .notes
                .iter()
                .find(|note| note.id == id)
                .map(|note| note.title.as_str())
                .unwrap_or("Note"),
            WorkspaceTab::Graph => "Graph",
        }
    }

    fn tab_width(&self, tab: WorkspaceTab) -> f32 {
        (76.0 + self.tab_label(tab).chars().count() as f32 * 7.2).clamp(132.0, 250.0)
    }

    fn graph_workspace(&self) -> Element<'_, Message> {
        let unresolved = self
            .graph
            .edges
            .iter()
            .filter(|edge| edge.target.is_none())
            .count();
        let selected = self
            .graph_selected
            .and_then(|id| self.graph.nodes.iter().find(|node| node.id == id));
        let details: Element<'_, Message> = if let Some(node) = selected {
            let mut links = column![].spacing(5);
            for edge in &self.graph.edges {
                let (label, target) = if edge.source == node.id {
                    if let Some(id) = edge.target {
                        (
                            self.graph
                                .nodes
                                .iter()
                                .find(|node| node.id == id)
                                .map(|node| format!("→ {}", node.title))
                                .unwrap_or_default(),
                            Some(id),
                        )
                    } else {
                        (
                            format!(
                                "→ {} · not created",
                                edge.unresolved_target.as_deref().unwrap_or("Note")
                            ),
                            None,
                        )
                    }
                } else if edge.target == Some(node.id) {
                    (
                        self.graph
                            .nodes
                            .iter()
                            .find(|node| node.id == edge.source)
                            .map(|node| format!("← {}", node.title))
                            .unwrap_or_default(),
                        Some(edge.source),
                    )
                } else {
                    continue;
                };
                if let Some(id) = target {
                    links = links.push(
                        button(text(label).size(12))
                            .on_press(Message::Graph(graph::Message::SelectNode(id)))
                            .padding([8, 9])
                            .width(Fill)
                            .style(theme::ghost_button),
                    );
                } else {
                    links = links.push(container(text(label).size(12).color(DIM)).padding([8, 9]));
                }
            }
            if !self
                .graph
                .edges
                .iter()
                .any(|edge| edge.source == node.id || edge.target == Some(node.id))
            {
                links = links.push(
                    text("This note has no connections yet.")
                        .size(12)
                        .color(DIM),
                );
            }
            container(
                column![
                    text(&node.title).size(16).color(TEXT),
                    button(text("Open note").size(12))
                        .on_press(Message::OpenNote(node.id))
                        .padding([8, 10])
                        .style(theme::primary_button),
                    text("RELATIONS").size(10).color(DIM),
                    scrollable(links).height(Fill).style(theme::scrollbar),
                    text("→ links to · ← linked from").size(10).color(DIM),
                ]
                .spacing(14)
                .padding(16),
            )
            .width(250)
            .height(Fill)
            .style(|_| theme::panel(SURFACE, Color::TRANSPARENT, 8.0))
            .into()
        } else {
            container(
                column![
                    text("Explore your connections").size(15).color(TEXT),
                    text("Select a note in the graph to see links coming in and going out.")
                        .size(12)
                        .color(MUTED),
                    text("Create relations in the text using [[Note name]].")
                        .size(12)
                        .color(DIM),
                ]
                .spacing(12)
                .padding(16),
            )
            .width(250)
            .height(Fill)
            .style(|_| theme::panel(SURFACE, Color::TRANSPARENT, 8.0))
            .into()
        };
        let graph_content = row![
            graph::view(&self.graph, self.graph_selected, self.graph_view_revision)
                .map(Message::Graph),
            details,
        ]
        .spacing(12)
        .height(Fill);
        container(
            column![
                row![
                    column![
                        text("Notes graph").size(18).color(TEXT),
                        text(format!("{} notes · {} relations · {unresolved} unlinked", self.graph.nodes.len(), self.graph.edges.len()))
                            .size(11).color(MUTED),
                    ].spacing(4).width(Fill),
                    button(text("Center").size(12)).on_press(Message::ResetGraphView)
                        .padding([8, 10]).style(theme::ghost_button),
                    self.icon_button("\u{E145}", "Refresh relations", Message::RefreshRequested),
                ].spacing(8).align_y(iced::Alignment::Center),
                text("Drag a node to move · drag the background to pan · scroll to zoom · click to see relations · double-click to open")
                    .size(11).color(DIM),
                graph_content,
                text("Connections are created with [[Note name]] in Markdown.").size(11).color(MUTED),
                self.status_bar(),
            ].spacing(12).padding(16),
        )
        .width(Fill).height(Fill)
        .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0)).into()
    }

    fn mode_button<'a>(
        &self,
        mode: WorkspaceMode,
        icon: &'static str,
        hint: &'a str,
    ) -> Element<'a, Message> {
        let active = self.mode == mode;
        tooltip(
            button(container(lucide_icon(icon).size(15)).center(Fill))
                .on_press(Message::SetMode(mode))
                .width(32)
                .height(28)
                .padding(0)
                .style(move |_, status| theme::note_button(active, status)),
            text(hint).size(11),
            tooltip::Position::Bottom,
        )
        .into()
    }

    fn note_workspace(&self) -> Element<'_, Message> {
        if self.active_note.is_none() {
            return container(
                column![
                    text(if self.busy {
                        "Loading…"
                    } else {
                        "No note open"
                    })
                    .size(24)
                    .color(TEXT),
                    text("Create a note to start building your knowledge graph.")
                        .size(13)
                        .color(MUTED),
                ]
                .spacing(8),
            )
            .width(Fill)
            .height(Fill)
            .center(Fill)
            .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
            .into();
        }

        let title = text_input("Title", &self.title)
            .on_input(Message::TitleChanged)
            .padding([6, 8])
            .size(22)
            .style(theme::inline_input);
        let header = row![
            title,
            container(
                row![
                    self.mode_button(WorkspaceMode::Editor, "\u{E1F9}", "Edit · i"),
                    self.mode_button(WorkspaceMode::Preview, "\u{E05F}", "Read · r"),
                    self.mode_button(WorkspaceMode::Split, "\u{E3B6}", "Split · s"),
                ]
                .spacing(2)
            )
            .padding(3)
            .style(|_| theme::panel(SURFACE, Color::TRANSPARENT, 7.0)),
            self.icon_button(
                "\u{E151}",
                "Search in this note · Ctrl+F",
                Message::ToggleNoteSearch
            ),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let tags = row![
            text("#").size(16).color(INDIGO_LIGHT),
            text_input("Tags, comma separated", &self.tags)
                .on_input(Message::TagsChanged)
                .padding([5, 8])
                .size(13)
                .style(theme::inline_input),
            tooltip(
                text(shorten(
                    self.active_note
                        .as_ref()
                        .map(|note| note.relative_path.as_str())
                        .unwrap_or_default(),
                    30
                ))
                .size(10)
                .color(DIM)
                .wrapping(iced::widget::text::Wrapping::None),
                text(
                    self.active_note
                        .as_ref()
                        .map(|note| note.relative_path.as_str())
                        .unwrap_or_default()
                )
                .size(11),
                tooltip::Position::Bottom,
            ),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let loading_workspace = || -> Element<'_, Message> {
            container(
                column![
                    lucide_icon("\u{E145}").size(25).color(INDIGO_LIGHT),
                    text(if self.workspace_mounting {
                        "Mounting large note editor…"
                    } else {
                        "Preparing large note editor…"
                    })
                    .size(14)
                    .color(TEXT),
                    text("The interface will stay available while the editor is prepared.")
                        .size(11)
                        .color(MUTED),
                ]
                .spacing(9)
                .align_x(iced::Alignment::Center),
            )
            .width(Fill)
            .height(Fill)
            .center(Fill)
            .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
            .into()
        };
        let workspace_content = || -> Element<'_, Message> {
            match self.mode {
                WorkspaceMode::Editor => self.editor_view(),
                WorkspaceMode::Preview => self.preview_view(),
                WorkspaceMode::Split => row![self.editor_view(), self.preview_view()]
                    .spacing(1)
                    .width(Fill)
                    .height(Fill)
                    .into(),
            }
        };
        let workspace = match (self.workspace_loading, self.workspace_mounting) {
            (None, _) => workspace_content(),
            (Some(_), false) => loading_workspace(),
            (Some(_), true) => stack![workspace_content(), opaque(loading_workspace())]
                .width(Fill)
                .height(Fill)
                .into(),
        };

        let search_bar: Element<'_, Message> = if self.note_search_open {
            let result = if self.note_search_query.trim().is_empty() {
                String::new()
            } else if self.note_search_matches.is_empty() {
                "No matches".into()
            } else {
                format!(
                    "{} / {}",
                    self.note_search_index + 1,
                    self.note_search_matches.len()
                )
            };
            row![
                lucide_icon("\u{E151}").size(15).color(MUTED),
                text_input("Find in note…", &self.note_search_query)
                    .id(note_search_input_id())
                    .on_input(Message::NoteSearchChanged)
                    .on_submit(Message::NavigateNoteSearch(1))
                    .padding([7, 9])
                    .size(12)
                    .style(theme::inline_input),
                text(result).size(11).color(DIM),
                button(text("↑").size(14))
                    .on_press(Message::NavigateNoteSearch(-1))
                    .padding([6, 9])
                    .style(theme::ghost_button),
                button(text("↓").size(14))
                    .on_press(Message::NavigateNoteSearch(1))
                    .padding([6, 9])
                    .style(theme::ghost_button),
                button(text("×").size(15))
                    .on_press(Message::ToggleNoteSearch)
                    .padding([6, 9])
                    .style(theme::ghost_button),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center)
            .into()
        } else {
            Space::new().height(0).into()
        };

        container(
            column![header, tags, search_bar, workspace, self.status_bar()]
                .spacing(7)
                .padding(Padding {
                    top: 10.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 12.0,
                }),
        )
        .width(Fill)
        .height(Fill)
        .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
        .into()
    }

    fn refresh_link_suggestions(&mut self) {
        self.link_suggestion_selected = 0;
        self.link_suggestions = if self.link_popup_dismissed || self.busy {
            Vec::new()
        } else {
            wikilink_suggestions(&self.editor, &self.notes)
        };
    }

    fn editor_view(&self) -> Element<'_, Message> {
        let has_suggestions = !self.link_suggestions.is_empty();
        let selected = self.link_suggestion_selected;
        iced::widget::responsive(move |size| {
            // Keep the same widget tree while the popup opens, preserving editor focus and scroll.
            let editor = text_editor(&self.editor)
                .id(note_editor_id())
                .key_binding(move |press| link_editor_binding(press, has_suggestions, selected))
                .on_action(Message::EditorAction)
                .height(Fill)
                .font(CODE_FONT)
                .size(15)
                .line_height(1.65)
                .padding([20, 24])
                .highlight_with::<SearchHighlighter>(
                    SearchHighlightSettings {
                        query: self.note_search_query.clone(),
                        active: self
                            .note_search_matches
                            .get(self.note_search_index)
                            .copied(),
                    },
                    search_highlight_format,
                )
                .style(|_, _| text_editor::Style {
                    background: Background::Color(BACKGROUND),
                    border: Border::default(),
                    placeholder: DIM,
                    value: TEXT,
                    selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
                });
            let mut layers = stack![editor];
            if !has_suggestions {
                return layers.into();
            }
            let mut suggestions = column![].spacing(2);
            for (index, suggestion) in self.link_suggestions.iter().enumerate() {
                let active = index == selected;
                suggestions = suggestions.push(
                    button(
                        row![
                            lucide_icon("\u{E0CC}").size(14).color(INDIGO),
                            column![
                                text(&suggestion.title)
                                    .size(12)
                                    .color(TEXT)
                                    .wrapping(iced::widget::text::Wrapping::None),
                                text(&suggestion.path)
                                    .size(10)
                                    .color(DIM)
                                    .wrapping(iced::widget::text::Wrapping::None),
                            ]
                            .spacing(2)
                            .width(Fill),
                            text(if active { "Tab" } else { "" }).size(10).color(MUTED),
                        ]
                        .spacing(10)
                        .align_y(iced::Alignment::Center),
                    )
                    .on_press(Message::AcceptLinkSuggestion(index))
                    .padding([8, 10])
                    .width(Fill)
                    .style(move |_, status| theme::note_button(active, status)),
                );
            }
            let width = (size.width - 32.0).clamp(180.0, 400.0);
            let popup_height = self.link_suggestions.len() as f32 * 48.0 + 58.0;
            let cursor = self.editor.cursor().position;
            let x = (24.0 + cursor.column as f32 * 9.0).min((size.width - width - 12.0).max(12.0));
            let y = (20.0 + (cursor.line + 1) as f32 * 24.75)
                .min((size.height - popup_height - 12.0).max(12.0));
            let popup = container(
                column![
                    text("LINK NOTE").size(9).color(DIM),
                    suggestions,
                    text("↑ ↓ select · Tab complete · Esc dismiss")
                        .size(10)
                        .color(MUTED),
                ]
                .spacing(8)
                .padding(10),
            )
            .width(width)
            .style(|_| theme::panel(SURFACE, BORDER, 8.0));
            layers = layers.push(pin(opaque(popup)).position(iced::Point::new(x, y)));
            layers.into()
        })
        .into()
    }

    fn preview_view(&self) -> Element<'_, Message> {
        let document = self
            .preview_document
            .view(&self.note_search_query)
            .map(Message::MarkdownLinkClicked);
        let preview = scrollable(
            container(
                container(document)
                    .width(Fill)
                    .max_width(860)
                    .padding([28, 32]),
            )
            .width(Fill)
            .align_x(iced::Alignment::Center),
        )
        .id(preview_scroll_id())
        .on_scroll(|viewport| Message::PreviewScrolled(viewport.relative_offset().y))
        .height(Fill)
        .style(theme::scrollbar);
        container(preview)
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
            .into()
    }

    /// Right-click menu for an agent card: edit (opens the config sidebar) or
    /// delete (with confirmation).
    fn agent_context_menu(&self, id: Uuid) -> Element<'_, Message> {
        let name = self
            .agent_config
            .agent(id)
            .map(|agent| agent.name.clone())
            .unwrap_or_default();
        let menu_row = |icon: &'static str, label: &'static str, message: Message| {
            button(
                row![
                    lucide_icon(icon).size(15).color(MUTED),
                    text(label).size(13).color(TEXT),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            )
            .on_press(message)
            .width(Fill)
            .padding([8, 10])
            .style(theme::ghost_button)
        };
        container(
            column![
                menu_row("\u{E1F9}", "Edit agent", Message::OpenAgentEditor(id)),
                menu_row(
                    "\u{E18E}",
                    "Delete agent",
                    Message::RequestConfirm(ConfirmAction::DeleteAgent {
                        id,
                        name: name.clone(),
                    }),
                )
                .style(theme::danger_button),
            ]
            .spacing(3)
            .padding(8),
        )
        .width(190)
        .style(|_| theme::panel(SURFACE, BORDER, 10.0))
        .into()
    }

    /// A clean, centered confirmation dialog for a destructive action.
    fn confirm_dialog(&self, action: &ConfirmAction) -> Element<'_, Message> {
        let (title, body, confirm_label) = match action {
            ConfirmAction::DeleteAgent { name, .. } => (
                "Delete agent",
                format!(
                    "Delete \u{201c}{name}\u{201d} and its conversation? This can't be undone."
                ),
                "Delete",
            ),
            ConfirmAction::ClearChat { name } => (
                "Clear conversation",
                if name.is_empty() {
                    "Clear this conversation? This can't be undone.".to_owned()
                } else {
                    format!(
                        "Clear the conversation with \u{201c}{name}\u{201d}? This can't be undone."
                    )
                },
                "Clear",
            ),
        };
        let buttons = row![
            Space::new().width(Fill),
            button(text("Cancel").size(13).color(TEXT))
                .on_press(Message::ConfirmNo)
                .padding([9, 16])
                .style(theme::ghost_button),
            button(text(confirm_label).size(13))
                .on_press(Message::ConfirmYes)
                .padding([9, 16])
                .style(theme::danger_button),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        container(
            column![
                text(title).size(16).color(TEXT),
                text(body).size(13).color(MUTED),
                Space::new().height(6),
                buttons,
            ]
            .spacing(10),
        )
        .width(380)
        .padding(20)
        .style(|_| theme::panel(SURFACE, BORDER, 14.0))
        .into()
    }

    /// Right-click menu for a routine: pause/resume, edit (into composer),
    /// delete. The pencil (edit) drops the prompt into the chat input so the
    /// user can ask the agent to change the routine.
    fn routine_context_menu(&self, id: Uuid) -> Element<'_, Message> {
        let enabled = self
            .agent_config
            .routines
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.enabled)
            .unwrap_or(true);
        let menu_row = |icon: &'static str, label: &'static str, message: Message| {
            button(
                row![
                    lucide_icon(icon).size(15).color(MUTED),
                    text(label).size(13).color(TEXT),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            )
            .on_press(message)
            .width(Fill)
            .padding([8, 10])
            .style(theme::ghost_button)
        };
        container(
            column![
                menu_row(
                    if enabled { "\u{E12E}" } else { "\u{E13C}" },
                    if enabled { "Pause" } else { "Resume" },
                    Message::ToggleRoutine(id),
                ),
                menu_row("\u{E1F9}", "Edit", Message::EditRoutine(id)),
                menu_row("\u{E18E}", "Delete", Message::RemoveRoutine(id))
                    .style(theme::danger_button),
            ]
            .spacing(3)
            .padding(8),
        )
        .width(190)
        .style(|_| theme::panel(SURFACE, BORDER, 10.0))
        .into()
    }

    fn tree_context_menu(&self, target: &TreeContextTarget) -> Element<'_, Message> {
        let folder = match target {
            TreeContextTarget::Folder(folder) => folder.clone(),
            TreeContextTarget::Root => String::new(),
            TreeContextTarget::Note(id) => self
                .notes
                .iter()
                .find(|note| note.id == *id)
                .map(|note| note_folder(&note.relative_path))
                .unwrap_or_default(),
        };
        let title = match target {
            TreeContextTarget::Root => "Vault root".to_owned(),
            TreeContextTarget::Folder(folder) => folder.clone(),
            TreeContextTarget::Note(_) => "Note".to_owned(),
        };
        let menu_row = |icon: &'static str, label: &'static str, message: Message| {
            button(
                row![
                    lucide_icon(icon).size(15).color(MUTED),
                    text(label).size(13).color(TEXT),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            )
            .on_press(message)
            .width(Fill)
            .padding([8, 10])
            .style(theme::ghost_button)
        };
        let delete: Element<'_, Message> = match target {
            TreeContextTarget::Folder(folder) => menu_row(
                "\u{E18E}",
                "Delete folder",
                Message::DeleteTreeItem(TreeItem::Folder(folder.clone())),
            )
            .style(theme::danger_button)
            .into(),
            TreeContextTarget::Note(id) => menu_row(
                "\u{E18E}",
                "Delete note",
                Message::DeleteTreeItem(TreeItem::Note(*id)),
            )
            .style(theme::danger_button)
            .into(),
            TreeContextTarget::Root => Space::new().height(0).into(),
        };
        container(
            column![
                text(title).size(10).color(DIM),
                menu_row(
                    "\u{E0C9}",
                    "New note",
                    Message::CreateNoteIn(folder.clone())
                ),
                menu_row("\u{E0D9}", "New folder", Message::OpenFolderCreator(folder)),
                delete,
            ]
            .spacing(3)
            .padding(8),
        )
        .width(200)
        .style(|_| theme::panel(SURFACE, BORDER, 10.0))
        .into()
    }

    fn tree_creator_input(&self, depth: usize, is_folder: bool) -> Element<'_, Message> {
        let value = if is_folder {
            &self.folder_name
        } else {
            &self.note_creator_title
        };
        let message = if is_folder {
            Message::FolderNameChanged
        } else {
            Message::NoteCreatorTitleChanged
        };
        let submit = if is_folder {
            Message::CreateFolderRequested
        } else {
            Message::ConfirmCreateNote
        };
        let placeholder = if is_folder {
            "Folder name"
        } else {
            "Note title"
        };
        let input = text_input(placeholder, value)
            .id(if is_folder {
                folder_input_id()
            } else {
                note_creator_title_id()
            })
            .on_input(message)
            .on_submit(submit.clone())
            .padding([8, 10])
            .size(13)
            .width(Fill)
            .style(theme::input);
        let can_submit = !value.trim().is_empty();
        container(
            row![
                lucide_icon(if is_folder { "\u{E0D9}" } else { "\u{E0C9}" })
                    .size(15)
                    .color(INDIGO),
                input,
                button(container(lucide_icon("\u{E06C}").size(15)).center(Fill))
                    .on_press_maybe(can_submit.then_some(submit))
                    .width(30)
                    .height(30)
                    .padding(0)
                    .style(theme::primary_button),
                button(container(lucide_icon("\u{E1B2}").size(15)).center(Fill))
                    .on_press(Message::CancelCreators)
                    .width(30)
                    .height(30)
                    .padding(0)
                    .style(theme::ghost_button),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        )
        .padding(Padding {
            top: 6.0,
            bottom: 6.0,
            left: 6.0 + depth as f32 * TREE_INDENT,
            right: 6.0,
        })
        .width(Fill)
        .into()
    }

    fn vault_manager(&self) -> Element<'_, Message> {
        let valid = !self.vault_path_draft.trim().is_empty();
        container(
            column![
                column![
                    text("Vault manager").size(19).color(TEXT),
                    text("Open an existing Markdown vault or create a new one.")
                        .size(12)
                        .color(MUTED),
                ]
                .spacing(4),
                column![
                    text("FOLDER PATH").size(10).color(DIM),
                    text_input("/home/you/Notes", &self.vault_path_draft)
                        .id(vault_path_input_id())
                        .on_input(Message::VaultPathChanged)
                        .on_submit(Message::OpenVaultRequested)
                        .padding([11, 12])
                        .size(13)
                        .style(theme::input),
                    text(
                        "Notiz stores Markdown files in this folder and keeps its index separately."
                    )
                    .size(11)
                    .color(DIM),
                ]
                .spacing(7),
                row![
                    button(text("Cancel").size(12))
                        .on_press(Message::CloseOverlay)
                        .padding([9, 13])
                        .style(theme::ghost_button),
                    Space::new().width(Fill),
                    button(text("Open vault").size(12))
                        .on_press_maybe(valid.then_some(Message::OpenVaultRequested))
                        .padding([9, 13])
                        .style(theme::ghost_button),
                    button(text("Create vault").size(12))
                        .on_press_maybe(valid.then_some(Message::CreateVaultRequested))
                        .padding([9, 14])
                        .style(theme::primary_button),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            ]
            .spacing(18)
            .padding(18),
        )
        .width(560)
        .style(|_| theme::panel(SIDEBAR, BORDER, 12.0))
        .into()
    }

    fn command_palette(&self) -> Element<'_, Message> {
        let entries = self.palette_entries();
        let input = text_input("Search command or note…", &self.palette_query)
            .id(palette_input_id())
            .on_input(Message::PaletteQueryChanged)
            .on_submit(Message::PaletteSubmit)
            .padding([13, 15])
            .size(14)
            .style(theme::palette_input);
        let mut results = column![].spacing(4).width(Fill);
        if entries.is_empty() {
            results = results.push(
                container(text("No commands or notes found.").size(12).color(DIM)).padding(14),
            );
        } else {
            for (index, entry) in entries.into_iter().enumerate() {
                let active = index == self.palette_selected;
                results = results.push(
                    button(
                        row![
                            text(entry.label).size(13).color(TEXT),
                            Space::new().width(Fill),
                            text(entry.hint).size(10).color(DIM),
                        ]
                        .align_y(iced::Alignment::Center),
                    )
                    .on_press(Message::PaletteExecute(entry.action))
                    .padding([10, 12])
                    .width(Fill)
                    .style(move |_, status| theme::palette_item(active, status)),
                );
            }
        }
        container(
            column![
                row![
                    text("Command Palette").size(11).color(MUTED),
                    Space::new().width(Fill),
                    text("ESC to close").size(10).color(DIM),
                ],
                input,
                scrollable(results).height(390).style(theme::scrollbar),
                text("↑↓ navigate  ·  Enter run  ·  Ctrl+K open/close")
                    .size(10)
                    .color(DIM),
            ]
            .spacing(10)
            .padding(14),
        )
        .width(620)
        .style(|_| theme::panel(SIDEBAR, BORDER, 12.0))
        .into()
    }

    fn palette_entries(&self) -> Vec<PaletteEntry> {
        let commands = [
            ("New note", "Ctrl+N", PaletteAction::CreateNote),
            ("New folder", "Files", PaletteAction::CreateFolder),
            (
                "Open today's daily",
                "Ctrl+Shift+D",
                PaletteAction::CreateFromTemplate(NoteTemplate::Daily),
            ),
            ("Open files", "Side panel", PaletteAction::OpenTree),
            ("Open graph", "New tab", PaletteAction::OpenGraph),
            (
                "Open backlinks",
                "Right panel",
                PaletteAction::ToggleInspector,
            ),
            (
                "Show editor",
                "View · i",
                PaletteAction::SetMode(WorkspaceMode::Editor),
            ),
            (
                "Show preview",
                "View · r",
                PaletteAction::SetMode(WorkspaceMode::Preview),
            ),
            (
                "Show editor and preview",
                "Split · s",
                PaletteAction::SetMode(WorkspaceMode::Split),
            ),
            ("Save note", "Ctrl+S", PaletteAction::Save),
            ("Refresh index", "Markdown", PaletteAction::Refresh),
        ];
        let query = self.palette_query.trim().to_lowercase();
        let mut entries = commands
            .into_iter()
            .filter(|(label, _, _)| query.is_empty() || label.to_lowercase().contains(&query))
            .map(|(label, hint, action)| PaletteEntry {
                label: label.into(),
                hint: hint.into(),
                action,
            })
            .collect::<Vec<_>>();
        entries.extend(
            self.notes
                .iter()
                .filter(|note| {
                    query.is_empty()
                        || note.title.to_lowercase().contains(&query)
                        || note.relative_path.to_lowercase().contains(&query)
                        || note.excerpt.to_lowercase().contains(&query)
                })
                .take(if query.is_empty() { 6 } else { 20 })
                .map(|note| PaletteEntry {
                    label: note.title.clone(),
                    hint: note.relative_path.clone(),
                    action: PaletteAction::OpenNote(note.id),
                }),
        );
        entries
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let save_state = if self.saving {
            ("● saving", INDIGO_LIGHT)
        } else if self.dirty {
            ("● local changes", INDIGO_LIGHT)
        } else {
            ("● saved to Markdown", SUCCESS)
        };
        row![
            text(&self.status).size(11).color(MUTED),
            Space::new().width(Fill),
            text(save_state.0).size(11).color(save_state.1),
        ]
        .align_y(iced::Alignment::Center)
        .into()
    }

    fn apply_snapshot(&mut self, snapshot: AppSnapshot) {
        self.notes = snapshot.notes;
        self.folders = snapshot.folders;
        self.graph = snapshot.graph;
        self.vault_revision = snapshot.vault_revision;
        if self.search.trim().is_empty() {
            self.visible_notes = self.notes.clone();
        }
    }

    fn switch_vault_task(&mut self, create: bool) -> Task<Message> {
        let path = self.vault_path_draft.trim().to_owned();
        if path.is_empty() {
            return Task::none();
        }
        self.status = if create {
            "Creating vault…".into()
        } else {
            "Opening vault…".into()
        };
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let services = AppServices::open_vault(path, create)?;
                    let snapshot = services.initialize()?;
                    Ok((services, snapshot))
                })
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error: notiz_services::Error| error.to_string())
            },
            Message::VaultSwitched,
        )
    }

    fn reset_workspace_for_vault(&mut self, snapshot: AppSnapshot) {
        self.graph_selected = None;
        self.graph_view_revision = self.graph_view_revision.wrapping_add(1);
        self.open_tabs.clear();
        self.active_tab = None;
        self.selected_folder.clear();
        self.selected_notes.clear();
        self.selected_folders.clear();
        self.search.clear();
        self.tree_hold = None;
        self.tree_drag = None;
        self.tree_drop_target = None;
        self.tree_nest_target = None;
        self.context_menu = None;
        self.collapsed_folders.clear();
        self.tab_hold = None;
        self.tab_drag = None;
        self.tab_reorder = None;
        self.workspace_loading = None;
        self.workspace_mounting = false;
        self.clear_active_note();
        self.apply_snapshot(snapshot);
    }

    fn folder_row_visible(&self, folder: &str) -> bool {
        let mut parent = folder_parent(folder);
        while !parent.is_empty() {
            if self.collapsed_folders.contains(&parent) {
                return false;
            }
            parent = folder_parent(&parent);
        }
        true
    }

    fn ordered_visible_notes(&self) -> Vec<&NoteSummary> {
        self.ordered_note_refs(&self.visible_notes)
    }

    fn ordered_note_refs<'a>(&self, notes: &'a [NoteSummary]) -> Vec<&'a NoteSummary> {
        let mut ordered = notes.iter().collect::<Vec<_>>();
        match self.tree_sort {
            TreeSort::Alphabetical => ordered.sort_by(|left, right| {
                left.title
                    .to_lowercase()
                    .cmp(&right.title.to_lowercase())
                    .then_with(|| left.relative_path.cmp(&right.relative_path))
            }),
            TreeSort::Updated => ordered.sort_by(|left, right| {
                right
                    .updated_at
                    .cmp(&left.updated_at)
                    .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
            }),
            // Manual keeps the vault's stored order (note_order positions).
            TreeSort::Manual => {}
        }
        ordered
    }

    /// Folder order shown in the tree. While a folder is being dragged over a
    /// sibling, the dragged folder (and its subtree) is previewed at the drop
    /// slot so the user sees the reorder happen live, like dragging a tab.
    fn preview_folder_order(&self) -> Vec<String> {
        let base = self.ordered_folders();
        let Some(drag) = self.tree_drag.as_ref().filter(|drag| drag.active) else {
            return base;
        };
        let (TreeItem::Folder(source), Some(TreeItem::Folder(target))) =
            (&drag.item, self.tree_drop_target.as_ref())
        else {
            return base;
        };
        if source == target
            || target.starts_with(&format!("{source}/"))
            || folder_parent(source) != folder_parent(target)
        {
            return base;
        }
        // Move `source` and everything nested beneath it next to `target`.
        let subtree: Vec<String> = base
            .iter()
            .filter(|f| *f == source || f.starts_with(&format!("{source}/")))
            .cloned()
            .collect();
        let Some(from) = base.iter().position(|f| f == source) else {
            return base;
        };
        let Some(target_at) = base.iter().position(|f| f == target) else {
            return base;
        };
        let mut rest: Vec<String> = base
            .iter()
            .filter(|f| !subtree.contains(f))
            .cloned()
            .collect();
        let insert_at = rest
            .iter()
            .position(|f| f == target)
            .map(|at| if from < target_at { at + 1 } else { at })
            .unwrap_or(rest.len());
        for (offset, folder) in subtree.into_iter().enumerate() {
            rest.insert((insert_at + offset).min(rest.len()), folder);
        }
        rest
    }

    fn ordered_folders(&self) -> Vec<String> {
        fn visit(
            parent: &str,
            folders: &[String],
            notes: &[NoteSummary],
            sort: TreeSort,
            ordered: &mut Vec<String>,
        ) {
            let mut children = folders
                .iter()
                .filter(|folder| folder_parent(folder) == parent)
                .collect::<Vec<_>>();
            children.sort_by(|left, right| match sort {
                TreeSort::Updated => {
                    let updated = |folder: &str| {
                        notes
                            .iter()
                            .filter(|note| path_is_in_folder(&note.relative_path, folder))
                            .map(|note| note.updated_at)
                            .max()
                    };
                    updated(right)
                        .cmp(&updated(left))
                        .then_with(|| left.to_lowercase().cmp(&right.to_lowercase()))
                }
                TreeSort::Alphabetical => left.to_lowercase().cmp(&right.to_lowercase()),
                // Manual keeps the vault's stored order (folder_order positions).
                TreeSort::Manual => std::cmp::Ordering::Equal,
            });
            for child in children {
                ordered.push(child.clone());
                visit(child, folders, notes, sort, ordered);
            }
        }

        let mut ordered = Vec::with_capacity(self.folders.len());
        visit("", &self.folders, &self.notes, self.tree_sort, &mut ordered);
        ordered
    }

    fn finish_tree_interaction(&mut self) -> Task<Message> {
        let held = self.tree_hold.take();
        let Some(drag) = self.tree_drag.take() else {
            return match held.map(|hold| hold.item) {
                Some(TreeItem::Note(id)) => self.update(Message::OpenNote(id)),
                Some(TreeItem::Folder(folder)) => {
                    self.selected_folder = folder.clone();
                    self.update(Message::ToggleFolderExpanded(folder))
                }
                None => Task::none(),
            };
        };
        let target = self.tree_drop_target.take();
        let nest_target = self.tree_nest_target.take();
        // No row under the cursor => the drop lands in the free area, i.e. Root.
        let root_drop = target.is_none();
        let horizontal = self.cursor_x - drag.origin_x;
        match drag.item {
            TreeItem::Note(id) => {
                let Some(source_folder) = self
                    .notes
                    .iter()
                    .find(|note| note.id == id)
                    .map(|note| note_folder(&note.relative_path))
                else {
                    return Task::none();
                };
                // Reorder within the same folder when dropped on a sibling note.
                if let Some(TreeItem::Note(target_id)) = target.as_ref()
                    && *target_id != id
                    && self
                        .notes
                        .iter()
                        .find(|note| note.id == *target_id)
                        .map(|note| note_folder(&note.relative_path))
                        == Some(source_folder.clone())
                {
                    return self.reorder_notes(id, *target_id);
                }
                let destination = if root_drop {
                    String::new()
                } else {
                    target
                        .as_ref()
                        .and_then(|target| self.tree_item_folder(target))
                        .unwrap_or_else(|| source_folder.clone())
                };
                if destination == source_folder {
                    return Task::none();
                }
                let pending = self
                    .active_note
                    .clone()
                    .filter(|note| note.id == id && self.dirty)
                    .map(|note| {
                        (
                            note,
                            self.title.clone(),
                            self.editor.text(),
                            self.tags.clone(),
                        )
                    });
                let services = self.services.clone();
                self.status = if destination.is_empty() {
                    "Moving note to Root…".into()
                } else {
                    format!("Moving note to {destination}…")
                };
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            if let Some((note, title, body, tags)) = pending {
                                services.save_note(note, title, body, tags)?;
                            }
                            services.move_note(id, &destination)
                        })
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())
                    },
                    move |result| Message::TreeNoteMoved(id, result),
                )
            }
            TreeItem::Folder(source) => {
                if source.is_empty() {
                    return Task::none();
                }
                let source_parent = folder_parent(&source);
                // Dropped on a folder row.
                if let Some(TreeItem::Folder(target_folder)) = target.as_ref()
                    && target_folder != &source
                    && !target_folder.starts_with(&format!("{source}/"))
                {
                    // A clear push to the right nests the folder inside the target;
                    // otherwise dropping on a sibling just reorders them.
                    if horizontal > 24.0 {
                        return self.move_folder_task(&source, target_folder.clone());
                    }
                    if folder_parent(target_folder) == source_parent {
                        return self.reorder_folders(&source, target_folder);
                    }
                }
                let valid_nest_target = nest_target.filter(|folder| {
                    !folder.is_empty()
                        && folder != &source
                        && !folder.starts_with(&format!("{source}/"))
                });
                let destination_parent = if root_drop {
                    String::new()
                } else if let Some(folder) = valid_nest_target {
                    folder
                } else {
                    source_parent.clone()
                };
                if destination_parent == source_parent {
                    return Task::none();
                }
                self.move_folder_task(&source, destination_parent)
            }
        }
    }

    /// Move `source` so its new parent becomes `destination_parent` (empty = Root).
    fn move_folder_task(&mut self, source: &str, destination_parent: String) -> Task<Message> {
        let source = source.to_owned();
        let services = self.services.clone();
        let sent_source = source.clone();
        self.status = if destination_parent.is_empty() {
            "Moving folder to Root…".into()
        } else {
            format!("Moving folder into {destination_parent}…")
        };
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    services.move_folder(&source, &destination_parent)
                })
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())
            },
            move |result| Message::TreeFolderMoved(sent_source.clone(), result),
        )
    }

    /// Persist a manual note order where `source` is moved to sit just before
    /// `target` among its siblings. Switches the tree into Manual sort so the
    /// new arrangement is visible and keeps future automatic sorts from undoing it.
    fn reorder_notes(&mut self, source: Uuid, target: Uuid) -> Task<Message> {
        self.tree_sort = TreeSort::Manual;
        let order: Vec<Uuid> = self
            .ordered_note_refs(&self.notes)
            .iter()
            .map(|n| n.id)
            .collect();
        let Some(from) = order.iter().position(|id| *id == source) else {
            return Task::none();
        };
        let Some(target_at) = order.iter().position(|id| *id == target) else {
            return Task::none();
        };
        let order = reorder_indices(&order, from, target_at);
        let services = self.services.clone();
        self.status = "Reordering…".into();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || services.save_note_order(&order))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())
            },
            Message::TreeOrderSaved,
        )
    }

    /// Persist a manual folder order where `source` is moved to sit just before
    /// `target` among its siblings (both share a parent). The saved order covers
    /// every folder so sibling positions elsewhere stay intact.
    fn reorder_folders(&mut self, source: &str, target: &str) -> Task<Message> {
        self.tree_sort = TreeSort::Manual;
        let order = self.ordered_folders();
        let Some(from) = order.iter().position(|f| f == source) else {
            return Task::none();
        };
        let Some(target_at) = order.iter().position(|f| f == target) else {
            return Task::none();
        };
        let order = reorder_indices(&order, from, target_at);
        let services = self.services.clone();
        self.status = "Reordering…".into();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || services.save_folder_order(&order))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())
            },
            Message::TreeOrderSaved,
        )
    }

    fn tree_item_folder(&self, item: &TreeItem) -> Option<String> {
        match item {
            TreeItem::Folder(folder) => Some(folder.clone()),
            TreeItem::Note(id) => self
                .notes
                .iter()
                .find(|note| note.id == *id)
                .map(|note| note_folder(&note.relative_path)),
        }
    }

    fn set_tree_drop_target(&mut self, target: Option<TreeItem>) {
        if self.tree_drop_target != target {
            self.tree_drop_target = target;
        }
    }

    fn clear_active_note(&mut self) {
        self.active_note = None;
        self.editor = text_editor::Content::new();
        self.preview_blocks = build_preview_blocks("");
        self.preview_document = selectable_preview::Document::parse("*Empty note.*");
        self.title.clear();
        self.tags.clear();
        self.backlinks.clear();
        self.dirty = false;
        self.preview_dirty = false;
        self.active_tab = self.open_tabs.last().copied();
    }

    fn build_preview_task(&mut self) -> Task<Message> {
        let body = self.editor.text();
        let revision = self.revision;
        self.preview_building = true;
        self.preview_job_revision = revision;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let rendered = renderable_markdown(&body);
                    (
                        build_preview_sources(&body),
                        selectable_preview::Document::parse(&rendered),
                    )
                })
                .await
                .unwrap_or_else(|_| {
                    (
                        build_preview_sources(""),
                        selectable_preview::Document::parse("*Empty note.*"),
                    )
                })
            },
            move |(sources, document)| Message::PreviewPrepared(revision, sources, document),
        )
    }

    fn refresh_note_search(&mut self) {
        let query = self.note_search_query.trim().to_lowercase();
        self.note_search_matches.clear();
        self.note_search_index = 0;
        if query.is_empty() {
            return;
        }
        self.note_search_matches = self
            .editor
            .lines()
            .enumerate()
            .flat_map(|(line, value)| {
                searchable_markdown::case_insensitive_ranges(&value.text, &query)
                    .into_iter()
                    .map(move |range| {
                        let start = value.text[..range.start].chars().count();
                        let end = start + value.text[range].chars().count();
                        (line, start, end)
                    })
            })
            .collect();
    }

    fn navigate_note_search(&mut self, delta: i32) -> Task<Message> {
        if self.note_search_matches.is_empty() {
            return Task::none();
        }
        let len = self.note_search_matches.len();
        self.note_search_index = if delta < 0 {
            self.note_search_index.checked_sub(1).unwrap_or(len - 1)
        } else if delta > 0 {
            (self.note_search_index + 1) % len
        } else {
            self.note_search_index.min(len - 1)
        };
        let (line, start, end) = self.note_search_matches[self.note_search_index];
        self.selected_line = line;
        self.editor.move_to(text_editor::Cursor {
            position: text_editor::Position { line, column: end },
            selection: Some(text_editor::Position {
                line,
                column: start,
            }),
        });
        let line_count = self.editor.line_count().max(1);
        let ratio = line_ratio(line, line_count);
        let lines = ((ratio - self.editor_scroll_ratio) * line_count as f32).round() as i32;
        if lines != 0 {
            self.editor.perform(text_editor::Action::Scroll { lines });
        }
        self.editor_scroll_ratio = ratio;
        self.editor_scroll_target = ratio;
        self.preview_scroll_target = self.preview_ratio_for_line(line);
        Task::none()
    }

    fn open_tab(&mut self, tab: WorkspaceTab) {
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab);
        }
        self.active_tab = Some(tab);
    }

    fn open_note_tab(&mut self, id: Uuid) {
        self.open_tab(WorkspaceTab::Note(id));
    }

    fn preview_ratio_for_line(&self, line: usize) -> f32 {
        let Some(index) = self
            .preview_blocks
            .iter()
            .position(|block| line >= block.start_line && line <= block.end_line)
        else {
            return line_ratio(line, self.editor.line_count());
        };
        let block = &self.preview_blocks[index];
        let span = block.end_line.saturating_sub(block.start_line).max(1);
        let within = line.saturating_sub(block.start_line) as f32 / span as f32;
        ((index as f32 + within) / self.preview_blocks.len().max(1) as f32).clamp(0.0, 1.0)
    }

    fn preview_line_for_ratio(&self, ratio: f32) -> usize {
        if self.preview_blocks.is_empty() {
            return 0;
        }
        let position = ratio.clamp(0.0, 1.0) * self.preview_blocks.len() as f32;
        let index = (position.floor() as usize).min(self.preview_blocks.len() - 1);
        let within = if index + 1 == self.preview_blocks.len() && ratio >= 1.0 {
            1.0
        } else {
            position.fract()
        };
        let block = &self.preview_blocks[index];
        let span = block.end_line.saturating_sub(block.start_line);
        block.start_line + (within * span as f32).round() as usize
    }

    fn editor_snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            text: self.editor.text(),
            cursor: self.editor.cursor().position,
        }
    }

    /// Records the pre-edit buffer so Ctrl+Z can restore it. iced 0.14's text editor
    /// has no built-in history, so we snapshot here and coalesce rapid keystrokes
    /// (within 600ms) into a single undo step.
    fn capture_undo_snapshot(&mut self) {
        if self.active_note.is_none() {
            return;
        }
        let now = std::time::Instant::now();
        let coalesce = self
            .last_snapshot_at
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(600));
        self.last_snapshot_at = Some(now);
        if coalesce {
            return;
        }
        self.redo_stack.clear();
        self.undo_stack.push(self.editor_snapshot());
        if self.undo_stack.len() > 200 {
            self.undo_stack.remove(0);
        }
    }

    fn apply_history(&mut self, undo: bool) -> Task<Message> {
        if self.active_note.is_none() {
            return Task::none();
        }
        let current = self.editor_snapshot();
        let Some(target) = (if undo {
            self.undo_stack.pop()
        } else {
            self.redo_stack.pop()
        }) else {
            return Task::none();
        };
        if undo {
            self.redo_stack.push(current);
        } else {
            self.undo_stack.push(current);
        }
        self.last_snapshot_at = None;
        self.editor = text_editor::Content::with_text(&target.text);
        let line_count = self.editor.line_count().max(1);
        let line = target.cursor.line.min(line_count.saturating_sub(1));
        self.editor.perform(text_editor::Action::Move(
            text_editor::Motion::DocumentStart,
        ));
        for _ in 0..line {
            self.editor
                .perform(text_editor::Action::Move(text_editor::Motion::Down));
        }
        self.editor
            .perform(text_editor::Action::Move(text_editor::Motion::Home));
        for _ in 0..target.cursor.column {
            self.editor
                .perform(text_editor::Action::Move(text_editor::Motion::Right));
        }
        self.selected_line = self.editor.cursor().position.line;
        self.preview_dirty = true;
        self.mark_dirty();
        self.refresh_link_suggestions();
        iced::widget::operation::focus(note_editor_id())
    }

    fn apply_context(&mut self, context: NoteContext) {
        self.link_suggestions.clear();
        self.link_suggestion_selected = 0;
        self.link_popup_dismissed = false;
        self.title = context.note.title.clone();
        self.tags = context.note.tags.join(", ");
        self.selected_folder = note_folder(&context.note.relative_path);
        self.editor = text_editor::Content::with_text(&context.note.body);
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_snapshot_at = None;
        self.preview_blocks = vec![PreviewBlock {
            start_line: 0,
            end_line: 0,
        }];
        self.preview_document = selectable_preview::Document::parse("*Rendering preview…*");
        self.backlinks = context.backlinks;
        self.active_note = Some(context.note);
        self.dirty = false;
        self.saving = false;
        self.last_edit = std::time::Instant::now().checked_sub(PREVIEW_DELAY);
        self.preview_dirty = true;
        self.preview_building = false;
        self.note_search_query.clear();
        self.note_search_matches.clear();
        self.selected_line = 0;
        self.editor_scroll_ratio = 0.0;
        self.editor_scroll_target = 0.0;
        self.preview_scroll_ratio = 0.0;
        self.preview_scroll_target = 0.0;
        self.preview_scroll_programmatic = false;
        self.revision = self.revision.wrapping_add(1);
    }

    fn mark_dirty(&mut self) {
        if self.active_note.is_some() {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
            self.last_edit = Some(std::time::Instant::now());
            self.status = "Unsaved changes".into();
        }
    }

    /// Keep the editor mounted until all edits are safely persisted; failed saves cancel navigation.
    fn save_before(&mut self, action: Message) -> Option<Task<Message>> {
        if !self.dirty && !self.saving {
            return None;
        }
        self.deferred_action = Some(Box::new(action));
        Some(self.save_task())
    }

    fn save_task(&mut self) -> Task<Message> {
        if !self.dirty || self.saving {
            return Task::none();
        }
        let Some(note) = self.active_note.clone() else {
            return Task::none();
        };
        let id = note.id;
        let revision = self.revision;
        let title = self.title.clone();
        let body = self.editor.text();
        let tags = self.tags.clone();
        let services = self.services.clone();
        self.saving = true;
        self.status = "Writing Markdown…".into();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || services.save_note(note, title, body, tags))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())
            },
            move |result| Message::Saved(id, revision, result),
        )
    }

    fn load_note_task(&mut self, id: Uuid) -> Task<Message> {
        self.open_note_tab(id);
        self.busy = true;
        self.status = "Loading note…".into();
        let services = self.services.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || services.load_note(id))
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())
            },
            move |result| Message::Loaded(id, result),
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        let autosave = if (self.dirty && !self.saving) || self.preview_dirty {
            time::every(Duration::from_millis(200)).map(|_| Message::AutosaveTick)
        } else {
            Subscription::none()
        };
        let animation = if (self.sidebar_width - self.sidebar_target).abs() > 0.5
            || (self.inspector_width - self.inspector_target).abs() > 0.5
            || {
                let agent_target = if self.agent_config_open && self.agent_editor.is_some() {
                    INSPECTOR_WIDTH
                } else {
                    0.0
                };
                (self.agent_config_width - agent_target).abs() > 0.5
            }
            || (self.preview_scroll_ratio - self.preview_scroll_target).abs() > 0.002
            || (self.tree_drag_progress - if self.tree_drag.is_some() { 1.0 } else { 0.0 }).abs()
                > 0.002
            || self.tab_reorder.is_some()
            || self.chat_sending
        {
            time::every(Duration::from_millis(ANIM_TICK_MS)).map(|_| Message::AnimationTick)
        } else {
            Subscription::none()
        };
        Subscription::batch([
            autosave,
            animation,
            time::every(Duration::from_secs(3)).map(|_| Message::ExternalTick),
            iced::event::listen_with(window_events),
        ])
    }

    fn theme(&self) -> Theme {
        Theme::custom(
            "Vesper",
            Palette {
                background: BACKGROUND,
                text: TEXT,
                primary: INDIGO,
                success: SUCCESS,
                warning: INDIGO,
                danger: DANGER,
            },
        )
    }
}

fn service_task<T, F>(
    services: AppServices,
    operation: impl FnOnce(AppServices) -> notiz_services::Result<T> + Send + 'static,
    message: F,
) -> Task<Message>
where
    T: Send + 'static,
    F: Fn(Result<T, String>) -> Message + Send + 'static,
{
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || operation(services))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())
        },
        message,
    )
}

fn search_input_id() -> iced::widget::Id {
    "notiz-search".into()
}

fn folder_input_id() -> iced::widget::Id {
    "notiz-folder-name".into()
}

fn note_creator_title_id() -> iced::widget::Id {
    "notiz-note-creator-title".into()
}

fn note_search_input_id() -> iced::widget::Id {
    "notiz-note-search".into()
}

fn vault_path_input_id() -> iced::widget::Id {
    "notiz-vault-path".into()
}

fn reveal_folder(collapsed: &mut HashSet<String>, folder: &str) {
    let mut path = String::new();
    for segment in folder.split('/').filter(|segment| !segment.is_empty()) {
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(segment);
        collapsed.remove(&path);
    }
}

fn note_folder(relative_path: &str) -> String {
    Path::new(relative_path)
        .parent()
        .and_then(|path| path.to_str())
        .unwrap_or_default()
        .replace('\\', "/")
}

fn path_is_in_folder(relative_path: &str, folder: &str) -> bool {
    let parent = note_folder(relative_path);
    parent == folder
        || parent
            .strip_prefix(folder)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn folder_parent(folder: &str) -> String {
    Path::new(folder)
        .parent()
        .and_then(|path| path.to_str())
        .unwrap_or_default()
        .replace('\\', "/")
}

/// Move the item at `from` so it lands next to the item at `to`, picking the
/// side that matches the drag direction. Dragging downward drops the item
/// *after* the target; dragging upward drops it *before*. This is what makes
/// swapping two adjacent siblings actually change their order.
fn reorder_indices<T: Clone>(items: &[T], from: usize, to: usize) -> Vec<T> {
    let mut order = items.to_vec();
    if from >= order.len() || to >= order.len() || from == to {
        return order;
    }
    let moving = order.remove(from);
    // With the item removed, inserting at the target's original index lands
    // after it when dragging down (indices above `from` shifted down by one)
    // and before it when dragging up.
    order.insert(to.min(order.len()), moving);
    order
}

fn shorten(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let shortened = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{shortened}…")
    } else {
        shortened
    }
}

/// Formats a token count compactly: 980 → "980", 1_240 → "1.2k", 2_300_000 →
/// "2.3M". Keeps the top-bar badge short while the tooltip shows the exact sum.
fn compact_count(value: u64) -> String {
    if value < 1_000 {
        value.to_string()
    } else if value < 1_000_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    }
}

/// One-call token accounting for a bubble tooltip, appending a cache note when
/// the provider served part of the prompt from its prefix cache (discounted).
fn format_usage(usage: &notiz_services::agents::Usage) -> String {
    let base = format!(
        "{} tokens  ·  {} in / {} out",
        usage.total_tokens, usage.prompt_tokens, usage.completion_tokens
    );
    if usage.cached_tokens > 0 {
        format!("{base}\n{} in cached (discounted)", usage.cached_tokens)
    } else {
        base
    }
}

fn lucide_icon<'a>(codepoint: &'static str) -> iced::widget::Text<'a> {
    text(codepoint).font(Font::with_name("lucide"))
}

/// Static lucide codepoint for a plugin id, so the icon can be passed to
/// [`lucide_icon`] without leaking a `String`.
fn plugin_icon(id: &str) -> &'static str {
    match id {
        plugins::GMAIL_ID => "\u{E1A8}",
        plugins::CALENDAR_ID => "\u{E0C9}",
        plugins::BRAIN_ID => "\u{E3C6}",
        _ => "\u{E13D}",
    }
}

/// Brand accent for a plugin, used on the per-agent plugin tiles when granted.
fn plugin_brand(id: &str) -> Color {
    match id {
        plugins::GMAIL_ID => Color::from_rgb(0.92, 0.26, 0.21), // Gmail red
        plugins::CALENDAR_ID => Color::from_rgb(0.26, 0.52, 0.96), // Google blue
        plugins::BRAIN_ID => INDIGO,
        _ => INDIGO,
    }
}

/// A plugin glyph sized for the tile selector. Google plugins use their real
/// brand logos (embedded SVGs); anything else falls back to a lucide glyph.
fn plugin_glyph<'a>(id: &str, size: f32, color: Color) -> Element<'a, Message> {
    // Per-brand optical scale: the SVGs have different internal margins, so the
    // Calendar mark (fills its whole 200×200 box) is drawn a touch smaller to
    // match Gmail's (which has built-in padding) at the same tile size.
    let brand: Option<(&'static [u8], f32)> = match id {
        plugins::GMAIL_ID => Some((include_bytes!("../assets/gmail.svg"), 1.0)),
        plugins::CALENDAR_ID => Some((include_bytes!("../assets/google_calendar.svg"), 0.82)),
        _ => None,
    };
    if let Some((bytes, scale)) = brand {
        let glyph = size * scale;
        return container(
            iced::widget::svg(iced::widget::svg::Handle::from_memory(bytes))
                .width(glyph)
                .height(glyph),
        )
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .into();
    }
    lucide_icon(plugin_icon(id)).size(size).color(color).into()
}

/// Button style for a plugin tile: filled when granted, ghosted otherwise.
fn plugin_tile_button(_theme: &Theme, status: button::Status, granted: bool) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let background = if granted {
        SURFACE
    } else if hovered {
        Color::from_rgba(1.0, 1.0, 1.0, 0.04)
    } else {
        Color::TRANSPARENT
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: TEXT,
        border: Border {
            color: if granted { INDIGO } else { BORDER },
            width: 1.0,
            radius: 12.0.into(),
        },
        ..button::Style::default()
    }
}

fn search_highlight_format(
    active: &bool,
    _theme: &Theme,
) -> iced::advanced::text::highlighter::Format<Font> {
    iced::advanced::text::highlighter::Format {
        // The focused match is painted in a bright accent; the rest stay a
        // calmer indigo so it's obvious which occurrence is currently selected.
        color: Some(if *active {
            Color::from_rgb(1.0, 0.72, 0.36)
        } else {
            INDIGO
        }),
        font: None,
    }
}

fn palette_input_id() -> iced::widget::Id {
    "notiz-command-palette".into()
}

fn preview_scroll_id() -> iced::widget::Id {
    "notiz-preview-scroll".into()
}

fn chat_scroll_id() -> iced::widget::Id {
    "notiz-chat-scroll".into()
}

fn chat_input_id() -> iced::widget::Id {
    "notiz-chat-input".into()
}

/// Turns a minute interval into a short human cadence ("daily", "hourly",
/// "every 30 min", "every 2 days").
fn humanize_cadence(every_minutes: i64) -> String {
    match every_minutes {
        1 => "every minute".to_owned(),
        60 => "hourly".to_owned(),
        1440 => "daily".to_owned(),
        10080 => "weekly".to_owned(),
        m if m % 1440 == 0 => format!("every {} days", m / 1440),
        m if m % 60 == 0 => format!("every {} hours", m / 60),
        m => format!("every {m} min"),
    }
}

/// Scrolls the chat log to the newest message. Called after sending and after a
/// reply arrives so the conversation always follows the latest bubble.
fn scroll_chat_to_bottom() -> Task<Message> {
    iced::widget::operation::snap_to(
        chat_scroll_id(),
        scrollable::RelativeOffset { x: 0.0, y: 1.0 },
    )
}

/// A centered day label (Today / Yesterday / YYYY-MM-DD) shown between messages
/// from different days, like a chat app's date divider.
/// Truncates a single line to `max` chars, adding an ellipsis when cut.
fn truncate_inline(text: &str, max: usize) -> String {
    let line = text.replace('\n', " ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

fn date_separator<'a>(label: String) -> Element<'a, Message> {
    container(
        container(text(label).size(11).color(MUTED))
            .padding([3, 10])
            .style(|_| theme::panel(SURFACE, BORDER, 10.0)),
    )
    .center_x(Fill)
    .padding([2, 0])
    .into()
}

/// The day bucket for a message timestamp, relative to the current day.
fn format_chat_day(at: i64) -> String {
    use chrono::{DateTime, Local, Utc};
    let when = DateTime::<Utc>::from_timestamp(at, 0)
        .map(|utc| utc.with_timezone(&Local))
        .unwrap_or_else(Local::now);
    let today = Local::now().date_naive();
    let day = when.date_naive();
    if day == today {
        "Today".to_owned()
    } else if (today - day).num_days() == 1 {
        "Yesterday".to_owned()
    } else {
        when.format("%Y-%m-%d").to_string()
    }
}

/// The wall-clock time (HH:MM) for a message timestamp in the local zone.
fn format_chat_time(at: i64) -> String {
    use chrono::{DateTime, Local, Utc};
    DateTime::<Utc>::from_timestamp(at, 0)
        .map(|utc| utc.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn snap_preview(ratio: f32) -> Task<Message> {
    iced::widget::operation::snap_to(
        preview_scroll_id(),
        scrollable::RelativeOffset {
            x: 0.0,
            y: ratio.clamp(0.0, 1.0),
        },
    )
}

fn line_ratio(line: usize, line_count: usize) -> f32 {
    if line_count <= 1 {
        0.0
    } else {
        line.min(line_count - 1) as f32 / (line_count - 1) as f32
    }
}

/// A frame-rate-independent exponential approach toward `target`. `speed` is
/// the fraction closed per 60fps-equivalent frame; it is rescaled by `frames`
/// (elapsed time in 60fps units) so the motion feels identical at 60Hz or
/// 120Hz, just smoother at higher refresh rates. Snaps to rest when close.
fn animate_value_dt(value: &mut f32, target: f32, speed: f32, frames: f32) {
    let distance = target - *value;
    if distance.abs() <= 0.5 {
        *value = target;
    } else {
        // (1 - speed) per 60fps frame, compounded over `frames` frames.
        let retained = (1.0 - speed).clamp(0.0, 1.0).powf(frames);
        *value = target - distance * retained;
    }
}

fn animate_ratio(value: &mut f32, target: f32, speed: f32) {
    let distance = target - *value;
    if distance.abs() <= 0.002 {
        *value = target;
    } else {
        *value += distance * speed;
    }
}

fn build_preview_blocks(body: &str) -> Vec<PreviewBlock> {
    build_preview_sources(body)
        .into_iter()
        .map(preview_block_from_source)
        .collect()
}

fn preview_block_from_source(source: PreviewSource) -> PreviewBlock {
    PreviewBlock {
        start_line: source.start_line,
        end_line: source.end_line,
    }
}

fn build_preview_sources(body: &str) -> Vec<PreviewSource> {
    let lines = body.lines().collect::<Vec<_>>();
    if lines.is_empty() {
        return vec![PreviewSource {
            start_line: 0,
            end_line: 0,
            markdown: "*Empty note.*".into(),
        }];
    }

    let mut blocks = Vec::new();
    let mut source = String::new();
    let mut start_line = 0;
    let mut in_fence = false;
    for (line_index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let fence = trimmed.starts_with("```") || trimmed.starts_with("~~~");
        if !in_fence && line.trim().is_empty() {
            if !source.trim().is_empty() {
                blocks.push(PreviewSource {
                    start_line,
                    end_line: line_index.saturating_sub(1),
                    markdown: renderable_markdown(source.trim_end()),
                });
                source.clear();
            }
            start_line = line_index + 1;
            continue;
        }
        if source.is_empty() {
            start_line = line_index;
        }
        source.push_str(line);
        source.push('\n');
        if fence {
            in_fence = !in_fence;
        }
    }
    if !source.trim().is_empty() {
        blocks.push(PreviewSource {
            start_line,
            end_line: lines.len() - 1,
            markdown: renderable_markdown(source.trim_end()),
        });
    }
    if blocks.is_empty() {
        blocks.push(PreviewSource {
            start_line: 0,
            end_line: lines.len().saturating_sub(1),
            markdown: "*Empty note.*".into(),
        });
    }
    coalesce_preview_sources(blocks, 280)
}

fn coalesce_preview_sources(blocks: Vec<PreviewSource>, max_blocks: usize) -> Vec<PreviewSource> {
    if blocks.len() <= max_blocks {
        return blocks;
    }
    let chunk_size = blocks.len().div_ceil(max_blocks);
    blocks
        .chunks(chunk_size)
        .map(|chunk| PreviewSource {
            start_line: chunk.first().map_or(0, |block| block.start_line),
            end_line: chunk.last().map_or(0, |block| block.end_line),
            markdown: chunk
                .iter()
                .map(|block| block.markdown.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        })
        .collect()
}

fn note_editor_id() -> iced::widget::Id {
    iced::widget::Id::new("note-editor")
}

fn link_editor_binding(
    press: text_editor::KeyPress,
    has_suggestions: bool,
    selected: usize,
) -> Option<text_editor::Binding<Message>> {
    use iced::keyboard::{Key, key::Named};
    if !matches!(press.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    if has_suggestions
        && !press.modifiers.control()
        && !press.modifiers.alt()
        && !press.modifiers.logo()
    {
        let message = match press.key.as_ref() {
            Key::Named(Named::Tab) => Some(Message::AcceptLinkSuggestion(selected)),
            Key::Named(Named::ArrowDown) => Some(Message::MoveLinkSuggestion(1)),
            Key::Named(Named::ArrowUp) => Some(Message::MoveLinkSuggestion(-1)),
            Key::Named(Named::Escape) => Some(Message::DismissLinkSuggestions),
            _ => None,
        };
        if let Some(message) = message {
            return Some(text_editor::Binding::Custom(message));
        }
    }
    text_editor::Binding::from_key_press(press)
}

fn wikilink_context(editor: &text_editor::Content) -> Option<WikiLinkContext> {
    let cursor = editor.cursor();
    if cursor
        .selection
        .is_some_and(|selection| selection != cursor.position)
    {
        return None;
    }
    let line = editor.line(cursor.position.line)?;
    // Iced's cursor column is a UTF-8 byte index, not a character count.
    let before = line.text.get(..cursor.position.column)?;
    let start = before.rfind("[[")? + 2;
    let query = &before[start..];
    if query.contains(['[', ']', '|', '#', '\n', '\r']) {
        return None;
    }
    // Escaped brackets and inline code are literal Markdown, not link requests.
    if before[..start - 2]
        .chars()
        .rev()
        .take_while(|c| *c == '\\')
        .count()
        % 2
        != 0
        || before[..start - 2].matches('`').count() % 2 != 0
    {
        return None;
    }
    let mut fenced = false;
    for index in 0..cursor.position.line {
        let previous = editor.line(index)?;
        let previous = previous.text.trim_start();
        if previous.starts_with("```") || previous.starts_with("~~~") {
            fenced = !fenced;
        }
    }
    if fenced {
        return None;
    }
    let after = line.text.get(cursor.position.column..)?;
    let mut end = cursor.position.column;
    let mut suffix = String::new();
    if let Some(close) = after.find("]]") {
        let rest = &after[..close];
        if !rest.contains(['[', ']']) {
            end += close + 2;
            if let Some(index) = rest.find(['#', '|']) {
                suffix = rest[index..].to_owned();
            }
        }
    }
    Some(WikiLinkContext {
        line: cursor.position.line,
        start,
        end,
        query: query.to_owned(),
        suffix,
    })
}

fn wikilink_suggestions(
    editor: &text_editor::Content,
    notes: &[NoteSummary],
) -> Vec<LinkSuggestion> {
    let Some(context) = wikilink_context(editor) else {
        return Vec::new();
    };
    let query = context.query.trim().to_lowercase();
    let mut matches = notes
        .iter()
        .filter(|note| {
            !note.title.contains(['[', ']', '|', '#', '\n', '\r'])
                && (note.title.to_lowercase().contains(&query)
                    || note.relative_path.to_lowercase().contains(&query))
        })
        .collect::<Vec<_>>();
    matches.sort_by_key(|note| {
        let title = note.title.to_lowercase();
        (
            if title == query {
                0
            } else if title.starts_with(&query) {
                1
            } else {
                2
            },
            title,
            note.relative_path.clone(),
        )
    });
    matches
        .into_iter()
        .take(6)
        .map(|note| {
            let duplicate = notes
                .iter()
                .filter(|other| other.title.to_lowercase() == note.title.to_lowercase())
                .count()
                > 1;
            let target = if duplicate {
                note.relative_path
                    .strip_suffix(".md")
                    .unwrap_or(&note.relative_path)
                    .to_owned()
            } else {
                note.title.clone()
            };
            LinkSuggestion {
                title: note.title.clone(),
                path: note.relative_path.clone(),
                target,
            }
        })
        .collect()
}

fn complete_wikilink(editor: &mut text_editor::Content, target: &str) -> bool {
    let Some(context) = wikilink_context(editor) else {
        return false;
    };
    editor.move_to(text_editor::Cursor {
        position: text_editor::Position {
            line: context.line,
            column: context.start,
        },
        selection: Some(text_editor::Position {
            line: context.line,
            column: context.end,
        }),
    });
    editor.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
        std::sync::Arc::new(format!("{target}{}]]", context.suffix)),
    )));
    true
}

fn internal_link_target(uri: &str) -> Option<String> {
    uri.strip_prefix("notiz://")
        .map(|target| target.replace("%20", " "))
}

fn window_events(
    event: iced::Event,
    status: iced::event::Status,
    window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Window(iced::window::Event::CloseRequested) => {
            Some(Message::CloseWindow(window))
        }
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::SidebarCursorMoved(position.x, position.y))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::SidebarResizeEnd)
        }
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat: false,
            ..
        }) => {
            use iced::keyboard::{Key, key::Named};
            match key.as_ref() {
                Key::Character("d" | "D") if modifiers.control() && modifiers.shift() => {
                    Some(Message::CreateFromTemplate(NoteTemplate::Daily))
                }
                Key::Character("k") if modifiers.control() => Some(Message::TogglePalette),
                Key::Character("p") if modifiers.control() => Some(Message::TogglePalette),
                Key::Character("z" | "Z") if modifiers.control() && modifiers.shift() => {
                    Some(Message::Redo)
                }
                Key::Character("z" | "Z") if modifiers.control() => Some(Message::Undo),
                Key::Character("y" | "Y") if modifiers.control() => Some(Message::Redo),
                Key::Character("n")
                    if modifiers.control() && status == iced::event::Status::Ignored =>
                {
                    Some(Message::CreateNote)
                }
                Key::Character("s")
                    if modifiers.control() && status == iced::event::Status::Ignored =>
                {
                    Some(Message::SaveRequested)
                }
                Key::Character("f") if modifiers.control() => Some(Message::ToggleNoteSearch),
                // Vim-like view switch: only when nothing is capturing the key (reading mode).
                Key::Character("i" | "e")
                    if !modifiers.control()
                        && !modifiers.alt()
                        && !modifiers.logo()
                        && status == iced::event::Status::Ignored =>
                {
                    Some(Message::VimMode(WorkspaceMode::Editor))
                }
                Key::Character("r")
                    if !modifiers.control()
                        && !modifiers.alt()
                        && !modifiers.logo()
                        && status == iced::event::Status::Ignored =>
                {
                    Some(Message::VimMode(WorkspaceMode::Preview))
                }
                Key::Character("s")
                    if !modifiers.control()
                        && !modifiers.alt()
                        && !modifiers.logo()
                        && status == iced::event::Status::Ignored =>
                {
                    Some(Message::VimMode(WorkspaceMode::Split))
                }
                Key::Named(Named::Escape) => Some(Message::CancelCreators),
                Key::Named(Named::ArrowUp) => Some(Message::PaletteMove(-1)),
                Key::Named(Named::ArrowDown) => Some(Message::PaletteMove(1)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestWorkspace {
        app: Notiz,
        directory: std::path::PathBuf,
    }

    impl TestWorkspace {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!("notiz-ui-{}", Uuid::new_v4()));
            let services =
                AppServices::open(directory.join("vault"), directory.join("index.sqlite3"))
                    .unwrap();
            let first = services.create_note("First").unwrap();
            let second = services.create_note("Second").unwrap();
            let (mut app, _) = Notiz::new(services);
            app.apply_snapshot(second.snapshot);
            app.open_note_tab(first.context.note.id);
            app.apply_context(first.context);
            app.busy = false;
            Self { app, directory }
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn editor_at(text: &str, column: usize) -> text_editor::Content {
        let mut editor = text_editor::Content::with_text(text);
        editor.move_to(text_editor::Cursor {
            position: text_editor::Position { line: 0, column },
            selection: None,
        });
        editor
    }

    #[test]
    fn undo_and_redo_restore_the_editor_buffer_within_the_active_note() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let typed = ['H', 'i'];
        for ch in typed {
            let _ = app.update(Message::EditorAction(text_editor::Action::Edit(
                text_editor::Edit::Insert(ch),
            )));
            // Space out keystrokes so each one is its own undo step.
            app.last_snapshot_at =
                Some(std::time::Instant::now() - std::time::Duration::from_millis(800));
        }
        assert_eq!(app.editor.text(), "Hi");
        let _ = app.update(Message::Undo);
        assert_eq!(app.editor.text(), "H");
        let _ = app.update(Message::Undo);
        assert_eq!(app.editor.text(), "");
        let _ = app.update(Message::Redo);
        assert_eq!(app.editor.text(), "H");
        let _ = app.update(Message::Redo);
        assert_eq!(app.editor.text(), "Hi");
        // Nothing left to redo; the buffer stays put.
        let _ = app.update(Message::Redo);
        assert_eq!(app.editor.text(), "Hi");
    }

    #[test]
    fn wikilink_completion_preserves_unicode_surrounding_text_and_existing_closer() {
        for (text, column, expected) in [
            ("Olá [[Sé", "Olá [[Sé".len(), "Olá [[Sessão]]"),
            ("[[Se]] depois", 4, "[[Sessão]] depois"),
            ("[[Se resto]] depois", 4, "[[Sessão]] depois"),
            (
                "[[Se#Título|rótulo]] depois",
                4,
                "[[Sessão#Título|rótulo]] depois",
            ),
            ("[[", 2, "[[Sessão]]"),
        ] {
            let mut editor = editor_at(text, column);
            assert!(complete_wikilink(&mut editor, "Sessão"));
            assert_eq!(editor.text(), expected);
            let cursor = editor.cursor().position;
            assert_eq!(
                &editor.line(0).unwrap().text[..cursor.column],
                expected.split(" depois").next().unwrap()
            );
        }
    }

    #[test]
    fn wikilink_context_ignores_closed_links_aliases_code_and_selections() {
        for text in [
            "plain text",
            "[[Done]]",
            "[[Note|alias",
            "[[Note#heading",
            "\\[[literal",
            "`[[code",
        ] {
            let editor = editor_at(text, text.len());
            assert!(wikilink_context(&editor).is_none(), "{text}");
        }
        let mut editor = editor_at("[[selected", 10);
        editor.perform(text_editor::Action::Select(text_editor::Motion::Home));
        assert!(wikilink_context(&editor).is_none());
        let mut editor = text_editor::Content::with_text("```md\n[[code\n```");
        editor.move_to(text_editor::Cursor {
            position: text_editor::Position { line: 1, column: 6 },
            selection: None,
        });
        assert!(wikilink_context(&editor).is_none());
    }

    #[test]
    fn wikilink_suggestions_rank_prefixes_and_disambiguate_duplicate_titles() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.apply_snapshot(
            app.services
                .create_note_in("Second", "Projects")
                .unwrap()
                .snapshot,
        );
        let suggestions = wikilink_suggestions(&editor_at("[[sec", 5), &app.notes);
        assert_eq!(suggestions.len(), 2);
        assert!(
            suggestions
                .iter()
                .all(|suggestion| suggestion.target != "Second")
        );
        for suggestion in suggestions {
            let id = app.services.resolve_link(&suggestion.target).unwrap();
            assert!(id.is_some());
            assert_eq!(
                app.services
                    .load_note(id.unwrap())
                    .unwrap()
                    .note
                    .relative_path,
                suggestion.path
            );
        }
        let suggestions = wikilink_suggestions(&editor_at("[[proj", 6), &app.notes);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].path, "Projects/second.md");
        assert!(wikilink_suggestions(&editor_at("[[not-found", 11), &app.notes).is_empty());
    }

    #[test]
    fn accepting_link_marks_dirty_and_escape_dismissal_survives_navigation() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let _ = app.update(Message::EditorAction(text_editor::Action::Edit(
            text_editor::Edit::Paste(std::sync::Arc::new("[[Sec".into())),
        )));
        assert_eq!(app.link_suggestions.len(), 1);
        let revision = app.revision;
        let _ = app.update(Message::AcceptLinkSuggestion(0));
        assert_eq!(app.editor.text(), "[[Second]]");
        assert!(app.dirty && app.preview_dirty);
        assert!(app.revision > revision);
        assert!(app.link_suggestions.is_empty());
        let _ = app.update(Message::EditorAction(text_editor::Action::Edit(
            text_editor::Edit::Paste(std::sync::Arc::new(" [[".into())),
        )));
        assert!(!app.link_suggestions.is_empty());
        let _ = app.update(Message::DismissLinkSuggestions);
        let _ = app.update(Message::EditorAction(text_editor::Action::Move(
            text_editor::Motion::Left,
        )));
        assert!(app.link_suggestions.is_empty());
        let _ = app.update(Message::EditorAction(text_editor::Action::Edit(
            text_editor::Edit::Insert('['),
        )));
        assert!(!app.link_suggestions.is_empty());
    }

    #[test]
    fn tab_and_arrows_complete_only_when_editor_has_suggestions_and_focus() {
        use iced::keyboard::{
            Key, Modifiers,
            key::{Code, Named, Physical},
        };
        let press = |key, status| text_editor::KeyPress {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: Physical::Code(Code::Tab),
            modifiers: Modifiers::empty(),
            text: None,
            status,
        };
        let focused = text_editor::Status::Focused { is_hovered: false };
        assert!(matches!(
            link_editor_binding(press(Named::Tab, focused), true, 2),
            Some(text_editor::Binding::Custom(Message::AcceptLinkSuggestion(
                2
            )))
        ));
        assert!(matches!(
            link_editor_binding(press(Named::ArrowDown, focused), true, 0),
            Some(text_editor::Binding::Custom(Message::MoveLinkSuggestion(1)))
        ));
        assert!(matches!(
            link_editor_binding(press(Named::Escape, focused), true, 0),
            Some(text_editor::Binding::Custom(
                Message::DismissLinkSuggestions
            ))
        ));
        assert!(!matches!(
            link_editor_binding(press(Named::Tab, focused), false, 0),
            Some(text_editor::Binding::Custom(_))
        ));
        assert!(
            link_editor_binding(press(Named::Tab, text_editor::Status::Active), true, 0).is_none()
        );
    }

    #[test]
    fn creators_reveal_nested_folders_and_expand_the_sidebar() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.apply_snapshot(app.services.create_folder("Parent/Child").unwrap());
        for is_folder in [false, true] {
            app.collapsed_folders = HashSet::from(["Parent".into(), "Parent/Child".into()]);
            app.sidebar_collapsed = true;
            app.search = "no results".into();
            app.visible_notes.clear();
            let action = if is_folder {
                Message::OpenFolderCreator("Parent/Child".into())
            } else {
                Message::CreateNoteIn("Parent/Child".into())
            };
            let _ = app.update(action);
            assert!(!app.sidebar_collapsed);
            assert!(app.search.is_empty());
            assert_eq!(app.visible_notes.len(), app.notes.len());
            assert!(app.collapsed_folders.is_empty());
            assert_eq!(app.folder_creator_open, is_folder);
            assert_eq!(app.note_creator_open, !is_folder);
            let _ = app.update(Message::CancelCreators);
            assert!(!app.folder_creator_open && !app.note_creator_open);
        }
    }

    #[test]
    fn manual_sort_honors_stored_folder_and_note_order() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.apply_snapshot(app.services.create_folder("Alpha").unwrap());
        app.apply_snapshot(app.services.create_folder("Beta").unwrap());
        app.apply_snapshot(app.services.create_folder("Gamma").unwrap());

        // reorder_folders picks Manual mode and computes [Gamma, Alpha, Beta].
        let _ = app.reorder_folders("Gamma", "Alpha");
        assert_eq!(app.tree_sort, TreeSort::Manual);

        // Persist that custom order through the service and confirm the tree honors it.
        app.apply_snapshot(
            app.services
                .save_folder_order(&["Gamma".into(), "Alpha".into(), "Beta".into()])
                .unwrap(),
        );
        assert_eq!(
            app.ordered_folders(),
            vec!["Gamma".to_string(), "Alpha".into(), "Beta".into()]
        );

        // Dragging a folder DOWN onto a lower sibling must move it past that
        // sibling (the direction that previously no-op'd), proven by the pure
        // reorder helper below.
        let ids = [1usize, 2, 3];
        assert_eq!(reorder_indices(&ids, 0, 2), vec![2, 3, 1]); // drag 1 down past 3
        assert_eq!(reorder_indices(&ids, 2, 0), vec![3, 1, 2]); // drag 3 up before 1

        // A custom note order is honored too under Manual sort.
        let ids: Vec<Uuid> = app.notes.iter().map(|n| n.id).rev().collect();
        app.apply_snapshot(app.services.save_note_order(&ids).unwrap());
        let shown: Vec<Uuid> = app.ordered_visible_notes().iter().map(|n| n.id).collect();
        assert_eq!(shown, ids);
    }

    #[test]
    fn root_drop_moves_a_nested_folder_back_to_the_vault_root() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.apply_snapshot(app.services.create_folder("Alpha/Beta").unwrap());
        assert!(app.folders.iter().any(|f| f == "Alpha/Beta"));

        app.tree_drag = Some(TreeDrag {
            item: TreeItem::Folder("Alpha/Beta".into()),
            origin_x: app.cursor_x,
            active: true,
        });
        // No row under the cursor => drop in the free area => Root.
        app.tree_drop_target = None;
        let _ = app.finish_tree_interaction();
        // The drop target resolved to Root and the move kicked off.
        assert_eq!(app.status, "Moving folder to Root…");
        assert!(app.tree_drag.is_none());

        // The underlying move the task performs lands the folder at the root.
        app.apply_snapshot(app.services.move_folder("Alpha/Beta", "").unwrap().snapshot);
        assert!(app.folders.iter().any(|f| f == "Beta"));
        assert!(!app.folders.iter().any(|f| f == "Alpha/Beta"));
    }

    #[test]
    fn palette_is_generic_and_folder_creation_targets_root() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let entries = app.palette_entries();
        assert!(!entries.iter().any(|entry| matches!(
            entry.action,
            PaletteAction::CreateFromTemplate(NoteTemplate::Session | NoteTemplate::Memory)
        )));
        assert!(
            entries
                .iter()
                .any(|entry| matches!(entry.action, PaletteAction::CreateFolder))
        );
        app.selected_folder = "Somewhere".into();
        let _ = app.update(Message::PaletteExecute(PaletteAction::CreateFolder));
        assert!(app.folder_creator_open);
        assert!(app.selected_folder.is_empty());
    }

    #[test]
    fn navigation_waits_for_save_and_failed_save_keeps_editor() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let first = app.active_note.as_ref().unwrap().id;
        let second = app.notes.iter().find(|note| note.id != first).unwrap().id;
        let _ = app.update(Message::TitleChanged("Unsaved title".into()));
        let revision = app.revision;
        let _ = app.update(Message::OpenNote(second));
        assert!(app.saving);
        assert_eq!(app.active_tab, Some(WorkspaceTab::Note(first)));
        assert!(
            matches!(app.deferred_action.as_deref(), Some(Message::OpenNote(id)) if *id == second)
        );
        let _ = app.update(Message::Saved(first, revision, Err("disk full".into())));
        assert!(app.dirty);
        assert!(!app.saving);
        assert!(app.deferred_action.is_none());
        assert_eq!(app.title, "Unsaved title");
        assert_eq!(app.active_tab, Some(WorkspaceTab::Note(first)));
    }

    #[test]
    fn edits_during_save_are_saved_again_before_closing_tab() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let note = app.active_note.clone().unwrap();
        let _ = app.update(Message::TitleChanged("First edit".into()));
        let revision = app.revision;
        let _ = app.update(Message::CloseTab(WorkspaceTab::Note(note.id)));
        assert!(app.open_tabs.contains(&WorkspaceTab::Note(note.id)));
        let mutation = app
            .services
            .save_note(
                note.clone(),
                app.title.clone(),
                app.editor.text(),
                app.tags.clone(),
            )
            .unwrap();
        let _ = app.update(Message::TitleChanged("Second edit".into()));
        let _ = app.update(Message::Saved(note.id, revision, Ok(mutation)));
        assert!(app.saving && app.dirty);
        assert!(app.deferred_action.is_some());
        assert!(app.open_tabs.contains(&WorkspaceTab::Note(note.id)));
        let revision = app.revision;
        let mutation = app
            .services
            .save_note(
                app.active_note.clone().unwrap(),
                app.title.clone(),
                app.editor.text(),
                app.tags.clone(),
            )
            .unwrap();
        let _ = app.update(Message::Saved(note.id, revision, Ok(mutation)));
        assert!(!app.dirty);
        assert!(!app.open_tabs.contains(&WorkspaceTab::Note(note.id)));
        assert_eq!(
            app.services.load_note(note.id).unwrap().note.title,
            "Second edit"
        );
    }

    #[test]
    fn home_and_window_close_wait_for_pending_edits() {
        for close_window in [false, true] {
            let mut workspace = TestWorkspace::new();
            let app = &mut workspace.app;
            let tab = app.active_tab;
            let _ = app.update(Message::TitleChanged("Keep this".into()));
            let action = if close_window {
                Message::CloseWindow(iced::window::Id::unique())
            } else {
                Message::OpenHome
            };
            let _ = app.update(action);
            assert!(app.saving);
            assert!(app.deferred_action.is_some());
            assert_eq!(app.active_tab, tab);
        }
    }

    #[test]
    fn returning_from_home_restores_the_existing_note_without_reloading() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let id = app.active_note.as_ref().unwrap().id;
        let _ = app.update(Message::OpenHome);
        assert_eq!(app.active_tab, None);
        let _ = app.update(Message::OpenNote(id));
        assert_eq!(app.active_tab, Some(WorkspaceTab::Note(id)));
        assert!(!app.busy);
    }

    #[test]
    fn recognizes_internal_preview_links() {
        assert_eq!(
            internal_link_target("notiz://Projeto%20Atlas"),
            Some("Projeto Atlas".into())
        );
        assert_eq!(internal_link_target("https://example.com"), None);
    }

    #[test]
    fn huge_previews_are_coalesced_to_bound_widget_count() {
        let body = (0..2_000)
            .map(|index| format!("Paragraph {index}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let blocks = build_preview_sources(&body);
        assert!(blocks.len() <= 280);
        assert_eq!(blocks.first().map(|block| block.start_line), Some(0));
        assert_eq!(blocks.last().map(|block| block.end_line), Some(3_998));
    }
}
