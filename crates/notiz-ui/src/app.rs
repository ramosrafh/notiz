use std::{collections::HashSet, path::Path, time::Duration};

use iced::widget::{
    Space, button, checkbox, column, combo_box, container, markdown, mouse_area, opaque, pick_list,
    pin, responsive, row, scrollable, stack, text, text_editor, text_input, toggler, tooltip,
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
    SURFACE_ACTIVE, TEXT,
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
/// The agent drawer is wider than the notes inspector: it holds forms, file
/// lists and the live computer preview.
const AGENT_PANEL_WIDTH: f32 = 360.0;
/// Fixed size for the Settings sheet so switching tabs doesn't resize it.
const SETTINGS_WIDTH: f32 = 560.0;
const SETTINGS_HEIGHT: f32 = 600.0;
const INSPECTOR_COLLAPSED_WIDTH: f32 = 52.0;
const AUTOSAVE_DELAY: Duration = Duration::from_millis(650);
const PREVIEW_DELAY: Duration = Duration::from_millis(140);
const UI_FONT: Font = Font::with_name("Inter");
/// Inter at a medium weight, for names/titles that need a touch more presence
/// than the regular UI font without reading as bold.
const UI_FONT_MEDIUM: Font = Font {
    weight: iced::font::Weight::Medium,
    ..Font::with_name("Inter")
};
/// Inter semibold: an agent name with unread replies.
const UI_FONT_BOLD: Font = Font {
    weight: iced::font::Weight::Semibold,
    ..Font::with_name("Inter")
};
const CODE_FONT: Font = Font::with_name("JetBrains Mono");

pub fn run(services: AppServices) -> iced::Result {
    iced::application(
        move || Notiz::new(services.clone()),
        Notiz::update,
        Notiz::view,
    )
    .title("Notiz")
    .theme(Notiz::theme)
    .scale_factor(Notiz::scale_factor)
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
    /// Enter in the note editor (list continuation aware).
    EditorListEnter,
    /// Backspace that removes a whole indent level (soft tab) when possible.
    EditorBackspace,
    /// Tab (true) / Shift+Tab (false) in the note editor.
    EditorIndent(bool),
    MoveLinkSuggestion(i32),
    AcceptLinkSuggestion(usize),
    DismissLinkSuggestions,
    SetMode(WorkspaceMode),
    VimMode(WorkspaceMode),
    /// Adjust the whole-interface zoom: +1 larger, -1 smaller, 0 reset.
    ZoomUi(i8),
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
    StartRename(TreeItem),
    RenameDraftChanged(String),
    ConfirmRename,
    TreeNoteRenamed(Result<MutationResult, String>),
    TreeOrderSaved(Result<AppSnapshot, String>),
    RefreshRequested,
    Refreshed(Result<AppSnapshot, String>),
    MarkdownLinkClicked(markdown::Uri),
    LinkResolved(Result<Option<Uuid>, String>),
    Graph(graph::Message),
    GraphPositionSaved(Result<(), String>),
    ResetGraphView,
    GraphQueryChanged(String),
    GraphZoom(i32),
    ToggleGraphOrphans,
    ToggleSidebar,
    ToggleInspector,
    SidebarResizeStart,
    SidebarCursorMoved(f32, f32),
    SidebarResizeEnd,
    TogglePalette,
    CloseOverlay,
    CloseWindow(iced::window::Id),
    /// The window was resized; carries the new width (for right-anchored overlays).
    WindowResized(f32),
    /// The window gained (`true`) or lost keyboard focus.
    WindowFocus(bool),
    PaletteQueryChanged(String),
    PaletteMove(i32),
    PaletteSubmit,
    PaletteExecute(PaletteAction),
    PreviewScrolled(f32),
    /// Distance from the bottom in pixels, so streaming follows only when pinned.
    ChatScrolled(f32),
    /// Reveal an older page of messages in the chat log (WhatsApp-style).
    ChatRevealOlder,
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
    ChatInputChanged(String),
    ChatEditorAction(text_editor::Action),
    SendChat,
    RetryChat(Uuid),
    GmailMessageLoaded(Uuid, String, Result<Option<(String, String)>, String>),
    /// A suggested follow-up chip was tapped: put it in the composer and focus
    /// it so the user can edit or send.
    UseSuggestion(String),
    /// A file was dropped onto the window while the agent chat is open: read a
    /// text attachment into the composer so the agent can work with it.
    ChatFileDropped(std::path::PathBuf),
    /// Background auto-compaction finished: fold older turns into a summary.
    /// Carries the agent, the summary text, and how many leading turns it
    /// replaces (so edits that arrived meanwhile are preserved).
    Compacted(Uuid, Result<(String, usize), String>),
    /// Toggle voice dictation: start recording the mic, or stop and transcribe.
    ToggleDictation,
    /// Transcription finished: append the recognized text to the composer.
    DictationFinished(Result<String, String>),
    /// A streaming chat reply produced one event (token delta, done, or error).
    ChatStream(Uuid, notiz_services::agents::StreamEvent),
    /// A delegated teammate finished; fold its answer back to the lead agent.
    TeammateReplied(Result<notiz_services::agents::Completion, String>),
    /// A tool a delegated teammate asked for finished; continue its loop.
    TeammateToolFinished(Result<String, String>),
    /// Expand/collapse a handoff chip in the chat at the given log index.
    ToggleHandoff(usize),
    /// A desktop notification was shown; persist the same event as a chat card.
    NotificationShown(Uuid, String, String),
    /// A tool's result came back; feed it to the model for a follow-up reply.
    ToolFinished(Uuid, Result<String, String>),
    /// Approve the pending write tool and execute it.
    ApproveTool,
    /// The user edited a field (`to`, `subject`) of the pending email draft.
    DraftField(&'static str, String),
    /// The user edited the body of the pending email draft.
    DraftBodyAction(text_editor::Action),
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
    AgentEditorTogglePrivateComputer(bool),
    AgentPanelTab(AgentPanelTab),
    AgentFilesLoaded(Vec<notiz_services::agents::AgentFile>),
    OpenAgentFile(std::path::PathBuf),
    ToggleAgentComputer(bool),
    ComputerExpand(bool),
    /// A screencast frame finished decoding and can be shown without a blank.
    ComputerFrameReady(
        iced::widget::image::Handle,
        Option<(u16, u16)>,
        Option<iced::widget::image::Allocation>,
    ),
    /// Explicitly start the browser, then show it.
    ComputerOpen,
    ComputerStarted(Uuid, Result<(), String>),
    ComputerStop,
    ComputerStopped(Uuid, Result<(), String>),
    ComputerRetry,
    ComputerEvent(Uuid, notiz_services::computer::ViewEvent),
    ComputerToggleControl,
    ComputerUrlInput(String),
    ComputerUrlSubmit,
    ComputerBack,
    ComputerReload,
    /// Cursor moved over the live view, in page pixels.
    ComputerCursor(f32, f32),
    ComputerPress,
    ComputerRelease,
    ComputerScroll(f32),
    ComputerText(String),
    ComputerKey(&'static str),
    ComputerPaste,
    ComputerPasted(Option<String>),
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
    /// Ask a local source to unload its resident model and free RAM.
    UnloadSource(Uuid),
    /// Result of an [`UnloadSource`] request (provider name + outcome).
    SourceUnloaded(String, Result<(), String>),
    SourceField(SourceField),
    SourceToggleEnv(bool),
    SaveSource,
    CancelSource,
    SettingsTab(SettingsTab),
    // --- Voice dictation ---
    DictationBaseUrl(String),
    DictationModel(String),
    DictationLoadToggle(bool),
    /// Fetch the transcription server's available models for the Voice dropdown.
    VoiceFetchModels,
    VoiceModelsFetched(Result<Vec<String>, String>),
    // --- Plugins ---
    TogglePlugin(String, bool),
    PluginClientId(String, String),
    PluginClientSecret(String, String),
    ConnectPlugin(String),
    /// Result of the OAuth loopback flow: (plugin id, Ok(account) | Err).
    PluginConnected(String, Result<ConnectedAccount, String>),
    /// Edits the draft API key for an `AuthKind::ApiKey` plugin (plugin id, key).
    PluginApiKey(String, String),
    /// Validates and saves a pasted API key (plugin id).
    ConnectApiKey(String),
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

/// Tabs of the agent drawer (GrokBot-style): settings, generated files, and
/// the agent computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AgentPanelTab {
    #[default]
    Details,
    Specs,
    Files,
    Computer,
}

/// Which tab is shown in the Settings sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Sources,
    Plugins,
    Teams,
    Voice,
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
    /// Inline rename in the file tree: the item and its draft name.
    renaming: Option<TreeItem>,
    rename_draft: String,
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
    /// Folders already seen this session; used to collapse only folders the
    /// first time they appear, so user-expanded folders stay open.
    known_folders: HashSet<String>,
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
    graph_options: graph::Options,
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
    /// Last known window width, tracked so overlays anchored to the right panel
    /// (e.g. the routine context menu) can be placed even when the global cursor
    /// reading is stale over a captured widget.
    window_width: f32,
    /// Whole-interface zoom factor applied via the window's scale factor. 1.0 is
    /// native; Ctrl+'='/'−' step it, Ctrl+'0' resets. Clamped to a sane range.
    ui_scale: f32,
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
    /// Multiline composer mirroring `chat_input` (wraps and grows as you type).
    chat_editor: text_editor::Content,
    chat_sending: bool,
    /// Agent whose model/tool task is actually in flight. This is separate from
    /// `chat_agent`, because the user may switch chats while a routine runs.
    working_agent: Option<Uuid>,
    /// Due routines waiting for the agent loop to be free, with the slot each
    /// one missed (set when it was due while the app was closed). Several
    /// missed slots of one routine collapse into a single catch-up run.
    routine_queue: std::collections::VecDeque<(Uuid, Option<i64>)>,
    /// Transcript of the working agent (or of an agent with a pending approval)
    /// while another chat is visible. Background events run against it.
    working_messages: Option<(Uuid, Vec<ChatMessage>)>,
    /// A prompt sent while another agent was working; it starts when that
    /// agent finishes, so only one model run is in flight at a time.
    queued_send: Option<Uuid>,
    /// The chat whose latest response needs an execution notice.
    chat_response_issue: Option<(Uuid, ChatResponseIssue)>,
    /// Whether the chat log is pinned to the bottom. Starts true; set false when
    /// the user scrolls up, so streaming deltas stop yanking the view down, and
    /// back to true once they scroll near the bottom again.
    chat_at_bottom: bool,
    /// Whether the app window has keyboard focus. A reply arriving while the
    /// window is unfocused stays unread even if its chat is open.
    window_focused: bool,
    /// How many of the most recent messages to render. The full history lives in
    /// `chat_messages`; we only build widgets for the tail and reveal older
    /// turns in pages (WhatsApp-style "Load earlier messages") so a long chat
    /// stays light. Reset whenever the open conversation changes.
    chat_start: usize,
    /// The agent computer's live viewer (see [`ComputerView`]).
    computer: ComputerView,
    agent_tab: AgentPanelTab,
    agent_files: Vec<notiz_services::agents::AgentFile>,
    /// An active microphone capture, while dictation is recording.
    dictation: Option<notiz_services::dictation::Recording>,
    /// True while the recorded audio is being transcribed.
    transcribing: bool,
    /// True while a background compaction summary is being generated, so only
    /// one runs at a time.
    compacting: bool,
    /// Short label shown in the thinking bubble while a tool runs (e.g.
    /// "Consulting Gmail…"); `None` means an ordinary completion is in flight.
    chat_activity: Option<String>,
    /// Write tools awaiting the user's approval, one per agent: each card lives
    /// only in its own agent's chat and never leaks into another one.
    pending_tools: std::collections::HashMap<Uuid, PendingTool>,
    /// An approved email waiting for Gmail to confirm delivery. It becomes a
    /// collapsible "Sent email" card only after the send succeeds.
    sending_email: Option<PendingTool>,
    /// Set while the app reads an email in full before showing a reply draft
    /// for it; the read's result then asks the model to redraft from it.
    reading_before_reply: Option<String>,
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
    /// Typewriter reveal for the just-arrived assistant reply: the chat-log
    /// index being revealed, how many chars are shown so far (fractional for
    /// smooth speed), and the full char count. `None` when nothing is typing.
    typing: Option<Typing>,
    /// In-flight streaming reply: which agent is responding and the text seen so
    /// far. While set, deltas are appended live; on completion it is cleared and
    /// the full reply runs through the same tool/delegation checks as before.
    streaming: Option<StreamingReply>,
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
    /// Draft API keys being typed for `AuthKind::ApiKey` plugins, by plugin id.
    /// Not persisted — the key moves to the durable store once validated.
    plugin_api_key: std::collections::HashMap<String, String>,
    /// Draft name for creating a team in Settings → Teams.
    team_name_input: String,
    /// Multiline editor backing the agent's "function / role" field.
    agent_role: text_editor::Content,
    /// Editable body of the pending email draft (mirrored into its `body` arg).
    draft_body: text_editor::Content,
    /// Whose pending draft `draft_body` holds; it is reloaded from that agent's
    /// draft args whenever a different chat is shown.
    draft_owner: Option<Uuid>,
    /// Searchable model list for the agent editor's model picker.
    model_options: combo_box::State<String>,
    /// Searchable model list for the Voice (dictation) model picker.
    voice_models: combo_box::State<String>,
    /// True while the Voice model list is being fetched.
    voice_loading_models: bool,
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
    /// Whether the user changed the draft by hand in the approval card.
    edited: bool,
}

/// Internal note telling the model the user hand-edited the draft, carrying
/// the final fields so any further refinement starts from the user's version.
const DRAFT_EDITED: &str = "[draft edited by user]";

/// The agent computer's live viewer: which browser profile is shown, its
/// latest frame and URL, and whether the user has taken control.
#[derive(Default)]
struct ComputerView {
    /// Profile observed by the drawer or popup, even in standby.
    profile: Option<String>,
    /// Distinguishes queued events after switching profiles or reconnecting.
    session: Uuid,
    starting: bool,
    stopping: bool,
    /// The frame on screen. Only swapped once the next one is decoded and
    /// uploaded (see `ComputerFrameReady`), so the view never blanks.
    frame: Option<iced::widget::image::Handle>,
    /// Keeps the shown frame resident on the GPU.
    frame_allocation: Option<iced::widget::image::Allocation>,
    /// A frame being decoded; newer ones replace it (old ones are dropped).
    frame_pending: Option<iced::advanced::image::Id>,
    /// Page size of the latest frame (pixels), for mapping clicks.
    frame_size: (f32, f32),
    url: String,
    /// Address-bar text while the user edits it.
    url_input: String,
    /// The user drives the browser (clicks/keys are forwarded).
    control: bool,
    /// Shown as a large popup over the chat instead of the drawer preview.
    expanded: bool,
    /// Last cursor position over the view, in page pixels.
    cursor: (f32, f32),
    input: Option<tokio::sync::mpsc::UnboundedSender<notiz_services::computer::Input>>,
    error: Option<String>,
}

impl ComputerView {
    fn send(&self, input: notiz_services::computer::Input) {
        if let Some(tx) = &self.input {
            let _ = tx.send(input);
        }
    }
}

/// The Computer profile an agent uses: the shared one, or its own.
fn computer_profile(agent: &Agent) -> String {
    if agent.private_computer {
        agent.id.to_string()
    } else {
        notiz_services::computer::SHARED_PROFILE.to_owned()
    }
}

fn computer_stream(key: &(String, Uuid)) -> impl futures::Stream<Item = Message> + use<> {
    use futures::StreamExt;
    let session = key.1;
    notiz_services::computer::screencast(key.0.clone())
        .map(move |event| Message::ComputerEvent(session, event))
}

fn draft_edit_note(call: &notiz_services::agents::ToolCall) -> String {
    format!(
        "{DRAFT_EDITED} Current draft — to: {}\nsubject: {}\nbody:\n{}",
        call.arg("to"),
        call.arg("subject"),
        call.arg("body")
    )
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
    (nanos % u32::from(agent_face::FACE_STYLES)) as u8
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

/// Flattens a chat message into a clean one-line preview for the rail cards:
/// drops markdown emphasis/heading/list markers and collapses whitespace so the
/// card shows readable prose instead of raw `**bold**`, `#`, backticks, etc.
/// A note's body preview for the sidebar: Markdown markers stripped and a
/// leading copy of the title dropped, so the line adds information.
fn note_preview(title: &str, excerpt: &str) -> String {
    let plain = plain_preview(excerpt);
    plain
        .strip_prefix(title.trim())
        .map(str::trim_start)
        .unwrap_or(&plain)
        .to_owned()
}

/// Drops inline emphasis markers (`**`, `__`, backticks) but keeps line breaks,
/// for compact plain-text views of a reply.
fn strip_emphasis(content: &str) -> String {
    content.replace("**", "").replace("__", "").replace('`', "")
}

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
/// An explicit no-update response is internal bookkeeping, never a chat bubble.
/// Empty legacy replies are hidden too (the Markdown viewer calls them "Empty note").
fn is_silent_reply(content: &str) -> bool {
    let content = content.trim();
    // Routine no-op markers are bookkeeping, even when the model puts a short
    // lead-in before them. Keep real text only when it does not contain the
    // marker at all.
    content.is_empty() || content.contains("[NO_UPDATE]")
}

/// Splits a trailing `Follow-ups: a | b | c` line off an assistant reply.
/// Returns the body with that line removed and up to three suggestion strings.
/// The model is *invited* to add this line but isn't required to, so most
/// replies return an empty suggestion list and render unchanged.
fn split_followups(content: &str) -> (&str, Vec<String>) {
    // Only the very last non-empty line may be the follow-ups marker, so a reply
    // that merely discusses "follow-ups" mid-text is never misparsed.
    let trimmed = content.trim_end();
    let line_start = trimmed.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let last = trimmed[line_start..].trim_start();
    let rest = last
        .strip_prefix("Follow-ups:")
        .or_else(|| last.strip_prefix("Follow-ups："));
    let Some(rest) = rest else {
        return (content, Vec::new());
    };
    let suggestions: Vec<String> = rest
        .split('|')
        .map(|s| s.trim().trim_matches(['-', '•', '*', ' ']).to_owned())
        .filter(|s| !s.is_empty())
        .take(3)
        .collect();
    if suggestions.is_empty() {
        return (content, Vec::new());
    }
    (content[..line_start].trim_end(), suggestions)
}

const OPENED_EMAIL_CARD: &str = "[opened email]";

fn is_opened_email(message: &ChatMessage) -> bool {
    message.role == ChatRole::System && message.content == OPENED_EMAIL_CARD
}

fn opened_email_fields(message: &ChatMessage) -> Option<(&str, &str, &str, &str)> {
    let result = message.content.strip_prefix("[tool result]\nId: ")?;
    let (headers, body) = result.split_once("\n\n")?;
    let field = |name| headers.lines().find_map(|line| line.strip_prefix(name));
    Some((field("From: ")?, field("To: ")?, field("Subject: ")?, body))
}

fn greeting_reply(prompt: &str) -> Option<&'static str> {
    let prompt = prompt.trim().trim_end_matches(['!', '.', '?']).trim();
    match prompt.to_lowercase().as_str() {
        "oi" | "olá" | "ola" | "oi, tudo bem" | "oi tudo bem" => Some("Olá! Como posso ajudar?"),
        "bom dia" => Some("Bom dia! Como posso ajudar?"),
        "boa tarde" => Some("Boa tarde! Como posso ajudar?"),
        "boa noite" => Some("Boa noite! Como posso ajudar?"),
        "hi" | "hello" | "hey" => Some("Hello! How can I help?"),
        _ => None,
    }
}

fn is_internal_message(message: &ChatMessage) -> bool {
    match message.role {
        ChatRole::User => {
            let trimmed = message.content.trim_start();
            trimmed.starts_with("[tool result]")
                || trimmed.starts_with("[tool error]")
                || trimmed.starts_with("[tool note]")
                || trimmed.starts_with("[tool declined")
                || trimmed.starts_with(DRAFT_EDITED)
                || trimmed.starts_with("[teammate reply]")
                || trimmed.starts_with("[handoff")
                // A routine's prompt is injected as a User turn so the model
                // acts on it, but it isn't something the user typed — hide it so
                // the chat shows only the agent's scheduled reply.
                || trimmed.starts_with("[routine:")
        }
        ChatRole::Assistant => {
            is_silent_reply(&message.content)
                || (notiz_services::agents::parse_tool_call(&message.content).is_some()
                    && notiz_services::agents::tool_call_preamble(&message.content).is_none())
        }
        ChatRole::System => true,
    }
}

/// Match items the transcript actually renders, including summary/handoff chips.
fn is_chat_item(message: &ChatMessage) -> bool {
    is_summary(message)
        || is_sent_email(message)
        || is_opened_email(message)
        || notification_fields(message).is_some()
        || handoff_instruction(message).is_some()
        || called_by(message).is_some()
        || !is_internal_message(message)
}

/// Locate a page of visible items before `end`, including intervening tool turns.
fn chat_page_start(history: &[ChatMessage], end: usize) -> usize {
    let mut remaining = CHAT_PAGE_SIZE;
    for index in (0..end.min(history.len())).rev() {
        if is_chat_item(&history[index]) {
            remaining -= 1;
            if remaining == 0 {
                return index;
            }
        }
    }
    0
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

/// Timestamp of the newest visible assistant reply — ignoring tool calls and
/// silent `[NO_UPDATE]` turns, which the user never sees as messages.
fn latest_reply_at(messages: &[ChatMessage]) -> Option<i64> {
    messages
        .iter()
        .rev()
        .filter(|m| {
            (m.role == ChatRole::Assistant && !is_internal_message(m)) || is_opened_email(m)
        })
        .find_map(|m| m.at)
}

/// A small accent dot marking unread agent replies. The ring in the sidebar
/// colour separates it from whatever it overlaps (a face, a label).
fn unread_dot<'a>(size: f32) -> Element<'a, Message> {
    container(Space::new().width(size).height(size))
        .width(size)
        .height(size)
        .style(|_| theme::badge(INDIGO_LIGHT))
        .into()
}

/// What an agenda alert reports; picks the card colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlertKind {
    /// `[alert]`: a moved/changed meeting (amber).
    Change,
    /// `[alert:new]`: a newly scheduled meeting (green).
    New,
    /// `[alert:cancel]`: a cancelled meeting (red).
    Cancel,
}

/// If an assistant message is an alert (`[alert…] Title` optionally followed by
/// body lines), returns `(kind, title, body)`. These render as a coloured card
/// so time-sensitive agenda changes stand out from ordinary prose.
fn alert_content(message: &ChatMessage) -> Option<(AlertKind, String, String)> {
    if message.role != ChatRole::Assistant {
        return None;
    }
    let content = message.content.trim_start();
    let (kind, rest) = [
        ("[alert:new]", AlertKind::New),
        ("[alert:cancel]", AlertKind::Cancel),
        ("[alert]", AlertKind::Change),
    ]
    .into_iter()
    .find_map(|(marker, kind)| content.strip_prefix(marker).map(|rest| (kind, rest)))?;
    let rest = rest.trim();
    let (title, body) = match rest.split_once('\n') {
        Some((title, body)) => (title.trim(), body.trim()),
        None => (rest, ""),
    };
    if title.is_empty() && body.is_empty() {
        return None;
    }
    Some((kind, title.to_owned(), body.to_owned()))
}

/// Turns a one-paragraph enumeration ("1) A. 2) B.") into a Markdown list so
/// notification bodies show one item per line. Text that already has line
/// breaks, or no `1)`/`2)` sequence, is returned unchanged.
fn split_inline_enumeration(body: &str) -> String {
    let body = body.trim();
    if body.contains('\n') || !body.starts_with("1)") {
        return body.to_owned();
    }
    let mut items = Vec::new();
    let mut rest = &body[2..];
    let mut next = 2;
    loop {
        let marker = format!(" {next}) ");
        match rest.find(&marker) {
            Some(at) => {
                items.push(rest[..at].trim());
                rest = &rest[at + marker.len()..];
                next += 1;
            }
            None => {
                items.push(rest.trim());
                break;
            }
        }
    }
    if items.len() < 2 {
        return body.to_owned();
    }
    items
        .iter()
        .enumerate()
        .map(|(i, item)| format!("{}. {item}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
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

fn handoff_is_automatic(history: &[ChatMessage], index: usize) -> bool {
    history[..index]
        .iter()
        .rev()
        .find(|message| message.role == ChatRole::User)
        .is_some_and(|message| message.content.trim_start().starts_with("[routine:"))
}

/// The span of an inbound call starting at `start` in a teammate's chat: the
/// index just past it (the next message the user typed, or the next call) and
/// the teammate's final prose reply, if it has answered yet.
fn call_extent(messages: &[ChatMessage], start: usize) -> (usize, Option<String>) {
    let mut reply = None;
    for (index, message) in messages.iter().enumerate().skip(start + 1) {
        match message.role {
            ChatRole::User => {
                if called_by(message).is_some() || !is_internal_message(message) {
                    return (index, reply);
                }
            }
            ChatRole::Assistant
                if notiz_services::agents::parse_tool_call(&message.content).is_none()
                    && !message.content.trim().is_empty() =>
            {
                reply = Some(message.content.trim().to_owned());
            }
            _ => {}
        }
    }
    (messages.len(), reply)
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
    /// Private Computer profile instead of the shared one.
    private_computer: bool,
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

/// Typewriter reveal state for the latest assistant reply, so answers appear to
/// stream in character-by-character (like ChatGPT) even though the backend
/// returns the whole message at once.
#[derive(Debug, Clone, Copy)]
struct Typing {
    /// Index of the message in `chat_messages` being revealed.
    index: usize,
    /// Characters shown so far (fractional for smooth, framerate-scaled speed).
    shown: f32,
    /// Total characters in the full reply.
    total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectEmailMode {
    Search,
    LatestReply,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ChatResponseIssue {
    Interrupted { detail: String, retryable: bool },
    ActionNotRun,
}

/// Tracks a streaming reply as tokens arrive. Once the stream finishes, the
/// accumulated `text` is handed to the same handler non-streaming replies use,
/// so tool calls and `@teammate` handoffs are detected on the whole reply.
#[derive(Debug, Clone)]
struct StreamingReply {
    /// Text accumulated so far across deltas.
    text: String,
    /// Index of the live bubble in `chat_messages`, once one is shown. Stays
    /// `None` until we are confident the reply is prose (not a tool/handoff),
    /// so raw JSON tool calls never flash on screen.
    bubble: Option<usize>,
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
        // Unit tests must never read or write the user's real agent config.
        let agent_store = if cfg!(test) {
            AgentStore::at(
                std::env::temp_dir().join(format!("notiz-test-agents-{}.json", Uuid::new_v4())),
            )
        } else {
            AgentStore::open_default().unwrap_or_else(|_| AgentStore::at("agents.json"))
        };
        let mut agent_config = agent_store.load().unwrap_or_default();
        let agent_memory = AgentMemoryStore::for_vault(services.vault_path());
        // Agents without a "read until" marker (first run after the unread
        // feature shipped) start with their existing history counted as read,
        // so they don't all light up at once.
        let mut seeded = false;
        for agent in &agent_config.agents {
            if !agent_config.read_until.contains_key(&agent.id)
                && let Some(at) = latest_reply_at(&agent_memory.load_history(agent.id))
            {
                agent_config.read_until.insert(agent.id, at);
                seeded = true;
            }
        }
        if seeded {
            let _ = agent_store.save(&agent_config);
        }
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
                renaming: None,
                rename_draft: String::new(),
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
                known_folders: HashSet::new(),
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
                graph_options: graph::Options::default(),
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
                window_width: 1280.0,
                ui_scale: 1.0,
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
                chat_start: chat_page_start(&chat_messages, chat_messages.len()),
                chat_messages,
                chat_input: String::new(),
                chat_editor: text_editor::Content::new(),
                chat_sending: false,
                working_agent: None,
                routine_queue: std::collections::VecDeque::new(),
                working_messages: None,
                queued_send: None,
                chat_response_issue: None,
                chat_at_bottom: true,
                window_focused: true,
                computer: ComputerView::default(),
                agent_tab: AgentPanelTab::Details,
                agent_files: Vec::new(),
                dictation: None,
                transcribing: false,
                compacting: false,
                chat_activity: None,
                pending_tools: std::collections::HashMap::new(),
                tool_depth: 0,
                delegation: None,
                expanded_handoffs: HashSet::new(),
                sending_email: None,
                reading_before_reply: None,
                chat_anim: 0,
                typing: None,
                streaming: None,
                agent_editor: None,
                agent_config_open: false,
                agent_config_width: 0.0,
                collapsed_teams: HashSet::new(),
                new_agent: None,
                settings_open: false,
                settings_tab: SettingsTab::Sources,
                source_editor: None,
                connecting_plugin: None,
                plugin_api_key: std::collections::HashMap::new(),
                team_name_input: String::new(),
                agent_role: text_editor::Content::new(),
                draft_body: text_editor::Content::new(),
                draft_owner: None,
                model_options: combo_box::State::new(Vec::new()),
                voice_models: combo_box::State::new(Vec::new()),
                voice_loading_models: false,
            },
            initialize,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        // Events of an agent working behind another open chat run against that
        // agent's own transcript, never the visible one.
        let mut task = match self.background_owner(&message) {
            Some(agent) => self.in_transcript(agent, |app| app.update_inner(message)),
            None => self.update_inner(message),
        };
        if self.working_agent.is_none()
            && let Some(agent) = self.queued_send.take()
        {
            task = Task::batch([task, self.start_turn(agent)]);
        }
        self.settle_run_state();
        // The draft editor always shows the visible agent's own pending draft.
        if self.draft_owner != self.chat_agent {
            self.draft_owner = self.chat_agent;
            let body = self
                .visible_pending()
                .map(|pending| pending.call.arg("body").to_owned())
                .unwrap_or_default();
            self.draft_body = text_editor::Content::with_text(&body);
        }
        // Whatever just happened (a reply landed, the user switched agents or
        // scrolled), the conversation on screen counts as read.
        self.mark_open_chat_read();
        // Text written into `chat_input` from code (suggestions, routine edits,
        // dictation, clearing after send) is mirrored into the composer.
        if self.chat_editor.text() != self.chat_input {
            self.chat_editor = text_editor::Content::with_text(&self.chat_input);
            self.chat_editor
                .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        }
        task
    }

    /// The approval waiting in the visible chat, if that agent asked for one.
    fn visible_pending(&self) -> Option<&PendingTool> {
        self.pending_tools.get(&self.chat_agent?)
    }

    fn visible_pending_mut(&mut self) -> Option<&mut PendingTool> {
        self.pending_tools.get_mut(&self.chat_agent?)
    }

    /// Removes the visible agent's approval. Another agent's card is untouched.
    fn take_visible_pending(&mut self) -> Option<PendingTool> {
        self.pending_tools.remove(&self.chat_agent?)
    }

    /// The agent a run-related event belongs to when that agent is not the
    /// visible chat. Such events are applied to the agent's own transcript.
    fn background_owner(&self, message: &Message) -> Option<Uuid> {
        let owner = match message {
            Message::ChatStream(agent, _)
            | Message::GmailMessageLoaded(agent, _, _)
            | Message::ToolFinished(agent, _)
            | Message::NotificationShown(agent, _, _)
            | Message::Compacted(agent, _) => Some(*agent),
            Message::TeammateReplied(_) | Message::TeammateToolFinished(_) => {
                self.delegation.as_ref().map(|delegation| delegation.lead)
            }
            _ => None,
        }?;
        (self.chat_agent != Some(owner)).then_some(owner)
    }

    /// Runs `f` with `agent`'s transcript swapped into `chat_messages`, so all
    /// existing run logic works unchanged while another chat stays on screen.
    fn in_transcript(
        &mut self,
        agent: Uuid,
        f: impl FnOnce(&mut Self) -> Task<Message>,
    ) -> Task<Message> {
        let transcript = match self.working_messages.take() {
            Some((owner, messages)) if owner == agent => messages,
            other => {
                self.working_messages = other;
                self.agent_memory.load_history(agent)
            }
        };
        let visible_agent = self.chat_agent.replace(agent);
        let visible = std::mem::replace(&mut self.chat_messages, transcript);
        let visible_start = self.chat_start;
        let visible_bottom = self.chat_at_bottom;
        let visible_typing = self.typing.take();
        // Never auto-scroll the visible chat for background work.
        self.chat_at_bottom = false;

        let task = f(self);

        let transcript = std::mem::replace(&mut self.chat_messages, visible);
        self.chat_agent = visible_agent;
        self.chat_start = visible_start;
        self.chat_at_bottom = visible_bottom;
        // A typewriter started in the background belongs to a hidden chat.
        self.typing = visible_typing;
        let still_running = self.working_agent == Some(agent);
        if still_running {
            self.working_messages = Some((agent, transcript));
        } else {
            self.store_transcript(agent, &transcript);
        }
        task
    }

    /// Saves a transcript that is not on screen, honoring the memory setting.
    fn store_transcript(&self, agent: Uuid, transcript: &[ChatMessage]) {
        if self
            .agent_config
            .agent(agent)
            .is_some_and(|agent| agent.memory_enabled)
        {
            let _ = self.agent_memory.save_history(agent, transcript);
        }
    }

    /// Keeps the run flags consistent: there is a working agent exactly while
    /// a run is in flight, and the background transcript never outlives it.
    fn settle_run_state(&mut self) {
        if !self.chat_sending {
            self.working_agent = None;
            self.chat_activity = None;
        } else if self.working_agent.is_none() {
            self.chat_sending = false;
            self.chat_activity = None;
        }
        if let Some((owner, _)) = &self.working_messages
            && self.working_agent != Some(*owner)
            && let Some((owner, transcript)) = self.working_messages.take()
        {
            self.store_transcript(owner, &transcript);
        }
    }

    /// Starts a queued prompt once the previous run has finished.
    fn start_turn(&mut self, agent: Uuid) -> Task<Message> {
        if self.agent_config.agent(agent).is_none() {
            return Task::none();
        }
        if self.chat_agent == Some(agent) {
            self.tool_depth = 0;
            return Task::batch([
                self.land_chat_on_latest(),
                self.start_interactive_reply(agent),
            ]);
        }
        self.in_transcript(agent, |app| {
            app.tool_depth = 0;
            app.start_interactive_reply(agent)
        })
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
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
            Message::EditorListEnter => {
                if self.busy {
                    return Task::none();
                }
                self.last_snapshot_at = None;
                self.capture_undo_snapshot();
                if !editor_list_enter(&mut self.editor) {
                    return self.update(Message::EditorAction(text_editor::Action::Edit(
                        text_editor::Edit::Enter,
                    )));
                }
                self.after_structural_edit();
            }
            Message::EditorBackspace => {
                if self.busy {
                    return Task::none();
                }
                let outdent = backspace_outdents_item(&self.editor);
                if !outdent && soft_tab_before_cursor(&self.editor).is_none() {
                    return self.update(Message::EditorAction(text_editor::Action::Edit(
                        text_editor::Edit::Backspace,
                    )));
                }
                self.last_snapshot_at = None;
                self.capture_undo_snapshot();
                if outdent {
                    editor_indent(&mut self.editor, false);
                } else {
                    editor_soft_backspace(&mut self.editor);
                }
                self.after_structural_edit();
            }
            Message::EditorIndent(indent) => {
                if self.busy {
                    return Task::none();
                }
                self.last_snapshot_at = None;
                self.capture_undo_snapshot();
                editor_indent(&mut self.editor, indent);
                self.after_structural_edit();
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
            Message::ZoomUi(direction) => {
                // Step the interface zoom in ~10% increments, or reset on 0.
                // The window's scale_factor reads `ui_scale`, so this grows or
                // shrinks every widget uniformly.
                self.ui_scale = match direction {
                    0 => 1.0,
                    d if d > 0 => (self.ui_scale + 0.1).min(2.0),
                    _ => (self.ui_scale - 0.1).max(0.6),
                };
                // Round to avoid float drift piling up over many presses.
                self.ui_scale = (self.ui_scale * 100.0).round() / 100.0;
            }
            Message::Undo | Message::Redo if self.app_view == AppView::Agents => {
                // In Agents, Ctrl+Z belongs to the focused field (chat or email
                // draft), never to the note hidden behind the Notes tab.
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
            Message::StartRename(item) => {
                if self.busy {
                    return Task::none();
                }
                self.context_menu = None;
                self.folder_creator_open = false;
                self.note_creator_open = false;
                self.rename_draft = match &item {
                    TreeItem::Folder(folder) => Path::new(folder)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(folder)
                        .to_owned(),
                    TreeItem::Note(id) => self
                        .notes
                        .iter()
                        .find(|note| note.id == *id)
                        .map(|note| note.title.clone())
                        .unwrap_or_default(),
                };
                self.renaming = Some(item);
                return Task::batch([
                    iced::widget::operation::focus(rename_input_id()),
                    iced::widget::operation::select_all(rename_input_id()),
                ]);
            }
            Message::RenameDraftChanged(name) => self.rename_draft = name,
            Message::ConfirmRename => {
                let Some(item) = self.renaming.take() else {
                    return Task::none();
                };
                let name = self.rename_draft.trim().to_owned();
                if name.is_empty() {
                    return Task::none();
                }
                match item {
                    TreeItem::Folder(source) => {
                        self.status = "Renaming folder…".into();
                        let sent = source.clone();
                        return service_task(
                            self.services.clone(),
                            move |services| services.rename_folder(&sent, &name),
                            move |result| Message::TreeFolderMoved(source.clone(), result),
                        );
                    }
                    TreeItem::Note(id) => {
                        // The open note renames through its title field so the
                        // pending body edits are saved with it.
                        if self.active_note.as_ref().is_some_and(|note| note.id == id) {
                            self.title = name;
                            self.mark_dirty();
                            return self.save_task();
                        }
                        self.status = "Renaming note…".into();
                        return service_task(
                            self.services.clone(),
                            move |services| services.rename_note(id, &name),
                            Message::TreeNoteRenamed,
                        );
                    }
                }
            }
            Message::TreeNoteRenamed(result) => match result {
                Ok(mutation) => {
                    self.apply_snapshot(mutation.snapshot);
                    self.status = format!("Renamed to {}", mutation.context.note.title);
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
            Message::GraphQueryChanged(query) => self.graph_options.query = query,
            Message::GraphZoom(steps) => {
                self.graph_options.zoom_steps = self.graph_options.zoom_steps.saturating_add(steps);
            }
            Message::ToggleGraphOrphans => {
                self.graph_options.hide_orphans = !self.graph_options.hide_orphans;
                // Re-fit to what is now visible.
                self.graph_options.zoom_steps = 0;
                self.graph_view_revision = self.graph_view_revision.wrapping_add(1);
            }
            Message::ResetGraphView => {
                self.graph_options.zoom_steps = 0;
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
            Message::WindowResized(width) => {
                self.window_width = width;
            }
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
                self.renaming = None;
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
            Message::ChatScrolled(distance) => {
                self.chat_at_bottom = distance <= 12.0;
            }
            Message::WindowFocus(focused) => {
                self.window_focused = focused;
            }
            Message::ChatRevealOlder => {
                // Anchor the oldest loaded turn: new messages and compaction
                // dividers must not push already-loaded bubbles out of view.
                self.chat_start = chat_page_start(&self.chat_messages, self.chat_start);
                // Revealing older turns means the user is reading up, not at the
                // bottom — don't let the next tick yank them back down.
                self.chat_at_bottom = false;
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
                // Drive the chat phase clock whenever something is animating off
                // it: the "thinking" dots while sending, and the mic level meter
                // while recording.
                if self.chat_sending || self.dictation.is_some() {
                    self.chat_anim = self.chat_anim.wrapping_add(1);
                }
                // Advance the typewriter reveal of the latest reply. Speed scales
                // with length so long answers don't crawl, with a floor so short
                // ones still read as "typing". ~`chars/sec` at 60fps-equivalent.
                if let Some(typing) = self.typing.as_mut() {
                    let per_second = (typing.total as f32 / 1.6).clamp(60.0, 900.0);
                    typing.shown += per_second / 60.0 * ANIM_FRAME_SCALE;
                    if typing.shown >= typing.total as f32 {
                        self.typing = None;
                    }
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
                    AGENT_PANEL_WIDTH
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
                let entering = view == AppView::Agents && self.app_view != AppView::Agents;
                self.app_view = view;
                self.observe_computer();
                if view == AppView::Agents && self.chat_agent.is_none() {
                    self.chat_agent = self.agent_config.agents.first().map(|agent| agent.id);
                }
                if entering {
                    // The chat scrollable is rebuilt (starting at the top) when
                    // the Agents view comes back: land on the latest message.
                    return self.land_chat_on_latest();
                }
            }
            Message::SelectChatAgent(id) => {
                let switched = self.chat_agent != Some(id);
                if switched {
                    let previous = self.chat_agent;
                    let mut transcript = match self.working_messages.take() {
                        Some((owner, messages)) if owner == id => messages,
                        other => {
                            self.working_messages = other;
                            self.agent_memory.load_history(id)
                        }
                    };
                    std::mem::swap(&mut self.chat_messages, &mut transcript);
                    // Leaving an agent mid-run keeps its live transcript, so the
                    // stream continues in the background without data loss.
                    if let Some(previous) = previous
                        && self.working_agent == Some(previous)
                    {
                        self.working_messages = Some((previous, transcript));
                    }
                    self.chat_start =
                        chat_page_start(&self.chat_messages, self.chat_messages.len());
                    self.typing = None;
                }
                self.chat_agent = Some(id);
                self.agent_config.selected_agent = Some(id);
                if self.agent_config_open {
                    let task = self.open_agent_editor(Some(id));
                    self.persist_agents();
                    // Opening an agent lands on its latest message.
                    return Task::batch([task, self.land_chat_on_latest()]);
                }
                self.persist_agents();
                if switched {
                    return self.land_chat_on_latest();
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
                        routine.cadence_label(),
                        routine.prompt
                    );
                    return iced::widget::operation::focus(chat_input_id());
                }
            }
            Message::ChatInputChanged(value) => self.chat_input = value,
            Message::ChatEditorAction(action) => {
                self.chat_editor.perform(action);
                self.chat_input = self.chat_editor.text();
            }
            Message::ToggleDictation => {
                if self.transcribing {
                    return Task::none();
                }
                if let Some(recording) = self.dictation.take() {
                    // Stop + transcribe off the UI thread.
                    let config = self.agent_config.dictation.clone();
                    self.transcribing = true;
                    self.status = "Transcribing…".into();
                    return Task::perform(
                        async move {
                            let wav = tokio::task::spawn_blocking(move || recording.stop())
                                .await
                                .map_err(|error| error.to_string())??;
                            notiz_services::dictation::transcribe(config, wav).await
                        },
                        Message::DictationFinished,
                    );
                }
                match notiz_services::dictation::Recording::start() {
                    Ok(recording) => {
                        self.dictation = Some(recording);
                        self.status = "Recording… click again to transcribe".into();
                    }
                    Err(error) => self.status = error,
                }
                return iced::widget::operation::focus(chat_input_id());
            }
            Message::DictationFinished(result) => {
                self.transcribing = false;
                match result {
                    Ok(text) if !text.is_empty() => {
                        if self.chat_input.is_empty() {
                            self.chat_input = text;
                        } else {
                            // Append to whatever the user already typed.
                            if !self.chat_input.ends_with(' ') {
                                self.chat_input.push(' ');
                            }
                            self.chat_input.push_str(&text);
                        }
                        self.status = "Transcribed".into();
                    }
                    Ok(_) => self.status = "Nothing was transcribed".into(),
                    Err(error) => self.status = error,
                }
                return iced::widget::operation::focus(chat_input_id());
            }
            Message::SendChat => {
                let prompt = self.chat_input.trim().to_owned();
                if prompt.is_empty() || self.visible_chat_sending() || self.queued_send.is_some() {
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
                // Sending a new instruction supersedes any draft still awaiting
                // approval (e.g. an email preview): drop the stale card so the
                // model can re-draft from the refined request, and record that
                // the user chose to adjust rather than send it.
                if greeting_reply(&prompt).is_none()
                    && let Some(stale) = self.pending_tools.remove(&agent_id)
                {
                    self.chat_activity = None;
                    if stale.plugin_id != "schedule_routine" {
                        // Hand edits must survive a chat refinement: the model
                        // re-drafts from the user's version, not its own.
                        if stale.edited {
                            self.chat_messages.push(ChatMessage {
                                role: ChatRole::User,
                                content: draft_edit_note(&stale.call),
                                at: None,
                                usage: None,
                            });
                        }
                        self.chat_messages.push(ChatMessage {
                            role: ChatRole::User,
                            content: TOOL_SUPERSEDED.to_owned(),
                            at: None,
                            usage: None,
                        });
                    }
                }
                self.chat_messages
                    .push(ChatMessage::now(ChatRole::User, prompt));
                self.persist_history(agent_id);
                self.chat_at_bottom = true;
                if self.working_agent.is_some() {
                    // Another agent is running in the background; this prompt
                    // starts as soon as it finishes.
                    self.queued_send = Some(agent_id);
                    return scroll_chat_to_bottom();
                }
                return self.start_turn(agent_id);
            }
            Message::RetryChat(agent_id) => {
                if self.can_retry_chat(agent_id) {
                    return self.start_turn(agent_id);
                }
            }
            Message::GmailMessageLoaded(agent_id, account, result) => {
                if self.working_agent != Some(agent_id) {
                    return Task::none();
                }
                self.finish_working(agent_id);
                match result {
                    Ok(Some((id, email))) => {
                        let call = notiz_services::agents::ToolCall {
                            tool: "read_email".to_owned(),
                            account: Some(account),
                            args: [("id".to_owned(), id)].into_iter().collect(),
                        };
                        let mut tool = ChatMessage::now(ChatRole::Assistant, call.to_json());
                        tool.at = None;
                        self.chat_messages.push(tool);
                        self.chat_messages.push(ChatMessage::now(
                            ChatRole::User,
                            format!("[tool result]\n{email}"),
                        ));
                        self.chat_messages
                            .push(ChatMessage::now(ChatRole::System, OPENED_EMAIL_CARD));
                    }
                    Ok(None) => self.chat_messages.push(ChatMessage::now(
                        ChatRole::Assistant,
                        "I didn't find a recent reply from that sender.",
                    )),
                    Err(detail) => {
                        self.chat_response_issue = Some((
                            agent_id,
                            ChatResponseIssue::Interrupted {
                                detail,
                                retryable: true,
                            },
                        ));
                    }
                }
                self.persist_history(agent_id);
                return self.follow_chat_if_pinned();
            }
            Message::UseSuggestion(prompt) => {
                self.chat_input = prompt;
                return iced::widget::operation::focus(chat_input_id());
            }
            Message::ChatFileDropped(path) => {
                // Only meaningful on the agent chat screen; ignore drops elsewhere.
                if self.app_view != AppView::Agents {
                    return Task::none();
                }
                match read_text_attachment(&path) {
                    Ok(block) => {
                        if !self.chat_input.is_empty() && !self.chat_input.ends_with('\n') {
                            self.chat_input.push_str("\n\n");
                        }
                        self.chat_input.push_str(&block);
                        return iced::widget::operation::focus(chat_input_id());
                    }
                    Err(error) => self.status = error,
                }
            }
            Message::ChatStream(responder, event) => {
                if self.working_agent != Some(responder) {
                    return Task::none();
                }
                use notiz_services::agents::StreamEvent;
                match event {
                    StreamEvent::Delta(delta) => {
                        let state = self.streaming.get_or_insert_with(|| StreamingReply {
                            text: String::new(),
                            bubble: None,
                        });
                        state.text.push_str(&delta);
                        // Only show a live bubble once we're confident this is
                        // prose, not a tool call (`{…}`) or handoff (`@name …`).
                        // Until then we keep buffering invisibly. A lead-in line
                        // before a tool call ("Let me check…") is shown; the
                        // JSON after it never is.
                        let visible =
                            notiz_services::agents::visible_stream_text(&state.text).to_owned();
                        let looks_structured = {
                            let trimmed = visible.trim();
                            trimmed.starts_with('@')
                                || trimmed.is_empty()
                                || "[NO_UPDATE]".starts_with(trimmed)
                                || trimmed.starts_with("[NO_UPDATE]")
                        };
                        if !looks_structured {
                            let visible = visible.trim_end().to_owned();
                            match state.bubble {
                                Some(index) => {
                                    if let Some(message) = self.chat_messages.get_mut(index) {
                                        message.content = visible;
                                    }
                                }
                                None => {
                                    self.chat_messages
                                        .push(ChatMessage::now(ChatRole::Assistant, visible));
                                    state.bubble = Some(self.chat_messages.len() - 1);
                                }
                            }
                            // Only follow the stream if the user is parked at
                            // the bottom; if they've scrolled up to read, leave
                            // their view alone.
                            return self.follow_chat_if_pinned();
                        }
                        return Task::none();
                    }
                    StreamEvent::Done(completion) => {
                        self.chat_sending = false;
                        self.working_agent = None;
                        self.chat_activity = None;
                        // Drop the live bubble; `apply_completion` re-adds the
                        // final text (or routes it to a tool/handoff instead).
                        if let Some(state) = self.streaming.take()
                            && let Some(index) = state.bubble
                            && index < self.chat_messages.len()
                        {
                            self.chat_messages.remove(index);
                        }
                        // Streamed text was already revealed, so skip the
                        // typewriter effect on the final insert.
                        return self.apply_completion(responder, completion, false);
                    }
                    StreamEvent::Failed(error) => {
                        if self.working_agent == Some(responder) {
                            self.chat_sending = false;
                            self.working_agent = None;
                            self.chat_activity = None;
                        }
                        if let Some(state) = self.streaming.take()
                            && let Some(index) = state.bubble
                            && index < self.chat_messages.len()
                        {
                            self.chat_messages.remove(index);
                        }
                        self.chat_response_issue = Some((
                            responder,
                            ChatResponseIssue::Interrupted {
                                detail: error.clone(),
                                retryable: true,
                            },
                        ));
                        self.status = error;
                        return self.follow_chat_if_pinned();
                    }
                }
            }
            Message::Compacted(agent_id, result) => {
                self.compacting = false;
                let Ok((summary, replaced)) = result else {
                    // Summarization failed (e.g. endpoint down). The sliding
                    // window still protects us; just skip this compaction.
                    return Task::none();
                };
                // Only apply to the agent whose chat is still open, and never
                // fold in turns that arrived after the summary was requested.
                if self.chat_agent != Some(agent_id) || replaced > self.chat_messages.len() {
                    return Task::none();
                }
                let summary_msg = ChatMessage {
                    role: ChatRole::System,
                    content: format!("{SUMMARY_MARKER} {summary}"),
                    at: Some(chrono::Utc::now().timestamp()),
                    usage: None,
                };
                // Non-destructive: keep every raw turn so the user can scroll
                // back through the whole conversation. The summary is *inserted*
                // as a divider at the compaction point; `build_context` uses the
                // latest summary to keep what the model sees small, while the
                // transcript on screen (and on disk) stays complete.
                let at = replaced.min(self.chat_messages.len());
                if at < self.chat_start {
                    self.chat_start += 1;
                }
                self.chat_messages.insert(at, summary_msg);
                self.persist_history(agent_id);
                self.status = "Conversation compacted".into();
            }
            Message::TeammateReplied(result) => {
                self.chat_sending = false;
                self.working_agent = None;
                self.chat_activity = None;
                let Some(mut delegation) = self.delegation.take() else {
                    return Task::none();
                };
                let completion = match result {
                    Ok(completion) => completion,
                    Err(error) => {
                        // Never fail silently: hand the failure back to the lead
                        // so it tells the user instead of going quiet.
                        self.status = error.clone();
                        let name = self
                            .agent_config
                            .agent(delegation.teammate)
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| "The teammate".to_owned());
                        let lead = delegation.lead;
                        self.chat_messages.push(ChatMessage::now(
                            ChatRole::User,
                            format!(
                                "[teammate reply]\n({name} could not answer: {}. Tell the user \
                                 briefly; do not call {name} again for this request.)",
                                truncate_inline(&error, 200)
                            ),
                        ));
                        self.persist_history(lead);
                        return self.fire_completion(lead);
                    }
                };
                let mut reply = completion.content;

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
                    // Tool budget used up: ask once for a final answer from what
                    // it already has, instead of passing raw tool JSON upstream.
                    if delegation.tool_depth == TEAMMATE_TOOL_BUDGET + 1 {
                        delegation
                            .history
                            .push(ChatMessage::now(ChatRole::User, TEAMMATE_BUDGET_NOTE));
                        self.delegation = Some(delegation);
                        return self.fire_teammate();
                    }
                    // Whatever else, the lead only ever sees prose.
                    reply = prose_without_tool_call(&reply);
                }

                // Like the lead's own loop: a teammate that only announces a
                // lookup, or claims its tools are unavailable without trying,
                // is nudged once to actually call the tool.
                let promised = promised_tool_action(&reply);
                if (promised || claims_tools_unavailable(&reply))
                    && !exchange_had_tool_failure(&delegation.history)
                    && delegation.tool_depth < 6
                    && self
                        .agent_config
                        .agent(delegation.teammate)
                        .and_then(|agent| self.tools_prompt_for(agent))
                        .is_some()
                {
                    delegation
                        .history
                        .push(ChatMessage::now(ChatRole::Assistant, reply.clone()));
                    delegation.history.push(ChatMessage::now(
                        ChatRole::User,
                        if promised {
                            TOOL_ACTION_NUDGE
                        } else {
                            TOOLS_AVAILABLE_NUDGE
                        },
                    ));
                    delegation.tool_depth += 1;
                    self.delegation = Some(delegation);
                    let task = self.fire_teammate();
                    self.chat_activity = Some("Calling teammate…".to_owned());
                    return task;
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
            Message::NotificationShown(agent_id, title, body) => {
                self.chat_messages.push(ChatMessage {
                    role: ChatRole::System,
                    content: notification_record(&title, &body),
                    at: Some(chrono::Utc::now().timestamp()),
                    usage: None,
                });
                self.persist_history(agent_id);
                self.finish_working(agent_id);
                return self.follow_chat_if_pinned();
            }
            Message::ToolFinished(agent_id, result) => {
                // A successfully sent email leaves a collapsible record in the
                // chat (like GrokBot's "Sent email" card). It is a System turn,
                // so it is persisted but never sent back to the model.
                if let Some(sent) = self.sending_email.take()
                    && sent.agent_id == agent_id
                    && result.is_ok()
                {
                    self.chat_messages.push(ChatMessage {
                        role: ChatRole::System,
                        content: sent_email_record(&sent),
                        at: Some(chrono::Utc::now().timestamp()),
                        usage: None,
                    });
                }
                let mut summary = match result {
                    Ok(output) => output,
                    Err(error) => format!("Tool error: {error}"),
                };
                if let Some(id) = self.reading_before_reply.take() {
                    summary.push_str(&format!(
                        "\n\n(This is the full email you are replying to. Now write the reply as \
                         a send_email call with reply_to=\"{id}\", answering what it actually \
                         says — its questions, requests and tone.)"
                    ));
                }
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
            Message::DraftField(key, value) => {
                if let Some(pending) = self.visible_pending_mut() {
                    pending.call.args.insert(key.to_owned(), value);
                    pending.edited = true;
                }
            }
            Message::DraftBodyAction(action) => {
                let edit = action.is_edit();
                self.draft_body.perform(action);
                let text = self.draft_body.text();
                if edit && let Some(pending) = self.visible_pending_mut() {
                    // `text()` adds a trailing newline; keep the body as typed.
                    let body = text.strip_suffix('\n').unwrap_or(&text).to_owned();
                    pending.call.args.insert("body".to_owned(), body);
                    pending.edited = true;
                }
            }
            Message::ApproveTool => {
                if let Some(pending) = self.take_visible_pending() {
                    if pending.plugin_id == "schedule_routine" {
                        return self.save_routine_from(pending);
                    }
                    if pending.edited {
                        // Record what was actually sent so later turns see the
                        // user's final wording, not the model's first draft.
                        self.chat_messages.push(ChatMessage {
                            role: ChatRole::User,
                            content: draft_edit_note(&pending.call),
                            at: None,
                            usage: None,
                        });
                    }
                    self.sending_email =
                        (pending.call.tool == "send_email").then(|| pending.clone());
                    return self.execute_tool(pending);
                }
            }
            Message::RejectTool => {
                if let Some(pending) = self.take_visible_pending() {
                    self.chat_messages.push(ChatMessage {
                        role: ChatRole::User,
                        content: TOOL_DECLINED.to_owned(),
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
                self.chat_start = chat_page_start(&self.chat_messages, self.chat_messages.len());
                let _ = self.take_visible_pending();
                self.chat_activity = None;
                if let Some(agent) = self.chat_agent {
                    self.clear_chat_issue(agent);
                }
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
                self.chat_start = chat_page_start(&self.chat_messages, self.chat_messages.len());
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
                    // Mirror the text into the draft on every edit so the role is
                    // never lost if the panel closes or the agent switches before
                    // an explicit Save (the role lives in `agent_role`, a single
                    // shared editor that gets rebuilt on open).
                    editor.role = self.agent_role.text();
                    editor.dirty = true;
                }
            }
            Message::AgentEditorSelectProvider(option) => {
                let provider = if let Some(editor) = self.agent_editor.as_mut() {
                    editor.provider_id = Some(option.id);
                    editor.models.clear();
                    // Drop the old source's model so the refreshed list selects
                    // this source's first model instead of keeping a stale id.
                    editor.model.clear();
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
            Message::AgentPanelTab(tab) => {
                self.agent_tab = tab;
                self.observe_computer();
                if tab == AgentPanelTab::Files {
                    return self.load_agent_files();
                }
            }
            Message::AgentFilesLoaded(files) => self.agent_files = files,
            Message::OpenAgentFile(path) => {
                notiz_services::oauth::open_browser(&path.to_string_lossy());
            }
            Message::ToggleAgentComputer(on) => {
                let mut target = None;
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor
                        .enabled_plugins
                        .retain(|existing| existing != plugins::COMPUTER_ID);
                    if on {
                        editor.enabled_plugins.push(plugins::COMPUTER_ID.to_owned());
                    }
                    target = editor.id.map(|id| (id, editor.enabled_plugins.clone()));
                }
                // Enabling is immediate (no Save round-trip), like GrokBot: only
                // the plugin list is written; other unsaved edits stay a draft.
                if let Some((id, enabled)) = target
                    && let Some(agent) = self.agent_config.agents.iter_mut().find(|a| a.id == id)
                {
                    agent.enabled_plugins = enabled;
                    self.persist_agents();
                }
                self.observe_computer();
            }
            Message::ComputerExpand(expanded) => {
                self.computer.expanded = expanded;
                if !expanded {
                    self.computer.control = false;
                    self.observe_computer();
                }
            }
            Message::AgentEditorTogglePrivateComputer(enabled) => {
                if let Some(editor) = self.agent_editor.as_mut() {
                    editor.private_computer = enabled;
                    editor.dirty = true;
                }
            }
            Message::ComputerOpen => return self.start_computer(true),
            Message::ComputerStarted(session, result) if self.computer.session == session => {
                self.computer.starting = false;
                if let Err(error) = result {
                    self.computer.error = Some(error);
                }
            }
            Message::ComputerStop => {
                let Some(profile) = self.computer.profile.clone() else {
                    return Task::none();
                };
                self.computer.stopping = true;
                let session = self.computer.session;
                return Task::perform(
                    async move { notiz_services::computer::stop(&profile).await },
                    move |result| {
                        Message::ComputerStopped(session, result.map_err(|e| e.to_string()))
                    },
                );
            }
            Message::ComputerStopped(session, result) if self.computer.session == session => {
                self.computer.stopping = false;
                if let Err(error) = result {
                    self.computer.error = Some(error);
                }
            }
            Message::ComputerRetry => return self.start_computer(false),
            Message::ComputerStarted(..) | Message::ComputerStopped(..) => {}
            Message::ComputerEvent(session, event) => {
                if self.computer.session != session {
                    return Task::none();
                }
                use notiz_services::computer::ViewEvent;
                match event {
                    ViewEvent::Ready(tx) => {
                        self.computer.input = Some(tx);
                        self.computer.error = None;
                    }
                    ViewEvent::Frame(bytes) => {
                        // Decode + upload off-screen first; showing an undecoded
                        // handle draws nothing for a frame (the "flicker").
                        let size = jpeg_size(&bytes);
                        let handle = iced::widget::image::Handle::from_bytes(bytes);
                        self.computer.frame_pending = Some(handle.id());
                        let ready = handle.clone();
                        return iced::widget::image::allocate(handle).map(move |result| {
                            Message::ComputerFrameReady(ready.clone(), size, result.ok())
                        });
                    }
                    ViewEvent::Url(url) => {
                        // The start page is internal: keep the address bar empty.
                        let url = if notiz_services::computer::is_start_page(&url)
                            || notiz_services::computer::is_blank(&url)
                        {
                            String::new()
                        } else {
                            url
                        };
                        if self.computer.url_input == self.computer.url {
                            self.computer.url_input = url.clone();
                        }
                        self.computer.url = url;
                    }
                    ViewEvent::Standby => {
                        self.computer.control = false;
                        self.computer.input = None;
                        self.computer.frame = None;
                        self.computer.frame_allocation = None;
                        self.computer.frame_pending = None;
                        self.computer.url.clear();
                        self.computer.url_input.clear();
                    }
                    ViewEvent::Error(error) => {
                        self.computer.control = false;
                        self.computer.input = None;
                        self.computer.error = Some(error);
                    }
                }
            }
            Message::ComputerFrameReady(handle, size, allocation) => {
                // Drop stale frames (a newer one is already decoding) and
                // frames from a closed viewer.
                if self.computer.frame_pending == Some(handle.id())
                    && self.computer.profile.is_some()
                    && let Some(allocation) = allocation
                {
                    if let Some((w, h)) = size {
                        self.computer.frame_size = (w as f32, h as f32);
                    }
                    self.computer.frame = Some(handle);
                    self.computer.frame_allocation = Some(allocation);
                    self.computer.frame_pending = None;
                }
            }
            Message::ComputerToggleControl => {
                self.computer.control = !self.computer.control;
            }
            Message::ComputerUrlInput(value) => self.computer.url_input = value,
            Message::ComputerUrlSubmit => {
                let url = notiz_services::computer::normalize_url(&self.computer.url_input);
                self.computer.url_input = url.clone();
                self.computer
                    .send(notiz_services::computer::Input::Navigate(url));
            }
            Message::ComputerBack => self.computer.send(notiz_services::computer::Input::Back),
            Message::ComputerReload => self.computer.send(notiz_services::computer::Input::Reload),
            Message::ComputerCursor(x, y) => {
                self.computer.cursor = (x, y);
                if self.computer.control {
                    self.computer.send(notiz_services::computer::Input::Move {
                        x: f64::from(x),
                        y: f64::from(y),
                    });
                }
            }
            Message::ComputerPress | Message::ComputerRelease if self.computer.control => {
                let (x, y) = self.computer.cursor;
                let (x, y) = (f64::from(x), f64::from(y));
                self.computer
                    .send(if matches!(message, Message::ComputerPress) {
                        notiz_services::computer::Input::Press { x, y }
                    } else {
                        notiz_services::computer::Input::Release { x, y }
                    });
            }
            Message::ComputerPress | Message::ComputerRelease => {}
            Message::ComputerScroll(dy) if self.computer.control => {
                let (x, y) = self.computer.cursor;
                self.computer.send(notiz_services::computer::Input::Scroll {
                    x: f64::from(x),
                    y: f64::from(y),
                    dy: f64::from(dy),
                });
            }
            Message::ComputerScroll(_) => {}
            Message::ComputerText(value) if self.computer.control => {
                self.computer
                    .send(notiz_services::computer::Input::Text(value));
            }
            Message::ComputerKey(key) if self.computer.control => {
                self.computer
                    .send(notiz_services::computer::Input::Key(key));
            }
            Message::ComputerText(_) | Message::ComputerKey(_) => {}
            Message::ComputerPaste => return iced::clipboard::read().map(Message::ComputerPasted),
            Message::ComputerPasted(Some(value)) if self.computer.control => {
                self.computer
                    .send(notiz_services::computer::Input::Text(value));
            }
            Message::ComputerPasted(_) => {}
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
                self.pending_tools.remove(&id);
                let _ = self.agent_memory.forget(id);
                if self.chat_agent == Some(id) {
                    self.chat_agent = self.agent_config.agents.first().map(|agent| agent.id);
                    self.agent_config.selected_agent = self.chat_agent;
                    self.chat_messages = self
                        .chat_agent
                        .map(|id| self.agent_memory.load_history(id))
                        .unwrap_or_default();
                    self.chat_start =
                        chat_page_start(&self.chat_messages, self.chat_messages.len());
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
                // Closing: persist any unsaved draft before it slides away. The
                // editor itself is kept alive so the panel can animate out; the
                // tick drops it once the animated width reaches zero.
                self.commit_dirty_editor();
                self.observe_computer();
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
                        private_computer: false,
                    };
                    let id = agent.id;
                    self.agent_config.agents.push(agent);
                    self.chat_agent = Some(id);
                    self.agent_config.selected_agent = Some(id);
                    self.chat_messages.clear();
                    self.chat_start =
                        chat_page_start(&self.chat_messages, self.chat_messages.len());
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
            Message::UnloadSource(id) => {
                if let Some(provider) = self.agent_config.provider(id).cloned() {
                    let name = provider.name.clone();
                    self.status = format!("Unloading {name}…");
                    return Task::perform(
                        notiz_services::agents::unload_model(provider),
                        move |result| {
                            Message::SourceUnloaded(name.clone(), result.map_err(|e| e.to_string()))
                        },
                    );
                }
            }
            Message::SourceUnloaded(name, result) => {
                self.status = match result {
                    Ok(()) => format!("{name}: model unloaded, RAM freed"),
                    Err(error) => format!("{name}: unload failed — {error}"),
                };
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
                // Auto-fetch the voice model list the first time the tab opens.
                if tab == SettingsTab::Voice
                    && self.voice_models.options().is_empty()
                    && !self.voice_loading_models
                {
                    return self.update(Message::VoiceFetchModels);
                }
            }
            Message::DictationBaseUrl(value) => {
                self.agent_config.dictation.base_url = value;
                self.persist_agents();
            }
            Message::DictationModel(value) => {
                self.agent_config.dictation.model = value;
                self.persist_agents();
            }
            Message::DictationLoadToggle(on) => {
                self.agent_config.dictation.load_model = on;
                self.persist_agents();
            }
            Message::VoiceFetchModels => {
                self.voice_loading_models = true;
                let provider = notiz_services::agents::Provider {
                    id: Uuid::nil(),
                    name: "Voice".to_owned(),
                    base_url: self.agent_config.dictation.base_url.clone(),
                    credential: Credential::None,
                };
                return Task::perform(notiz_services::agents::list_models(provider), |result| {
                    Message::VoiceModelsFetched(result.map_err(|error| error.to_string()))
                });
            }
            Message::VoiceModelsFetched(result) => {
                self.voice_loading_models = false;
                match result {
                    Ok(models) => {
                        self.voice_models = combo_box::State::new(models);
                        self.status = "Models loaded".into();
                    }
                    Err(error) => self.status = error,
                }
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
                        self.plugin_api_key.remove(&id);
                        self.persist_agents();
                    }
                    Err(error) => self.status = format!("Sign-in failed: {error}"),
                }
            }
            Message::PluginApiKey(id, value) => {
                self.plugin_api_key.insert(id, value);
            }
            Message::ConnectApiKey(id) => {
                let key = self
                    .plugin_api_key
                    .get(&id)
                    .map(|k| k.trim().to_owned())
                    .unwrap_or_default();
                if key.is_empty() {
                    self.status = "Paste your ClickUp API key first.".to_owned();
                } else if self.connecting_plugin.as_deref() == Some(id.as_str()) {
                    // A validation is already in flight; ignore the double press.
                } else {
                    self.connecting_plugin = Some(id.clone());
                    self.status = "Validating API key…".to_owned();
                    let plugin_id = id.clone();
                    return Task::perform(
                        async move {
                            let label = notiz_services::clickup::validate_key(&key).await?;
                            let account = ConnectedAccount::new(label);
                            notiz_services::oauth::store_api_key(account.id, &key)?;
                            Ok::<ConnectedAccount, notiz_services::agents::AgentError>(account)
                        },
                        move |result| {
                            Message::PluginConnected(
                                plugin_id.clone(),
                                result.map_err(|error| error.to_string()),
                            )
                        },
                    );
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

    fn finish_working(&mut self, agent_id: Uuid) {
        if self.working_agent == Some(agent_id) {
            self.working_agent = None;
            self.chat_sending = false;
            self.chat_activity = None;
        }
    }

    fn clear_chat_issue(&mut self, agent_id: Uuid) {
        if self
            .chat_response_issue
            .as_ref()
            .is_some_and(|(owner, _)| *owner == agent_id)
        {
            self.chat_response_issue = None;
        }
    }

    /// Opens a requested message directly; list searches still let the model summarize.
    fn direct_email_lookup(&mut self, agent_id: Uuid, prompt: &str) -> Option<Task<Message>> {
        let (query, mode) = Self::direct_email_query(prompt)?;
        let agent = self.agent_config.agent(agent_id)?;
        if !agent
            .enabled_plugins
            .iter()
            .any(|plugin| plugin == plugins::GMAIL_ID)
        {
            return None;
        }
        let state = self.agent_config.plugin(plugins::GMAIL_ID)?;
        let spec = plugins::spec(plugins::GMAIL_ID)?;
        if !state.is_ready(&spec) || state.accounts.len() != 1 {
            return None;
        }
        let account = state.accounts.first()?;
        if mode == DirectEmailMode::LatestReply {
            let config = spec.oauth_config(state)?;
            let account_id = account.id;
            let account_label = account.label.clone();
            self.clear_chat_issue(agent_id);
            self.chat_sending = true;
            self.working_agent = Some(agent_id);
            self.chat_activity = Some("Consulting Gmail…".to_owned());
            self.chat_anim = 0;
            return Some(Task::perform(
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(60),
                        notiz_services::google::latest_email_reply(&config, account_id, &query),
                    )
                    .await
                    .map_err(|_| "Gmail lookup timed out.".to_owned())?
                    .map_err(|error| match error {
                        notiz_services::agents::AgentError::Api { status: 401, .. }
                        | notiz_services::agents::AgentError::Config(_) => {
                            "Gmail authorization failed. Reconnect the account in Settings."
                                .to_owned()
                        }
                        notiz_services::agents::AgentError::Api { status: 403, .. } => {
                            "Gmail denied permission to read this account (HTTP 403).".to_owned()
                        }
                        notiz_services::agents::AgentError::Api { status, .. } => {
                            format!("Gmail lookup failed (HTTP {status}).")
                        }
                        _ => "Gmail lookup could not complete. Check your connection and retry."
                            .to_owned(),
                    })
                },
                move |result| Message::GmailMessageLoaded(agent_id, account_label.clone(), result),
            ));
        }
        let call = notiz_services::agents::ToolCall {
            tool: "search_email".to_owned(),
            account: Some(account.label.clone()),
            args: [
                ("query".to_owned(), query),
                ("max".to_owned(), "5".to_owned()),
            ]
            .into_iter()
            .collect(),
        };
        self.clear_chat_issue(agent_id);
        self.chat_anim = 0;
        self.handle_tool_reply(agent_id, &call.to_json())
    }

    fn start_interactive_reply(&mut self, agent_id: Uuid) -> Task<Message> {
        let prompt = self
            .chat_messages
            .iter()
            .rev()
            .find(|message| message.role == ChatRole::User && !is_internal_message(message))
            .map(|message| message.content.clone());
        if let Some(prompt) = prompt {
            // A standalone greeting is not permission to resume a previous
            // task from history. Reply without exposing any tools to a model.
            if let Some(reply) = greeting_reply(&prompt) {
                self.clear_chat_issue(agent_id);
                self.typing = None;
                self.chat_messages
                    .push(ChatMessage::now(ChatRole::Assistant, reply));
                self.persist_history(agent_id);
                return self.follow_chat_if_pinned();
            }
            if let Some(card) = latest_email_followup_card(&self.chat_messages, &prompt) {
                self.clear_chat_issue(agent_id);
                self.typing = None;
                // Received email cards are expanded when absent from this set.
                self.expanded_handoffs.remove(&card);
                self.chat_start = self.chat_start.min(card);
                self.chat_messages.push(ChatMessage::now(
                    ChatRole::Assistant,
                    "A última resposta está no card acima.",
                ));
                self.persist_history(agent_id);
                return self.follow_chat_if_pinned();
            }
            if let Some(task) = self.direct_email_lookup(agent_id, &prompt) {
                return task;
            }
        }
        self.fire_completion(agent_id)
    }

    /// Only match standalone read requests. A first-word guess could silently
    /// turn a draft, a quoted message or a compound request into a mailbox read.
    fn direct_email_query(prompt: &str) -> Option<(String, DirectEmailMode)> {
        let prompt = prompt.trim();
        if prompt.len() > 200 || prompt.contains(['\n', '\r']) {
            return None;
        }
        let lower = prompt.trim_end_matches(['?', '.', '!']).to_lowercase();
        let lower = [", por favor", " por favor", ", please", " please"]
            .iter()
            .find_map(|suffix| lower.strip_suffix(suffix))
            .unwrap_or(&lower)
            .trim_end();
        let (request, date) = if let Some(request) = lower
            .strip_suffix(" hoje")
            .or_else(|| lower.strip_suffix(" today"))
        {
            (request, Some(chrono::Local::now().date_naive()))
        } else if let Some(request) = lower
            .strip_suffix(" ontem")
            .or_else(|| lower.strip_suffix(" yesterday"))
        {
            (request, chrono::Local::now().date_naive().pred_opt())
        } else {
            (lower, None)
        };
        let sender_after = |rest: &'_ str| {
            // Return the matched preposition, then strip it from the original slice.
            ["da ", "do ", "de ", "das ", "dos "]
                .into_iter()
                .find(|prefix| rest.starts_with(prefix))
        };
        let latest_sender = [
            "quero ver o último e-mail ",
            "quero ver o ultimo e-mail ",
            "quero ver o último email ",
            "quero ver o ultimo email ",
            "quero ver a última mensagem ",
            "quero ver a ultima mensagem ",
        ]
        .into_iter()
        .find_map(|prefix| {
            let rest = request.strip_prefix(prefix)?;
            rest.strip_prefix(sender_after(rest)?)
        })
        .or_else(|| request.strip_prefix("show me the latest email from "));
        let reply_sender = [
            "quero ver a resposta do último e-mail ",
            "quero ver a resposta do ultimo e-mail ",
            "quero ver a resposta do último email ",
            "quero ver a resposta do ultimo email ",
            "quero ver a resposta ",
            "mostre a última resposta ",
        ]
        .into_iter()
        .find_map(|prefix| {
            let rest = request.strip_prefix(prefix)?;
            rest.strip_prefix(sender_after(rest)?)
        })
        .or_else(|| request.strip_prefix("show me the latest reply from "));
        let (sender, mode) = if let Some(sender) = reply_sender.or(latest_sender) {
            (sender, DirectEmailMode::LatestReply)
        } else {
            let sender = [
                " me mandou mais algum email",
                " me mandou mais algum e-mail",
                " me mandou algum email",
                " me mandou algum e-mail",
            ]
            .iter()
            .find_map(|suffix| request.strip_suffix(suffix))
            .map(|name| {
                name.strip_prefix("a ")
                    .or_else(|| name.strip_prefix("o "))
                    .unwrap_or(name)
            })
            .or_else(|| {
                request
                    .strip_prefix("quais mensagens da ")
                    .and_then(|s| s.strip_suffix(" chegaram"))
            })
            .or_else(|| {
                [
                    "busque os emails de ",
                    "busque os e-mails de ",
                    "search for emails from ",
                ]
                .iter()
                .find_map(|prefix| request.strip_prefix(prefix))
            })?;
            (sender, DirectEmailMode::Search)
        };
        let sender = sender.trim();
        // Keep this a single Gmail sender operand, not an arbitrary query.
        if sender.is_empty()
            || sender.split_whitespace().count() > 3
            || !sender
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '@' | '.' | '_' | '+' | '-'))
            || sender.split_whitespace().any(|word| {
                matches!(
                    word,
                    "não" | "nao" | "not" | "ela" | "ele" | "they" | "she" | "he" | "e" | "and"
                )
            })
        {
            return None;
        }
        let mut query = format!("from:\"{sender}\" -in:sent");
        if let Some(date) = date {
            use chrono::TimeZone;
            let midnight = |day: chrono::NaiveDate| {
                chrono::Local
                    .from_local_datetime(&day.and_hms_opt(0, 0, 0)?)
                    .earliest()
                    .map(|at| at.timestamp())
            };
            let from = midnight(date)?;
            let to = midnight(date.succ_opt()?)?;
            query.push_str(&format!(" after:{from} before:{to}"));
        }
        Some((query, mode))
    }

    fn can_retry_chat(&self, agent_id: Uuid) -> bool {
        self.chat_agent == Some(agent_id)
            && self.working_agent.is_none()
            && self.queued_send.is_none()
            && self.visible_pending().is_none()
            && self
                .chat_response_issue
                .as_ref()
                .is_some_and(|(owner, issue)| {
                    *owner == agent_id
                        && matches!(
                            issue,
                            ChatResponseIssue::Interrupted {
                                retryable: true,
                                ..
                            }
                        )
                })
            && current_exchange_start(&self.chat_messages)
                .is_some_and(|start| self.chat_messages[start + 1..].is_empty())
            && !self.is_routine_run()
    }

    fn visible_chat_sending(&self) -> bool {
        self.chat_sending && self.working_agent == self.chat_agent
    }

    fn agent_is_working(&self, agent_id: Uuid) -> bool {
        // Both must agree: every path that finishes a run clears
        // `chat_sending`, so a stale `working_agent` can never stick.
        self.chat_sending && self.working_agent == Some(agent_id)
    }

    fn agent_activity_label(&self, agent_id: Uuid) -> Option<String> {
        if !self.agent_is_working(agent_id) {
            return None;
        }
        Some(
            self.chat_activity
                .clone()
                .unwrap_or_else(|| "Thinking…".to_owned()),
        )
    }

    /// A one-line preview of an agent's last reply, for the rail cards. If the
    /// agent's latest turn is a tool call, shows a friendly "Using <tool>…"
    /// instead of the raw JSON; otherwise strips markdown so the card shows
    /// clean prose, not raw syntax.
    fn agent_preview(&self, agent_id: Uuid) -> String {
        let history = self.agent_memory.load_history(agent_id);
        // If the most recent assistant turn is a tool call, surface the action —
        // but only while a run is live. A saved history can end on a tool call
        // that never finished (app closed mid-routine, request dropped); that
        // must not read as "still running" forever.
        if self.agent_is_working(agent_id)
            && let Some(last) = history.iter().rev().find(|m| m.role == ChatRole::Assistant)
            && let Some(call) = notiz_services::agents::parse_tool_call(&last.content)
        {
            return format!("Using {}…", call.tool.replace('_', " "));
        }
        history
            .into_iter()
            .rev()
            .find(|m| {
                m.role == ChatRole::Assistant
                    && !is_silent_reply(&m.content)
                    && notiz_services::agents::parse_tool_call(&m.content).is_none()
            })
            .map(|m| {
                // An alert card previews as its title line, marker stripped.
                match alert_content(&m) {
                    Some((_, title, _)) => plain_preview(&title),
                    None => plain_preview(&m.content),
                }
            })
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

    /// Marks the open conversation read when the user can actually see its
    /// newest message: Agents view, window focused, chat pinned to the bottom.
    /// Persists only when the marker moves, so most updates are a no-op.
    fn mark_open_chat_read(&mut self) {
        if self.app_view != AppView::Agents || !self.window_focused || !self.chat_at_bottom {
            return;
        }
        let Some(agent) = self.chat_agent else {
            return;
        };
        let Some(latest) = latest_reply_at(&self.chat_messages) else {
            return;
        };
        let read = self
            .agent_config
            .read_until
            .get(&agent)
            .copied()
            .unwrap_or(0);
        if latest > read {
            self.agent_config.read_until.insert(agent, latest);
            self.persist_agents();
        }
    }

    /// Whether `agent` has replies newer than its "read until" marker. The open
    /// chat uses the in-memory messages; other agents read their saved history.
    fn agent_unread(&self, agent: Uuid) -> bool {
        let latest = if self.chat_agent == Some(agent) {
            latest_reply_at(&self.chat_messages)
        } else {
            latest_reply_at(&self.agent_memory.load_history(agent))
        };
        let read = self
            .agent_config
            .read_until
            .get(&agent)
            .copied()
            .unwrap_or(0);
        latest.is_some_and(|at| at > read)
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

    /// Whether the latest real user turn (skipping injected `[tool …]` results)
    /// is a scheduled routine. Determines routine-only behaviour such as the
    /// `[NO_UPDATE]` silent reply.
    fn is_routine_run(&self) -> bool {
        self.chat_messages
            .iter()
            .rev()
            .find(|message| message.role == ChatRole::User && !message.content.starts_with("[tool"))
            .is_some_and(|message| message.content.starts_with("[routine:"))
    }

    /// Reset the bottom-anchored log on an intentional conversation change.
    fn land_chat_on_latest(&mut self) -> Task<Message> {
        self.chat_at_bottom = true;
        scroll_chat_to_bottom()
    }

    /// Scrolls the chat to the bottom only when the view is pinned there,
    /// so streaming deltas never yank a user who scrolled up to read.
    fn follow_chat_if_pinned(&self) -> Task<Message> {
        if self.chat_at_bottom {
            scroll_chat_to_bottom()
        } else {
            Task::none()
        }
    }

    /// Applies a finished assistant reply (from either a streaming or
    /// non-streaming completion): routes tool calls to approval/auto-run,
    /// `@teammate` handoffs to delegation, or otherwise appends the reply as a
    /// chat bubble. `typewriter` reveals the bubble char-by-char — on for
    /// non-streamed replies, off for streamed ones (already shown live).
    fn apply_completion(
        &mut self,
        responder: Uuid,
        completion: notiz_services::agents::Completion,
        typewriter: bool,
    ) -> Task<Message> {
        let reply = completion.content;
        let usage = completion.usage;
        // `[NO_UPDATE]` is a routine-only marker. Silently absorb it for a
        // scheduled run, but if the model emits it during a normal conversation
        // (it sometimes does, mislead by prior routine turns), never swallow the
        // turn — strip the marker and show whatever prose remains so the chat
        // doesn't appear to freeze.
        if is_silent_reply(&reply) {
            if self.is_routine_run() {
                // Keep the run in persisted history for deduplication/context, but
                // never render or expose the marker in the conversation.
                let mut message = ChatMessage::now(ChatRole::Assistant, "");
                message.usage = usage;
                self.chat_messages.push(message);
                self.persist_history(responder);
                return Task::none();
            }
            let shown = reply.replace("[NO_UPDATE]", "").trim().to_owned();
            if shown.is_empty() {
                let mut message = ChatMessage::now(ChatRole::Assistant, "");
                message.usage = usage;
                self.chat_messages.push(message);
                self.persist_history(responder);
                return Task::none();
            }
            let mut message = ChatMessage::now(ChatRole::Assistant, shown);
            message.usage = usage;
            self.chat_messages.push(message);
            self.persist_history(responder);
            return self.follow_chat_if_pinned();
        }
        // A tool call? Route reads to auto-run, writes to approval.
        if let Some(task) = self.handle_tool_reply(responder, &reply) {
            return task;
        }
        // Recover a missed read when the user asks for the full email and the
        // conversation identifies the message unambiguously.
        if !reply.trim_start().starts_with('@')
            && let Some(task) = self.retry_full_email_read(responder)
        {
            return task;
        }
        // A final reply can promise another step without emitting a tool call.
        // Retry once; if the model still only promises, say nothing is running.
        let promised_action = promised_tool_action(&reply);
        let claims_unavailable = claims_tools_unavailable(&reply);
        // A false "no access" right after the soft nudge gets one firm retry,
        // unless a tool really failed in this exchange.
        let second_chance = claims_unavailable
            && exchange_nudged_without_failure(&self.chat_messages)
            && !self.is_routine_run();
        if (promised_action || claims_unavailable)
            && (!exchange_had_tool_failure(&self.chat_messages) || second_chance)
            && (!promised_action || (!self.is_routine_run() && self.tool_depth < 6))
            && self
                .agent_config
                .agent(responder)
                .and_then(|agent| self.tools_prompt_for(agent))
                .is_some()
        {
            self.chat_messages.push(ChatMessage {
                role: ChatRole::User,
                content: if claims_unavailable {
                    TOOLS_AVAILABLE_NUDGE.to_owned()
                } else {
                    TOOL_ACTION_NUDGE.to_owned()
                },
                at: None,
                usage: None,
            });
            self.persist_history(responder);
            let task = self.fire_completion(responder);
            if promised_action && self.visible_chat_sending() {
                self.chat_activity = Some("Checking the next step…".to_owned());
            }
            return task;
        }
        // If this agent may delegate and its whole reply is a `@teammate …`
        // handoff, run that teammate and fold its answer back to this (lead)
        // agent — do NOT also show the raw `@teammate …` line as a chat bubble
        // (that caused the duplicate); the handoff chip stands in for it.
        let team = self.teammates_for(responder);
        if let Some((name, instruction)) = notiz_services::agents::parse_delegation(&reply, &team)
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
        if promised_action && !self.is_routine_run() {
            self.chat_response_issue = Some((responder, ChatResponseIssue::ActionNotRun));
        }
        let mut message = ChatMessage::now(ChatRole::Assistant, reply.clone());
        message.usage = usage;
        self.chat_messages.push(message);
        // Reveal the reply with a typewriter effect (ChatGPT-style), but skip
        // very short replies (laggy) and streamed ones (already shown live).
        let total = reply.chars().count();
        if typewriter && total > 12 {
            self.typing = Some(Typing {
                index: self.chat_messages.len() - 1,
                shown: 0.0,
                total,
            });
        }
        self.persist_history(responder);
        Task::batch([self.follow_chat_if_pinned(), self.maybe_compact(responder)])
    }

    /// Builds the full message list (system prompt + tools + transcript) and
    /// fires a completion for `agent_id`, setting the "thinking" state.
    fn fire_completion(&mut self, agent_id: Uuid) -> Task<Message> {
        let Some(agent) = self.agent_config.agent(agent_id).cloned() else {
            return Task::none();
        };
        self.clear_chat_issue(agent_id);
        self.chat_sending = true;
        self.working_agent = Some(agent_id);
        self.chat_activity = None;
        let Some(provider) = self.agent_config.provider(agent.provider_id).cloned() else {
            self.chat_response_issue = Some((
                agent_id,
                ChatResponseIssue::Interrupted {
                    detail: "No provider is configured for this agent.".to_owned(),
                    retryable: false,
                },
            ));
            self.working_agent = None;
            return Task::none();
        };
        let memory = if agent.memory_enabled {
            self.agent_memory.load_memory(agent_id)
        } else {
            String::new()
        };
        let team = self.teammates_for(agent_id);
        self.chat_sending = true;
        // Restart the chat clock so the thinking indicator fades in from zero.
        self.chat_anim = 0;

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
        // Tool results are injected as User turns; look past them to determine
        // whether this completion still belongs to a scheduled run.
        let routine_run = self.is_routine_run();
        // The model has no clock: without this it treats dates from old
        // messages as "today".
        let now = chrono::Local::now();
        messages.push(ChatMessage::now(
            ChatRole::System,
            format!(
                "Current local date and time: {} ({}). Resolve \"today\", \"tomorrow\" and \
                 weekdays from this, never from dates in earlier messages. If a tool fails, say \
                 so plainly and do not present older results from the chat history as current \
                 data.",
                now.format("%A, %Y-%m-%d %H:%M"),
                now.format("%:z")
            ),
        ));
        if routine_run {
            let title = routine_title(&self.chat_messages).unwrap_or_default();
            messages.push(ChatMessage::now(
                ChatRole::System,
                format!(
                    "This is one scheduled run of your routine \"{title}\": do the work now with \
                     your tools, and do not schedule it again. You see only the chat's latest \
                     messages and this routine's earlier results. When an earlier result already \
                     reported something, say only what changed rather than repeating it. If there \
                     are no new relevant findings or actions, reply with exactly [NO_UPDATE] and \
                     do not call notify. Never send an empty note, a placeholder, or a message \
                     saying there is nothing new. If a tool fails, report the failure honestly; \
                     do not treat it as an empty result."
                ),
            ));
        } else {
            // Interactive turn: invite (don't require) up to three short follow-up
            // questions on a final `Follow-ups:` line. The UI strips that line and
            // renders the items as tappable chips. [NO_UPDATE] is a routine-only
            // marker; forbid it here so a normal reply is never swallowed.
            messages.push(ChatMessage::now(
                ChatRole::System,
                "Never reply with [NO_UPDATE]; that marker is only for automated routines. Always \
                 answer the user directly. When it would genuinely help the user go deeper, you \
                 may end your reply with a single final line formatted exactly as `Follow-ups: \
                 question one | question two | question three` (up to three short, specific \
                 suggestions, separated by `|`). Omit the line entirely when no useful follow-up \
                 exists. Never mention this mechanism in your prose.",
            ));
        }
        if routine_run {
            let context = routine_context(&self.chat_messages);
            messages.extend(context_window(&context, &messages));
        } else {
            messages.extend(build_context(&self.chat_messages, &messages));
        }
        let model = agent.model.clone();
        // Reset any previous streaming state before a new reply begins.
        self.streaming = None;
        Task::run(
            notiz_services::agents::complete_stream(provider, model, messages),
            move |event| Message::ChatStream(agent_id, event),
        )
    }

    /// Starts a background compaction when the turns since the last summary have
    /// grown past [`COMPACT_CHAR_THRESHOLD`], keeping the last
    /// [`COMPACT_KEEP_EXCHANGES`] user exchanges verbatim. Returns `Task::none()` when no
    /// compaction is needed or one is already running. The summary is produced
    /// by the agent's own model/provider so it stays fully local when the agent
    /// is local.
    fn maybe_compact(&mut self, agent_id: Uuid) -> Task<Message> {
        if self.compacting {
            return Task::none();
        }
        // Count turns after the last stored summary.
        let start = self
            .chat_messages
            .iter()
            .rposition(is_summary)
            .map(|i| i + 1)
            .unwrap_or(0);
        let active = &self.chat_messages[start..];
        let size: usize = active.iter().map(|m| m.content.len()).sum();
        if size < COMPACT_CHAR_THRESHOLD {
            return Task::none();
        }
        let Some(agent) = self.agent_config.agent(agent_id).cloned() else {
            return Task::none();
        };
        let Some(provider) = self.agent_config.provider(agent.provider_id).cloned() else {
            return Task::none();
        };
        // Fold the turns since the previous summary up to (but excluding) the
        // recent tail. `replaced` is the absolute index where the new summary
        // divider is inserted (kept non-destructively alongside the raw turns).
        // The tail starts at a real user turn, never mid-turn: a fixed message
        // count could cut between the user's question and its tool calls, and
        // the model would then answer from the summary without the question.
        let Some(keep_from) = compaction_split(&self.chat_messages, start) else {
            return Task::none();
        };
        let to_summarize = &self.chat_messages[start..keep_from];
        let prior_summary = self
            .chat_messages
            .iter()
            .rposition(is_summary)
            .map(|i| summary_text(&self.chat_messages[i]))
            .unwrap_or_default();
        let transcript = render_transcript(to_summarize);
        let replaced = keep_from;

        self.compacting = true;
        let model = agent.model.clone();
        let mut user = String::new();
        if !prior_summary.is_empty() {
            user.push_str("Previous summary:\n");
            user.push_str(&prior_summary);
            user.push_str("\n\n");
        }
        user.push_str("Conversation to compress:\n");
        user.push_str(&transcript);
        let messages = vec![
            ChatMessage {
                role: ChatRole::System,
                content: SUMMARIZE_INSTRUCTION.to_owned(),
                at: None,
                usage: None,
            },
            ChatMessage {
                role: ChatRole::User,
                content: user,
                at: None,
                usage: None,
            },
        ];
        Task::perform(
            notiz_services::agents::complete(provider, model, messages),
            move |result| {
                Message::Compacted(
                    agent_id,
                    result
                        .map(|completion| (completion.content.trim().to_owned(), replaced))
                        .map_err(|error| error.to_string()),
                )
            },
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
        // The agent's existing routines, so the model updates one by reusing its
        // title instead of creating a duplicate.
        let routines: Vec<(String, String)> = self
            .agent_config
            .routines
            .iter()
            .filter(|r| r.agent_id == agent.id)
            .map(|r| (r.title.clone(), r.cadence_label()))
            .collect();
        notiz_services::agents::tools_prompt(&tools, &accounts, &routines)
    }

    /// Run at most one fallback Gmail read per interactive exchange. Reuse the
    /// account from the lookup, not the first account in a multi-account setup.
    fn retry_full_email_read(&mut self, agent_id: Uuid) -> Option<Task<Message>> {
        if self.is_routine_run() || self.tool_depth >= 6 {
            return None;
        }
        let start = current_exchange_start(&self.chat_messages)?;
        if !asks_for_full_email(&self.chat_messages[start].content)
            || current_exchange_has_read_email(&self.chat_messages)
        {
            return None;
        }
        let agent = self.agent_config.agent(agent_id)?;
        let state = self.agent_config.plugin(plugins::GMAIL_ID)?;
        if !agent
            .enabled_plugins
            .iter()
            .any(|id| id == plugins::GMAIL_ID)
            || !state.is_ready(&plugins::spec(plugins::GMAIL_ID)?)
        {
            return None;
        }
        let (id, label) = latest_email_for_full_read(&self.chat_messages, start)?;
        let account = match label {
            Some(label) => state
                .accounts
                .iter()
                .find(|account| account.label.eq_ignore_ascii_case(&label))?,
            None => match state.accounts.as_slice() {
                [account] => account,
                _ => return None,
            },
        };
        let call = notiz_services::agents::ToolCall {
            tool: "read_email".to_owned(),
            account: Some(account.label.clone()),
            args: [("id".to_owned(), id)].into_iter().collect(),
        };
        self.handle_tool_reply(agent_id, &call.to_json())
    }

    /// Inspects a model reply for a tool call. Returns a task when a tool is
    /// being run (read) or when an approval card is shown (write); `None` means
    /// the reply is ordinary prose to display.
    fn handle_tool_reply(&mut self, agent_id: Uuid, reply: &str) -> Option<Task<Message>> {
        let read_only = current_request_is_read_only_email(&self.chat_messages);
        let (call, recovered_email) =
            if let Some(call) = notiz_services::agents::parse_tool_call(reply) {
                (call, false)
            } else {
                // A displayed email may look exactly like a draft. Never turn
                // read-only prose into an approval card.
                if read_only {
                    return None;
                }
                let call = notiz_services::agents::parse_email_draft(reply)?;
                (call, true)
            };
        if call.tool == "send_email" && read_only {
            self.finish_working(agent_id);
            self.chat_messages.push(ChatMessage::now(
                ChatRole::Assistant,
                "No email was sent — this request only asked to read email.",
            ));
            self.persist_history(agent_id);
            return Some(self.follow_chat_if_pinned());
        }
        // Record the intent internally. A recovered prose draft is normalized to
        // JSON so the full prose is not duplicated above the approval card. A
        // routine run is silent until it has a result, so its lead-in is dropped.
        let bare_call = recovered_email || self.is_routine_run();
        let at = if bare_call {
            None
        } else {
            notiz_services::agents::tool_call_preamble(reply)
                .map(|_| chrono::Utc::now().timestamp())
        };
        self.chat_messages.push(ChatMessage {
            role: ChatRole::Assistant,
            content: if bare_call {
                call.to_json()
            } else {
                reply.to_owned()
            },
            at,
            usage: None,
        });
        self.persist_history(agent_id);

        // `notify` is a built-in, always-available read tool: it shows a desktop
        // notification badged with this agent's face, then continues the loop.
        if call.tool == "notify" {
            let title = {
                let t = call.arg("title");
                if t.is_empty() { call.arg("summary") } else { t }
            };
            let message = {
                let m = call.arg("message");
                if m.is_empty() { call.arg("body") } else { m }
            };
            let (name, icon, color) = self
                .agent_config
                .agent(agent_id)
                .map(|a| (a.name.clone(), a.icon.clone(), a.color.clone()))
                .unwrap_or_else(|| ("Agent".to_owned(), "0".to_owned(), String::new()));
            let summary = if title.is_empty() {
                name.clone()
            } else {
                title.to_owned()
            };
            let body = message.to_owned();
            self.tool_depth += 1;
            if self.tool_depth > 6 {
                self.chat_sending = false;
                return Some(Task::none());
            }
            let notify_summary = summary.clone();
            let notify_body = body.clone();
            return Some(Task::perform(
                async move {
                    notiz_services::notify::notify_agent(
                        &name,
                        &icon,
                        &color,
                        &notify_summary,
                        &notify_body,
                    )
                    .await
                },
                move |result| {
                    if result.is_ok() {
                        Message::NotificationShown(agent_id, summary.clone(), body.clone())
                    } else {
                        Message::ToolFinished(
                            agent_id,
                            result.map(|()| "Notification failed.".to_owned()),
                        )
                    }
                },
            ));
        }

        // `save_file` is built in: it writes into the agent's own Files folder
        // (shown in the drawer's Files tab), so it runs without approval.
        if call.tool == "save_file" {
            self.tool_depth += 1;
            if self.tool_depth > 6 {
                self.chat_sending = false;
                return Some(Task::none());
            }
            let name = call.arg("name").to_owned();
            let result = self
                .agent_memory
                .save_file(agent_id, &name, call.arg("content").as_bytes())
                .map(|path| {
                    format!(
                        "Saved {} to the user's Files tab.",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    )
                })
                .map_err(|error| error.to_string());
            let mut tasks = vec![Task::done(Message::ToolFinished(agent_id, result))];
            if self.agent_editor.as_ref().and_then(|editor| editor.id) == Some(agent_id) {
                tasks.push(self.load_agent_files());
            }
            return Some(Task::batch(tasks));
        }

        // `schedule_routine` is a built-in (not a plugin) write tool: it saves a
        // recurring prompt. Show the approval card and let ApproveTool persist it.
        if call.tool == "schedule_routine" {
            self.chat_sending = false;
            self.pending_tools.insert(
                agent_id,
                PendingTool {
                    agent_id,
                    plugin_id: "schedule_routine".to_owned(),
                    account_id: Uuid::nil(),
                    account_label: String::new(),
                    call,
                    edited: false,
                },
            );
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
        // The Computer is local too (a Docker browser), with the same gate.
        if spec.id == plugins::BRAIN_ID || spec.id == plugins::COMPUTER_ID {
            let pending = PendingTool {
                agent_id,
                plugin_id: spec.id.clone(),
                account_id: Uuid::nil(),
                account_label: String::new(),
                call,
                edited: false,
            };
            if write {
                // Brain writes skip the card only when the user explicitly said
                // so in this exchange ("salva sem confirmar", "no need to ask").
                if spec.id == plugins::BRAIN_ID
                    && current_exchange_start(&self.chat_messages)
                        .is_some_and(|i| skips_confirmation(&self.chat_messages[i].content))
                {
                    return Some(self.execute_tool(pending));
                }
                self.chat_sending = false;
                self.pending_tools.insert(agent_id, pending);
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
            edited: false,
        };
        let mut pending = pending;

        // Email replies, GrokBot-style: thread the reply under the original and
        // make sure the model has read that original in full before drafting.
        if spec.id == plugins::GMAIL_ID && pending.call.tool == "send_email" {
            if pending.call.arg("reply_to").trim().is_empty()
                && let Some(id) = infer_reply_to(
                    &self.chat_messages,
                    pending.call.arg("to"),
                    pending.call.arg("subject"),
                )
            {
                pending.call.args.insert("reply_to".to_owned(), id);
            }
            // A reply may leave to/subject empty: show the real defaults
            // (original sender, "Re: subject") so the card is complete.
            if let Some((from, subject)) =
                seen_email_by_id(&self.chat_messages, pending.call.arg("reply_to"))
            {
                if pending.call.arg("to").trim().is_empty() {
                    let address = from
                        .split_once('<')
                        .map(|(_, rest)| rest.trim_end_matches('>').trim().to_owned())
                        .unwrap_or_else(|| from.trim().to_owned());
                    pending.call.args.insert("to".to_owned(), address);
                }
                if pending.call.arg("subject").trim().is_empty() {
                    pending.call.args.insert(
                        "subject".to_owned(),
                        notiz_services::google::reply_subject(&subject),
                    );
                }
            }
            let reply_to = pending.call.arg("reply_to").trim().to_owned();
            if !reply_to.is_empty() && !read_in_exchange(&self.chat_messages, &reply_to) {
                // Replace the premature draft with a read of the original; the
                // model then drafts again from the full text (bounded by depth).
                self.tool_depth += 1;
                if self.tool_depth <= 6 {
                    if let Some(last) = self.chat_messages.last_mut()
                        && last.role == ChatRole::Assistant
                        && notiz_services::agents::parse_tool_call(&last.content).is_some()
                    {
                        last.content = format!(
                            "{{\"tool\":\"read_email\",\"args\":{{\"id\":\"{reply_to}\"}}}}"
                        );
                        last.at = None;
                    }
                    self.persist_history(agent_id);
                    pending.call = notiz_services::agents::ToolCall {
                        tool: "read_email".to_owned(),
                        account: pending.call.account.clone(),
                        args: [("id".to_owned(), reply_to.clone())].into_iter().collect(),
                    };
                    self.reading_before_reply = Some(reply_to);
                    return Some(self.execute_tool(pending));
                }
            }
        }

        if write {
            // Write tools wait for the user's Approve in the chat. Email drafts
            // load into the inline editor so the user can tweak them in place.
            self.chat_sending = false;
            // The draft editor loads these args once this agent's chat is shown.
            if Some(pending.agent_id) == self.chat_agent {
                self.draft_body = text_editor::Content::with_text(pending.call.arg("body"));
                self.draft_owner = Some(pending.agent_id);
            }
            self.pending_tools.insert(pending.agent_id, pending);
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
        let daily_hours = parse_daily_hours(pending.call.arg("daily_hours"));
        let every_minutes = pending
            .call
            .arg("every_minutes")
            .trim()
            .parse::<i64>()
            .unwrap_or(1440)
            .max(1);
        let now = chrono::Utc::now().timestamp();
        // Build a scratch routine so we can compute the first run from whichever
        // schedule (fixed times or interval) the model chose.
        let seed = notiz_services::agents::Routine {
            id: Uuid::new_v4(),
            agent_id: pending.agent_id,
            title: title.clone(),
            prompt: prompt.clone(),
            every_minutes,
            daily_hours: daily_hours.clone(),
            enabled: true,
            next_run: 0,
        };
        let first_run = seed.next_slot_after(now);
        let cadence = seed.cadence_label();
        // Upsert: if this agent already has a routine with the same title
        // (case-insensitive), update it in place so "change it to every 2 hours"
        // edits the existing routine instead of spawning a duplicate.
        let existing = self
            .agent_config
            .routines
            .iter_mut()
            .find(|r| r.agent_id == pending.agent_id && r.title.eq_ignore_ascii_case(&title));
        let updated = if let Some(routine) = existing {
            routine.prompt = prompt;
            routine.every_minutes = every_minutes;
            routine.daily_hours = daily_hours;
            routine.enabled = true;
            routine.next_run = first_run;
            true
        } else {
            self.agent_config.routines.push(seed);
            false
        };
        self.persist_agents();
        // Feed a confirmation back so the agent closes the loop in prose.
        let verb = if updated { "updated" } else { "saved" };
        self.chat_messages.push(ChatMessage {
            role: ChatRole::User,
            content: format!("[tool result]\nRoutine '{title}' {verb}; it runs {cadence}."),
            at: None,
            usage: None,
        });
        self.persist_history(pending.agent_id);
        self.fire_completion(pending.agent_id)
    }

    /// Checks all enabled routines and queues any whose time has come. Called on
    /// the periodic tick (the first tick right after launch catches up on runs
    /// missed while the app was closed). Each due routine runs once, however
    /// many slots it missed; the queue runs them one at a time.
    fn due_routines(&mut self) -> Task<Message> {
        let now = chrono::Utc::now().timestamp();
        let mut advanced = false;
        for routine in self
            .agent_config
            .routines
            .iter_mut()
            .filter(|r| r.enabled && r.next_run <= now)
        {
            // Older than one tick means it was due while Notiz was closed.
            let missed = (routine.next_run > 0
                && now - routine.next_run > MISSED_ROUTINE_GRACE_SECS)
                .then_some(routine.next_run);
            routine.advance_past(now);
            advanced = true;
            if !self.routine_queue.iter().any(|(id, _)| *id == routine.id) {
                self.routine_queue.push_back((routine.id, missed));
            }
        }
        if advanced {
            self.persist_agents();
        }
        if self.working_agent.is_some() {
            return Task::none();
        }
        match self.routine_queue.pop_front() {
            Some((id, missed)) => self.run_routine(id, missed),
            None => Task::none(),
        }
    }

    /// Runs a routine's saved prompt as if the user had sent it to the agent,
    /// in that agent's own transcript. `missed` is the slot it missed while the
    /// app was closed; the run is told so it covers the whole gap.
    fn run_routine(&mut self, id: Uuid, missed: Option<i64>) -> Task<Message> {
        let Some(routine) = self.agent_config.routines.iter().find(|r| r.id == id) else {
            return Task::none();
        };
        let agent_id = routine.agent_id;
        let mut prompt = routine.prompt.clone();
        let title = routine.title.clone();
        if self.agent_config.agent(agent_id).is_none() {
            return Task::none();
        }
        if self.working_agent.is_some() {
            // Busy: keep it for the next free tick instead of dropping it.
            self.routine_queue.push_front((id, missed));
            return Task::none();
        }
        if let Some(slot) = missed.and_then(|at| chrono::DateTime::from_timestamp(at, 0)) {
            let local = slot.with_timezone(&chrono::Local).format("%d/%m %H:%M");
            prompt.push_str(&format!(
                "\n\n(Catch-up run: this routine was due at {local} while Notiz was closed. \
                 Cover everything since then in this single run.)"
            ));
        }
        let start = move |app: &mut Self| {
            app.chat_messages.push(ChatMessage::now(
                ChatRole::User,
                format!("[routine: {title}]\n{prompt}"),
            ));
            app.tool_depth = 0;
            app.persist_history(agent_id);
            Task::batch([app.follow_chat_if_pinned(), app.fire_completion(agent_id)])
        };
        // A routine runs in its agent's own transcript; it never switches the
        // chat the user is reading.
        if self.chat_agent == Some(agent_id) {
            start(self)
        } else {
            self.in_transcript(agent_id, start)
        }
    }

    /// Executes a (read or already-approved write) tool and routes its result
    /// back into the conversation.
    fn execute_tool(&mut self, pending: PendingTool) -> Task<Message> {
        let agent_id = pending.agent_id;
        self.working_agent = Some(agent_id);
        // Brain tools act on the local vault — run them synchronously, refresh
        // the note tree when they change it, then continue the conversation.
        if pending.plugin_id == plugins::BRAIN_ID {
            let output = notiz_services::brain::run_tool(&self.services, &pending.call);
            let changed = matches!(
                pending.call.tool.as_str(),
                "create_note"
                    | "append_note"
                    | "edit_note"
                    | "replace_in_note"
                    | "set_tags"
                    | "move_note"
            );
            if changed && let Ok(snapshot) = self.services.refresh() {
                self.apply_snapshot(snapshot);
            }
            return Task::done(Message::ToolFinished(agent_id, Ok(output)));
        }
        // The tool wakes its profile independently of whether a preview is open.
        if pending.plugin_id == plugins::COMPUTER_ID {
            let Some(agent) = self.agent_config.agent(agent_id) else {
                return Task::none();
            };
            let profile = computer_profile(agent);
            self.chat_sending = true;
            self.chat_activity = Some(computer_activity(&pending.call));
            return Task::perform(
                async move { notiz_services::computer::run_tool(&profile, pending.call).await },
                move |result| {
                    Message::ToolFinished(agent_id, result.map_err(|error| error.to_string()))
                },
            );
        }
        // ClickUp authenticates with a stored API key (not OAuth): dispatch by
        // the connected account id, which keys the saved key.
        if pending.plugin_id == plugins::CLICKUP_ID {
            self.chat_sending = true;
            self.chat_activity = Some("Consulting ClickUp…".to_owned());
            return Task::perform(
                notiz_services::clickup::run_tool(pending.account_id, pending.call),
                move |result| {
                    Message::ToolFinished(agent_id, result.map_err(|error| error.to_string()))
                },
            );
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
        self.working_agent = Some(lead);
        self.chat_sending = true;
        self.chat_activity = Some("Calling teammate…".to_owned());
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
        self.working_agent = Some(delegation.lead);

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
        messages.extend(build_context(&delegation.history, &messages));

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
        if delegation.tool_depth > TEAMMATE_TOOL_BUDGET {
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
        if spec.id == plugins::COMPUTER_ID {
            let profile = computer_profile(&agent);
            let call = call.clone();
            self.chat_sending = true;
            self.chat_activity = Some(computer_activity(&call));
            return Some(Task::perform(
                async move { notiz_services::computer::run_tool(&profile, call).await },
                |result| Message::TeammateToolFinished(result.map_err(|error| error.to_string())),
            ));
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
        // Don't lose unsaved edits (e.g. the function/role) when the panel is
        // re-opened or the user switches agents: commit any dirty draft first.
        self.commit_dirty_editor();
        let editor = self.build_agent_editor(id);
        self.agent_role = text_editor::Content::with_text(&editor.role);
        self.model_options = combo_box::State::new(Vec::new());
        let provider = editor
            .provider_id
            .and_then(|id| self.agent_config.provider(id))
            .cloned();
        self.agent_editor = Some(editor);
        // Keep the chosen tab across agents (Computer falls back to Details
        // when this agent has it off); files are refreshed in the background.
        if self.agent_tab == AgentPanelTab::Computer && !self.agent_has_computer() {
            self.agent_tab = AgentPanelTab::Details;
        }
        self.agent_files.clear();
        let files = self.load_agent_files();
        self.observe_computer();
        let models = if let Some(provider) = provider {
            if let Some(ed) = self.agent_editor.as_mut() {
                ed.loading_models = true;
            }
            Task::perform(notiz_services::agents::list_models(provider), |result| {
                Message::AgentEditorModelsFetched(result.map_err(|error| error.to_string()))
            })
        } else {
            Task::none()
        };
        Task::batch([models, files])
    }

    /// Subscribe to the selected profile only while its preview is visible.
    /// This does not start Chromium: the stream waits for a tool or Start.
    fn observe_computer(&mut self) {
        let visible = self.app_view == AppView::Agents
            && (self.computer.expanded
                || (self.agent_config_open && self.agent_tab == AgentPanelTab::Computer));
        let profile = if visible && self.agent_has_computer() {
            self.agent_editor
                .as_ref()
                .and_then(|editor| editor.id)
                .and_then(|id| self.agent_config.agent(id))
                .map(computer_profile)
        } else {
            None
        };
        if self.computer.profile != profile {
            self.computer = ComputerView {
                profile,
                session: Uuid::new_v4(),
                ..ComputerView::default()
            };
        }
    }

    fn start_computer(&mut self, expand: bool) -> Task<Message> {
        let view = &mut self.computer;
        let Some(profile) = view.profile.clone() else {
            return Task::none();
        };
        if view.starting || view.stopping {
            return Task::none();
        }
        view.starting = true;
        view.error = None;
        view.session = Uuid::new_v4();
        view.expanded |= expand;
        let session = view.session;
        Task::perform(
            async move { notiz_services::computer::ensure_running(&profile).await },
            move |result| {
                Message::ComputerStarted(session, result.map(|_| ()).map_err(|e| e.to_string()))
            },
        )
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
                private_computer: agent.private_computer,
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
                private_computer: false,
                models: Vec::new(),
                loading_models: false,
                error: None,
                dirty: true,
            }
        }
    }

    /// Commits the current agent editor draft to the config if it has unsaved
    /// edits, then persists. Keeps the editor in place (so the panel can still
    /// animate out) — only mirrors its fields into the config and clears dirty.
    /// Used before the editor is replaced or dropped so an in-progress
    /// role/function (or any field) is never silently lost.
    /// Whether the agent open in the drawer has its Computer switched on.
    fn agent_has_computer(&self) -> bool {
        self.agent_editor.as_ref().is_some_and(|editor| {
            editor
                .enabled_plugins
                .iter()
                .any(|id| id == plugins::COMPUTER_ID)
        })
    }

    /// Reads the drawer agent's generated files off the UI thread.
    fn load_agent_files(&self) -> Task<Message> {
        let Some(id) = self.agent_editor.as_ref().and_then(|editor| editor.id) else {
            return Task::done(Message::AgentFilesLoaded(Vec::new()));
        };
        let store = self.agent_memory.clone();
        Task::perform(
            async move { store.list_files(id) },
            Message::AgentFilesLoaded,
        )
    }

    fn commit_dirty_editor(&mut self) {
        let should = self
            .agent_editor
            .as_ref()
            .is_some_and(|editor| editor.dirty && editor.id.is_some());
        if !should {
            return;
        }
        if let Some(editor) = self.agent_editor.as_mut() {
            editor.role = self.agent_role.text();
            editor.dirty = false;
        }
        // Clone the up-to-date draft to write back without consuming it.
        let snapshot = self.agent_editor.clone().unwrap();
        self.commit_agent_editor(snapshot);
        self.persist_agents();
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
                agent.private_computer = editor.private_computer;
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
                private_computer: editor.private_computer,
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
        .spacing(4)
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
                        text(shorten(vault_name, 28)).size(13).color(TEXT),
                        text(format!("{} notes · local", self.notes.len()))
                            .size(11)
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
            text(&self.vault_path).size(12),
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
        let row_layout = row![self.agents_rail(), self.chat_panel()]
            .width(Fill)
            .height(Fill);
        // Slide the config panel in/out as a rigid drawer: it keeps its full
        // AGENT_PANEL_WIDTH (text laid out once, never reflowing) and is pinned at
        // `window_width - agent_config_width`, so it translates in from the right
        // edge as one block — a plain slide, with no clip/wipe on the text.
        let row_with_gap = row_layout.push(Space::new().width(self.agent_config_width));
        let mut base = stack![row_with_gap].width(Fill).height(Fill);
        if self.agent_config_width > 1.0
            && self.chat_agent.is_some()
            && let Some(editor) = &self.agent_editor
        {
            // Add the drawer without changing the chat's widget tree.
            let drawer_x = self.view_width() - self.agent_config_width;
            let drawer = pin(container(self.agent_config_panel(editor))
                .width(AGENT_PANEL_WIDTH)
                .height(Fill))
            .x(drawer_x)
            .y(0.0);
            base = base.push(drawer);
        }
        // Keep the chat in the same base layer when the popup opens or closes;
        // wrapping it in a new stack would recreate iced's scrollable state.
        let base: Element<'_, Message> =
            if self.computer.expanded && self.computer.profile.is_some() {
                let backdrop =
                    mouse_area(container(Space::new()).width(Fill).height(Fill).style(|_| {
                        theme::panel(
                            Color::from_rgba(0.0, 0.0, 0.0, 0.55),
                            Color::TRANSPARENT,
                            0.0,
                        )
                    }))
                    .on_press(Message::ComputerExpand(false));
                let popup = container(self.computer_viewer())
                    .width(Fill)
                    .height(Fill)
                    .center_x(Fill)
                    .center_y(Fill)
                    .padding(iced::padding::top(36).bottom(36).left(48).right(48));
                base.push(backdrop).push(opaque(popup)).into()
            } else {
                base.into()
            };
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
        if let Some((id, _x, y)) = self.routine_menu {
            let backdrop = mouse_area(container(Space::new()).width(Fill).height(Fill))
                .on_press(Message::CloseOverlay)
                .on_right_press(Message::CloseOverlay);
            // Routines live in the right config panel, where the global cursor
            // reading is unreliable (it's captured by the panel). Anchor the menu
            // to the panel's left edge instead, using the cursor's Y (which is
            // correct) for the vertical position.
            const MENU_WIDTH: f32 = 190.0;
            let view_width = self.view_width();
            let panel_left = (view_width - self.agent_config_width).max(0.0);
            let x = (panel_left - MENU_WIDTH - 6.0).clamp(8.0, view_width - MENU_WIDTH - 8.0);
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
                        .size(12)
                        .color(DIM),
                )
                .padding(12)
                .width(Fill)
                .style(|_| theme::panel(SURFACE, BORDER, 12.0)),
            );
        }

        let primary_id = self.agent_config.primary().map(|a| a.id);

        // Lead agent: large centered face, like the reference. A small accent
        // dot bottom-right marks it as the lead (unread uses the top-right).
        if let Some(agent) = self.agent_config.primary() {
            let accent = agent_color(&agent.color);
            let selected = self.chat_agent == Some(agent.id);
            const HERO: f32 = 64.0;
            let face = agent_face::face(agent_face::seed_from(&agent.icon), accent, HERO);
            let badge = container(
                container(Space::new().width(12).height(12))
                    .width(16)
                    .height(16)
                    .style(move |_| theme::badge(theme::LEAD_DOT)),
            )
            .width(HERO)
            .height(HERO)
            .padding([1, 1])
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::alignment::Vertical::Bottom);
            let mut avatar = stack![container(face).width(HERO).height(HERO), badge];
            if self.agent_unread(agent.id) {
                avatar = avatar.push(
                    container(unread_dot(14.0))
                        .width(HERO)
                        .height(HERO)
                        .padding([1, 1])
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(iced::alignment::Vertical::Top),
                );
            }
            let mut hero_text = column![
                text(agent.name.clone())
                    .size(14)
                    .font(UI_FONT_MEDIUM)
                    .color(TEXT)
            ]
            .spacing(3)
            .width(Fill)
            .align_x(iced::Alignment::Center);
            if let Some(activity) = self.agent_activity_label(agent.id) {
                hero_text = hero_text.push(text(activity).size(12).color(INDIGO));
            }
            let hero = button(
                column![avatar, hero_text]
                    .spacing(8)
                    .width(Fill)
                    .align_x(iced::Alignment::Center),
            )
            .on_press(Message::SelectChatAgent(agent.id))
            .padding([14, 12])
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
                    text(team.name.clone()).size(13).color(TEXT).width(Fill),
                    text(format!("{}", members.len())).size(12).color(DIM),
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
                text("Settings").size(13).color(TEXT).width(Fill),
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
        let unread = self.agent_unread(agent.id);
        let accent = agent_color(&agent.color);
        let face = agent_face::face(agent_face::seed_from(&agent.icon), accent, 36.0);
        // Unread: a small accent dot on the face's top-right corner.
        let avatar: Element<'_, Message> = if unread {
            stack![
                container(face).width(36).height(36),
                container(unread_dot(11.0))
                    .width(36)
                    .height(36)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Top),
            ]
            .into()
        } else {
            container(face).width(36).height(36).into()
        };
        let preview = self.agent_preview(agent.id);
        let activity = self.agent_activity_label(agent.id);
        let mut titled = column![
            text(agent.name.clone())
                .size(14)
                .font(if unread { UI_FONT_BOLD } else { UI_FONT_MEDIUM })
                .color(TEXT)
                .wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(3)
        .width(Fill)
        .clip(true);
        if let Some(activity) = activity {
            titled = titled.push(
                row![
                    container(Space::new().width(6).height(6)).style(|_| theme::panel(
                        INDIGO,
                        Color::TRANSPARENT,
                        3.0
                    )),
                    text(activity).size(12).color(INDIGO),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            );
        } else if !preview.is_empty() {
            titled = titled.push(
                text(preview)
                    .size(13)
                    .line_height(1.25)
                    // Unread previews read brighter so they stand out.
                    .color(if unread { TEXT } else { MUTED })
                    .wrapping(iced::widget::text::Wrapping::None),
            );
        }
        let card = button(
            row![avatar, titled]
                .spacing(12)
                .align_y(iced::Alignment::Center),
        )
        .on_press(Message::SelectChatAgent(agent.id))
        .padding([9, 10])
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
        // The context-window fill and decoding speed are point-in-time values,
        // so take the most recent call that reported them (local backends do;
        // cloud ones don't).
        let mut context_used: Option<f32> = None;
        let mut tps: Option<f32> = None;
        for message in &self.chat_messages {
            if let Some(usage) = message.usage {
                prompt += usage.prompt_tokens as u64;
                completion += usage.completion_tokens as u64;
                cached += usage.cached_tokens as u64;
                if let Some(frac) = usage.context_used {
                    context_used = Some(frac);
                }
                if let Some(speed) = usage.decoding_tps {
                    tps = Some(speed);
                }
            }
        }
        let total = prompt + completion;
        if total == 0 {
            return Space::new().width(0).into();
        }
        // Left cluster: a hash glyph + the running total, the headline number.
        let mut badge_row = row![
            lucide_icon("\u{E097}").size(12).color(INDIGO),
            text(compact_count(total)).size(13).color(TEXT),
        ]
        .spacing(5)
        .align_y(iced::Alignment::Center);
        // Split the total into prompt (down into the model) and completion (up
        // out of it) so the shape of the conversation is legible at a glance.
        badge_row = badge_row.push(usage_divider());
        badge_row = badge_row.push(
            row![
                lucide_icon("\u{E04A}").size(11).color(DIM), // arrow-up (in)
                text(compact_count(prompt)).size(12).color(MUTED),
                lucide_icon("\u{E042}").size(11).color(DIM), // arrow-down (out)
                text(compact_count(completion)).size(12).color(MUTED),
            ]
            .spacing(3)
            .align_y(iced::Alignment::Center),
        );
        // A local model exposes how full its context window is; draw it as a
        // small meter plus the percentage, colored by headroom.
        if let Some(frac) = context_used {
            let frac = frac.clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u32;
            let color = if frac >= 0.9 {
                DANGER
            } else if frac >= 0.7 {
                INDIGO
            } else {
                SUCCESS
            };
            badge_row = badge_row.push(usage_divider());
            badge_row = badge_row.push(context_meter(frac, color));
            badge_row = badge_row.push(text(format!("{pct}%")).size(12).color(color));
        }
        // Local backends also report decoding speed; show it when present.
        if let Some(speed) = tps {
            badge_row = badge_row.push(usage_divider());
            badge_row = badge_row.push(text(format!("{speed:.0} tok/s")).size(12).color(SUCCESS));
        }
        let badge = container(badge_row)
            .padding([5, 10])
            .style(|_| theme::panel(SURFACE, BORDER, 9.0));
        let mut detail = format!(
            "Session usage · {} tokens\n{} in / {} out",
            total, prompt, completion
        );
        if cached > 0 {
            detail.push_str(&format!("\n{cached} in served from cache (discounted)"));
        }
        if let Some(frac) = context_used {
            detail.push_str(&format!(
                "\n{}% of the model's context window used",
                (frac * 100.0).round() as u32
            ));
        }
        if let Some(speed) = tps {
            detail.push_str(&format!("\n{speed:.1} tokens/second"));
        }
        tooltip(
            badge,
            container(text(detail).size(12).color(TEXT))
                .padding([6, 10])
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
        // The oldest loaded turn stays anchored while new messages arrive.
        // Count visible items rather than hidden tool traffic when paging back.
        let start = self.chat_start.min(self.chat_messages.len());
        let earlier = self.chat_messages[..start]
            .iter()
            .filter(|m| is_chat_item(m))
            .count();
        if earlier > 0 {
            log = log.push(
                container(
                    button(
                        row![
                            lucide_icon("\u{E040}").size(12).color(MUTED), // arrow-up
                            text(format!("Load earlier messages ({earlier})"))
                                .size(13)
                                .color(MUTED),
                        ]
                        .spacing(7)
                        .align_y(iced::Alignment::Center),
                    )
                    .on_press(Message::ChatRevealOlder)
                    .padding([6, 14])
                    .style(theme::ghost_button),
                )
                .center_x(Fill)
                .padding([4, 0]),
            );
        }
        let mut last_day: Option<String> = None;
        // Messages already folded into a "called by" chip are skipped.
        let mut folded_until = self
            .chat_messages
            .iter()
            .enumerate()
            .take(start)
            .rev()
            .find(|(_, m)| called_by(m).is_some())
            .map_or(0, |(i, _)| call_extent(&self.chat_messages, i).0);
        for (index, message) in self.chat_messages.iter().enumerate().skip(start) {
            if index < folded_until {
                continue;
            }
            // A handoff to a teammate renders as a centered, expandable chip
            // (not the raw "[handoff …]" text, and not a user bubble).
            if let Some(instruction) = handoff_instruction(message) {
                if !handoff_is_automatic(&self.chat_messages, index) {
                    log = log.push(self.handoff_chip(index, instruction));
                }
                folded_until = call_extent(&self.chat_messages, index).0;
                continue;
            }
            // In the teammate's own chat, a call from another agent is one
            // collapsed "called by <lead>" chip: the request, its tool turns and
            // the reply stay inside the call instead of spilling into the chat.
            if let Some((caller, instruction)) = called_by(message) {
                let (end, reply) = call_extent(&self.chat_messages, index);
                folded_until = end;
                log = log.push(self.called_by_chip(index, &caller, instruction, reply));
                continue;
            }
            if is_summary(message) {
                log = log.push(self.summary_chip(index, &summary_text(message)));
                continue;
            }
            if let Some((title, body)) = notification_fields(message) {
                if let Some(at) = message.at {
                    let day = format_chat_day(at);
                    if last_day.as_deref() != Some(day.as_str()) {
                        log = log.push(date_separator(day.clone()));
                        last_day = Some(day);
                    }
                }
                log = log.push(self.notification_card(title, body, message.at));
                continue;
            }
            if is_opened_email(message) {
                if let Some(fields) = index
                    .checked_sub(1)
                    .and_then(|previous| opened_email_fields(&self.chat_messages[previous]))
                {
                    log = log.push(self.email_record_card(index, fields, false));
                }
                continue;
            }
            if let Some(fields) = sent_email_fields(message) {
                log = log.push(self.email_record_card(index, fields, true));
                continue;
            }
            // An `[alert] …` reply renders as a highlighted agenda/alert card
            // instead of an ordinary prose bubble, so schedule changes stand out.
            if let Some((kind, title, body)) = alert_content(message) {
                if let Some(at) = message.at {
                    let day = format_chat_day(at);
                    if last_day.as_deref() != Some(day.as_str()) {
                        log = log.push(date_separator(day.clone()));
                        last_day = Some(day);
                    }
                }
                log = log.push(self.alert_card(kind, &title, &body, message.at));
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
            log = log.push(self.chat_bubble(index, message));
        }
        // An approval belongs to the agent that asked for it; never show it in
        // another agent's chat (it stays waiting for its owner).
        if let Some(pending) = self.visible_pending() {
            log = log.push(self.approval_card(pending));
        }
        // Suggested follow-ups: if the latest reply ended with a `Follow-ups:`
        // line, show its items as tappable chips under the conversation. Hidden
        // while a reply is in flight so they don't flicker mid-stream.
        if !self.visible_chat_sending()
            && let Some(last) = self
                .chat_messages
                .iter()
                .rev()
                .find(|m| !is_internal_message(m))
            && last.role == ChatRole::Assistant
        {
            let (_, suggestions) = split_followups(&last.content);
            if !suggestions.is_empty() {
                let mut chips = row![].spacing(8);
                for suggestion in suggestions {
                    chips = chips.push(
                        button(text(suggestion.clone()).size(13).color(TEXT))
                            .on_press(Message::UseSuggestion(suggestion))
                            .padding([8, 14])
                            .style(theme::ghost_button),
                    );
                }
                log = log.push(chips.wrap());
            }
        }
        // Center the conversation column with a comfortable max width.
        let centered_log = container(container(log).max_width(860.0).width(Fill))
            .center_x(Fill)
            .padding([8, 24]);

        let can_send = active.is_some() && !self.visible_chat_sending();
        // Multiline composer: wraps long prompts and grows up to ~8 lines, then
        // scrolls. Enter sends; Shift+Enter starts a new line.
        let input = text_editor(&self.chat_editor)
            .id(chat_input_id())
            .placeholder("Message the agent… (drop a text file to attach)")
            .on_action(Message::ChatEditorAction)
            .key_binding(move |press| chat_composer_binding(press, can_send))
            .padding([12, 18])
            .size(15)
            .max_height(196.0)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
            .style(theme::composer_editor);
        let mut send = button(lucide_icon("\u{E04A}").size(15)) // arrow-up (send)
            .padding([10, 14])
            .style(theme::primary_button);
        if can_send {
            send = send.on_press(Message::SendChat);
        }
        // Voice dictation: mic glyph normally, a "stop" dot while recording.
        let recording = self.dictation.is_some();
        let mic_glyph = if recording { "\u{E083}" } else { "\u{E118}" }; // circle-stop / mic
        let mic_color = if recording {
            DANGER
        } else if self.transcribing {
            MUTED
        } else {
            TEXT
        };
        let mut mic = button(lucide_icon(mic_glyph).size(15).color(mic_color))
            .padding([10, 13])
            .style(theme::ghost_icon_button);
        if !self.transcribing {
            mic = mic.on_press(Message::ToggleDictation);
        }
        // While recording, replace the text field with an animated level meter
        // so it's obvious the mic is live; otherwise show the normal input.
        let input_area: Element<'_, Message> = if recording {
            self.recording_indicator()
        } else if self.transcribing {
            container(
                row![
                    lucide_icon("\u{E097}").size(14).color(MUTED),
                    text("Transcribing…").size(15).color(MUTED),
                ]
                .spacing(9)
                .align_y(iced::Alignment::Center),
            )
            .padding([12, 18])
            .width(Fill)
            .style(theme::pill_input_container)
            .into()
        } else {
            input.into()
        };
        // Keep activity next to the composer, even during streamed prose or
        // while the user has scrolled up. A preamble isn't proof a tool ran.
        let mut composer_body = column![].spacing(4).width(Fill);
        if let Some(label) = self.chat_progress_label() {
            composer_body = composer_body.push(self.thinking_bubble(active, label));
        } else if let Some((agent, issue)) = self.chat_response_issue.as_ref()
            && self.chat_agent == Some(*agent)
        {
            let (label, color) = match issue {
                ChatResponseIssue::Interrupted { detail, .. } => {
                    let detail = if detail.is_empty() {
                        "The model stream stopped before the response was complete.".to_owned()
                    } else {
                        detail.clone()
                    };
                    (format!("Response interrupted: {detail}"), DANGER)
                }
                ChatResponseIssue::ActionNotRun => (
                    "The agent stopped without running the next action.".to_owned(),
                    MUTED,
                ),
            };
            let mut notice = row![text(label).size(13).color(color).width(Fill)]
                .spacing(10)
                .align_y(iced::Alignment::Center);
            if self.can_retry_chat(*agent) {
                notice = notice.push(
                    button(text("Retry").size(13))
                        .on_press(Message::RetryChat(*agent))
                        .padding([5, 10])
                        .style(theme::ghost_button),
                );
            }
            composer_body = composer_body.push(container(notice).padding([6, 2]));
        }
        let composer_body = composer_body.push(
            row![input_area, mic, send]
                .spacing(8)
                .align_y(iced::Alignment::End),
        );
        let composer = container(container(composer_body).max_width(860.0).width(Fill))
            .center_x(Fill)
            .padding([10, 24]);

        container(column![
            top_bar,
            scrollable(centered_log)
                .id(chat_scroll_id())
                .height(Fill)
                .anchor_bottom()
                .on_scroll(|viewport| Message::ChatScrolled(viewport.absolute_offset().y))
                .style(theme::scrollbar),
            composer
        ])
        .width(Fill)
        .height(Fill)
        .style(|_| theme::panel(BACKGROUND, Color::TRANSPARENT, 0.0))
        .into()
    }

    /// The agent computer popup: a slim browser chrome (back, reload, address
    /// bar, Take control, close) over the live, interactive page.
    fn computer_viewer(&self) -> Element<'_, Message> {
        let view = &self.computer;
        if view.profile.is_none() {
            return Space::new().height(0).into();
        }
        let chrome_button = |icon: &'static str, label: &'static str, action: Message| {
            tooltip(
                button(container(lucide_icon(icon).size(14).color(MUTED)).center(Fill))
                    .on_press(action)
                    .width(28)
                    .height(28)
                    .padding(0)
                    .style(theme::ghost_icon_button),
                container(text(label).size(12).color(TEXT))
                    .padding([4, 8])
                    .style(|_| theme::panel(SURFACE_ACTIVE, BORDER, 6.0)),
                tooltip::Position::Bottom,
            )
        };
        let address = text_input("Search or enter address", &view.url_input)
            .on_input(Message::ComputerUrlInput)
            .on_submit(Message::ComputerUrlSubmit)
            .padding([6, 12])
            .size(13)
            .style(theme::pill_input);
        let control_label = if view.control { "Done" } else { "Take control" };
        let control = button(
            row![
                lucide_icon("\u{E1D7}").size(13).color(if view.control {
                    BACKGROUND
                } else {
                    TEXT
                }),
                text(control_label)
                    .size(13)
                    .font(UI_FONT_MEDIUM)
                    .color(if view.control { BACKGROUND } else { TEXT }),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        )
        .on_press(Message::ComputerToggleControl)
        .padding([6, 12])
        .style(if view.control {
            theme::primary_button
        } else {
            theme::ghost_button
        });
        let chrome = row![
            chrome_button("\u{E048}", "Back", Message::ComputerBack),
            chrome_button("\u{E149}", "Reload", Message::ComputerReload),
            container(address).width(Fill),
            control,
            chrome_button(
                "\u{E11B}",
                "Close (keeps running)",
                Message::ComputerExpand(false)
            ),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);

        let (fw, fh) = if view.frame_size.0 > 0.0 {
            view.frame_size
        } else {
            (
                notiz_services::computer::VIEWPORT.0 as f32,
                notiz_services::computer::VIEWPORT.1 as f32,
            )
        };
        let screen: Element<'_, Message> = match (&view.frame, &view.error) {
            (_, Some(error)) => container(
                column![
                    text("The computer isn't reachable").size(14).color(TEXT),
                    text(error.clone()).size(12).color(DIM),
                    button(text("Retry").size(13))
                        .on_press(Message::ComputerRetry)
                        .padding([6, 14])
                        .style(theme::ghost_button),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center),
            )
            .center(Fill)
            .into(),
            (Some(frame), None) => {
                // Map the cursor from the letterboxed widget back to page
                // pixels: `responsive` gives the drawn size, the image is
                // `Contain`-fitted inside it.
                let frame = frame.clone();
                let control = view.control;
                responsive(move |size| {
                    let scale = (size.width / fw).min(size.height / fh).max(0.01);
                    let (dw, dh) = (fw * scale, fh * scale);
                    let pic = iced::widget::image(frame.clone())
                        .width(dw)
                        .height(dh)
                        .filter_method(iced::widget::image::FilterMethod::Linear);
                    let area = mouse_area(pic)
                        .on_move(move |p| Message::ComputerCursor(p.x / scale, p.y / scale))
                        .on_press(Message::ComputerPress)
                        .on_release(Message::ComputerRelease)
                        .on_scroll(|delta| {
                            Message::ComputerScroll(match delta {
                                mouse::ScrollDelta::Lines { y, .. } => -y * 100.0,
                                mouse::ScrollDelta::Pixels { y, .. } => -y,
                            })
                        })
                        .interaction(if control {
                            mouse::Interaction::Pointer
                        } else {
                            mouse::Interaction::Idle
                        });
                    container(area).center(Fill).into()
                })
                .into()
            }
            (None, None) => container(
                row![
                    lucide_icon("\u{E097}").size(14).color(MUTED),
                    text("Starting the computer…").size(13).color(MUTED),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            )
            .center(Fill)
            .into(),
        };
        let control = view.control;
        let screen = container(screen)
            .width(Fill)
            .height(Fill)
            .clip(true)
            .style(move |_| {
                theme::panel(Color::BLACK, if control { INDIGO } else { BORDER }, 10.0)
            });
        let hint: Element<'_, Message> = if view.control {
            text("You're in control — clicks and keys go to the browser. Ctrl+V pastes.")
                .size(12)
                .color(INDIGO)
                .into()
        } else {
            Space::new().height(0).into()
        };
        // A large popup card over the agents area (opened from the drawer).
        container(column![chrome, screen, hint].spacing(10))
            .padding(14)
            .max_width(1200.0)
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(SURFACE, BORDER, 16.0))
            .into()
    }

    /// A live recording meter shown in the composer while the mic is capturing:
    /// a row of bars whose heights ripple, plus a "Recording…" label. Driven by
    /// `chat_anim`, which ticks while `dictation.is_some()`.
    fn recording_indicator(&self) -> Element<'_, Message> {
        let phase = self.chat_anim as f32 * (std::f32::consts::TAU / 55.0);
        let mut bars = row![].spacing(3).align_y(iced::Alignment::Center);
        for i in 0..7 {
            let wave = (phase - i as f32 * 0.7).sin();
            // Map sine (-1..1) → bar height (6..20) so the meter "breathes".
            let height = 6.0 + (wave + 1.0) / 2.0 * 14.0;
            bars = bars.push(
                container(Space::new().width(3).height(height))
                    .style(|_| theme::panel(DANGER, Color::TRANSPARENT, 2.0)),
            );
        }
        let content = row![bars, text("Recording… tap to stop").size(14).color(MUTED)]
            .spacing(12)
            .align_y(iced::Alignment::Center);
        container(content)
            .padding([10, 18])
            .width(Fill)
            .style(theme::pill_input_container)
            .into()
    }

    /// A highlighted, left-accented card for an agent `[alert]` (agenda or
    /// schedule change). The amber tint alone marks it; it shows the title,
    /// optional detail lines, and an HH:MM caption.
    fn alert_card(
        &self,
        kind: AlertKind,
        title: &str,
        body: &str,
        at: Option<i64>,
    ) -> Element<'_, Message> {
        // Amber = changed, green = new, red = cancelled.
        let accent = match kind {
            AlertKind::Change => Color::from_rgb8(0xF5, 0xA6, 0x23),
            AlertKind::New => Color::from_rgb8(0x3D, 0xD6, 0x8C),
            AlertKind::Cancel => Color::from_rgb8(0xF2, 0x5C, 0x5C),
        };
        // The title is a single line: drop stray `**`/`#` markers.
        let mut inner = column![text(plain_preview(title)).size(14).color(TEXT)].spacing(5);
        if !body.is_empty() {
            // Render the details as Markdown (bold, lists, links, wikilinks),
            // exactly like an ordinary assistant bubble.
            let rendered = notiz_core::renderable_markdown(body);
            let document = selectable_preview::Document::parse(&rendered).view("");
            inner = inner.push(document.map(Message::MarkdownLinkClicked));
        }
        if let Some(at) = at {
            inner = inner.push(text(format_chat_time(at)).size(11).color(DIM));
        }
        // A thin accent bar on the left, then the padded content.
        let card = row![
            container(Space::new().width(3).height(Fill)).style(move |_| theme::panel(
                accent,
                Color::TRANSPARENT,
                2.0
            )),
            container(inner).padding([10, 14]).width(Fill),
        ];
        container(
            container(card)
                .max_width(740.0)
                .width(Fill)
                .style(move |_| {
                    theme::panel(
                        Color { a: 0.08, ..accent },
                        Color { a: 0.35, ..accent },
                        12.0,
                    )
                }),
        )
        .width(Fill)
        .into()
    }

    fn notification_card(&self, title: &str, body: &str, at: Option<i64>) -> Element<'_, Message> {
        let icon = lucide_icon("\u{E1AE}")
            .size(15)
            .color(Color::from_rgb8(0xF5, 0xA6, 0x23));
        let mut content = column![
            row![icon, text(plain_preview(title)).size(14).color(TEXT)]
                .spacing(8)
                .align_y(iced::Alignment::Center),
        ]
        .spacing(5);
        // Render the body as Markdown so lists, bold and links read like a
        // chat bubble; inline "1) … 2) …" enumerations become a real list.
        let rendered = notiz_core::renderable_markdown(&split_inline_enumeration(body));
        if !rendered.trim().is_empty() {
            let document = selectable_preview::Document::parse(&rendered).view("");
            content = content.push(document.map(Message::MarkdownLinkClicked));
        }
        if let Some(at) = at {
            content = content.push(text(format_chat_time(at)).size(11).color(DIM));
        }
        container(container(content).padding([10, 14]).width(Fill).style(|_| {
            theme::panel(
                Color::from_rgba8(0xF5, 0xA6, 0x23, 0.08),
                Color::from_rgba8(0xF5, 0xA6, 0x23, 0.35),
                12.0,
            )
        }))
        .max_width(740.0)
        .width(Fill)
        .into()
    }

    /// A sent email, GrokBot-style: a slim "Mail · Sent email · <to>" row that
    /// expands in place to the full message (subject, from, to, body) and
    /// collapses again on click. Reuses the chip expand state by log index.
    fn email_record_card<'a>(
        &'a self,
        index: usize,
        (from, to, subject, body): (&'a str, &'a str, &'a str, &'a str),
        sent: bool,
    ) -> Element<'a, Message> {
        let expanded = self.expanded_handoffs.contains(&index) == sent;
        let label = if sent {
            format!("Sent email · {to}")
        } else {
            "Received reply".to_owned()
        };
        let header = button(
            row![
                lucide_icon("\u{E33D}").size(15).color(MUTED), // mail
                text("Mail").size(14).font(UI_FONT_MEDIUM).color(TEXT),
                text(label)
                    .size(14)
                    .color(DIM)
                    .width(Fill)
                    .wrapping(iced::widget::text::Wrapping::None),
                lucide_icon(if expanded { "\u{E13A}" } else { "\u{E13C}" })
                    .size(13)
                    .color(DIM),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        )
        .on_press(Message::ToggleHandoff(index))
        .width(Fill)
        .padding([10, 14])
        .style(theme::ghost_button);

        let mut inner = column![header];
        if expanded {
            let divider = || {
                container(Space::new().height(1.0).width(Fill)).style(|_| container::Style {
                    background: Some(Background::Color(BORDER)),
                    ..container::Style::default()
                })
            };
            let field = |label: &'static str, value: &'a str| {
                row![
                    text(label).size(13).color(DIM).width(44.0),
                    text(value).size(13).color(TEXT).width(Fill),
                ]
                .spacing(4)
            };
            let body = iced_selection::text(body.to_owned())
                .size(14)
                .line_height(1.55)
                .style(|_: &iced::Theme| iced_selection::text::Style {
                    color: Some(TEXT),
                    selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
                });
            inner = inner.push(
                column![
                    text(subject.to_owned())
                        .size(16)
                        .font(UI_FONT_MEDIUM)
                        .color(TEXT),
                    field("From", from),
                    divider(),
                    field("To", to),
                    divider(),
                    body,
                ]
                .spacing(10)
                .padding(iced::Padding {
                    top: 2.0,
                    right: 18.0,
                    bottom: 16.0,
                    left: 18.0,
                }),
            );
        }
        container(
            container(inner)
                .max_width(740.0)
                .width(Fill)
                .style(|_| theme::panel(SURFACE, BORDER, 14.0)),
        )
        .width(Fill)
        .into()
    }

    /// A centered, collapsible "called by <lead>" chip standing in for a whole
    /// inbound call in the teammate's own chat. Collapsed it reads
    /// "Called by <lead> · <short request>"; expanded it shows the request and
    /// this agent's reply. `index` is the chat-log position (the toggle key).
    fn called_by_chip(
        &self,
        index: usize,
        caller: &str,
        instruction: String,
        reply: Option<String>,
    ) -> Element<'_, Message> {
        let expanded = self.expanded_handoffs.contains(&index);
        let caret = if expanded { "\u{E13A}" } else { "\u{E13C}" }; // chevron down/right
        let agent = self
            .agent_config
            .agents
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(caller));
        let mut header = row![lucide_icon("\u{E134}").size(13).color(INDIGO)] // phone-call
            .spacing(7)
            .align_y(iced::Alignment::Center);
        if let Some(a) = agent {
            header = header.push(agent_face::face(
                agent_face::seed_from(&a.icon),
                agent_color(&a.color),
                18.0,
            ));
        }
        header = header.push(text(format!("Called by {caller}")).size(13).color(TEXT));
        if !expanded {
            header = header.push(
                text(format!("· {}", truncate_inline(&instruction, 48)))
                    .size(13)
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
            let reply = reply.unwrap_or_else(|| "Working…".to_owned());
            inner = inner.push(
                container(
                    column![
                        text("Request").size(11).color(DIM),
                        text(instruction).size(13).color(TEXT),
                        Space::new().height(4),
                        text("Reply").size(11).color(DIM),
                        iced_selection::text(strip_emphasis(&reply))
                            .size(13)
                            .line_height(1.45)
                            .style(|_: &iced::Theme| iced_selection::text::Style {
                                color: Some(MUTED),
                                selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
                            }),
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
        ]
        .spacing(7)
        .align_y(iced::Alignment::Center);
        // The called agent's face, so it is clear who is on the call.
        if let Some(agent) = self
            .agent_config
            .agents
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(&teammate_name))
        {
            header = header.push(agent_face::face(
                agent_face::seed_from(&agent.icon),
                agent_color(&agent.color),
                18.0,
            ));
        }
        header = header.push(
            text(format!("Calling {teammate_name}"))
                .size(13)
                .color(TEXT),
        );
        if !expanded {
            header = header.push(
                text(format!("· {}", truncate_inline(&instruction, 48)))
                    .size(13)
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
                        text("Request").size(11).color(DIM),
                        text(instruction).size(13).color(TEXT),
                        Space::new().height(4),
                        text("Reply").size(11).color(DIM),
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

    /// A centered, collapsible chip marking where older turns were folded into a
    /// running summary by auto-compaction. Collapsed it reads "Conversation
    /// compacted"; expanded it shows the summary text. Reuses the handoff
    /// expand/collapse state keyed by chat-log position.
    fn summary_chip(&self, index: usize, summary: &str) -> Element<'_, Message> {
        let expanded = self.expanded_handoffs.contains(&index);
        let caret = if expanded { "\u{E13A}" } else { "\u{E13C}" }; // chevron down/right
        let header = row![
            lucide_icon("\u{E529}").size(12).color(DIM), // layers = folded turns
            text("Conversation compacted").size(12).color(MUTED),
            lucide_icon(caret).size(12).color(DIM),
        ]
        .spacing(7)
        .align_y(iced::Alignment::Center);

        let mut inner = column![
            button(header)
                .on_press(Message::ToggleHandoff(index))
                .padding([4, 10])
                .style(theme::ghost_button)
        ]
        .spacing(6)
        .align_x(iced::Alignment::Center);

        if expanded {
            inner = inner.push(
                container(text(summary.to_owned()).size(13).color(MUTED))
                    .padding([8, 12])
                    .max_width(560.0)
                    .style(|_| theme::panel(SURFACE, BORDER, 10.0)),
            );
        }

        container(inner).center_x(Fill).padding([2, 0]).into()
    }

    fn chat_bubble(&self, index: usize, message: &ChatMessage) -> Element<'_, Message> {
        let user = message.role == ChatRole::User;
        // A small HH:MM caption under each bubble, aligned to the bubble side.
        let time_caption = message
            .at
            .map(|at| text(format_chat_time(at)).size(11).color(DIM));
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
        // While this reply is being "typed" (latest assistant turn), reveal a
        // growing prefix as plain text with a caret, so partial Markdown doesn't
        // flicker as syntax. Once complete, fall through to the Markdown render.
        if let Some(typing) = self.typing.filter(|t| t.index == index) {
            let shown = (typing.shown as usize).min(typing.total);
            let partial: String = message.content.chars().take(shown).collect();
            let body = text(format!("{partial}▌")).size(15).color(TEXT);
            let bubble = container(body)
                .padding([11, 15])
                .width(Fill)
                .max_width(740.0)
                .style(move |_| theme::panel(SURFACE, BORDER, 14.0));
            return row![bubble, Space::new().width(Fill)].width(Fill).into();
        }
        // Agent replies are Markdown: render bold/links/lists/tables instead of
        // showing the raw syntax. Reuses the note preview's selectable renderer.
        // `[[wikilinks]]` the agent emits (e.g. Brain citations) are rewritten to
        // clickable `notiz://` links first, so a cited note opens on click.
        // The renderer lays out with width(Fill), so the bubble must have a
        // definite width (Fill capped by max_width) — otherwise Fill collapses
        // to the minimum inside a shrink container and the reply looks narrow.
        // Strip a trailing `Follow-ups:` line (rendered separately as chips) so
        // it never shows as raw text inside the reply. A tool-call turn shows
        // only the short lead-in the agent wrote before the JSON.
        let content = notiz_services::agents::tool_call_preamble(&message.content)
            .unwrap_or(&message.content);
        let (body_text, _) = split_followups(content);
        let rendered = notiz_core::renderable_markdown(body_text);
        let document = selectable_preview::Document::parse(&rendered).view("");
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
                container(text(format_usage(&usage)).size(12).color(TEXT))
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

    /// Only execution state drives the indicator; model prose is not activity.
    fn chat_progress_label(&self) -> Option<&str> {
        if !self.visible_chat_sending() {
            return None;
        }
        if let Some(activity) = &self.chat_activity {
            return Some(activity);
        }
        let writing = self.streaming.as_ref().is_some_and(|state| {
            state.bubble.is_some()
                && notiz_services::agents::visible_stream_text(&state.text).trim_end()
                    == state.text.trim_end()
        });
        Some(if writing { "Writing…" } else { "Thinking…" })
    }

    /// The agent face, slow pulsing dots, and the current activity label.
    /// No bubble background — it floats directly above the composer.
    fn thinking_bubble<'a>(
        &self,
        agent: Option<&'a Agent>,
        activity: &str,
    ) -> Element<'a, Message> {
        // Ease-in opacity from the reset chat clock: ~0→1 over the first ~18
        // frames (~0.3s at 60fps-equivalent), so the indicator appears gently.
        let fade = (self.chat_anim as f32 / 18.0).clamp(0.0, 1.0);
        let fade = fade * fade * (3.0 - 2.0 * fade); // smoothstep
        // Dots whose brightness pulses in a travelling wave, scaled by the
        // fade so they rise in with the rest. `chat_anim` ticks at ~120Hz.
        let phase = self.chat_anim as f32 * (std::f32::consts::TAU / 170.0);
        let mut dots = row![].spacing(5).align_y(iced::Alignment::Center);
        for i in 0..3 {
            // Offset each dot a third of the wave so the glow travels left→right.
            let wave = (phase - i as f32 * (std::f32::consts::TAU / 3.0)).sin();
            // Map sine (-1..1) to a gentle brightness band (0.3..0.85).
            let t = (wave + 1.0) / 2.0;
            let alpha = (0.3 + 0.55 * t) * fade;
            let color = Color { a: alpha, ..MUTED };
            dots = dots.push(text("●").size(11).color(color));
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
        inner = inner.push(shimmer_text(activity, self.chat_anim));
        // No panel background: the indicator floats in the conversation.
        let floating = container(inner).padding([6, 2]);
        row![floating, Space::new().width(Fill)].width(Fill).into()
    }

    /// An approval card for a pending write tool. Email sends get a rich "Mail"
    /// layout (header + recipient + body); other tools fall back to a labeled
    /// argument list. The real API call fires only when the user approves
    /// (see [`Message::ApproveTool`]).
    fn approval_card<'a>(&'a self, pending: &'a PendingTool) -> Element<'a, Message> {
        let body: Element<'a, Message> = if pending.call.tool == "send_email" {
            self.email_preview(pending)
        } else if pending.call.tool == "schedule_routine" {
            self.routine_preview(pending)
        } else if pending.plugin_id == plugins::BRAIN_ID {
            self.brain_write_preview(pending)
        } else {
            let title = match pending.call.tool.as_str() {
                "create_event" => "Create calendar event",
                "update_event" => "Update calendar event",
                "browser_submit" => "Confirm on the web",
                other => other,
            };
            let mut details = column![
                row![
                    lucide_icon("\u{E33D}").size(14).color(INDIGO),
                    text(title).size(14).color(TEXT),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            ]
            .spacing(6);
            if !pending.account_label.is_empty() {
                details = details.push(
                    text(format!("via {}", pending.account_label))
                        .size(12)
                        .color(DIM),
                );
            }
            for (key, value) in &pending.call.args {
                details = details.push(
                    row![
                        text(format!("{key}:")).size(13).color(MUTED).width(80.0),
                        text(value.clone()).size(13).color(TEXT).width(Fill),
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
        } else if pending.plugin_id == plugins::BRAIN_ID {
            "Save to Brain"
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
        // Brain writes carry note text: give them a wider, shorter card.
        let max_width = if pending.plugin_id == plugins::BRAIN_ID {
            760.0
        } else {
            560.0
        };
        let card = container(column![body, buttons].spacing(14))
            .padding(18)
            .max_width(max_width)
            .style(move |_| theme::panel(SURFACE, INDIGO, 14.0));
        row![card, Space::new().width(Fill)].width(Fill).into()
    }

    /// Approval preview for a Brain write: what happens, to which note/path,
    /// and a partial preview of the text (the full text is still what's saved).
    fn brain_write_preview<'a>(&self, pending: &'a PendingTool) -> Element<'a, Message> {
        let call = &pending.call;
        let existing = (call.tool != "create_note")
            .then(|| notiz_services::brain::target_note(&self.services, call))
            .flatten();
        let target = match &existing {
            Some((title, _)) => title.clone(),
            None => {
                let id = call.arg("id").trim();
                let title = call.arg("title").trim();
                let note = call.arg("note").trim();
                [title, note, id]
                    .into_iter()
                    .find(|v| !v.is_empty())
                    .unwrap_or("Untitled")
                    .to_owned()
            }
        };
        let (action, icon) = match call.tool.as_str() {
            "create_note" => ("Create note", "\u{E0C4}"),
            "append_note" => ("Append to note", "\u{E0C4}"),
            "edit_note" => ("Rewrite note", "\u{E1F9}"),
            "replace_in_note" => ("Edit note", "\u{E1F9}"),
            "set_tags" => ("Set tags", "\u{E35C}"),
            "move_note" => ("Move note", "\u{E0D9}"),
            other => (other, "\u{E33D}"),
        };
        let path = if call.tool == "create_note" {
            let folder = call.arg("folder").trim().trim_matches('/');
            let slug = notiz_core::slugify(&target);
            if folder.is_empty() {
                format!("{slug}.md")
            } else {
                format!("{folder}/{slug}.md")
            }
        } else if call.tool == "move_note" {
            let from = existing
                .map(|(_, path)| path)
                .unwrap_or_else(|| "note not found".to_owned());
            let folder = call.arg("folder").trim().trim_matches('/');
            let folder = if folder.is_empty() || folder.eq_ignore_ascii_case("root") {
                "root".to_owned()
            } else {
                format!("{folder}/")
            };
            format!("{from}  →  {folder}")
        } else {
            existing
                .map(|(_, path)| path)
                .unwrap_or_else(|| "note not found".to_owned())
        };
        let mut card = column![
            row![
                lucide_icon("\u{E3C6}").size(15).color(INDIGO),
                text("Brain").size(13).color(TEXT),
                text(format!("· {action}")).size(13).color(DIM),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            row![
                lucide_icon(icon).size(14).color(MUTED),
                text(target).size(16).color(TEXT),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            text(path).size(12).font(Font::MONOSPACE).color(DIM),
        ]
        .spacing(6);
        let tags = call.arg("tags").trim();
        if !tags.is_empty() {
            card = card.push(text(format!("Tags: {tags}")).size(12).color(MUTED));
        }
        let content = match call.tool.as_str() {
            "append_note" => call.arg("text"),
            "replace_in_note" => {
                let old = call.arg("old").trim();
                let new = call.arg("new").trim();
                card = card.push(
                    text(format!("− {}", truncate_inline(old, 160)))
                        .size(13)
                        .color(Color::from_rgb8(0xE5, 0x7A, 0x7A)),
                );
                card = card.push(
                    text(format!("+ {}", truncate_inline(new, 160)))
                        .size(13)
                        .color(Color::from_rgb8(0x7A, 0xC9, 0x8A)),
                );
                ""
            }
            _ => call.arg("body"),
        };
        if !content.trim().is_empty() {
            let (preview, more) = preview_lines(content, 12);
            let mut body = column![container(Space::new().height(1.0).width(Fill)).style(|_| {
                container::Style {
                    background: Some(Background::Color(BORDER)),
                    ..container::Style::default()
                }
            })]
            .spacing(8);
            body = body.push(
                iced_selection::text(preview)
                    .size(13)
                    .line_height(1.5)
                    .style(|_: &iced::Theme| iced_selection::text::Style {
                        color: Some(MUTED),
                        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
                    }),
            );
            if more > 0 {
                body = body.push(text(format!("… {more} more lines")).size(12).color(DIM));
            }
            card = card.push(body);
        }
        card.into()
    }

    /// The email draft laid out like a mail client, shown before sending.
    fn email_preview<'a>(&'a self, pending: &'a PendingTool) -> Element<'a, Message> {
        let arg = |key: &str| pending.call.arg(key);
        let divider = || {
            container(Space::new().height(1.0).width(Fill)).style(|_| container::Style {
                background: Some(Background::Color(BORDER)),
                ..container::Style::default()
            })
        };
        let is_reply = !arg("reply_to").trim().is_empty();
        let header = row![
            lucide_icon("\u{E33D}").size(15).color(MUTED),
            text("Mail").size(13).color(TEXT),
            text(if is_reply {
                "· Draft reply"
            } else {
                "· Draft email"
            })
            .size(13)
            .color(DIM),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        // Every field is editable in place (like GrokBot): it reads as plain
        // text and becomes an input on click. Send uses whatever is shown.
        let field = |label: &'static str, key: &'static str| {
            row![
                text(label).size(13).color(DIM).width(44.0),
                text_input("", arg(key))
                    .on_input(move |value| Message::DraftField(key, value))
                    .size(13)
                    .padding([3, 6])
                    .width(Fill)
                    .style(theme::draft_input),
            ]
            .spacing(4)
            .align_y(iced::Alignment::Center)
        };
        let subject = text_input("Subject", arg("subject"))
            .on_input(|value| Message::DraftField("subject", value))
            .size(16)
            .padding([3, 6])
            .width(Fill)
            .style(theme::draft_input);
        let body = text_editor(&self.draft_body)
            .on_action(Message::DraftBodyAction)
            .size(14)
            .line_height(1.55)
            .padding([4, 6])
            .style(theme::draft_editor);
        let mut card = column![
            header,
            subject,
            row![
                text("From").size(13).color(DIM).width(44.0),
                text(pending.account_label.clone())
                    .size(13)
                    .color(TEXT)
                    .width(Fill),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center),
            field("To", "to"),
            field("Cc", "cc"),
        ]
        .spacing(8);
        if is_reply {
            // The original being answered, so the user knows it's threaded.
            let original = seen_email_by_id(&self.chat_messages, arg("reply_to"))
                .map(|(from, subject)| format!("{} — {}", display_sender(&from), subject))
                .unwrap_or_else(|| "the original email".to_owned());
            card = card.push(
                row![
                    text("Reply").size(13).color(DIM).width(44.0),
                    text(original)
                        .size(13)
                        .color(MUTED)
                        .width(Fill)
                        .wrapping(iced::widget::text::Wrapping::None),
                ]
                .spacing(4)
                .padding([0, 6])
                .align_y(iced::Alignment::Center),
            );
        }
        card.push(divider()).push(body).into()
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
        let daily_hours = parse_daily_hours(pending.call.arg("daily_hours"));
        let every = pending
            .call
            .arg("every_minutes")
            .trim()
            .parse::<i64>()
            .unwrap_or(1440)
            .max(1);
        let cadence = if daily_hours.is_empty() {
            format!("Runs {}", humanize_cadence(every))
        } else {
            let times: Vec<String> = daily_hours.iter().map(|h| format!("{h:02}:00")).collect();
            format!("Runs daily at {}", times.join(", "))
        };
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
            text(cadence).size(13).color(DIM),
            body,
        ]
        .spacing(8)
        .into()
    }

    /// Right-hand config panel (connection + model) for the active agent,
    /// mirroring the notes inspector width.
    fn agent_config_panel<'a>(&'a self, editor: &'a AgentEditor) -> Element<'a, Message> {
        // Keep labels and controls readable at the default drawer width.
        let field = |label: &'static str, input: Element<'a, Message>| {
            column![text(label).size(13).color(MUTED), input].spacing(6)
        };
        // Grok-style sections: a small caps heading over its content, no boxes
        // around everything — whitespace does the grouping.
        let section =
            |title: &'static str, content: Element<'a, Message>| -> Element<'a, Message> {
                column![
                    text(title.to_uppercase())
                        .size(11)
                        .font(UI_FONT_MEDIUM)
                        .color(DIM),
                    content
                ]
                .spacing(10)
                .into()
            };
        let card = |content: Element<'a, Message>| -> Element<'a, Message> {
            container(content)
                .padding([12, 14])
                .width(Fill)
                .style(|_| theme::panel(theme::SURFACE_HOVER, BORDER, 12.0))
                .into()
        };
        let divider = || -> Element<'a, Message> {
            container(Space::new())
                .width(Fill)
                .height(1)
                .style(|_| theme::panel(BORDER, Color::TRANSPARENT, 0.0))
                .into()
        };
        let text_field = |value: &str, placeholder: &'static str, map: fn(String) -> AgentField| {
            text_input(placeholder, value)
                .on_input(move |value| Message::AgentEditorField(map(value)))
                .padding(10)
                .size(14)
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
            button(text("Add a source in Settings").size(14))
                .on_press(Message::OpenSettings)
                .padding([8, 12])
                .style(theme::ghost_button)
                .into()
        } else {
            pick_list(options, selected_option, Message::AgentEditorSelectProvider)
                .width(Fill)
                .padding(10)
                .text_size(14)
                .style(theme::pick_list)
                .menu_style(theme::pick_list_menu)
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
            .size(14)
            .input_style(theme::input)
            .menu_style(theme::pick_list_menu)
            .into()
        };

        // Identity header like GrokBot: the agent's face and name, centered,
        // with Close pinned top-right.
        let display_name = if editor.name.trim().is_empty() {
            "New agent".to_owned()
        } else {
            editor.name.trim().to_owned()
        };
        let close = row![
            Space::new().width(Fill),
            self.soft_icon_button("\u{E1B2}", "Close", Message::ToggleAgentConfig),
        ];
        let identity = column![
            agent_face::face(
                agent_face::seed_from(&editor.icon),
                agent_color(&editor.color),
                64.0
            ),
            text(display_name)
                .size(19)
                .font(UI_FONT_MEDIUM)
                .color(TEXT)
                .align_x(iced::alignment::Horizontal::Center),
        ]
        .spacing(10)
        .width(Fill)
        .align_x(iced::Alignment::Center);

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
            button(text(if editor.dirty { "Save" } else { "Saved" }).size(14))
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
            .size(14)
            .line_height(1.35)
            .height(120.0)
            .style(theme::text_editor);

        // A switch row: label + hint on the left, toggler on the right.
        let switch_row = |label: &'static str,
                          hint: &'static str,
                          on: bool,
                          toggle: fn(bool) -> Message|
         -> Element<'a, Message> {
            row![
                column![
                    text(label).size(14).color(TEXT),
                    text(hint).size(12).color(DIM),
                ]
                .spacing(2)
                .width(Fill),
                toggler(on).on_toggle(toggle).size(18),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center)
            .into()
        };

        let memory_card = card(
            column![
                text_field(
                    &editor.memory,
                    "Durable facts the agent should remember…",
                    AgentField::Memory
                ),
                switch_row(
                    "Remember conversations",
                    "Kept in the hidden vault",
                    editor.memory_enabled,
                    Message::AgentEditorToggleMemory,
                ),
                divider(),
                switch_row(
                    "Delegate to teammates",
                    "Can call other agents",
                    editor.can_delegate,
                    Message::AgentEditorToggleDelegate,
                ),
            ]
            .spacing(12)
            .into(),
        );

        // Details: who the agent is and what it does (name, routines, plugins,
        // team, look). Specs: how it thinks (source, model, instructions, memory).
        let mut body = column![section(
            "Name",
            text_field(&editor.name, "My assistant", AgentField::Name).into()
        )]
        .spacing(22);
        let specs = column![
            section(
                "Model",
                column![field("Source", source), field("Model", model_row.into())]
                    .spacing(12)
                    .into()
            ),
            section("Instructions", role_editor.into()),
            section("Memory", memory_card),
        ]
        .spacing(22);

        // Appearance: face style + accent color, editable per agent.
        let mut faces = row![].spacing(8);
        for seed in 0..agent_face::FACE_STYLES {
            let value = seed.to_string();
            let selected = agent_face::seed_from(&editor.icon) == seed;
            faces = faces.push(
                button(
                    container(agent_face::face(seed, agent_color(&editor.color), 40.0))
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
        .width(Fill)
        .padding(10)
        .text_size(14)
        .style(theme::pick_list)
        .menu_style(theme::pick_list_menu);
        let team_row = row![
            container(team_picker).width(Fill),
            button(text("Manage").size(14))
                .on_press(Message::SettingsTab(SettingsTab::Teams))
                .padding([9, 12])
                .style(theme::ghost_button),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let team_field = section("Team", team_row.into());

        // Per-agent plugin access: only plugins that are enabled + connected
        // globally can be granted here. A link jumps to the Plugins settings.
        let ready = self.agent_config.ready_plugins();
        let ready: Vec<String> = ready
            .into_iter()
            .filter(|id| id != plugins::COMPUTER_ID)
            .collect();
        let plugins_body: Element<'a, Message> = if ready.is_empty() {
            button(
                text("No plugins connected — open Plugins settings")
                    .size(13)
                    .color(MUTED),
            )
            .on_press(Message::SettingsTab(SettingsTab::Plugins))
            .padding([6, 8])
            .style(theme::ghost_button)
            .into()
        } else {
            // Click a tile (big icon + name) to grant/revoke — no checkbox.
            // A fixed 3-column grid: squeezing every plugin into one row made
            // the tiles too narrow, so names spilled past the tile borders.
            // Each tile has the same width and height; short rows are padded
            // with empty cells so columns stay aligned.
            const COLUMNS: usize = 3;
            let specs: Vec<_> = ready.iter().filter_map(|id| plugins::spec(id)).collect();
            let mut grid = column![].spacing(8);
            for chunk in specs.chunks(COLUMNS) {
                let mut tiles = row![].spacing(8);
                for spec in chunk {
                    let id = spec.id.clone();
                    let granted = editor.enabled_plugins.contains(&id);
                    let accent = if granted { plugin_brand(&id) } else { MUTED };
                    let tile = column![
                        plugin_glyph(&id, 24.0, accent),
                        text(spec.name.clone())
                            .size(13)
                            .wrapping(iced::widget::text::Wrapping::None)
                            .color(if granted { TEXT } else { MUTED }),
                    ]
                    .spacing(7)
                    .align_x(iced::Alignment::Center);
                    tiles = tiles.push(
                        button(container(tile).center(Fill).padding([10, 4]))
                            .width(Fill)
                            .height(76)
                            .padding(0)
                            .on_press(Message::ToggleAgentPlugin(id, !granted))
                            .style(move |theme, status| plugin_tile_button(theme, status, granted)),
                    );
                }
                for _ in chunk.len()..COLUMNS {
                    tiles = tiles.push(Space::new().width(Fill).height(76));
                }
                grid = grid.push(tiles);
            }
            grid.into()
        };
        let plugins_field = section("Plugins", plugins_body);

        // Scheduled routines: the agent creates these (with your approval); you
        // can pause or delete them here. Each runs its saved prompt on a timer.
        let routines_field: Option<Element<'a, Message>> = editor.id.map(|agent_id| {
            let routines = self.agent_config.routines_for(agent_id);
            let routines_body: Element<'a, Message> = if routines.is_empty() {
                text("No routines yet — ask this agent to schedule one.")
                    .size(13)
                    .color(DIM)
                    .into()
            } else {
                let mut list = column![].width(Fill);
                for routine in routines {
                    let id = routine.id;
                    let enabled = routine.enabled;
                    let info = column![
                        text(routine.title.clone())
                            .size(14)
                            .font(UI_FONT_MEDIUM)
                            .color(if enabled { TEXT } else { MUTED }),
                        text(routine_cadence_label(routine)).size(13).color(MUTED),
                    ]
                    .spacing(3)
                    .width(Fill);
                    let switch = toggler(enabled)
                        .on_toggle(move |_| Message::ToggleRoutine(id))
                        .size(18);
                    // Keep each row's context menu inside the shared card.
                    let row = row![info, switch]
                        .spacing(10)
                        .align_y(iced::Alignment::Center)
                        .padding([10, 12]);
                    list = list.push(mouse_area(row).on_right_press(Message::OpenRoutineMenu(id)));
                }
                container(list)
                    .style(|_| theme::panel(theme::SURFACE_HOVER, BORDER, 12.0))
                    .into()
            };
            section("Routines", routines_body)
        });

        // Section order: identity/behaviour first, then memory + routines (the
        // "brain"), then tools, team, and appearance (faces/color) last.
        if let Some(routines_field) = routines_field {
            body = body.push(routines_field);
        }
        body = body.push(plugins_field);
        body = body.push(team_field);
        body = body.push(section(
            "Appearance",
            column![face_field, color_field].spacing(12).into(),
        ));

        if let Some(error) = &editor.error {
            body = body.push(text(error.clone()).size(13).color(DANGER));
        }

        // GrokBot-style tabs under the identity: Details · Specs · Files · Computer.
        let tab = |label: &'static str, value: AgentPanelTab| {
            let active = self.agent_tab == value;
            button(
                text(label)
                    .size(14)
                    .font(if active { UI_FONT_MEDIUM } else { UI_FONT })
                    .color(if active { TEXT } else { MUTED }),
            )
            .on_press(Message::AgentPanelTab(value))
            .padding([6, 10])
            .style(move |_theme, status| {
                let hovered = matches!(status, button::Status::Hovered);
                button::Style {
                    background: (active || hovered).then_some(iced::Background::Color(if active {
                        SURFACE_ACTIVE
                    } else {
                        theme::SURFACE_HOVER
                    })),
                    text_color: if active { TEXT } else { MUTED },
                    border: iced::Border {
                        radius: 9.0.into(),
                        ..iced::Border::default()
                    },
                    ..button::Style::default()
                }
            })
        };
        let tabs = container(
            row![
                tab("Details", AgentPanelTab::Details),
                tab("Specs", AgentPanelTab::Specs),
                tab("Files", AgentPanelTab::Files),
                tab("Computer", AgentPanelTab::Computer),
            ]
            .spacing(4),
        )
        .center_x(Fill);

        let content: Element<'a, Message> = match self.agent_tab {
            AgentPanelTab::Details => body.into(),
            AgentPanelTab::Specs => specs.into(),
            AgentPanelTab::Files => self.agent_files_tab(editor),
            AgentPanelTab::Computer => self.agent_computer_tab(editor),
        };
        // Save/Delete belong to the editable forms (Details and Specs).
        let footer: Element<'a, Message> = if matches!(
            self.agent_tab,
            AgentPanelTab::Details | AgentPanelTab::Specs
        ) {
            actions.into()
        } else {
            Space::new().height(0).into()
        };

        container(
            column![
                close,
                container(identity).padding(iced::padding::bottom(4)),
                tabs,
                scrollable(container(content).padding(iced::padding::top(6).right(10).bottom(8)))
                    .width(Fill)
                    .height(Fill)
                    .style(theme::scrollbar),
                footer,
            ]
            .spacing(12)
            .padding(iced::padding::top(12).bottom(14).left(20).right(10)),
        )
        .width(AGENT_PANEL_WIDTH)
        .height(Fill)
        .style(|_| theme::panel(SIDEBAR, BORDER, 0.0))
        .into()
    }

    /// The drawer's Files tab: files this agent generated (`save_file`), newest
    /// first; click one to open it with the system app.
    fn agent_files_tab<'a>(&'a self, editor: &'a AgentEditor) -> Element<'a, Message> {
        if editor.id.is_none() {
            return text("Save the agent to give it a Files folder.")
                .size(13)
                .color(DIM)
                .into();
        }
        if self.agent_files.is_empty() {
            return container(
                column![
                    container(lucide_icon("\u{E247}").size(22).color(DIM))
                        .center(48)
                        .style(|_| theme::panel(theme::SURFACE_HOVER, BORDER, 14.0)),
                    text("No files yet").size(14).color(TEXT),
                    text("Files this agent creates for you show up here.")
                        .size(13)
                        .color(DIM)
                        .align_x(iced::alignment::Horizontal::Center),
                ]
                .spacing(10)
                .align_x(iced::Alignment::Center),
            )
            .center_x(Fill)
            .padding(iced::padding::top(40))
            .into();
        }
        let mut list = column![].spacing(2);
        for file in &self.agent_files {
            let when = file
                .modified
                .map(|at| format_chat_time(at.timestamp()))
                .unwrap_or_default();
            let meta = format!("{} · {when}", human_size(file.size));
            let row = row![
                container(lucide_icon(file_icon(&file.name)).size(15).color(MUTED))
                    .center(32)
                    .style(|_| theme::panel(theme::SURFACE_HOVER, Color::TRANSPARENT, 8.0)),
                column![
                    text(file.name.clone())
                        .size(14)
                        .color(TEXT)
                        .wrapping(iced::widget::text::Wrapping::None),
                    text(meta).size(12).color(DIM),
                ]
                .spacing(2)
                .width(Fill)
                .clip(true),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center);
            list = list.push(
                button(row)
                    .on_press(Message::OpenAgentFile(file.path.clone()))
                    .width(Fill)
                    .padding([8, 8])
                    .style(theme::ghost_button),
            );
        }
        list.into()
    }

    /// The drawer's Computer tab: an on/off switch, then a live thumbnail of
    /// the agent's browser that opens the interactive popup on click.
    fn agent_computer_tab<'a>(&'a self, editor: &'a AgentEditor) -> Element<'a, Message> {
        let enabled = self.agent_has_computer();
        let switch = row![
            column![
                text("Computer").size(15).font(UI_FONT_MEDIUM).color(TEXT),
                text("A browser this agent can drive. You can watch it and take control.")
                    .size(12)
                    .color(DIM),
            ]
            .spacing(3)
            .width(Fill),
            toggler(enabled)
                .on_toggle_maybe(
                    editor
                        .id
                        .map(|_| Message::ToggleAgentComputer as fn(bool) -> Message)
                )
                .size(20),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        if !enabled {
            let hint = if editor.id.is_some() {
                "Turn it on to let this agent browse the web, read pages and fill forms. \
                 Sign-ins are saved between restarts."
            } else {
                "Save the agent first, then turn on its Computer."
            };
            return column![switch, text(hint).size(13).color(MUTED)]
                .spacing(16)
                .into();
        }

        let view = &self.computer;
        let live = view.input.is_some();
        let (dot, status) = if view.stopping {
            (DIM, "Stopping…")
        } else if view.error.is_some() {
            (DANGER, "Offline")
        } else if live && view.frame.is_some() {
            (SUCCESS, "Live")
        } else if live || view.starting {
            (INDIGO, "Starting…")
        } else {
            (DIM, "Standby")
        };
        // A 16:10 thumbnail of the live page; click → full popup.
        let thumb_width = AGENT_PANEL_WIDTH - 30.0;
        let thumb_height = thumb_width * 10.0 / 16.0;
        let inner: Element<'a, Message> = match (&view.frame, &view.error) {
            (_, Some(_)) => container(
                column![
                    text("Can't reach the computer").size(13).color(TEXT),
                    button(text("Retry").size(13))
                        .on_press(Message::ComputerRetry)
                        .padding([5, 12])
                        .style(theme::ghost_button),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center),
            )
            .center(Fill)
            .into(),
            (Some(frame), None) => iced::widget::image(frame.clone())
                .width(Fill)
                .height(Fill)
                .content_fit(iced::ContentFit::Cover)
                .filter_method(iced::widget::image::FilterMethod::Linear)
                .into(),
            (None, None) => container(text(status).size(13).color(DIM))
                .center(Fill)
                .into(),
        };
        let expand_badge = container(
            row![
                lucide_icon("\u{E113}").size(12).color(TEXT),
                text("Open").size(12).color(TEXT),
            ]
            .spacing(5)
            .align_y(iced::Alignment::Center),
        )
        .padding([4, 9])
        .style(|_| {
            theme::panel(
                Color::from_rgba(0.0, 0.0, 0.0, 0.6),
                Color::TRANSPARENT,
                8.0,
            )
        });
        let screen = stack![
            inner,
            container(expand_badge)
                .width(Fill)
                .height(Fill)
                .align_right(Fill)
                .align_bottom(Fill)
                .padding(8),
        ];
        let thumbnail = mouse_area(
            container(screen)
                .width(thumb_width)
                .height(thumb_height)
                .clip(true)
                .style(|_| theme::panel(Color::BLACK, BORDER, 12.0)),
        )
        .on_press(if live {
            Message::ComputerExpand(true)
        } else {
            Message::ComputerOpen
        })
        .interaction(mouse::Interaction::Pointer);

        let page = if !live {
            String::new()
        } else if view.url.is_empty() {
            "Start page".to_owned()
        } else {
            view.url.clone()
        };
        let caption = row![
            container(Space::new())
                .width(7)
                .height(7)
                .style(move |_| theme::panel(dot, Color::TRANSPARENT, 4.0)),
            text(status).size(12).color(MUTED),
            text(page)
                .size(12)
                .color(DIM)
                .wrapping(iced::widget::text::Wrapping::None)
                .width(Fill),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .clip(true);

        let private = row![
            column![
                text("Private browser").size(14).color(TEXT),
                text("Own cookies and logins, not shared with other agents")
                    .size(12)
                    .color(DIM),
            ]
            .spacing(2)
            .width(Fill),
            toggler(editor.private_computer)
                .on_toggle(Message::AgentEditorTogglePrivateComputer)
                .size(18),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center);
        let stop = button(
            row![
                lucide_icon("\u{E140}").size(13).color(MUTED),
                text("Shut down browser").size(13).color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
        )
        .on_press(Message::ComputerStop)
        .padding([7, 12])
        .style(theme::ghost_button);

        column![
            switch,
            column![thumbnail, caption].spacing(8),
            container(private)
                .padding([12, 14])
                .width(Fill)
                .style(|_| theme::panel(theme::SURFACE_HOVER, BORDER, 12.0)),
            stop,
        ]
        .spacing(16)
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
        .size(13)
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
            list = list.push(text("No teams yet.").size(13).color(DIM));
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
                    .size(12)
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
                .menu_style(theme::pick_list_menu)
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
                        row![text("Lead").size(12).color(DIM).width(60), lead_picker]
                            .spacing(8)
                            .align_y(iced::Alignment::Center),
                        text(format!("Members: {member_names}"))
                            .size(12)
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
    /// Voice-dictation settings: a local OpenAI-compatible transcription server
    /// (Whisper via Lemonade). Edits persist immediately.
    fn voice_settings(&self) -> Element<'_, Message> {
        let dictation = &self.agent_config.dictation;
        let intro = text(
            "Voice dictation records your microphone and sends the audio to a \
             local transcription server (Whisper via Lemonade), then puts the \
             text in the chat composer. Audio stays on your machine as long as \
             the endpoint is local.",
        )
        .size(12)
        .color(MUTED);

        fn field<'a>(
            label: &'static str,
            hint: &'static str,
            input: Element<'a, Message>,
        ) -> Element<'a, Message> {
            column![
                text(label).size(12).color(DIM),
                input,
                text(hint).size(11).color(DIM),
            ]
            .spacing(4)
            .into()
        }

        let base_url = text_input("http://localhost:13305/api/v1", &dictation.base_url)
            .on_input(Message::DictationBaseUrl)
            .padding(10)
            .size(13)
            .style(theme::input);
        let model = combo_box(
            &self.voice_models,
            "Whisper-Large-v3-Turbo",
            Some(&dictation.model),
            Message::DictationModel,
        )
        .on_input(Message::DictationModel)
        .padding(10)
        .size(13.0)
        .input_style(theme::input)
        .menu_style(theme::pick_list_menu);
        let model_row = row![
            container(model).width(Fill),
            self.soft_icon_button(
                "\u{E145}",
                if self.voice_loading_models {
                    "Loading models…"
                } else {
                    "Refresh models"
                },
                Message::VoiceFetchModels,
            ),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let load_toggle = row![
            checkbox(dictation.load_model)
                .on_toggle(Message::DictationLoadToggle)
                .size(16),
            text("Load the model before transcribing (Lemonade)")
                .size(13)
                .color(MUTED),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        column![
            intro,
            field(
                "Endpoint",
                "Base URL including the /api/v1 or /v1 prefix.",
                base_url.into()
            ),
            field(
                "Model",
                "Pick from the server's models, or type one. Refresh to fetch \
                 the list.",
                model_row.into()
            ),
            load_toggle,
        ]
        .spacing(14)
        .into()
    }

    /// OpenAI-compatible endpoint with a base URL and an API key (from an env
    /// var like `OPENAI_API_KEY`, or pasted inline). Agents then pick a source.
    fn settings_sheet<'a>(&'a self) -> Element<'a, Message> {
        let header = row![
            lucide_icon("\u{E09D}").size(16).color(TEXT),
            text("Settings")
                .size(15)
                .font(UI_FONT_MEDIUM)
                .color(TEXT)
                .width(Fill),
            self.soft_icon_button("\u{E1B2}", "Close", Message::CloseSettings),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let tab = |label: &'static str, which: SettingsTab| {
            let active = self.settings_tab == which;
            button(text(label).size(13))
                .on_press(Message::SettingsTab(which))
                .padding([7, 14])
                .style(move |_theme, _status| theme::segment_button(active))
        };
        let tabs = row![
            tab("Sources", SettingsTab::Sources),
            tab("Plugins", SettingsTab::Plugins),
            tab("Voice", SettingsTab::Voice),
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

        if self.settings_tab == SettingsTab::Voice {
            body = body.push(self.voice_settings());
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
        .size(13)
        .color(MUTED);

        let mut list = column![].spacing(8);
        if self.agent_config.providers.is_empty() {
            list = list.push(text("No sources yet.").size(13).color(DIM));
        }
        for provider in &self.agent_config.providers {
            let key_label = match &provider.credential {
                Credential::Env { var } => format!("env: {var}"),
                Credential::Inline { .. } => "inline key".to_owned(),
                Credential::None => "no key".to_owned(),
            };
            let mut actions = row![].spacing(8).align_y(iced::Alignment::Center);
            // Local servers keep a model resident in RAM; offer to unload it.
            if provider.is_local() {
                actions = actions.push(self.soft_icon_button(
                    "\u{E140}",
                    "Unload local model (free RAM)",
                    Message::UnloadSource(provider.id),
                ));
            }
            actions = actions.push(self.soft_icon_button(
                "\u{E1C6}",
                "Edit source",
                Message::EditSource(provider.id),
            ));
            actions = actions.push(self.soft_icon_button(
                "\u{E18E}",
                "Delete source",
                Message::DeleteSource(provider.id),
            ));
            list = list.push(
                container(
                    row![
                        column![
                            text(provider.name.clone())
                                .size(14)
                                .font(UI_FONT_MEDIUM)
                                .color(TEXT),
                            text(provider.base_url.clone()).size(12).color(DIM),
                            text(key_label).size(11).color(DIM),
                        ]
                        .spacing(2)
                        .width(Fill),
                        actions,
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
                column![text(label).size(12).color(DIM), input].spacing(5)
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
                text("Key from environment variable").size(13).color(MUTED),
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
                    button(text("Cancel").size(13))
                        .on_press(Message::CancelSource)
                        .padding([8, 14])
                        .style(theme::ghost_button),
                    button(text("Save source").size(13))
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
                        text("Add source").size(13)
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
        .size(13)
        .color(MUTED);

        let mut list = column![].spacing(10);
        for spec in plugins::builtin() {
            // The Computer is switched on per agent (drawer tab), not here.
            if spec.id == plugins::COMPUTER_ID {
                continue;
            }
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
                    text(spec.description.clone()).size(12).color(DIM),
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
                            text(account.label.clone()).size(13).color(TEXT).width(Fill),
                            button(text("Disconnect").size(12))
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
                        text(connect_label).size(13)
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
                        .size(11)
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

            if enabled && spec.needs_api_key() {
                let draft = self.plugin_api_key.get(&id).cloned().unwrap_or_default();
                let key_input = text_input("API key", &draft)
                    .on_input({
                        let id = id.clone();
                        move |value| Message::PluginApiKey(id.clone(), value)
                    })
                    .secure(true)
                    .padding(9)
                    .size(12)
                    .style(theme::input);

                // Connected accounts, each removable.
                let mut accounts = column![].spacing(6);
                for account in &state.accounts {
                    let pid = id.clone();
                    let aid = account.id;
                    accounts = accounts.push(
                        row![
                            lucide_icon("\u{E124}").size(12).color(SUCCESS),
                            text(account.label.clone()).size(13).color(TEXT).width(Fill),
                            button(text("Disconnect").size(12))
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
                    "Validating…"
                } else if state.is_connected() {
                    "Replace API key"
                } else {
                    "Connect"
                };
                let mut connect_button = button(
                    row![
                        lucide_icon("\u{E081}").size(12),
                        text(connect_label).size(13)
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                )
                .padding([7, 14])
                .style(theme::primary_button);
                if !connecting && !draft.trim().is_empty() {
                    connect_button = connect_button.on_press(Message::ConnectApiKey(id.clone()));
                }
                let connect = row![
                    text("Create a personal token in ClickUp → Settings → Apps.")
                        .size(11)
                        .color(DIM)
                        .width(Fill),
                    connect_button,
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center);

                card = card.push(key_input);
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
            let selected = agent_face::seed_from(&draft.icon) == seed;
            icons = icons.push(
                button(
                    container(agent_face::face(seed, agent_color(&draft.color), 40.0))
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
        .style(theme::pick_list)
        .menu_style(theme::pick_list_menu);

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
            column![text("Icon").size(12).color(DIM), icons].spacing(6),
            column![text("Color").size(12).color(DIM), colors].spacing(6),
            column![text("Team").size(12).color(DIM), team_picker].spacing(6),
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
                .style(theme::ghost_icon_button),
            text(label).size(12),
            tooltip::Position::Right,
        )
        .into()
    }

    /// Segmented Notes/Agents switch shown at the top of the sidebar.
    /// The inactive Agents/Notes segment drops its word on a narrow sidebar so
    /// the header (toggle + command, new and collapse buttons) always fits.
    fn toggle_label(&self, active: bool) -> bool {
        active || self.sidebar_width >= 340.0
    }

    fn view_toggle(&self) -> Element<'_, Message> {
        let notes = {
            let active = self.app_view == AppView::Notes;
            let mut label =
                row![
                    lucide_icon("\u{E0CC}")
                        .size(14)
                        .color(if active { TEXT } else { MUTED })
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center);
            if self.toggle_label(active) {
                label = label.push(text("Notes").size(13));
            }
            button(label)
                .on_press(Message::SetAppView(AppView::Notes))
                .padding([5, 10])
                .style(move |_theme, status| theme::view_segment(active, status))
        };
        let active = self.app_view == AppView::Agents;
        // The Agents tab wears the lead agent's face (in its own colour, on a
        // neutral chip so it never blends in), so the toggle shows who is in
        // charge.
        let agents_icon: Element<'_, Message> = match self.agent_config.primary() {
            Some(agent) => container(agent_face::face(
                agent_face::seed_from(&agent.icon),
                agent_color(&agent.color),
                18.0,
            ))
            .width(18)
            .height(18)
            .into(),
            None => lucide_icon("\u{E125}")
                .size(14)
                .color(if active { TEXT } else { MUTED })
                .into(),
        };
        // While in Notes, a dot on the Agents tab flags unread agent replies.
        let any_unread = !active
            && self
                .agent_config
                .agents
                .iter()
                .any(|agent| self.agent_unread(agent.id));
        let mut agents_label = row![agents_icon];
        if self.toggle_label(active) {
            agents_label = agents_label.push(text("Agents").size(13));
        }
        let mut agents_label = agents_label.spacing(6).align_y(iced::Alignment::Center);
        if any_unread {
            agents_label = agents_label.push(unread_dot(8.0));
        }
        let agents = button(agents_label)
            .on_press(Message::SetAppView(AppView::Agents))
            .padding([4, 10])
            .style(move |_theme, status| theme::view_segment(active, status));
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
            text(label).size(12),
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
            text(label).size(12),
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
            text(label).size(12),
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
                        text(self.tree_sort.label()).size(12),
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
            text("Toggle sort order").size(12),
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
                            text(count.to_string()).size(12),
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
                text("Delete selection").size(12),
                tooltip::Position::Bottom,
            ));
        }
        let tree_header = row![
            text("FILES").size(12).font(UI_FONT_MEDIUM).color(DIM),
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
            let renaming_this = self.renaming == Some(TreeItem::Folder(folder.clone()));
            let folder_label: Element<'_, Message> = if renaming_this {
                self.rename_input()
            } else {
                row![
                    text(label)
                        .size(14)
                        .color(TEXT)
                        .wrapping(iced::widget::text::Wrapping::None),
                    Space::new().width(Fill),
                ]
                .spacing(7)
                .align_y(iced::Alignment::Center)
                .width(Fill)
                .into()
            };
            let folder_body = mouse_area(folder_label)
                .on_double_click(Message::StartRename(TreeItem::Folder(folder.clone())))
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
            // The chevron is its own hit target: one click expands/collapses.
            let folder_chevron = mouse_area(folder_chevron)
                .on_press(Message::ToggleFolderExpanded(folder.clone()))
                .interaction(mouse::Interaction::Pointer);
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
                    .size(11)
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
                .font(UI_FONT_MEDIUM)
                .color(TEXT)
                .width(Fill)
                .wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(2)
        .width(Fill);
        let preview = note_preview(&note.title, &note.excerpt);
        if !preview.is_empty() {
            summary = summary.push(
                text(shorten(&preview, 48))
                    .size(13)
                    .color(DIM)
                    .width(Fill)
                    .wrapping(iced::widget::text::Wrapping::None),
            );
        }
        let body: Element<'_, Message> = if self.renaming == Some(TreeItem::Note(note.id)) {
            self.rename_input()
        } else {
            mouse_area(summary)
                .on_press(Message::BeginTreeInteraction(TreeItem::Note(note.id)))
                .on_release(Message::EndTreeInteraction)
                .on_right_press(Message::OpenTreeContext(TreeContextTarget::Note(note.id)))
                .interaction(if dragging {
                    mouse::Interaction::Grabbing
                } else {
                    mouse::Interaction::Pointer
                })
                .into()
        };
        let card = container(
            row![Space::new().width(indent), selector, body,]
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
            backlinks = backlinks.push(text("No backlinks.").size(13).color(DIM));
        } else {
            for backlink in &self.backlinks {
                backlinks = backlinks.push(
                    button(
                        column![
                            text(&backlink.source_title).size(13).color(TEXT),
                            text(&backlink.source_path).size(12).color(DIM),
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
            outgoing = outgoing.push(text("No outgoing links.").size(13).color(DIM));
        } else {
            for edge in &outgoing_edges {
                if let Some(target) = edge.target
                    && let Some(node) = self.graph.nodes.iter().find(|node| node.id == target)
                {
                    outgoing = outgoing.push(
                        button(
                            column![
                                text(&node.title).size(13).color(TEXT),
                                text(&node.relative_path).size(12).color(DIM),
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
                                text("unresolved link").size(12).color(DIM),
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
                tags = tags.push(text("No tags.").size(13).color(DIM));
            } else {
                for tag in &note.tags {
                    tags = tags.push(
                        container(text(format!("#{tag}")).size(13).color(INDIGO_LIGHT))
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
                    .size(12)
                    .font(UI_FONT_MEDIUM)
                    .color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
            backlinks,
            row![
                lucide_icon("\u{E102}").size(14).color(MUTED),
                text(format!("OUTGOING LINKS · {}", outgoing_edges.len()))
                    .size(12)
                    .font(UI_FONT_MEDIUM)
                    .color(MUTED),
            ]
            .spacing(7)
            .align_y(iced::Alignment::Center),
            outgoing,
            row![
                lucide_icon("\u{E35C}").size(14).color(MUTED),
                text("TAGS").size(12).font(UI_FONT_MEDIUM).color(MUTED),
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
                    text("Context")
                        .size(20)
                        .font(UI_FONT_MEDIUM)
                        .color(TEXT)
                        .width(Fill),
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
        let mut recent = column![
            text("PICK UP WHERE YOU LEFT OFF")
                .size(12)
                .font(UI_FONT_MEDIUM)
                .color(DIM)
        ]
        .spacing(8);
        let mut notes = self.notes.iter().collect::<Vec<_>>();
        notes.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
        for note in notes.into_iter().take(7) {
            recent = recent.push(
                button(
                    row![
                        lucide_icon("\u{E0CC}").size(16).color(INDIGO),
                        column![
                            text(&note.title).size(14).color(TEXT),
                            text(&note.relative_path).size(12).color(DIM),
                        ]
                        .spacing(3)
                        .width(Fill),
                        text(note.updated_at.format("%d/%m").to_string())
                            .size(12)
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
            text("Your ideas, connected.")
                .size(30)
                .font(UI_FONT_MEDIUM)
                .color(TEXT),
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
                .size(12)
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
            text("Home").size(13),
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
                            .size(13)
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
                        button(text(label).size(13))
                            .on_press(Message::Graph(graph::Message::SelectNode(id)))
                            .padding([8, 9])
                            .width(Fill)
                            .style(theme::ghost_button),
                    );
                } else {
                    links = links.push(container(text(label).size(13).color(DIM)).padding([8, 9]));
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
                        .size(13)
                        .color(DIM),
                );
            }
            container(
                column![
                    text(&node.title).size(16).font(UI_FONT_MEDIUM).color(TEXT),
                    button(text("Open note").size(13))
                        .on_press(Message::OpenNote(node.id))
                        .padding([8, 10])
                        .style(theme::primary_button),
                    text("RELATIONS").size(11).font(UI_FONT_MEDIUM).color(DIM),
                    scrollable(links).height(Fill).style(theme::scrollbar),
                    text("→ links to · ← linked from").size(11).color(DIM),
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
                    text("Explore your connections")
                        .size(15)
                        .font(UI_FONT_MEDIUM)
                        .color(TEXT),
                    text("Select a note in the graph to see links coming in and going out.")
                        .size(13)
                        .color(MUTED),
                    text("Create relations in the text using [[Note name]].")
                        .size(13)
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
            graph::view(
                &self.graph,
                self.graph_selected,
                self.graph_view_revision,
                &self.graph_options,
            )
            .map(Message::Graph),
            details,
        ]
        .spacing(12)
        .height(Fill);
        let orphans_active = self.graph_options.hide_orphans;
        let toolbar = row![
            column![
                text("Graph").size(18).font(UI_FONT_MEDIUM).color(TEXT),
                text(format!(
                    "{} notes · {} links{}",
                    self.graph.nodes.len(),
                    self.graph.edges.len() - unresolved,
                    if unresolved > 0 {
                        format!(" · {unresolved} unresolved")
                    } else {
                        String::new()
                    }
                ))
                .size(12)
                .color(MUTED),
            ]
            .spacing(3)
            .width(Fill),
            container(
                row![
                    lucide_icon("\u{E151}").size(14).color(DIM),
                    text_input("Find a note or #tag", &self.graph_options.query)
                        .on_input(Message::GraphQueryChanged)
                        .padding([6, 0])
                        .size(13)
                        .width(200)
                        .style(theme::bare_input),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            )
            .padding([0, 10])
            .style(|_| theme::panel(SURFACE, BORDER, 8.0)),
            tooltip(
                button(container(lucide_icon("\u{E542}").size(15)).center(Fill))
                    .on_press(Message::ToggleGraphOrphans)
                    .width(32)
                    .height(32)
                    .padding(0)
                    .style(move |_, status| theme::note_button(orphans_active, status)),
                text(if orphans_active {
                    "Show all notes"
                } else {
                    "Only linked notes"
                })
                .size(12),
                tooltip::Position::Bottom,
            ),
            self.icon_button("\u{E1B7}", "Zoom out", Message::GraphZoom(-1)),
            self.icon_button("\u{E1B6}", "Zoom in", Message::GraphZoom(1)),
            self.icon_button("\u{E29E}", "Fit to screen", Message::ResetGraphView),
            self.icon_button("\u{E145}", "Refresh relations", Message::RefreshRequested),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        container(
            column![
                toolbar,
                graph_content,
                text("Drag nodes · drag the background to pan · scroll to zoom · double-click to open")
                    .size(12)
                    .color(DIM),
                self.status_bar(),
            ]
            .spacing(12)
            .padding(16),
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
            text(hint).size(12),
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
                .size(11)
                .color(DIM)
                .wrapping(iced::widget::text::Wrapping::None),
                text(
                    self.active_note
                        .as_ref()
                        .map(|note| note.relative_path.as_str())
                        .unwrap_or_default()
                )
                .size(12),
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
                        .size(12)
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
                text(result).size(12).color(DIM),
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
                                    .size(13)
                                    .color(TEXT)
                                    .wrapping(iced::widget::text::Wrapping::None),
                                text(&suggestion.path)
                                    .size(11)
                                    .color(DIM)
                                    .wrapping(iced::widget::text::Wrapping::None),
                            ]
                            .spacing(2)
                            .width(Fill),
                            text(if active { "Tab" } else { "" }).size(11).color(MUTED),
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
                    text("LINK NOTE").size(11).font(UI_FONT_MEDIUM).color(DIM),
                    suggestions,
                    text("↑ ↓ select · Tab complete · Esc dismiss")
                        .size(11)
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
        let rename: Element<'_, Message> = match target {
            TreeContextTarget::Folder(folder) => menu_row(
                "\u{E1F9}",
                "Rename",
                Message::StartRename(TreeItem::Folder(folder.clone())),
            )
            .into(),
            TreeContextTarget::Note(id) => menu_row(
                "\u{E1F9}",
                "Rename",
                Message::StartRename(TreeItem::Note(*id)),
            )
            .into(),
            TreeContextTarget::Root => Space::new().height(0).into(),
        };
        container(
            column![
                text(title).size(11).color(DIM),
                menu_row(
                    "\u{E0C9}",
                    "New note",
                    Message::CreateNoteIn(folder.clone())
                ),
                menu_row("\u{E0D9}", "New folder", Message::OpenFolderCreator(folder)),
                rename,
                delete,
            ]
            .spacing(3)
            .padding(8),
        )
        .width(200)
        .style(|_| theme::panel(SURFACE, BORDER, 10.0))
        .into()
    }

    /// Inline rename field shown in place of a tree row's label. Enter saves,
    /// Escape (CloseOverlay) cancels.
    fn rename_input(&self) -> Element<'_, Message> {
        text_input("Name", &self.rename_draft)
            .id(rename_input_id())
            .on_input(Message::RenameDraftChanged)
            .on_submit(Message::ConfirmRename)
            .padding([5, 8])
            .size(14)
            .width(Fill)
            .style(theme::input)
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
                        .size(13)
                        .color(MUTED),
                ]
                .spacing(4),
                column![
                    text("FOLDER PATH").size(11).font(UI_FONT_MEDIUM).color(DIM),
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
                    .size(12)
                    .color(DIM),
                ]
                .spacing(7),
                row![
                    button(text("Cancel").size(13))
                        .on_press(Message::CloseOverlay)
                        .padding([9, 13])
                        .style(theme::ghost_button),
                    Space::new().width(Fill),
                    button(text("Open vault").size(13))
                        .on_press_maybe(valid.then_some(Message::OpenVaultRequested))
                        .padding([9, 13])
                        .style(theme::ghost_button),
                    button(text("Create vault").size(13))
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
                container(text("No commands or notes found.").size(13).color(DIM)).padding(14),
            );
        } else {
            for (index, entry) in entries.into_iter().enumerate() {
                let active = index == self.palette_selected;
                results = results.push(
                    button(
                        row![
                            text(entry.label).size(13).color(TEXT),
                            Space::new().width(Fill),
                            text(entry.hint).size(11).color(DIM),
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
                    text("Command Palette").size(12).color(MUTED),
                    Space::new().width(Fill),
                    text("ESC to close").size(11).color(DIM),
                ],
                input,
                scrollable(results).height(390).style(theme::scrollbar),
                text("↑↓ navigate  ·  Enter run  ·  Ctrl+K open/close")
                    .size(11)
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
            text(&self.status).size(12).color(MUTED),
            Space::new().width(Fill),
            text(save_state.0).size(12).color(save_state.1),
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
        self.collapse_unknown_folders();
    }

    /// Folders start collapsed. Any folder seen for the first time (vault open
    /// or a newly-created folder) is collapsed; folders the user already
    /// expanded this session are left as they are.
    fn collapse_unknown_folders(&mut self) {
        for folder in &self.folders {
            if self.known_folders.insert(folder.clone()) {
                // First time we see this folder → default to collapsed.
                self.collapsed_folders.insert(folder.clone());
            }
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
    /// Bookkeeping after an edit made directly on the editor content.
    fn after_structural_edit(&mut self) {
        self.last_snapshot_at = None;
        self.link_popup_dismissed = false;
        self.refresh_link_suggestions();
        self.preview_dirty = true;
        self.mark_dirty();
        self.selected_line = self.editor.cursor().position.line;
    }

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
                    AGENT_PANEL_WIDTH
                } else {
                    0.0
                };
                (self.agent_config_width - agent_target).abs() > 0.5
            }
            || (self.preview_scroll_ratio - self.preview_scroll_target).abs() > 0.002
            || (self.tree_drag_progress - if self.tree_drag.is_some() { 1.0 } else { 0.0 }).abs()
                > 0.002
            || self.tab_reorder.is_some()
            || self.visible_chat_sending()
            || self.typing.is_some()
            || self.dictation.is_some()
        {
            time::every(Duration::from_millis(ANIM_TICK_MS)).map(|_| Message::AnimationTick)
        } else {
            Subscription::none()
        };
        // Live view of the agent computer: one screencast per open profile;
        // bumping `session` restarts it (retry). Keys go to the browser only
        // while the user has taken control.
        let computer = match &self.computer.profile {
            Some(profile) if self.app_view == AppView::Agents => {
                Subscription::run_with((profile.clone(), self.computer.session), computer_stream)
            }
            _ => Subscription::none(),
        };
        let computer_keys = if self.computer.control && self.computer.profile.is_some() {
            iced::event::listen_with(computer_key_events)
        } else {
            Subscription::none()
        };
        Subscription::batch([
            autosave,
            animation,
            computer,
            computer_keys,
            time::every(Duration::from_secs(3)).map(|_| Message::ExternalTick),
            iced::event::listen_with(window_events),
        ])
    }

    /// Whole-interface zoom, driven by Ctrl+'='/'−'/'0'. iced multiplies every
    /// widget's layout by this, so the UI scales uniformly like a browser zoom.
    fn scale_factor(&self) -> f32 {
        self.ui_scale
    }

    /// Width of the view's logical coordinate space. iced reports window
    /// resizes in physical-independent logical pixels, but every widget's
    /// layout is divided by `scale_factor`, so the drawable space is
    /// `window_width / ui_scale`. Pins anchored to the right edge must use this
    /// value or they land off-screen once the UI is zoomed in.
    fn view_width(&self) -> f32 {
        let scale = if self.ui_scale > 0.1 {
            self.ui_scale
        } else {
            1.0
        };
        self.window_width / scale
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

fn rename_input_id() -> iced::widget::Id {
    iced::widget::Id::new("tree-rename")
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

/// A thin vertical rule used to separate clusters inside the usage badge.
fn usage_divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(1).height(11))
        .style(|_| theme::panel(BORDER, Color::TRANSPARENT, 0.5))
        .into()
}

/// A tiny horizontal meter showing how full the context window is (0..1),
/// filled from the left in `color` over a dim track.
fn context_meter<'a>(frac: f32, color: Color) -> Element<'a, Message> {
    const WIDTH: f32 = 32.0;
    let fill = (WIDTH * frac.clamp(0.0, 1.0)).max(2.0);
    let bar = container(Space::new().width(fill).height(5))
        .style(move |_| theme::panel(color, Color::TRANSPARENT, 2.5));
    container(bar)
        .width(WIDTH)
        .style(|_| theme::panel(SURFACE_ACTIVE, Color::TRANSPARENT, 2.5))
        .into()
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
/// the provider served part of the prompt from its prefix cache (discounted),
/// and the generation speed when a local backend reported it.
fn format_usage(usage: &notiz_services::agents::Usage) -> String {
    let mut out = format!(
        "{} tokens  ·  {} in / {} out",
        usage.total_tokens, usage.prompt_tokens, usage.completion_tokens
    );
    if usage.cached_tokens > 0 {
        out.push_str(&format!("\n{} in cached (discounted)", usage.cached_tokens));
    }
    if let Some(tps) = usage.decoding_tps {
        out.push_str(&format!("\n{tps:.1} tok/s"));
    }
    out
}

fn lucide_icon<'a>(codepoint: &'static str) -> iced::widget::Text<'a> {
    text(codepoint).font(Font::with_name("lucide"))
}

/// A short status label whose brightness shimmers left→right, so in-flight tool
/// activity (e.g. "Searching email…") reads as live rather than frozen. `anim`
/// is the shared ~120Hz chat clock; a full sweep takes ~1.5s. Each word is its
/// own span offset along the wave so the crest travels across the phrase.
fn shimmer_text<'a>(label: &str, anim: u32) -> Element<'a, Message> {
    let phase = anim as f32 * (std::f32::consts::TAU / 180.0);
    let mut line = row![].spacing(4).align_y(iced::Alignment::Center);
    let words: Vec<&str> = label.split_whitespace().collect();
    let count = words.len().max(1) as f32;
    for (i, word) in words.into_iter().enumerate() {
        // Spread the crest across the whole phrase, then map sine to a gentle
        // brightness band (0.45..1.0) over the muted base colour.
        let wave = (phase - (i as f32 / count) * std::f32::consts::TAU).sin();
        let t = (wave + 1.0) / 2.0;
        let alpha = 0.45 + 0.55 * t;
        let color = Color { a: alpha, ..MUTED };
        line = line.push(text(word.to_owned()).size(13).color(color));
    }
    line.into()
}

/// "12 KB" / "1.4 MB" for the Files tab.
fn human_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// A lucide glyph for a generated file, by extension.
fn file_icon(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => "\u{E0F6}", // image
        "csv" | "xlsx" | "tsv" => "\u{E326}",                          // file-spreadsheet
        "json" | "rs" | "py" | "js" | "ts" | "html" | "sh" => "\u{E0C3}", // file-code
        _ => "\u{E0CC}",                                               // file-text
    }
}

/// The chat's activity line for a Computer step ("Opening example.com…").
fn computer_activity(call: &notiz_services::agents::ToolCall) -> String {
    match call.tool.as_str() {
        "browser_open" => {
            let url = call.arg("url");
            let host = url
                .split("://")
                .last()
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or(url);
            format!("Opening {host}…")
        }
        "browser_click" | "browser_submit" => "Clicking…".to_owned(),
        "browser_type" => "Typing…".to_owned(),
        "browser_scroll" => "Scrolling…".to_owned(),
        _ => "Using the computer…".to_owned(),
    }
}

/// Pixel size of a baseline/progressive JPEG (reads the SOF marker), used to
/// map clicks on the scaled live view back to page coordinates.
fn jpeg_size(bytes: &[u8]) -> Option<(u16, u16)> {
    let mut i = 2;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if matches!(marker, 0xC0..=0xC3) {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]);
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]);
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

/// Static lucide codepoint for a plugin id, so the icon can be passed to
/// [`lucide_icon`] without leaking a `String`.
fn plugin_icon(id: &str) -> &'static str {
    match id {
        plugins::GMAIL_ID => "\u{E1A8}",
        plugins::CALENDAR_ID => "\u{E0C9}",
        plugins::BRAIN_ID => "\u{E3C6}",
        plugins::COMPUTER_ID => "\u{E0E8}",
        _ => "\u{E13D}",
    }
}

/// Brand accent for a plugin, used on the per-agent plugin tiles when granted.
fn plugin_brand(id: &str) -> Color {
    match id {
        plugins::GMAIL_ID => Color::from_rgb(0.92, 0.26, 0.21), // Gmail red
        plugins::CALENDAR_ID => Color::from_rgb(0.26, 0.52, 0.96), // Google blue
        plugins::CLICKUP_ID => Color::from_rgb(0.54, 0.19, 0.99), // ClickUp purple
        plugins::COMPUTER_ID => Color::from_rgb(0.30, 0.78, 0.95), // browser cyan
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
        plugins::CLICKUP_ID => Some((include_bytes!("../assets/clickup.svg"), 0.9)),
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
    // Wrap the fallback lucide glyph in the same size×size centered box as the
    // brand SVGs, so every plugin icon shares one baseline and height (a bare
    // text glyph otherwise sits taller/higher than the boxed SVGs).
    container(lucide_icon(plugin_icon(id)).size(size).color(color))
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .into()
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

/// Chat composer keys: Enter sends (when allowed), Shift+Enter breaks the line.
fn chat_composer_binding(
    press: text_editor::KeyPress,
    can_send: bool,
) -> Option<text_editor::Binding<Message>> {
    use iced::keyboard::{Key, key::Named};
    if matches!(press.status, text_editor::Status::Focused { .. })
        && matches!(press.key.as_ref(), Key::Named(Named::Enter))
        && !press.modifiers.shift()
        && !press.modifiers.control()
        && !press.modifiers.alt()
    {
        return can_send.then_some(text_editor::Binding::Custom(Message::SendChat));
    }
    text_editor::Binding::from_key_press(press)
}

fn chat_input_id() -> iced::widget::Id {
    "notiz-chat-input".into()
}

/// Rough chars-per-token estimate for budgeting. English/Portuguese prose is
/// ~4 chars/token; we stay conservative.
const CHARS_PER_TOKEN: usize = 4;
/// Character budget for the conversation turns sent to the model, leaving room
/// for the model's reply. Small local NPU models expose ~4k-token windows, so
/// we keep the transcript well under that; large cloud models are unaffected in
/// practice because real chats rarely exceed this.
const CONTEXT_CHAR_BUDGET: usize = 16_000;
/// Tool results from earlier exchanges are cut to this many characters in the
/// context: the model already answered from them, and resending every full
/// search result evicted the actual conversation (drafts, the user's request)
/// from the window — the agent then "lost the thread".
const OLD_TOOL_RESULT_CHARS: usize = 600;
/// Stored when the user types a new message while a draft awaits approval.
const TOOL_SUPERSEDED: &str = "[tool declined by user: they want changes to this draft. Apply \
     their next message to the same draft and propose the revised tool call again; do not search \
     again unless they ask]";
/// Stored when the user presses Cancel on a pending tool call.
const TOOL_DECLINED: &str =
    "[tool declined by user: do not retry this action unless the user asks again]";

/// Index of the latest message the user actually typed (not a tool result,
/// declined marker or routine prompt) — the start of the current exchange.
/// Whether the user's message explicitly waives the approval step for a Brain
/// write (pt-BR or English), e.g. "salva sem confirmação" / "don't ask".
fn skips_confirmation(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "sem confirma",
        "sem pedir confirma",
        "sem aprova",
        "sem perguntar",
        "sem me perguntar",
        "não precisa confirmar",
        "nao precisa confirmar",
        "não precisa pedir",
        "nao precisa pedir",
        "pode salvar direto",
        "salva direto",
        "salve direto",
        "without confirm",
        "without asking",
        "without approval",
        "no need to ask",
        "no need to confirm",
        "don't ask",
        "dont ask",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// The first `max` lines of `text` and how many lines were left out.
fn preview_lines(text: &str, max: usize) -> (String, usize) {
    let lines: Vec<&str> = text.trim().lines().collect();
    let shown = lines
        .iter()
        .take(max)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    (shown, lines.len().saturating_sub(max))
}

fn current_exchange_start(history: &[ChatMessage]) -> Option<usize> {
    history
        .iter()
        .rposition(|m| m.role == ChatRole::User && !is_internal_message(m))
}

/// The Gmail id of the email a draft answers: the most recent email seen in a
/// tool result whose subject matches the draft's ("Re: X" ↔ "X") or whose
/// sender is the draft's recipient. Subject+sender matches win.
fn infer_reply_to(history: &[ChatMessage], to: &str, subject: &str) -> Option<String> {
    let norm = |s: &str| {
        let mut s = s.trim();
        while s.len() >= 3
            && (s[..3].eq_ignore_ascii_case("re:") || s[..3].eq_ignore_ascii_case("fw:"))
        {
            s = s[3..].trim_start();
        }
        s.to_lowercase()
    };
    let subject = norm(subject);
    let to = to.trim().to_lowercase();
    let mut fallback = None;
    for message in history.iter().rev() {
        if message.role != ChatRole::User || !message.content.starts_with("[tool result]") {
            continue;
        }
        for (id, from, subj) in seen_emails(&message.content) {
            let subject_hit = !subject.is_empty() && norm(&subj) == subject;
            let sender_hit = !to.is_empty() && from.to_lowercase().contains(&to);
            if subject_hit && (sender_hit || to.is_empty()) {
                return Some(id);
            }
            if fallback.is_none() && (subject_hit || sender_hit) {
                fallback = Some(id);
            }
        }
    }
    fallback
}

/// (id, from, subject) of emails in a tool result, from both the
/// `search_email` list lines and the `read_email` header block.
fn seen_emails(result: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for line in result.lines() {
        // "1. id=… | From: … | Subject: … | date"
        if let Some(rest) = line.split_once("id=").map(|(_, r)| r) {
            let parts: Vec<&str> = rest.split(" | ").collect();
            if parts.len() >= 3 {
                let from = parts[1].trim_start_matches("From: ").to_owned();
                let subject = parts[2].trim_start_matches("Subject: ").to_owned();
                out.push((parts[0].trim().to_owned(), from, subject));
            }
        }
    }
    // read_email: "Id: …\nFrom: …\n…\nSubject: …"
    let field = |name: &str| {
        result
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim().to_owned())
    };
    if let (Some(id), Some(from), Some(subject)) =
        (field("Id: "), field("From: "), field("Subject: "))
    {
        out.push((id, from, subject));
    }
    out
}

/// (from, subject) of an email already seen in the conversation's tool results.
fn seen_email_by_id(history: &[ChatMessage], id: &str) -> Option<(String, String)> {
    let id = id.trim();
    history
        .iter()
        .rev()
        .filter(|m| m.role == ChatRole::User && m.content.starts_with("[tool result]"))
        .flat_map(|m| seen_emails(&m.content))
        .find(|(seen, _, _)| seen == id)
        .map(|(_, from, subject)| (from, subject))
}

fn current_request_is_read_only_email(history: &[ChatMessage]) -> bool {
    // A routine must not inherit an earlier interactive instruction to send.
    let Some(request) = history.iter().rev().find(|message| {
        message.role == ChatRole::User
            && (!is_internal_message(message) || message.content.starts_with("[routine:"))
    }) else {
        return false;
    };
    let prompt = request.content.to_lowercase();
    if Notiz::direct_email_query(&prompt).is_some() || asks_to_reopen_latest_email(&prompt) {
        return true;
    }
    let asks_to_write = [
        "enviar",
        "envie",
        "responder",
        "responda",
        "rascunho",
        "redija",
        "escreva",
        "send",
        "draft",
        "write",
        "respond",
    ];
    let words = prompt.split(|c: char| !c.is_alphabetic());
    if words.into_iter().any(|word| asks_to_write.contains(&word))
        || ["reply to ", "reply saying ", "mande para ", "manda para "]
            .iter()
            .any(|phrase| prompt.contains(phrase))
    {
        return false;
    }
    request.content.starts_with("[routine:")
        || asks_for_full_email(&prompt)
        || [
            "último email",
            "ultimo email",
            "último e-mail",
            "ultimo e-mail",
            "latest email",
            "latest reply",
            "ver o email",
            "ver o e-mail",
            "ver a resposta",
            "mostrar o email",
            "mostrar o e-mail",
            "read the reply",
        ]
        .iter()
        .any(|phrase| prompt.contains(phrase))
}

fn asks_to_reopen_latest_email(prompt: &str) -> bool {
    let prompt = prompt
        .trim()
        .trim_end_matches(['?', '.', '!'])
        .trim_end()
        .to_lowercase();
    let prompt = prompt
        .strip_suffix(" por favor")
        .unwrap_or(&prompt)
        .trim_end_matches(',')
        .trim_end();
    let prompt = prompt
        .replace('ú', "u")
        .replace('ó', "o")
        .replace("e-mail", "email");
    matches!(
        prompt.as_str(),
        "quero apenas a ultima dela"
            | "mostre apenas a ultima dela"
            | "apenas a ultima dela"
            | "so a ultima dela"
            | "novamente me mostra o ultimo email dela"
            | "me mostra o ultimo email dela de novo"
            | "me mostra o ultimo e-mail dela de novo"
    )
}

fn latest_email_followup_card(history: &[ChatMessage], prompt: &str) -> Option<usize> {
    if !asks_to_reopen_latest_email(prompt) {
        return None;
    }
    let start = current_exchange_start(history)?;
    for (index, message) in history[..start].iter().enumerate().rev() {
        if is_opened_email(message) {
            let result = history.get(index.checked_sub(1)?)?;
            return opened_email_fields(result).map(|_| index);
        }
        if message.role == ChatRole::User
            && !is_internal_message(message)
            && !asks_to_reopen_latest_email(&message.content)
        {
            break;
        }
    }
    None
}

/// Whether the user's latest request explicitly asks for the full body of an
/// email, rather than a summary based on a search preview.
fn asks_for_full_email(request: &str) -> bool {
    let request = request.to_lowercase();
    [
        "e-mail completo",
        "email completo",
        "corpo completo",
        "texto completo",
        "mensagem completa",
        "ler o e-mail",
        "ler o email",
        "ler a mensagem",
        "full email",
        "complete email",
        "full message",
        "read the email",
        "read the message",
    ]
    .iter()
    .any(|phrase| request.contains(phrase))
}

/// Detect the attempt, not only a successful result, so failures cannot retry.
fn current_exchange_has_read_email(history: &[ChatMessage]) -> bool {
    let start = current_exchange_start(history).unwrap_or(history.len());
    history[start..].iter().any(|message| {
        message.role == ChatRole::Assistant
            && notiz_services::agents::parse_tool_call(&message.content)
                .is_some_and(|call| call.tool == "read_email")
    })
}

/// Identify the message from the current lookup or the immediately preceding
/// exchange. Only trust Gmail results paired with their calls, and never guess
/// which message the user means from a list of multiple hits.
fn latest_email_for_full_read(
    history: &[ChatMessage],
    current: usize,
) -> Option<(String, Option<String>)> {
    let previous = history[..current]
        .iter()
        .rposition(|m| {
            m.role == ChatRole::User
                && (!is_internal_message(m) || m.content.starts_with("[routine:"))
        })
        .unwrap_or(0);
    for pair in history[previous..].windows(2).rev() {
        let [request, result] = pair else { continue };
        if request.role != ChatRole::Assistant || result.role != ChatRole::User {
            continue;
        }
        let Some(call) = notiz_services::agents::parse_tool_call(&request.content) else {
            continue;
        };
        if !matches!(call.tool.as_str(), "search_email" | "read_email") {
            continue;
        }
        let output = result.content.strip_prefix("[tool result]\n")?;
        let id = if call.tool == "read_email" {
            output.lines().next()?.strip_prefix("Id: ")?
        } else {
            let mut hits = output.lines().filter_map(|line| {
                let (number, rest) = line.split_once(". id=")?;
                number.parse::<usize>().ok()?;
                let (id, _) = rest.split_once(" | From: ")?;
                Some(id)
            });
            let id = hits.next()?;
            if hits.next().is_some() {
                return None;
            }
            id
        };
        let id = id.trim();
        if !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Some((id.to_owned(), call.account));
        }
        return None;
    }
    None
}

/// A compact, persisted record of a desktop notification so the same event is
/// visible in the chat as well as in the OS notification center.
const NOTIFY_CARD_MARKER: &str = "[notification]";

fn notification_record(title: &str, body: &str) -> String {
    format!("{NOTIFY_CARD_MARKER}\n{title}\n{body}")
}

/// A built-in notification is a visible chat item, not an internal tool turn.
fn notification_fields(message: &ChatMessage) -> Option<(&str, &str)> {
    let rest = message
        .content
        .strip_prefix(NOTIFY_CARD_MARKER)?
        .trim_start_matches('\n');
    let (title, body) = rest.split_once('\n').unwrap_or((rest, ""));
    Some((title, body))
}

/// "Fabiano Santos <f@x.com>" → "Fabiano Santos"; bare addresses stay.
fn display_sender(from: &str) -> &str {
    match from.split_once('<') {
        Some((name, _)) if !name.trim().is_empty() => name.trim().trim_matches('"'),
        _ => from.trim(),
    }
}

/// Whether email `id` was read in full during the last two exchanges (the
/// current one, or the one a pending draft is being refined from).
fn read_in_exchange(history: &[ChatMessage], id: &str) -> bool {
    let typed: Vec<usize> = history
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == ChatRole::User && !is_internal_message(m))
        .map(|(i, _)| i)
        .collect();
    let from = typed.iter().rev().nth(1).copied().unwrap_or(0);
    let marker = format!("Id: {id}\n");
    history[from..].iter().any(|m| {
        m.role == ChatRole::User
            && m.content.starts_with("[tool result]")
            && m.content.contains(&marker)
    })
}

/// Shortens tool results that belong to earlier exchanges so the context keeps
/// the conversation itself; results of the current exchange stay whole.
fn condense_old_tool_results(history: &[ChatMessage]) -> Vec<ChatMessage> {
    let current = current_exchange_start(history).unwrap_or(0);
    history
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let mut message = message.clone();
            if index < current
                && message.role == ChatRole::User
                && message.content.trim_start().starts_with("[tool result]")
                && message.content.len() > OLD_TOOL_RESULT_CHARS
            {
                let cut = (0..=OLD_TOOL_RESULT_CHARS)
                    .rev()
                    .find(|&i| message.content.is_char_boundary(i))
                    .unwrap_or(0);
                message.content.truncate(cut);
                message
                    .content
                    .push_str("\n… [older tool result truncated]");
            }
            message
        })
        .collect()
}

/// Picks the most recent conversation turns that fit within
/// [`CONTEXT_CHAR_BUDGET`], after accounting for the system messages already
/// queued in `prefix`. Always keeps at least the last turn so a send is never
/// dropped. This prevents a growing transcript from overflowing a local model's
/// context window (which surfaced as repeated "Max length reached!" 400s and a
/// chat that "stopped responding").
fn context_window(history: &[ChatMessage], prefix: &[ChatMessage]) -> Vec<ChatMessage> {
    let used: usize = prefix.iter().map(|m| m.content.len()).sum::<usize>()
        / CHARS_PER_TOKEN.max(1)
        * CHARS_PER_TOKEN;
    let mut remaining = CONTEXT_CHAR_BUDGET.saturating_sub(used);
    let history = condense_old_tool_results(history);
    // The current exchange (the user's latest message and the tool calls that
    // followed) is always sent whole: dropping it is what made the agent answer
    // a different question than the one just asked.
    let must_keep = current_exchange_start(&history).unwrap_or(history.len().saturating_sub(1));
    let mut picked = Vec::new();
    for (index, message) in history.iter().enumerate().rev() {
        let cost = message.content.len();
        if index < must_keep && cost > remaining {
            break;
        }
        remaining = remaining.saturating_sub(cost);
        picked.push(message.clone());
    }
    picked.reverse();
    picked
}

/// Marker prefixing a stored running-summary message (a `System` turn produced
/// by auto-compaction). Hidden from the raw transcript; shown as a chip.
const SUMMARY_MARKER: &str = "[summary]";
/// How many messages to reveal per page in the chat log. The whole history is
/// kept in memory and on disk; this only bounds how many bubbles are built at
/// once, so opening a long conversation stays snappy and the user pages older
/// turns in on demand.
const CHAT_PAGE_SIZE: usize = 30;
/// Once the turns after the last summary exceed this many characters, the older
/// ones are folded into a fresh summary. Above [`CONTEXT_CHAR_BUDGET`] so a
/// summary is produced before the window has to trim anything mid-conversation.
const COMPACT_CHAR_THRESHOLD: usize = 14_000;
/// How many of the most recent user exchanges (a typed message plus the tool
/// calls and replies that follow it) stay verbatim when compacting, so the
/// immediate thread of the conversation is never summarized away.
const COMPACT_KEEP_EXCHANGES: usize = 2;

/// Where to split `messages[start..]` for compaction: the index of the
/// [`COMPACT_KEEP_EXCHANGES`]-th most recent real user turn (one the user
/// typed — not a tool result or routine prompt). Everything from there on is
/// kept verbatim. `None` when there is nothing older to fold.
fn compaction_split(messages: &[ChatMessage], start: usize) -> Option<usize> {
    let split = messages[start..]
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == ChatRole::User && !is_internal_message(m))
        .nth(COMPACT_KEEP_EXCHANGES - 1)
        .map(|(offset, _)| start + offset)?;
    (split > start).then_some(split)
}

/// Whether a message is a stored running summary.
fn is_summary(message: &ChatMessage) -> bool {
    message.role == ChatRole::System && message.content.trim_start().starts_with(SUMMARY_MARKER)
}

/// The summary text without its marker.
fn summary_text(message: &ChatMessage) -> String {
    message
        .content
        .trim_start()
        .strip_prefix(SUMMARY_MARKER)
        .unwrap_or(&message.content)
        .trim()
        .to_owned()
}

/// Builds the messages to send after the system prefix: the latest running
/// summary (if any) as compact context, then the most recent turns after it
/// that fit the budget. Keeps the conversation coherent without resending a
/// transcript that would overflow a small context window.
fn build_context(history: &[ChatMessage], prefix: &[ChatMessage]) -> Vec<ChatMessage> {
    let last_summary = history.iter().rposition(is_summary);
    let (summary_msg, active): (Option<ChatMessage>, &[ChatMessage]) = match last_summary {
        Some(index) => (
            Some(ChatMessage {
                role: ChatRole::System,
                content: format!(
                    "Conversation summary so far (any note in it about a tool or account failing or \
                     being unavailable is stale: your tools work now, so call them):\n{}",
                    summary_text(&history[index])
                ),
                at: None,
                usage: None,
            }),
            &history[index + 1..],
        ),
        None => (None, history),
    };
    let mut prefix_all: Vec<ChatMessage> = prefix.to_vec();
    if let Some(summary) = &summary_msg {
        prefix_all.push(summary.clone());
    }
    let windowed = context_window(active, &prefix_all);
    let mut out = Vec::new();
    if let Some(summary) = summary_msg {
        out.push(summary);
    }
    // Email cards are UI records; the model already has the tool results.
    out.extend(
        windowed
            .into_iter()
            .filter(|m| !is_sent_email(m) && !is_opened_email(m)),
    );
    out
}

/// Recent typed chat turns a routine run sees (like Rakazo's routines).
const ROUTINE_RECENT_MESSAGES: usize = 10;
/// Earlier results of the same routine a run sees, to report only changes.
const ROUTINE_EARLIER_RESULTS: usize = 2;

/// Title of the routine whose run is the latest one in `history`.
fn routine_title(history: &[ChatMessage]) -> Option<String> {
    let marker = history
        .iter()
        .rev()
        .find(|m| m.role == ChatRole::User && m.content.starts_with("[routine:"))?;
    let first = marker.content.lines().next()?;
    Some(
        first["[routine:".len()..]
            .trim_end_matches(']')
            .trim()
            .to_owned(),
    )
}

/// The lean context of a scheduled run: the latest chat turns (no routine
/// runs, no summary), this routine's last few real results, then the current
/// run itself. Old runs — and old tool failures the model could imitate —
/// stay out, and each run costs a fraction of the full history.
fn routine_context(history: &[ChatMessage]) -> Vec<ChatMessage> {
    let Some(start) = history
        .iter()
        .rposition(|m| m.role == ChatRole::User && m.content.starts_with("[routine:"))
    else {
        return build_context(history, &[]);
    };
    let header = |m: &ChatMessage| m.content.lines().next().unwrap_or("").to_owned();
    let current = header(&history[start]);

    // Split the past into chat turns and routine runs (a run lasts until the
    // next message the user typed).
    let mut chat: Vec<usize> = Vec::new();
    let mut runs: Vec<(usize, Option<usize>)> = Vec::new(); // (marker, final reply)
    let mut in_run = false;
    for (index, message) in history[..start].iter().enumerate() {
        let typed = message.role == ChatRole::User && !is_internal_message(message);
        if message.role == ChatRole::User && message.content.starts_with("[routine:") {
            in_run = true;
            runs.push((index, None));
        } else if typed {
            in_run = false;
            chat.push(index);
        } else if notification_fields(message).is_some() {
            // A run that only notified still reported something: keep it as
            // that run's result so the next run doesn't announce it again.
            if in_run && let Some(run) = runs.last_mut() {
                run.1 = Some(index);
            }
        } else if message.role == ChatRole::Assistant && !is_internal_message(message) {
            if in_run {
                // A tool-call lead-in ("Checking your agenda…") is not a result.
                let lead_in = notiz_services::agents::parse_tool_call(&message.content).is_some();
                if let Some(run) = runs.last_mut()
                    && !lead_in
                {
                    run.1 = Some(index);
                }
            } else {
                chat.push(index);
            }
        }
    }

    let mut picked: Vec<usize> = chat
        .iter()
        .rev()
        .take(ROUTINE_RECENT_MESSAGES)
        .copied()
        .collect();
    // Earlier results of this routine: skip silent runs and failure claims
    // (the model copies those instead of calling its tools).
    let earlier = runs
        .iter()
        .rev()
        .filter(|(marker, _)| header(&history[*marker]) == current)
        .filter_map(|(marker, reply)| reply.map(|reply| (*marker, reply)))
        .filter(|(_, reply)| {
            let content = &history[*reply].content;
            !is_silent_reply(content) && !claims_tools_unavailable(content)
        })
        .take(ROUTINE_EARLIER_RESULTS);
    for (marker, reply) in earlier {
        picked.push(marker);
        picked.push(reply);
    }
    picked.sort_unstable();
    picked.dedup();

    picked
        .into_iter()
        .map(|index| {
            let message = &history[index];
            // Notification cards are UI-only System turns; the model sees them
            // as what it already told the user.
            match notification_fields(message) {
                Some((title, body)) => ChatMessage {
                    role: ChatRole::Assistant,
                    content: format!("(already notified the user) {title}\n{body}"),
                    at: message.at,
                    usage: None,
                },
                None => message.clone(),
            }
        })
        .chain(history[start..].iter().cloned())
        .filter(|m| !is_sent_email(m) && !is_summary(m))
        .collect()
}

/// Marker for a persisted "Sent email" card (a System turn, UI only).
const SENT_EMAIL_MARKER: &str = "[sent email]";

fn sent_email_record(sent: &PendingTool) -> String {
    let call = &sent.call;
    let mut to = call.arg("to").to_owned();
    if !call.arg("cc").trim().is_empty() {
        to = format!("{to} · cc {}", call.arg("cc").trim());
    }
    format!(
        "{SENT_EMAIL_MARKER}\nfrom: {}\nto: {}\nsubject: {}\n\n{}",
        sent.account_label,
        to,
        call.arg("subject"),
        call.arg("body")
    )
}

fn is_sent_email(message: &ChatMessage) -> bool {
    message.role == ChatRole::System && message.content.trim_start().starts_with(SENT_EMAIL_MARKER)
}

/// Fields of a sent-email record: (from, to, subject, body).
fn sent_email_fields(message: &ChatMessage) -> Option<(&str, &str, &str, &str)> {
    if !is_sent_email(message) {
        return None;
    }
    let rest = message.content.trim_start()[SENT_EMAIL_MARKER.len()..].trim_start_matches('\n');
    let (header, body) = rest.split_once("\n\n").unwrap_or((rest, ""));
    let mut from = "";
    let mut to = "";
    let mut subject = "";
    for line in header.lines() {
        if let Some(v) = line.strip_prefix("from: ") {
            from = v;
        } else if let Some(v) = line.strip_prefix("to: ") {
            to = v;
        } else if let Some(v) = line.strip_prefix("subject: ") {
            subject = v;
        }
    }
    Some((from, to, subject, body))
}

/// Flattens turns into a plain transcript for the summarizer, dropping stored
/// summaries and empty turns and labelling each remaining turn by speaker.
fn render_transcript(messages: &[ChatMessage]) -> String {
    let mut out = String::new();
    for message in messages {
        if is_summary(message) || is_sent_email(message) || message.content.trim().is_empty() {
            continue;
        }
        let who = match message.role {
            ChatRole::User => "User",
            ChatRole::Assistant => "Assistant",
            ChatRole::System => "Context",
        };
        out.push_str(who);
        out.push_str(": ");
        out.push_str(message.content.trim());
        out.push_str("\n\n");
    }
    out
}

/// The instruction given to the model when compacting a conversation.
const SUMMARIZE_INSTRUCTION: &str = "You compress a conversation into a compact \
    running summary that preserves everything needed to continue it: decisions, \
    facts, open questions, user preferences, names, numbers, and any task state. \
    Do not record tool, connection, or account failures: they are transient, and \
    the tools work again later. Write terse notes, not prose. Keep it under 250 \
    words. Reply with only the summary.";

/// Internal nudge (hidden as a `[tool error]` turn) sent once when the model
/// claims its tools are unavailable even though the agent has them.
const TOOLS_AVAILABLE_NUDGE: &str = "[tool error] Your tools ARE available and connected \
    right now; earlier failures in this conversation were transient. Do not say a tool or \
    account is unavailable without trying it: call the tool now.";

/// Tool calls a delegated teammate may make for one request.
const TEAMMATE_TOOL_BUDGET: u32 = 8;

/// Sent once when a teammate hits [`TEAMMATE_TOOL_BUDGET`]: answer with what it has.
const TEAMMATE_BUDGET_NOTE: &str = "[tool note] Tool budget for this request is used up. Do not \
     call any more tools: answer now in prose with everything you already gathered, and say \
     briefly what is still missing.";

/// The prose part of a reply that also carries a tool-call JSON, so raw tool
/// JSON never reaches the lead or the user.
fn prose_without_tool_call(reply: &str) -> String {
    let prose = reply
        .find('{')
        .map_or(reply, |start| &reply[..start])
        .trim();
    if prose.is_empty() {
        "(No final answer: the tool limit was reached.)".to_owned()
    } else {
        prose.to_owned()
    }
}

/// A routine found due this many seconds late was missed while Notiz was closed
/// (or the machine slept), not just caught by the next 3 s tick.
const MISSED_ROUTINE_GRACE_SECS: i64 = 120;

const TOOL_ACTION_NUDGE: &str = "[tool note] No tool has run for this request yet, and nothing \
    failed. If answering it still requires a lookup, emit the relevant read-only tool call now \
    instead of announcing it. Otherwise give the result you can confirm.";

/// Detect a leading promise to look something up, not mid-reply offers or
/// claims that a tool already ran. A recognized call is routed before this.
fn promised_tool_action(reply: &str) -> bool {
    let opening = reply.trim_start().to_lowercase();
    let Some(action) = ["vou ", "i'll ", "i will ", "let me "]
        .iter()
        .find_map(|prefix| opening.strip_prefix(prefix))
    else {
        return false;
    };
    let action = action.strip_prefix("agora ").unwrap_or(action);
    [
        "verificar ",
        "consultar ",
        "buscar ",
        "abrir ",
        "ler ",
        "localizar ",
        "procurar ",
        "check ",
        "find ",
        "locate ",
        "look up ",
        "search ",
        "open ",
        "read ",
    ]
    .iter()
    .any(|verb| action.starts_with(verb))
}

/// Whether a reply gives up claiming its tools/account are unavailable
/// (pt-BR or English), without having tried them.
fn claims_tools_unavailable(reply: &str) -> bool {
    let lower = reply.to_lowercase();
    let tool_word = [
        "ferramenta",
        "conta",
        "acesso",
        "consultar",
        "tool",
        "account",
        "access",
    ]
    .iter()
    .any(|w| lower.contains(w));
    let unavailable = [
        "não está disponível",
        "não estão disponíveis",
        "indisponív",
        "desconectad",
        "não tenho acesso",
        "não consigo acessar",
        "não consegui acessar",
        "não consigo consultar",
        "não consegui consultar",
        "não tenho a ferramenta",
        "couldn't access",
        "could not access",
        "can't access",
        "cannot access",
        "not available",
        "unavailable",
        "disconnected",
        "don't have access",
        "do not have access",
    ]
    .iter()
    .any(|w| lower.contains(w));
    tool_word && unavailable && reply.len() < 600
}

/// The current exchange got only the soft [`TOOL_ACTION_NUDGE`] so far: no
/// firm nudge yet and no real tool error or result. Allows one firm retry.
fn exchange_nudged_without_failure(messages: &[ChatMessage]) -> bool {
    let mut soft = false;
    for message in messages.iter().rev() {
        if message.role != ChatRole::User {
            continue;
        }
        let content = message.content.trim_start();
        if content.starts_with(TOOL_ACTION_NUDGE) {
            soft = true;
        } else if content.starts_with("[tool") {
            return false;
        } else {
            return soft;
        }
    }
    false
}

/// Whether the current exchange (since the last message the user typed or a
/// routine injected) already nudged the model or hit a real tool error — then
/// an "unavailable" reply is genuine and must not be retried (no loops).
fn exchange_had_tool_failure(messages: &[ChatMessage]) -> bool {
    for message in messages.iter().rev() {
        let content = message.content.trim_start();
        if message.role == ChatRole::User {
            if content.starts_with(TOOLS_AVAILABLE_NUDGE)
                || content.starts_with(TOOL_ACTION_NUDGE)
                || content.starts_with("[tool error]")
                || (content.starts_with("[tool result]") && content.contains("Tool error"))
            {
                return true;
            }
            if !content.starts_with("[tool") {
                return false;
            }
        }
    }
    false
}

/// Parses a `daily_hours` tool argument into a list of valid hours (0..=23).
/// Accepts a JSON array ("[8,12,16,18]"), or a loose comma/space separated list
/// ("8, 12, 16, 18" or "08:00 12:00"); anything out of range is dropped.
fn parse_daily_hours(raw: &str) -> Vec<u32> {
    let mut hours: Vec<u32> = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<u32>().ok())
        .filter(|h| *h < 24)
        .collect();
    hours.sort_unstable();
    hours.dedup();
    hours
}

/// Short cadence label for a routine in the config panel: fixed times of day
/// ("8am, 12pm…") when set, otherwise the humanised interval ("daily", "hourly").
fn routine_cadence_label(routine: &notiz_services::agents::Routine) -> String {
    if routine.daily_hours.is_empty() {
        humanize_cadence(routine.every_minutes)
    } else {
        let times: Vec<String> = routine
            .daily_hours
            .iter()
            .map(|h| format!("{h:02}:00"))
            .collect();
        format!("daily at {}", times.join(", "))
    }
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

/// Reset the distance from the bottom of the bottom-anchored chat log.
fn scroll_chat_to_bottom() -> Task<Message> {
    iced::widget::operation::scroll_to(
        chat_scroll_id(),
        scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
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
        container(text(label).size(12).color(MUTED))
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
    // Markdown list editing, like Obsidian: Enter continues a list, Tab nests.
    let plain = !press.modifiers.control() && !press.modifiers.alt() && !press.modifiers.logo();
    if plain {
        match press.key.as_ref() {
            Key::Named(Named::Enter) if !press.modifiers.shift() => {
                return Some(text_editor::Binding::Custom(Message::EditorListEnter));
            }
            Key::Named(Named::Backspace) => {
                return Some(text_editor::Binding::Custom(Message::EditorBackspace));
            }
            Key::Named(Named::Tab) => {
                return Some(text_editor::Binding::Custom(Message::EditorIndent(
                    !press.modifiers.shift(),
                )));
            }
            _ => {}
        }
    }
    text_editor::Binding::from_key_press(press)
}

/// The list marker that starts `line`, if any: `(indent, marker)` where marker
/// is `- `, `* `, `+ `, `1. `, `- [ ] ` and so on.
fn list_marker(line: &str) -> Option<(&str, String)> {
    let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let (indent, rest) = line.split_at(indent_len);
    let bullet = ["- ", "* ", "+ "].iter().find(|b| rest.starts_with(**b));
    let mut marker = if let Some(bullet) = bullet {
        (*bullet).to_owned()
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let after = &rest[digits..];
        if digits == 0 || !(after.starts_with(". ") || after.starts_with(") ")) {
            return None;
        }
        rest[..digits + 2].to_owned()
    };
    let after = &rest[marker.len()..];
    for task in ["[ ] ", "[x] ", "[X] "] {
        if after.starts_with(task) {
            marker.push_str(task);
            break;
        }
    }
    Some((indent, marker))
}

/// The marker for the next item: numbers count up, checked tasks restart unchecked.
fn next_list_marker(marker: &str) -> String {
    let marker = marker.replace("[x] ", "[ ] ").replace("[X] ", "[ ] ");
    let digits = marker.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Ok(number) = marker[..digits].parse::<u64>()
    {
        return format!("{}{}", number + 1, &marker[digits..]);
    }
    marker
}

/// Enter inside a list item. Returns `true` when it handled the key.
fn editor_list_enter(editor: &mut text_editor::Content) -> bool {
    let cursor = editor.cursor();
    if cursor.selection.is_some() {
        return false;
    }
    let line_index = cursor.position.line;
    let Some(line) = editor.line(line_index).map(|line| line.text.into_owned()) else {
        return false;
    };
    let Some((indent, marker)) = list_marker(&line) else {
        return false;
    };
    let prefix_len = indent.len() + marker.len();
    let column = cursor.position.column.min(line.len());
    if column < prefix_len {
        return false;
    }
    if line[prefix_len..].trim().is_empty() {
        // An empty item ends the list (or steps out one level), like Obsidian.
        editor.move_to(text_editor::Cursor {
            position: text_editor::Position {
                line: line_index,
                column: 0,
            },
            selection: Some(text_editor::Position {
                line: line_index,
                column: line.len(),
            }),
        });
        let replacement = if indent.is_empty() {
            String::new()
        } else {
            let outer = indent
                .strip_suffix('\t')
                .or_else(|| indent.strip_suffix("    "))
                .or_else(|| indent.strip_suffix("  "))
                .unwrap_or("");
            format!("{outer}{marker}")
        };
        if replacement.is_empty() {
            editor.perform(text_editor::Action::Edit(text_editor::Edit::Backspace));
        } else {
            editor.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                std::sync::Arc::new(replacement),
            )));
        }
        return true;
    }
    editor.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
        std::sync::Arc::new(format!("\n{indent}{}", next_list_marker(&marker))),
    )));
    true
}

/// How many columns a Backspace should erase as one indent level: when the
/// cursor (no selection) sits inside leading whitespace, it removes back to the
/// previous multiple of four (a tab counts as a whole level). `None` means a
/// regular Backspace.
fn soft_tab_before_cursor(editor: &text_editor::Content) -> Option<usize> {
    let cursor = editor.cursor();
    if cursor.selection.is_some() || cursor.position.column == 0 {
        return None;
    }
    let line = editor.line(cursor.position.line)?.text.into_owned();
    let column = cursor.position.column.min(line.len());
    let before = &line[..column];
    if before.ends_with('\t') {
        return Some(1);
    }
    // Only inside the indentation: everything before the cursor is spaces.
    if !before.chars().all(|c| c == ' ') || column < 2 {
        return None;
    }
    let remove = match column % 4 {
        0 => 4,
        partial => partial,
    };
    Some(remove)
}

/// Backspace right after the marker of an empty nested item (`    - `) steps
/// it out one level, undoing the Tab that nested it.
fn backspace_outdents_item(editor: &text_editor::Content) -> bool {
    let cursor = editor.cursor();
    if cursor.selection.is_some() {
        return false;
    }
    let Some(line) = editor
        .line(cursor.position.line)
        .map(|l| l.text.into_owned())
    else {
        return false;
    };
    let Some((indent, marker)) = list_marker(&line) else {
        return false;
    };
    !indent.is_empty()
        && line[indent.len() + marker.len()..].trim().is_empty()
        && cursor.position.column == line.len()
}

/// Backspace one indent level; see [`soft_tab_before_cursor`].
fn editor_soft_backspace(editor: &mut text_editor::Content) -> bool {
    let Some(remove) = soft_tab_before_cursor(editor) else {
        return false;
    };
    let position = editor.cursor().position;
    editor.move_to(text_editor::Cursor {
        position: text_editor::Position {
            line: position.line,
            column: position.column - remove,
        },
        selection: Some(position),
    });
    editor.perform(text_editor::Action::Edit(text_editor::Edit::Backspace));
    true
}

/// Tab / Shift+Tab: indent or outdent the current line(s) by four spaces,
/// keeping the cursor on the same text.
fn editor_indent(editor: &mut text_editor::Content, indent: bool) {
    let cursor = editor.cursor();
    let (first, last) = match cursor.selection {
        Some(selection) => (
            cursor.position.line.min(selection.line),
            cursor.position.line.max(selection.line),
        ),
        None => (cursor.position.line, cursor.position.line),
    };
    let in_list = editor
        .line(first)
        .is_some_and(|line| list_marker(&line.text).is_some());
    // Plain Tab in the middle of normal text inserts spaces at the cursor.
    if indent && cursor.selection.is_none() && !in_list {
        editor.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
            std::sync::Arc::new("    ".to_owned()),
        )));
        return;
    }
    let mut shifts = Vec::new();
    for index in first..=last {
        let Some(line) = editor.line(index).map(|line| line.text.into_owned()) else {
            continue;
        };
        let new_line = if indent {
            if line.trim().is_empty() {
                line.clone()
            } else {
                format!("    {line}")
            }
        } else {
            let leading = line.len() - line.trim_start_matches(' ').len();
            if let Some(rest) = line.strip_prefix('\t') {
                rest.to_owned()
            } else {
                line[leading.min(4)..].to_owned()
            }
        };
        let delta = new_line.len() as isize - line.len() as isize;
        if delta != 0 {
            editor.move_to(text_editor::Cursor {
                position: text_editor::Position {
                    line: index,
                    column: 0,
                },
                selection: Some(text_editor::Position {
                    line: index,
                    column: line.len(),
                }),
            });
            if new_line.is_empty() {
                editor.perform(text_editor::Action::Edit(text_editor::Edit::Backspace));
            } else {
                editor.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                    std::sync::Arc::new(new_line),
                )));
            }
        }
        shifts.push((index, delta));
    }
    let shift = |position: text_editor::Position| {
        let delta = shifts
            .iter()
            .find(|(line, _)| *line == position.line)
            .map_or(0, |(_, delta)| *delta);
        text_editor::Position {
            line: position.line,
            column: (position.column as isize + delta).max(0) as usize,
        }
    };
    editor.move_to(text_editor::Cursor {
        position: shift(cursor.position),
        selection: cursor.selection.map(shift),
    });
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

/// Reads a dropped file as a text attachment for the composer. Rejects files
/// that are too large or not UTF-8 text (e.g. images, PDFs), since the chat
/// endpoints we target take plain text only. Returns a fenced block labelled
/// with the file name so the agent knows what it is looking at.
fn read_text_attachment(path: &std::path::Path) -> Result<String, String> {
    const MAX_BYTES: u64 = 256 * 1024;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let size = std::fs::metadata(path)
        .map_err(|error| format!("Could not open {name}: {error}"))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("{name} is too large to attach (max 256 KB)"));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("Could not read {name}: {error}"))?;
    let content = String::from_utf8(bytes).map_err(|_| format!("{name} is not a text file"))?;
    Ok(format!(
        "Attached file `{name}`:\n```\n{}\n```",
        content.trim_end()
    ))
}

fn computer_key_events(
    event: iced::Event,
    status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    use iced::keyboard::{Key, key::Named};
    // Keys captured by a focused Notiz widget (e.g. the address bar) stay there.
    if status == iced::event::Status::Captured {
        return None;
    }
    let iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
        key,
        modifiers,
        text,
        ..
    }) = event
    else {
        return None;
    };
    let named = match key.as_ref() {
        Key::Character("v" | "V") if modifiers.control() => return Some(Message::ComputerPaste),
        Key::Named(Named::Enter) => "Enter",
        Key::Named(Named::Tab) => "Tab",
        Key::Named(Named::Backspace) => "Backspace",
        Key::Named(Named::Delete) => "Delete",
        Key::Named(Named::Escape) => "Escape",
        Key::Named(Named::ArrowUp) => "ArrowUp",
        Key::Named(Named::ArrowDown) => "ArrowDown",
        Key::Named(Named::ArrowLeft) => "ArrowLeft",
        Key::Named(Named::ArrowRight) => "ArrowRight",
        Key::Named(Named::Home) => "Home",
        Key::Named(Named::End) => "End",
        Key::Named(Named::PageUp) => "PageUp",
        Key::Named(Named::PageDown) => "PageDown",
        _ => {
            if modifiers.control() || modifiers.alt() || modifiers.logo() {
                return None;
            }
            let text = text.filter(|t| !t.chars().any(char::is_control))?;
            return Some(Message::ComputerText(text.to_string()));
        }
    };
    Some(Message::ComputerKey(named))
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
        iced::Event::Window(iced::window::Event::FileDropped(path)) => {
            Some(Message::ChatFileDropped(path))
        }
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::SidebarCursorMoved(position.x, position.y))
        }
        iced::Event::Window(iced::window::Event::Focused) => Some(Message::WindowFocus(true)),
        iced::Event::Window(iced::window::Event::Unfocused) => Some(Message::WindowFocus(false)),
        iced::Event::Window(iced::window::Event::Resized(size)) => {
            Some(Message::WindowResized(size.width))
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
                // Interface zoom: Ctrl+'='/'+' grow, Ctrl+'-'/'_' shrink,
                // Ctrl+'0' reset. Accept both the shifted and unshifted glyphs
                // so it works regardless of keyboard layout.
                Key::Character("=" | "+") if modifiers.control() => Some(Message::ZoomUi(1)),
                Key::Character("-" | "_") if modifiers.control() => Some(Message::ZoomUi(-1)),
                Key::Character("0") if modifiers.control() => Some(Message::ZoomUi(0)),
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
            // Tests must never touch the user's real agent config or history.
            app.agent_store = AgentStore::at(directory.join("agents.json"));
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
        app.app_view = AppView::Notes;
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
    fn explicit_no_confirmation_requests_are_recognised() {
        assert!(skips_confirmation("Salva isso no brain sem confirmação"));
        assert!(skips_confirmation(
            "pode salvar direto, não precisa confirmar"
        ));
        assert!(skips_confirmation("Save it without asking"));
        assert!(!skips_confirmation("Salva isso no brain"));
        assert!(!skips_confirmation("confirma antes de salvar"));
    }

    #[test]
    fn teammate_lookup_promises_and_false_no_access_are_detected() {
        assert!(promised_tool_action(
            "Vou localizar a call de hoje com Gustavo e, em seguida, ler as anotações."
        ));
        assert!(claims_tools_unavailable(
            "Não consigo acessar as ferramentas de calendário e anotações nesta execução."
        ));
        assert!(!promised_tool_action(
            "Localizei a call: Rafael / Gustavo às 15h."
        ));
    }

    #[test]
    fn backspace_removes_a_whole_indent_level() {
        let at = |text: &str, column: usize| {
            let mut editor = text_editor::Content::with_text(text);
            editor.move_to(text_editor::Cursor {
                position: text_editor::Position { line: 0, column },
                selection: None,
            });
            editor
        };
        let mut editor = at("        text", 8);
        assert!(editor_soft_backspace(&mut editor));
        assert_eq!(editor.text().trim_end_matches('\n'), "    text");
        assert_eq!(editor.cursor().position.column, 4);
        // Off-grid indentation snaps back to the previous level.
        let mut editor = at("      text", 6);
        assert!(editor_soft_backspace(&mut editor));
        assert_eq!(editor.text().trim_end_matches('\n'), "    text");
        // Inside words (or one lone space) Backspace stays a normal one.
        assert!(soft_tab_before_cursor(&at("    ab", 6)).is_none());
        assert!(soft_tab_before_cursor(&at(" x", 1)).is_none());
        // An empty nested bullet un-nests instead of eating its marker.
        let editor = at("    - ", 6);
        assert!(backspace_outdents_item(&editor));
        assert!(!backspace_outdents_item(&at("- ", 2)));
        assert!(!backspace_outdents_item(&at("    - a", 7)));
    }

    #[test]
    fn enter_continues_lists_and_tab_nests_them() {
        let at_end = |text: &str, line: usize| {
            let mut editor = text_editor::Content::with_text(text);
            let column = text.lines().nth(line).unwrap_or("").len();
            editor.move_to(text_editor::Cursor {
                position: text_editor::Position { line, column },
                selection: None,
            });
            editor
        };
        // Bullet continues with the same marker and indent.
        let mut editor = at_end("    - item", 0);
        assert!(editor_list_enter(&mut editor));
        assert_eq!(editor.text().trim_end_matches('\n'), "    - item\n    - ");
        // Numbers count up; checked tasks restart unchecked.
        let mut editor = at_end("9. nine", 0);
        assert!(editor_list_enter(&mut editor));
        assert!(editor.text().starts_with("9. nine\n10. "));
        let mut editor = at_end("- [x] done", 0);
        assert!(editor_list_enter(&mut editor));
        assert!(editor.text().starts_with("- [x] done\n- [ ] "));
        // An empty nested item steps out one level; an empty top item ends the list.
        let mut editor = at_end("- a\n    - ", 1);
        assert!(editor_list_enter(&mut editor));
        assert_eq!(editor.text().trim_end_matches('\n'), "- a\n- ");
        let mut editor = at_end("- a\n- ", 1);
        assert!(editor_list_enter(&mut editor));
        assert_eq!(editor.line_count(), 2);
        assert_eq!(
            editor.line(1).map(|l| l.text.into_owned()).as_deref(),
            Some("")
        );
        // Outside a list Enter falls back to the default.
        let mut editor = at_end("plain", 0);
        assert!(!editor_list_enter(&mut editor));
        // Tab nests a list item, Shift+Tab un-nests it, cursor follows the text.
        let mut editor = at_end("- item", 0);
        editor_indent(&mut editor, true);
        assert_eq!(editor.text().trim_end_matches('\n'), "    - item");
        assert_eq!(editor.cursor().position.column, 10);
        editor_indent(&mut editor, false);
        assert_eq!(editor.text().trim_end_matches('\n'), "- item");
        assert_eq!(editor.cursor().position.column, 6);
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
        // Without suggestions, Tab indents like a Markdown editor.
        assert!(matches!(
            link_editor_binding(press(Named::Tab, focused), false, 0),
            Some(text_editor::Binding::Custom(Message::EditorIndent(true)))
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
    fn a_promised_lookup_retries_once_then_reports_no_follow_up_action() {
        use notiz_services::agents::{Completion, StreamEvent};
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.agent_config = AgentConfig::with_defaults();
        let agent = app.agent_config.agents[0].id;
        app.chat_agent = Some(agent);
        app.chat_messages = vec![
            ChatMessage::now(ChatRole::User, "Ele respondeu ao e-mail que mandei?"),
            ChatMessage::now(ChatRole::Assistant, "A prévia não permite confirmar."),
            ChatMessage::now(ChatRole::User, "?"),
        ];
        let reply = "Vou verificar agora o e-mail completo e o histórico da conversa.Desculpe — ainda não confirmei.";
        let done = || {
            Message::ChatStream(
                agent,
                StreamEvent::Done(Completion {
                    content: reply.into(),
                    usage: None,
                }),
            )
        };
        app.chat_sending = true;
        app.working_agent = Some(agent);
        drop(app.update(done()));
        assert_eq!(app.chat_progress_label(), Some("Checking the next step…"));
        assert_eq!(app.chat_response_issue, None);
        assert_eq!(app.chat_messages.last().unwrap().content, TOOL_ACTION_NUDGE);
        assert!(is_internal_message(app.chat_messages.last().unwrap()));

        drop(app.update(done()));
        assert_eq!(app.chat_progress_label(), None);
        assert_eq!(
            app.chat_response_issue,
            Some((agent, ChatResponseIssue::ActionNotRun))
        );
        assert_eq!(app.chat_messages.len(), 5);
        assert_eq!(app.chat_messages.last().unwrap().content, reply);
        assert!(!promised_tool_action(
            "O e-mail chegou hoje. Se quiser, posso verificar a conversa."
        ));
        assert!(!promised_tool_action("Verifiquei o e-mail."));
    }

    #[test]
    fn chat_activity_stays_visible_during_streaming_and_reports_interruption() {
        use notiz_services::agents::StreamEvent;
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4();
        app.chat_agent = Some(agent);
        app.chat_messages = vec![ChatMessage::now(ChatRole::User, "Check my mail")];
        app.chat_at_bottom = false;
        app.chat_sending = true;
        app.working_agent = Some(agent);
        assert_eq!(app.chat_progress_label(), Some("Thinking…"));
        assert!(app.agent_is_working(agent));
        let other = Uuid::new_v4();
        app.chat_agent = Some(other);
        assert!(app.agent_is_working(agent));
        assert!(!app.agent_is_working(other));
        assert_eq!(app.agent_activity_label(other), None);
        app.chat_agent = Some(agent);
        drop(app.update(Message::ChatStream(
            agent,
            StreamEvent::Delta("I'll check.".into()),
        )));
        assert_eq!(app.chat_progress_label(), Some("Writing…"));
        assert!(!app.chat_at_bottom);
        drop(app.update(Message::ChatStream(
            agent,
            StreamEvent::Delta(" {\"tool\":\"search_email\"".into()),
        )));
        assert_eq!(app.chat_progress_label(), Some("Thinking…"));
        drop(app.update(Message::ChatStream(
            agent,
            StreamEvent::Failed("connection lost".into()),
        )));
        assert_eq!(app.chat_progress_label(), None);
        assert_eq!(
            app.chat_response_issue,
            Some((
                agent,
                ChatResponseIssue::Interrupted {
                    detail: "connection lost".to_owned(),
                    retryable: true,
                }
            ))
        );
        assert!(!app.chat_at_bottom);
    }

    #[test]
    fn background_run_stays_with_its_agent_while_another_chat_is_open() {
        use notiz_services::agents::{Completion, StreamEvent};
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let worker = Uuid::new_v4();
        let viewer = Uuid::new_v4();
        app.chat_agent = Some(worker);
        app.chat_messages = vec![ChatMessage::now(ChatRole::User, "Check calendar")];
        app.chat_sending = true;
        app.working_agent = Some(worker);

        drop(app.update(Message::SelectChatAgent(viewer)));
        assert_eq!(app.chat_agent, Some(viewer));
        assert!(app.chat_messages.is_empty());
        assert!(app.agent_is_working(worker));
        assert!(!app.agent_is_working(viewer));
        assert_eq!(app.chat_progress_label(), None);

        drop(app.update(Message::ChatStream(
            worker,
            StreamEvent::Delta("Your next meeting is at 3pm.".into()),
        )));
        assert!(app.chat_messages.is_empty());
        drop(app.update(Message::ChatStream(
            worker,
            StreamEvent::Done(Completion {
                content: "Your next meeting is at 3pm.".into(),
                usage: None,
            }),
        )));
        assert!(app.chat_messages.is_empty());
        assert!(!app.agent_is_working(worker));
        assert!(app.working_agent.is_none());
        assert!(!app.chat_sending);
        assert!(app.working_messages.is_none());
    }

    #[test]
    fn silent_replies_keep_usage_without_visible_bubbles_or_stream_placeholders() {
        use notiz_services::agents::{Completion, StreamEvent, Usage};
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4(); // Not configured: never writes real history.
        app.chat_agent = Some(agent);
        app.chat_messages.clear();
        // The silent [NO_UPDATE] absorption only applies to a routine run, so
        // seed the latest user turn as a routine prompt.
        app.chat_messages
            .push(ChatMessage::now(ChatRole::User, "[routine: test]\ncheck"));
        app.chat_sending = true;
        app.working_agent = Some(agent);
        let usage = Usage {
            prompt_tokens: 20,
            completion_tokens: 3,
            total_tokens: 23,
            cached_tokens: 0,
            decoding_tps: None,
            context_used: None,
        };
        for delta in ["[", "NO_", "UPDATE]"] {
            let _ = app.update(Message::ChatStream(agent, StreamEvent::Delta(delta.into())));
            // Only the seeded routine turn exists; no visible streamed bubble yet.
            assert_eq!(app.chat_messages.len(), 1);
        }
        let _ = app.update(Message::ChatStream(
            agent,
            StreamEvent::Done(Completion {
                content: "[NO_UPDATE]".into(),
                usage: Some(usage),
            }),
        ));
        assert!(!app.chat_sending);
        assert!(app.typing.is_none());
        // The absorbed reply follows the seeded routine turn and stays internal.
        assert!(is_internal_message(&app.chat_messages[1]));
        assert_eq!(app.chat_messages[1].usage, Some(usage));
        for content in [
            "",
            " \n\t",
            "[NO_UPDATE]",
            "[NO_UPDATE] Não encontrei novas respostas.",
        ] {
            assert!(is_internal_message(&ChatMessage::now(
                ChatRole::Assistant,
                content
            )));
        }
        assert!(!is_internal_message(&ChatMessage::now(
            ChatRole::Assistant,
            "A new email arrived."
        )));
    }

    #[test]
    fn no_update_during_a_normal_chat_is_salvaged_not_swallowed() {
        use notiz_services::agents::Completion;
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4();
        app.chat_agent = Some(agent);
        app.chat_messages.clear();
        // A real user question (not a routine): the model wrongly leads with the
        // routine-only marker, but the turn must still produce a visible bubble.
        app.chat_messages
            .push(ChatMessage::now(ChatRole::User, "send me a test email"));
        let _ = app.apply_completion(
            agent,
            Completion {
                content: "[NO_UPDATE] I couldn't find the pricing email.".into(),
                usage: None,
            },
            false,
        );
        let last = app.chat_messages.last().unwrap();
        assert_eq!(last.role, ChatRole::Assistant);
        assert_eq!(last.content, "I couldn't find the pricing email.");
        assert!(!is_internal_message(last));
        assert!(is_silent_reply("Vou verificar. [NO_UPDATE]"));
    }

    #[test]
    fn chat_pages_count_bubbles_and_stay_anchored_across_compaction() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4(); // No configured agent: no real persistence.
        app.chat_agent = Some(agent);
        app.chat_messages.clear();
        for index in 0..70 {
            app.chat_messages.push(ChatMessage::now(
                ChatRole::Assistant,
                format!("answer {index}"),
            ));
            for _ in 0..4 {
                app.chat_messages
                    .push(ChatMessage::now(ChatRole::User, "[tool result]\ninternal"));
            }
        }
        app.chat_start = chat_page_start(&app.chat_messages, app.chat_messages.len());
        assert_eq!(app.chat_messages[app.chat_start].content, "answer 40");
        let _ = app.update(Message::ChatRevealOlder);
        assert_eq!(app.chat_messages[app.chat_start].content, "answer 10");
        // A summary before the page adjusts the index, not the oldest bubble.
        let _ = app.update(Message::Compacted(agent, Ok(("older summary".into(), 5))));
        assert_eq!(app.chat_messages[app.chat_start].content, "answer 10");
        // Summaries inside the page and new replies cannot evict loaded bubbles.
        let start = app.chat_start;
        let _ = app.update(Message::Compacted(agent, Ok(("new summary".into(), 250))));
        app.chat_messages
            .push(ChatMessage::now(ChatRole::Assistant, "new reply"));
        assert_eq!(app.chat_start, start);
        assert_eq!(app.chat_messages[app.chat_start].content, "answer 10");
        let _ = app.update(Message::ChatRevealOlder);
        assert_eq!(app.chat_start, 0);
        assert_eq!(app.chat_messages[0].content, "answer 0");
        assert_eq!(
            app.chat_messages
                .iter()
                .filter(|m| m.content.starts_with("answer "))
                .count(),
            70
        );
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
    fn context_window_keeps_recent_turns_and_never_drops_the_last() {
        let msg = |text: &str| ChatMessage::now(ChatRole::User, text.to_owned());
        // A long history well over the budget.
        let history: Vec<ChatMessage> = (0..50)
            .map(|i| msg(&format!("{i}: {}", "x".repeat(500))))
            .collect();
        let picked = context_window(&history, &[]);
        assert!(picked.len() < history.len(), "should trim old turns");
        // The newest turn is preserved.
        assert_eq!(
            picked.last().unwrap().content,
            history.last().unwrap().content
        );
        // Total stays within budget.
        let total: usize = picked.iter().map(|m| m.content.len()).sum();
        assert!(total <= CONTEXT_CHAR_BUDGET);
    }

    #[test]
    fn context_window_sends_the_last_turn_even_if_huge() {
        let big = ChatMessage::now(ChatRole::User, "y".repeat(CONTEXT_CHAR_BUDGET * 3));
        let picked = context_window(std::slice::from_ref(&big), &[]);
        assert_eq!(picked.len(), 1);
    }

    #[test]
    fn build_context_prepends_latest_summary_and_drops_pre_summary_turns() {
        let mut history = vec![
            ChatMessage::now(ChatRole::User, "old question"),
            ChatMessage::now(ChatRole::Assistant, "old answer"),
        ];
        history.push(ChatMessage {
            role: ChatRole::System,
            content: format!("{SUMMARY_MARKER} user asked X; decided Y"),
            at: None,
            usage: None,
        });
        history.push(ChatMessage::now(ChatRole::User, "new question"));

        let built = build_context(&history, &[]);
        // First sent message is the summary context, not the raw "[summary]".
        assert!(built[0].content.starts_with("Conversation summary so far"));
        assert!(built[0].content.contains("decided Y"));
        // The pre-summary turns are gone; the post-summary turn survives.
        assert!(built.iter().any(|m| m.content == "new question"));
        assert!(!built.iter().any(|m| m.content == "old question"));
    }

    #[test]
    fn text_attachment_reads_and_fences_but_rejects_binary() {
        let dir = std::env::temp_dir().join(format!("notiz-attach-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("notes.md");
        std::fs::write(&text, "# Title\nbody\n").unwrap();
        let block = read_text_attachment(&text).unwrap();
        assert!(block.contains("Attached file `notes.md`"));
        assert!(block.contains("# Title\nbody"));
        // Invalid UTF-8 is refused rather than corrupting the composer.
        let binary = dir.join("blob.bin");
        std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        assert!(read_text_attachment(&binary).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn followups_split_only_from_a_trailing_marker_line() {
        // A reply with a trailing marker: the body loses it, chips get the items.
        let (body, chips) =
            split_followups("Here is the summary.\nFollow-ups: What next? | Show the PDI | ");
        assert_eq!(body, "Here is the summary.");
        assert_eq!(chips, vec!["What next?", "Show the PDI"]);
        // No marker: content is returned unchanged with no chips.
        let (body, chips) = split_followups("Just a normal answer about follow-ups in general.");
        assert_eq!(body, "Just a normal answer about follow-ups in general.");
        assert!(chips.is_empty());
        // Marker present but empty after it: not treated as a follow-ups line.
        let (body, chips) = split_followups("Answer.\nFollow-ups:   ");
        assert_eq!(body, "Answer.\nFollow-ups:   ");
        assert!(chips.is_empty());
    }

    #[test]
    fn compaction_never_splits_a_question_from_its_tool_calls() {
        let m = |role, content: &str| ChatMessage::now(role, content);
        let messages = vec![
            m(ChatRole::User, "old question"),
            m(ChatRole::Assistant, "old answer"),
            m(ChatRole::User, "show me the 8/11 email"),
            m(
                ChatRole::Assistant,
                r#"{"tool":"search_email","args":{"query":"x"}}"#,
            ),
            m(ChatRole::User, "[tool result]\n1. id=a"),
            m(
                ChatRole::Assistant,
                r#"{"tool":"read_email","args":{"id":"a"}}"#,
            ),
            m(ChatRole::User, "[tool result]\nFrom: x"),
            m(ChatRole::User, "and the next one?"),
        ];
        // Keeps the last two typed exchanges whole: the split lands on the
        // typed question at index 2, never on a tool call or tool result.
        assert_eq!(compaction_split(&messages, 0), Some(2));
        // Nothing older than the kept exchanges: no compaction.
        assert_eq!(compaction_split(&messages, 2), None);
        assert_eq!(compaction_split(&messages[..2], 0), None);
    }

    #[test]
    fn latest_reply_ignores_user_turns_tool_calls_and_silent_replies() {
        let at = |role, content: &str, ts| ChatMessage {
            role,
            content: content.into(),
            at: Some(ts),
            usage: None,
        };
        let messages = vec![
            at(ChatRole::Assistant, "Here are your emails.", 10),
            at(ChatRole::User, "thanks", 20),
            at(ChatRole::Assistant, "[NO_UPDATE]", 30),
            at(
                ChatRole::Assistant,
                r#"{"tool":"list_messages","args":{}}"#,
                40,
            ),
        ];
        // Only the visible reply at t=10 counts; later turns aren't messages
        // the user would read.
        assert_eq!(latest_reply_at(&messages), Some(10));
        assert_eq!(latest_reply_at(&[]), None);
    }

    #[test]
    fn note_preview_strips_markdown_and_a_repeated_title() {
        assert_eq!(
            note_preview("Ideas", "# Ideas\n\nA quick note with **bold** text."),
            "A quick note with bold text."
        );
        assert_eq!(note_preview("Other", "Plain body"), "Plain body");
    }

    #[test]
    fn alert_marker_splits_title_and_body_only_for_assistant() {
        // An assistant [alert] parses into (title, body) with the marker gone.
        let msg = ChatMessage::now(ChatRole::Assistant, "[alert] Weekly moved\n09:30 -> 11:30");
        let (kind, title, body) = alert_content(&msg).expect("assistant alert parses");
        assert_eq!(kind, AlertKind::Change);
        assert_eq!(title, "Weekly moved");
        assert_eq!(body, "09:30 -> 11:30");
        // Title-only alert yields an empty body, still a card.
        let only = ChatMessage::now(ChatRole::Assistant, "[alert] Standup cancelled");
        assert_eq!(
            alert_content(&only),
            Some((
                AlertKind::Change,
                "Standup cancelled".to_owned(),
                String::new()
            ))
        );
        // New and cancelled meetings get their own (green / red) kinds.
        let new = ChatMessage::now(ChatRole::Assistant, "[alert:new] 1:1 with Ana\nThu 10:00");
        assert_eq!(alert_content(&new).map(|a| a.0), Some(AlertKind::New));
        let gone = ChatMessage::now(ChatRole::Assistant, "[alert:cancel] Weekly cancelled");
        assert_eq!(
            alert_content(&gone),
            Some((
                AlertKind::Cancel,
                "Weekly cancelled".to_owned(),
                String::new()
            ))
        );
        // A user turn that happens to start with the marker is never an alert.
        let user = ChatMessage::now(ChatRole::User, "[alert] not a card");
        assert!(alert_content(&user).is_none());
        // Ordinary prose is not an alert.
        assert!(alert_content(&ChatMessage::now(ChatRole::Assistant, "hello")).is_none());
    }

    #[test]
    fn inline_enumerations_become_one_item_per_line() {
        assert_eq!(
            split_inline_enumeration("1) Jorune: sent a sample. 2) Silton: meeting on 02/12, 10h."),
            "1. Jorune: sent a sample.\n2. Silton: meeting on 02/12, 10h."
        );
        assert_eq!(
            split_inline_enumeration("Only one item 1) here"),
            "Only one item 1) here"
        );
        assert_eq!(split_inline_enumeration("1) a\n2) b"), "1) a\n2) b");
    }

    #[test]
    fn summary_helpers_detect_and_strip_marker() {
        let msg = ChatMessage {
            role: ChatRole::System,
            content: format!("{SUMMARY_MARKER}  notes here "),
            at: None,
            usage: None,
        };
        assert!(is_summary(&msg));
        assert_eq!(summary_text(&msg), "notes here");
        assert!(!is_summary(&ChatMessage::now(ChatRole::User, "hi")));
    }

    #[test]
    fn compaction_inserts_summary_without_dropping_raw_turns() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        // A self-contained agent so the test never depends on (or touches) the
        // real agents config.
        let agent = Uuid::new_v4();
        app.agent_config.agents.push(Agent {
            id: agent,
            name: "Tester".to_owned(),
            provider_id: Uuid::nil(),
            model: String::new(),
            role: String::new(),
            icon: "0".to_owned(),
            color: String::new(),
            memory_enabled: false,
            enabled_plugins: Vec::new(),
            team_id: None,
            can_delegate: false,
            private_computer: false,
        });
        app.chat_agent = Some(agent);
        app.chat_messages = vec![
            ChatMessage::now(ChatRole::User, "first question"),
            ChatMessage::now(ChatRole::Assistant, "first answer"),
            ChatMessage::now(ChatRole::User, "second question"),
            ChatMessage::now(ChatRole::Assistant, "second answer"),
        ];
        // Summarize the first two turns (replaced = 2): the summary divider is
        // inserted at index 2 and every raw turn is preserved around it.
        let _ = app.update(Message::Compacted(
            agent,
            Ok(("they greeted".to_owned(), 2)),
        ));
        assert_eq!(app.chat_messages.len(), 5);
        assert!(is_summary(&app.chat_messages[2]));
        assert_eq!(app.chat_messages[0].content, "first question");
        assert_eq!(app.chat_messages[4].content, "second answer");
        // What the model would see stays small: only the summary + the turns
        // after it, never the folded raw ones.
        let built = build_context(&app.chat_messages, &[]);
        assert!(built[0].content.starts_with("Conversation summary so far"));
        assert!(!built.iter().any(|m| m.content == "first question"));
        assert!(built.iter().any(|m| m.content == "second answer"));
    }

    #[test]
    fn replies_find_the_original_email_and_require_a_full_read() {
        let msg = |role, content: &str| ChatMessage {
            role,
            content: content.to_owned(),
            at: None,
            usage: None,
        };
        let search = msg(
            ChatRole::User,
            "[tool result]\n1. id=aaa | From: Driva <n@clickup.com> | Subject: Bug | date\n   x\n\
             2. id=bbb | From: Fabiano Santos <fabiano@gasmig.com.br> | Subject: Gasmig - Projeto Cemig | date\n   Olá",
        );
        let history = vec![
            msg(ChatRole::User, "quais e-mails chegaram?"),
            search,
            msg(ChatRole::Assistant, "Nova resposta do Fabiano."),
            msg(ChatRole::User, "quero responder o Fabiano"),
        ];
        assert_eq!(
            infer_reply_to(
                &history,
                "fabiano@gasmig.com.br",
                "Re: Gasmig - Projeto Cemig"
            )
            .as_deref(),
            Some("bbb")
        );
        assert_eq!(
            infer_reply_to(&history, "", "RE: gasmig - projeto cemig").as_deref(),
            Some("bbb")
        );
        assert_eq!(infer_reply_to(&history, "someone@else.com", "Hello"), None);
        assert_eq!(
            seen_email_by_id(&history, "bbb").map(|(from, _)| display_sender(&from).to_owned()),
            Some("Fabiano Santos".to_owned())
        );
        // Only a preview was seen: the full read is still required.
        assert!(!read_in_exchange(&history, "bbb"));
        let mut read = history.clone();
        read.push(msg(
            ChatRole::User,
            "[tool result]\nId: bbb\nFrom: Fabiano <fabiano@gasmig.com.br>\nSubject: Gasmig\n\nTexto completo",
        ));
        assert!(read_in_exchange(&read, "bbb"));
    }

    #[test]
    fn computer_helpers_read_frames_label_steps_and_forward_keys() {
        // Minimal JPEG header: SOI, APP0 (len 16), SOF0 with 800x1280.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend([0; 14]);
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x03, 0x20, 0x05, 0x00, 0x03]);
        jpeg.extend([0; 8]);
        assert_eq!(jpeg_size(&jpeg), Some((1280, 800)));
        assert_eq!(jpeg_size(b"not a jpeg"), None);

        let call = |tool: &str, url: &str| notiz_services::agents::ToolCall {
            tool: tool.to_owned(),
            account: None,
            args: [("url".to_owned(), url.to_owned())].into(),
        };
        assert_eq!(
            computer_activity(&call(
                "browser_open",
                "https://news.ycombinator.com/item?id=1"
            )),
            "Opening news.ycombinator.com…"
        );
        assert_eq!(computer_activity(&call("browser_type", "")), "Typing…");

        let key = |key, text: Option<&str>| {
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key,
                modified_key: iced::keyboard::Key::Unidentified,
                physical_key: iced::keyboard::key::Physical::Unidentified(
                    iced::keyboard::key::NativeCode::Unidentified,
                ),
                location: iced::keyboard::Location::Standard,
                modifiers: iced::keyboard::Modifiers::empty(),
                text: text.map(Into::into),
                repeat: false,
            })
        };
        let window = iced::window::Id::unique();
        let ignored = iced::event::Status::Ignored;
        assert!(matches!(
            computer_key_events(
                key(iced::keyboard::Key::Character("a".into()), Some("a")),
                ignored,
                window
            ),
            Some(Message::ComputerText(t)) if t == "a"
        ));
        assert!(matches!(
            computer_key_events(
                key(
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
                    Some("\r")
                ),
                ignored,
                window
            ),
            Some(Message::ComputerKey("Enter"))
        ));
        // Keys typed into a focused Notiz field never leak to the browser.
        assert!(
            computer_key_events(
                key(iced::keyboard::Key::Character("a".into()), Some("a")),
                iced::event::Status::Captured,
                window
            )
            .is_none()
        );
    }

    #[test]
    fn routine_runs_see_recent_chat_and_only_good_earlier_results() {
        let msg = |role, content: &str| ChatMessage {
            role,
            content: content.to_owned(),
            at: None,
            usage: None,
        };
        let mut history = vec![msg(ChatRole::User, "oldest typed turn")];
        for i in 0..12 {
            history.push(msg(ChatRole::User, &format!("chat {i}")));
            history.push(msg(ChatRole::Assistant, &format!("reply {i}")));
        }
        let run = |reply: &str| {
            vec![
                msg(ChatRole::User, "[routine: Mail]\nCheck mail."),
                msg(ChatRole::Assistant, r#"{"tool":"search_email","args":{}}"#),
                msg(ChatRole::User, "[tool result]\n1. id=x"),
                msg(ChatRole::Assistant, reply),
            ]
        };
        history.extend(run("good result A"));
        history.extend(run("Não foi possível: a ferramenta não está disponível."));
        history.extend(vec![
            msg(ChatRole::User, "[routine: Other]\nX"),
            msg(ChatRole::Assistant, "other routine result"),
        ]);
        history.extend(run("good result B"));
        history.extend(run("good result C"));
        history.push(msg(ChatRole::User, "[routine: Mail]\nCheck mail."));

        assert_eq!(routine_title(&history).as_deref(), Some("Mail"));
        let context = routine_context(&history);
        let texts: Vec<&str> = context.iter().map(|m| m.content.as_str()).collect();
        // The 10 latest chat turns only.
        assert!(texts.contains(&"reply 11") && texts.contains(&"chat 7"));
        assert!(!texts.contains(&"reply 6") && !texts.contains(&"oldest typed turn"));
        // The last two good results of this routine; failures and other routines stay out.
        assert!(texts.contains(&"good result B") && texts.contains(&"good result C"));
        assert!(!texts.contains(&"good result A"));
        assert!(!texts.iter().any(|t| t.contains("não está disponível")));
        assert!(!texts.contains(&"other routine result"));
        assert!(!texts.contains(&"[tool result]\n1. id=x"));
        assert_eq!(texts.last(), Some(&"[routine: Mail]\nCheck mail."));
    }

    #[test]
    fn a_run_that_only_notified_is_remembered_so_it_is_not_repeated() {
        let msg = |role, content: &str| ChatMessage {
            role,
            content: content.to_owned(),
            at: None,
            usage: None,
        };
        let history = vec![
            msg(ChatRole::User, "[routine: Agenda]\nCheck."),
            msg(
                ChatRole::Assistant,
                "Checking your agenda.\n{\"tool\":\"list_events\",\"args\":{}}",
            ),
            msg(ChatRole::User, "[tool result]\n1. Fornecedores 13:30"),
            msg(
                ChatRole::System,
                &notification_record("New: Fornecedores", "13h30"),
            ),
            msg(ChatRole::User, "[routine: Agenda]\nCheck."),
        ];
        let context = routine_context(&history);
        let earlier = context
            .iter()
            .find(|m| m.content.contains("Fornecedores") && m.role == ChatRole::Assistant)
            .expect("the earlier notification is in context");
        assert!(earlier.content.starts_with("(already notified the user)"));
        // The tool-call lead-in is not taken as that run's result.
        assert!(
            !context
                .iter()
                .any(|m| m.content.starts_with("Checking your agenda"))
        );
    }

    #[test]
    fn direct_email_queries_extract_sender_and_time_window() {
        let jorune = Notiz::direct_email_query("A Jorune me mandou mais algum email?").unwrap();
        assert!(jorune.0.contains("from:\"jorune\""));
        assert!(jorune.0.contains("-in:sent"));
        let xverum = Notiz::direct_email_query("quais mensagens da Xverum chegaram hoje?").unwrap();
        assert!(xverum.0.contains("from:\"xverum\""));
        assert!(xverum.0.contains("after:") && xverum.0.contains("before:"));
        let reply =
            Notiz::direct_email_query("quero ver a resposta do ultimo email da jorune").unwrap();
        assert!(reply.0.contains("from:\"jorune\""));
        assert_eq!(reply.1, DirectEmailMode::LatestReply);
        for prompt in [
            "quero ver o ultimo email da jorune por favor",
            "Quero ver o último e-mail da Jorune, por favor!",
        ] {
            assert_eq!(
                Notiz::direct_email_query(prompt),
                Some((
                    "from:\"jorune\" -in:sent".to_owned(),
                    DirectEmailMode::LatestReply
                ))
            );
        }
        assert_eq!(Notiz::direct_email_query("oi"), None);
        assert_eq!(
            Notiz::direct_email_query("quero ver o ultimo email da jorune e responder"),
            None
        );
        assert_eq!(
            Notiz::direct_email_query("me mostre minhas notas de hoje"),
            None
        );
    }

    #[test]
    fn latest_email_followup_reuses_opened_card_without_send_intent() {
        let history = vec![
            ChatMessage::now(ChatRole::User, "quero ver o ultimo email da jorune"),
            ChatMessage::now(
                ChatRole::User,
                "[tool result]\nId: abc\nFrom: Jorune\nTo: me\nSubject: Re: Topic\n\nLatest reply only",
            ),
            ChatMessage::now(ChatRole::System, OPENED_EMAIL_CARD),
            ChatMessage::now(ChatRole::User, "quero apenas a ultima dela por favor"),
        ];
        let card = latest_email_followup_card(&history, "quero apenas a ultima dela por favor")
            .expect("the opened email should answer the follow-up");
        assert_eq!(card, 2);
        assert!(current_request_is_read_only_email(&history));
        assert!(!current_request_is_read_only_email(&[ChatMessage::now(
            ChatRole::User,
            "responda a Jorune e envie o email"
        )]));
    }

    #[test]
    fn latest_email_opens_gmail_without_a_model_and_greeting_does_not_resume_it() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.agent_config = AgentConfig::with_defaults();
        app.agent_config.providers.clear();
        let agent = &mut app.agent_config.agents[0];
        agent.enabled_plugins.push(plugins::GMAIL_ID.to_owned());
        let agent_id = agent.id;
        app.chat_agent = Some(agent_id);
        let gmail = app.agent_config.plugin_mut(plugins::GMAIL_ID);
        gmail.enabled = true;
        gmail.accounts = vec![ConnectedAccount::new("work@example.com")];

        let prompt = "quero ver o ultimo email da jorune por favor";
        app.chat_messages = vec![ChatMessage::now(ChatRole::User, prompt)];
        // Inspect transitions without polling network tasks or using OAuth.
        drop(app.start_turn(agent_id));
        assert_eq!(app.chat_progress_label(), Some("Consulting Gmail…"));
        drop(app.update(Message::GmailMessageLoaded(
            agent_id,
            "work@example.com".into(),
            Err("Gmail lookup timed out.".into()),
        )));
        assert!(app.can_retry_chat(agent_id));
        drop(app.update(Message::RetryChat(agent_id)));
        assert_eq!(app.chat_messages.len(), 1);
        assert_eq!(app.chat_progress_label(), Some("Consulting Gmail…"));
        drop(app.update(Message::GmailMessageLoaded(
            agent_id,
            "work@example.com".into(),
            Ok(Some((
                "abc123".into(),
                "Id: abc123\nFrom: Jorune\nTo: work@example.com\nSubject: Proposal\n\nReply body"
                    .into(),
            ))),
        )));
        assert_eq!(app.chat_progress_label(), None);
        assert!(is_opened_email(app.chat_messages.last().unwrap()));
        assert_eq!(
            opened_email_fields(&app.chat_messages[2]).unwrap().3,
            "Reply body"
        );

        app.chat_input = "oi".into();
        drop(app.update(Message::SendChat));
        assert_eq!(app.working_agent, None);
        assert_eq!(
            app.chat_messages.last().unwrap().content,
            "Olá! Como posso ajudar?"
        );
        assert!(app.chat_response_issue.is_none());
    }

    #[test]
    fn full_email_requests_use_only_an_unambiguous_gmail_result() {
        let mut history = vec![
            ChatMessage::now(ChatRole::User, "busque os emails da Jorūnė"),
            ChatMessage::now(
                ChatRole::Assistant,
                r#"{"tool":"search_email","account":"work@example.com","args":{"query":"Jorūnė"}}"#,
            ),
            ChatMessage::now(
                ChatRole::User,
                "[tool result]\n1. id=abc123 | From: Jorūnė | Subject: Proposal | date\n   Preview...\n",
            ),
            ChatMessage::now(ChatRole::Assistant, "Encontrei um e-mail."),
            ChatMessage::now(ChatRole::User, "veja o e-mail completo"),
        ];
        let expected = Some(("abc123".to_owned(), Some("work@example.com".to_owned())));
        assert_eq!(latest_email_for_full_read(&history, 4), expected);
        assert_eq!(latest_email_for_full_read(&history[..3], 0), expected);
        assert_eq!(latest_email_for_full_read(&history[2..], 2), None);
        history[2]
            .content
            .push_str("2. id=def456 | From: Jorūnė | Subject: Another | date\n");
        assert_eq!(latest_email_for_full_read(&history, 4), None);
    }

    #[test]
    fn full_email_fallback_routes_through_chat_once_even_if_the_read_fails() {
        use notiz_services::agents::{Completion, parse_tool_call};
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        app.agent_config = AgentConfig::with_defaults();
        let agent = &mut app.agent_config.agents[0];
        agent.enabled_plugins.push(plugins::GMAIL_ID.to_owned());
        let agent_id = agent.id;
        app.chat_agent = Some(agent_id);
        let gmail = app.agent_config.plugin_mut(plugins::GMAIL_ID);
        gmail.enabled = true;
        gmail.accounts = vec![
            plugins::ConnectedAccount::new("personal@example.com"),
            plugins::ConnectedAccount::new("work@example.com"),
        ];
        app.chat_messages = vec![
            ChatMessage::now(ChatRole::User, "show me the full email"),
            ChatMessage::now(
                ChatRole::Assistant,
                r#"{"tool":"search_email","account":"work@example.com"}"#,
            ),
            ChatMessage::now(
                ChatRole::User,
                "[tool result]\n1. id=abc123 | From: Jorūnė | Subject: Proposal | date\n",
            ),
        ];
        let prose = "I only have the preview.";
        let completion = || Completion {
            content: prose.to_owned(),
            usage: None,
        };
        // Inspect the queued operation without polling it or touching Gmail.
        drop(app.apply_completion(agent_id, completion(), false));
        assert!(app.chat_sending);
        assert_eq!(app.chat_progress_label(), Some("Consulting Gmail…"));
        assert_eq!(app.tool_depth, 1);
        let last = app.chat_messages.last().unwrap();
        assert!(is_internal_message(last));
        let call = parse_tool_call(&last.content).unwrap();
        assert_eq!(call.tool, "read_email");
        assert_eq!(call.arg("id"), "abc123");
        assert_eq!(call.account.as_deref(), Some("work@example.com"));

        drop(app.update(Message::ToolFinished(agent_id, Err("offline".into()))));
        drop(app.apply_completion(agent_id, completion(), false));
        assert_eq!(app.tool_depth, 1);
        assert_eq!(app.chat_messages.last().unwrap().content, prose);
    }

    #[test]
    fn full_email_detector_handles_the_explicit_phrases_only() {
        for request in [
            "me mostra o corpo completo",
            "ler a mensagem inteira",
            "read the message in full",
            "complete email please",
        ] {
            assert!(asks_for_full_email(request), "{request}");
        }
        for request in ["resuma o e-mail", "qual o desconto?", "procure a conversa"] {
            assert!(!asks_for_full_email(request), "{request}");
        }
    }

    #[test]
    fn unavailable_claims_are_nudged_once_unless_a_tool_really_failed() {
        let msg = |role, content: &str| ChatMessage {
            role,
            content: content.to_owned(),
            at: None,
            usage: None,
        };
        assert!(claims_tools_unavailable(
            "Não foi possível verificar os e-mails nesta execução porque a ferramenta de busca não está disponível."
        ));
        assert!(claims_tools_unavailable(
            "Não consigo rodar agora: a conta rafael@driva.com.br continua desconectada."
        ));
        assert!(!claims_tools_unavailable(
            "Resumo: Bruno enviou os arquivos."
        ));

        let routine = msg(ChatRole::User, "[routine: Resumo]\nVerifique os e-mails.");
        // Fresh run, model gave up without trying: nudge.
        assert!(!exchange_had_tool_failure(std::slice::from_ref(&routine)));
        // Already nudged in this run: don't loop.
        assert!(exchange_had_tool_failure(&[
            routine.clone(),
            msg(ChatRole::Assistant, "indisponível"),
            msg(ChatRole::User, TOOLS_AVAILABLE_NUDGE),
        ]));
        // A real tool error in this run: the claim is genuine.
        assert!(exchange_had_tool_failure(&[
            routine.clone(),
            msg(ChatRole::Assistant, "{\"tool\":\"search_email\"}"),
            msg(
                ChatRole::User,
                "[tool result]\nTool error: account is not connected"
            ),
        ]));
        // An old failure before the current run doesn't count.
        assert!(!exchange_had_tool_failure(&[
            msg(ChatRole::User, "[tool result]\nTool error: invalid_grant"),
            routine,
        ]));
    }

    #[test]
    fn a_sent_email_leaves_a_collapsible_card_outside_model_context() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4();
        app.chat_agent = Some(agent);
        let sent = PendingTool {
            agent_id: agent,
            plugin_id: "gmail".to_owned(),
            account_id: Uuid::nil(),
            account_label: "me@example.com".to_owned(),
            call: notiz_services::agents::ToolCall {
                tool: "send_email".to_owned(),
                account: None,
                args: [
                    ("to".to_owned(), "bruno@x.com".to_owned()),
                    ("subject".to_owned(), "Re: Delivery".to_owned()),
                    ("body".to_owned(), "Hi Bruno,\n\nThanks!".to_owned()),
                ]
                .into_iter()
                .collect(),
            },
            edited: false,
        };
        // A failed send leaves no card.
        app.sending_email = Some(sent.clone());
        let _ = app.update(Message::ToolFinished(agent, Err("boom".to_owned())));
        assert!(!app.chat_messages.iter().any(is_sent_email));
        // A confirmed send does.
        app.sending_email = Some(sent);
        let _ = app.update(Message::ToolFinished(agent, Ok("Email sent.".to_owned())));
        let card = app.chat_messages.iter().find(|m| is_sent_email(m)).unwrap();
        assert_eq!(
            sent_email_fields(card),
            Some((
                "me@example.com",
                "bruno@x.com",
                "Re: Delivery",
                "Hi Bruno,\n\nThanks!"
            ))
        );
        assert!(is_chat_item(card));
        assert!(
            !build_context(&app.chat_messages, &[])
                .iter()
                .any(is_sent_email)
        );
        assert!(app.sending_email.is_none());
    }

    #[test]
    fn an_inbound_call_folds_its_tool_turns_and_reply_into_one_chip() {
        let msg = |role, content: &str| ChatMessage {
            role,
            content: content.to_owned(),
            at: None,
            usage: None,
        };
        let history = vec![
            msg(ChatRole::User, "oi"),
            msg(ChatRole::Assistant, "olá"),
            msg(ChatRole::User, "(from Nixie) pegue as notas da call"),
            msg(
                ChatRole::Assistant,
                r#"{"tool":"read_notes","account":"a","args":{"id":"x"}}"#,
            ),
            msg(ChatRole::User, "[tool result]\nnotas..."),
            msg(ChatRole::Assistant, "**Título:** Rafael / Gustavo"),
            msg(ChatRole::User, "e amanhã?"),
        ];
        let (end, reply) = call_extent(&history, 2);
        assert_eq!(end, 6, "the user's own next message is outside the call");
        assert_eq!(reply.as_deref(), Some("**Título:** Rafael / Gustavo"));
        // A call still running has no reply yet and runs to the end.
        let (end, reply) = call_extent(&history[..5], 2);
        assert_eq!((end, reply), (5, None));
    }

    #[test]
    fn an_approval_stays_in_its_own_agents_chat() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let pending = |agent: Uuid, body: &str| PendingTool {
            agent_id: agent,
            plugin_id: plugins::BRAIN_ID.to_owned(),
            account_id: Uuid::nil(),
            account_label: String::new(),
            call: notiz_services::agents::ToolCall {
                tool: "create_note".to_owned(),
                account: None,
                args: [("body".to_owned(), body.to_owned())].into_iter().collect(),
            },
            edited: false,
        };
        let (nixie, mailer) = (Uuid::new_v4(), Uuid::new_v4());
        app.pending_tools
            .insert(nixie, pending(nixie, "nixie note"));
        // Mailer is on screen: Nixie's card must not appear or be actionable.
        app.chat_agent = Some(mailer);
        let _ = app.update(Message::DraftField("subject", "x".to_owned()));
        assert!(app.visible_pending().is_none());
        assert!(app.take_visible_pending().is_none());
        assert!(!app.pending_tools[&nixie].edited);
        // A second agent's approval does not overwrite the first.
        app.pending_tools
            .insert(mailer, pending(mailer, "mailer note"));
        assert_eq!(app.pending_tools.len(), 2);
        // Back on Nixie, its own card and draft body come back.
        app.chat_agent = Some(nixie);
        let _ = app.update(Message::ToggleHandoff(0));
        assert_eq!(
            app.visible_pending().unwrap().call.arg("body"),
            "nixie note"
        );
        assert_eq!(app.draft_body.text().trim_end(), "nixie note");
        assert!(app.take_visible_pending().is_some());
        assert!(app.pending_tools.contains_key(&mailer));
    }

    #[test]
    fn a_false_no_access_after_the_soft_nudge_gets_one_firm_retry() {
        let msg = |role, content: &str| ChatMessage::now(role, content);
        let mut history = vec![
            msg(ChatRole::User, "quero meus tickets"),
            msg(ChatRole::User, TOOL_ACTION_NUDGE),
        ];
        assert!(exchange_nudged_without_failure(&history));
        history.push(msg(ChatRole::User, TOOLS_AVAILABLE_NUDGE));
        assert!(!exchange_nudged_without_failure(&history), "only once");
        let failed = vec![
            msg(ChatRole::User, "quero meus tickets"),
            msg(ChatRole::User, "[tool result]\nTool error: 401"),
            msg(ChatRole::User, TOOL_ACTION_NUDGE),
        ];
        assert!(
            !exchange_nudged_without_failure(&failed),
            "a real failure is genuine"
        );
        assert!(claims_tools_unavailable(
            "No momento, não consigo consultar a lista de tarefas do ClickUp nesta conversa."
        ));
    }

    #[test]
    fn a_teammate_reply_never_passes_raw_tool_json_upstream() {
        let reply = "Vou ler o segundo.\n\n{\"tool\":\"read_notes\",\"args\":{\"doc_id\":\"x\"}}";
        assert_eq!(prose_without_tool_call(reply), "Vou ler o segundo.");
        assert!(prose_without_tool_call("{\"tool\":\"read_notes\"}").starts_with("(No final"));
    }

    #[test]
    fn routines_missed_while_closed_each_run_once_in_turn() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4();
        app.agent_config.agents.push(Agent {
            id: agent,
            name: "Tester".to_owned(),
            provider_id: Uuid::nil(),
            model: String::new(),
            role: String::new(),
            icon: "0".to_owned(),
            color: String::new(),
            memory_enabled: false,
            enabled_plugins: Vec::new(),
            team_id: None,
            can_delegate: false,
            private_computer: false,
        });
        let now = chrono::Utc::now().timestamp();
        let routine = |title: &str, next_run| notiz_services::agents::Routine {
            id: Uuid::new_v4(),
            agent_id: agent,
            title: title.to_owned(),
            prompt: "check".to_owned(),
            every_minutes: 60,
            daily_hours: Vec::new(),
            enabled: true,
            next_run,
        };
        // Both missed several hourly slots while the app was closed.
        let (a, b) = (routine("A", now - 5 * 3600), routine("B", now - 3 * 3600));
        let (a_id, b_id) = (a.id, b.id);
        app.agent_config.routines = vec![a, b];
        // Pretend the agent loop is busy so the queue is observable.
        app.working_agent = Some(Uuid::new_v4());
        let _ = app.due_routines();
        let _ = app.due_routines();
        assert_eq!(
            app.routine_queue
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![a_id, b_id],
            "each missed routine is queued exactly once"
        );
        assert!(app.routine_queue.iter().all(|(_, missed)| missed.is_some()));
        assert!(app.agent_config.routines.iter().all(|r| r.next_run > now));
        // Free again: the first runs, flagged as a catch-up, the second waits.
        app.working_agent = None;
        app.chat_agent = Some(agent);
        let _ = app.due_routines();
        assert_eq!(app.routine_queue.len(), 1);
        let prompt = &app
            .chat_messages
            .iter()
            .rfind(|m| m.content.starts_with("[routine:"))
            .expect("routine prompt in the transcript")
            .content;
        assert!(prompt.starts_with("[routine: A]"), "{prompt}");
        assert!(prompt.contains("Catch-up run"), "{prompt}");
    }

    #[test]
    fn sending_a_new_message_discards_a_pending_draft_without_a_visible_bubble() {
        let mut workspace = TestWorkspace::new();
        let app = &mut workspace.app;
        let agent = Uuid::new_v4();
        app.agent_config.agents.push(Agent {
            id: agent,
            name: "Tester".to_owned(),
            provider_id: Uuid::nil(),
            model: String::new(),
            role: String::new(),
            icon: "0".to_owned(),
            color: String::new(),
            memory_enabled: false,
            enabled_plugins: Vec::new(),
            team_id: None,
            can_delegate: false,
            private_computer: false,
        });
        app.chat_agent = Some(agent);
        // A draft email is sitting in the approval card.
        app.pending_tools.insert(
            agent,
            PendingTool {
                agent_id: agent,
                plugin_id: "gmail".to_owned(),
                account_id: Uuid::nil(),
                account_label: "me@example.com".to_owned(),
                call: notiz_services::agents::ToolCall {
                    tool: "send_email".to_owned(),
                    account: None,
                    args: [("to".to_owned(), "x@y.z".to_owned())]
                        .into_iter()
                        .collect(),
                },
                edited: false,
            },
        );
        // The user edits the draft in place before asking for a refinement.
        let _ = app.update(Message::DraftField("subject", "Hand-written".to_owned()));
        app.draft_body = text_editor::Content::with_text("old");
        app.draft_body
            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        let _ = app.update(Message::DraftBodyAction(text_editor::Action::Edit(
            text_editor::Edit::Insert('!'),
        )));
        {
            let pending = app.pending_tools.get(&agent).unwrap();
            assert!(pending.edited);
            assert_eq!(pending.call.arg("subject"), "Hand-written");
            assert_eq!(pending.call.arg("body"), "old!");
        }
        // The user types a refinement instead of approving.
        app.chat_input = "make it shorter".to_owned();
        let _ = app.update(Message::SendChat);
        // The stale card is gone and nothing is left awaiting approval.
        assert!(app.pending_tools.is_empty());
        // The hand edits reach the model (internally, not as a bubble) so it
        // refines the user's version.
        assert!(app.chat_messages.iter().any(|m| {
            is_internal_message(m)
                && m.content.starts_with(DRAFT_EDITED)
                && m.content.contains("Hand-written")
                && m.content.contains("old!")
        }));
        // The decline is recorded internally (not a visible bubble), and the
        // new instruction is the last turn.
        assert!(
            app.chat_messages
                .iter()
                .any(|m| m.content == TOOL_SUPERSEDED && is_internal_message(m))
        );
        assert_eq!(app.chat_messages.last().unwrap().content, "make it shorter");
    }

    #[test]
    fn current_exchange_is_kept_whole_and_old_tool_results_are_condensed() {
        let user = |t: &str| ChatMessage::now(ChatRole::User, t.to_owned());
        let bot = |t: &str| ChatMessage::now(ChatRole::Assistant, t.to_owned());
        let result = format!("[tool result]\n{}", "r".repeat(3800));
        let mut history = Vec::new();
        // Earlier exchanges that each pulled a large search result.
        for i in 0..6 {
            history.push(user(&format!("question {i}")));
            history.push(bot("{\"tool\":\"search_email\"}"));
            history.push(user(&result));
            history.push(bot(&format!("answer {i}")));
        }
        history.push(user("draft a reply"));
        history.push(bot("Draft{\"tool\":\"send_email\"}"));
        history.push(user(TOOL_SUPERSEDED));
        history.push(user("accept the time instead"));
        history.push(bot("{\"tool\":\"search_email\"}"));
        history.push(user(&result));
        let picked = context_window(&history, &[]);
        let texts: Vec<&str> = picked.iter().map(|m| m.content.as_str()).collect();
        // The question being answered and its fresh result are sent whole…
        assert!(texts.contains(&"accept the time instead"));
        assert_eq!(picked.last().unwrap().content, result);
        // …and the draft being refined still fits because old results shrink.
        assert!(texts.contains(&"Draft{\"tool\":\"send_email\"}"));
        assert!(
            picked[..picked.len() - 1]
                .iter()
                .all(|m| m.content.len() <= OLD_TOOL_RESULT_CHARS + 40)
        );
    }

    #[test]
    fn render_transcript_labels_speakers_and_skips_summaries() {
        let history = vec![
            ChatMessage {
                role: ChatRole::System,
                content: format!("{SUMMARY_MARKER} prior"),
                at: None,
                usage: None,
            },
            ChatMessage::now(ChatRole::User, "hello"),
            ChatMessage::now(ChatRole::Assistant, "hi there"),
        ];
        let text = render_transcript(&history);
        assert!(text.contains("User: hello"));
        assert!(text.contains("Assistant: hi there"));
        assert!(!text.contains("prior"));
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
