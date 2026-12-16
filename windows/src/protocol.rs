//! Typed JSON message contract and panel sizing geometry shared between the
//! Win32 host and the WebView2 frontend.

use crate::settings::{CustomQuicklink, UpdateChannel};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Primary Enter behavior when activating a file search result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultFileAction {
    #[default]
    Open,
    Reveal,
}

/// Active directory scope crumb shown above or inside the search bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeBreadcrumb {
    pub path: String,
    pub name: String,
}

/// Messages sent from the WebView2 UI to the native Rust host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiToHost {
    SpaceControl {
        request: serde_json::Value,
    },
    Knowledge {
        request: serde_json::Value,
    },
    KnowledgePanel {
        open: bool,
    },
    KnowledgeDraft {
        text: String,
    },
    RunSuggestion {
        id: String,
    },
    Ready,
    QueryChanged {
        query: String,
        #[serde(default)]
        scope_stack: Vec<ScopeBreadcrumb>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        query_gen: u64,
    },
    MoveSelection {
        delta: i32,
    },
    Activate {
        index: usize,
        #[serde(default)]
        alternate: bool,
        #[serde(default)]
        expected_id: Option<String>,
        #[serde(default)]
        results_gen: Option<u64>,
    },
    ToggleContextMenu,
    RunContextAction {
        action_id: String,
        path: String,
    },
    RunQuickAction {
        action_id: String,
    },
    PushFolderScope {
        path: String,
        name: String,
    },
    PopFolderScope,
    ToggleInlinePreview,
    CloseInlinePreview,
    OpenFloatingPreview,
    CloseFloatingPreview,
    ClosePanel,
    DismissCard,
    QuickSwitchSelect {
        path: String,
        is_dir: bool,
    },
    QuickSwitchDismiss,
    SetDefaultFileAction {
        action: DefaultFileAction,
    },
    SetFolderAlias {
        alias: String,
        path: String,
    },
    RemoveFolderAlias {
        alias: String,
    },
    #[serde(rename = "set_hotkey")]
    SetHotKey {
        modifiers: u32,
        vk: u32,
    },
    #[serde(rename = "set_hotkey_recording")]
    SetHotKeyRecording {
        active: bool,
    },
    SetPanelKeybindingRecording {
        active: bool,
    },
    SetKeybinding {
        action_id: String,
        #[serde(default)]
        chord: Option<String>,
        #[serde(default)]
        conflict_mode: Option<String>,
    },
    ResetKeybinding {
        action_id: String,
    },
    ResetAllKeybindings,
    DismissKeybindingConflict,
    ImeComposition {
        active: bool,
    },
    PreviewSheetSelect {
        index: usize,
    },
    PreviewPdfPage {
        page: usize,
    },
    OpenCitationPreview {
        path: String,
        #[serde(default)]
        query: String,
        #[serde(default)]
        pdf_page: Option<u32>,
    },
    HydrateAndPreview {
        path: String,
        #[serde(default)]
        floating: bool,
    },
    CancelPreviewHydration,
    OpenSettings {
        #[serde(default)]
        tab: Option<String>,
    },
    RequestSettingsSnapshot,
    StripCapturedContext,
    SetThemeMode {
        mode: String,
    },
    SetLocale {
        #[serde(default)]
        locale: Option<String>,
    },
    SetShowRecentFiles {
        enabled: bool,
    },
    ImportMigration {
        #[serde(default)]
        path: Option<String>,
    },
    ExportConfigBundle {
        #[serde(default)]
        path: Option<String>,
    },
    ExportDiagnosticsReport {
        #[serde(default)]
        path: Option<String>,
    },
    SetLaunchAtLogin {
        enabled: bool,
    },
    SetClipboardConfig {
        enabled: bool,
        limit: usize,
    },
    ResolveClipboardMigration {
        keep_enabled: bool,
        #[serde(default)]
        clear_history: bool,
    },
    ClipboardAction {
        action: String,
        #[serde(default)]
        id: Option<String>,
    },
    SetSelectionEnabled {
        enabled: bool,
    },
    SetBookmarksEnabled {
        enabled: bool,
    },
    SetCurrencyAutoRefresh {
        enabled: bool,
    },
    RefreshCurrencyRates,
    SaveSnippet {
        #[serde(default)]
        id: Option<String>,
        title: String,
        alias: String,
        content: String,
        #[serde(default)]
        pinned_to_home: bool,
    },
    DeleteSnippet {
        id: String,
    },
    ToggleSnippetPin {
        id: String,
    },
    PickFolderFor {
        target: String,
    },
    PickFileForDiagnosis,
    ApplyIndexScope {
        scope: IndexScopeView,
    },
    TriggerReindex,
    VolumeAction {
        action: String,
        path: String,
    },
    RemoveQuickSwitchPin {
        path: String,
    },
    AddQuickSwitchPin {
        path: String,
        #[serde(default)]
        name: Option<String>,
    },
    SaveAiProvider {
        #[serde(default)]
        id: Option<String>,
        name: String,
        base_url: String,
        model: String,
        #[serde(default)]
        api_format: Option<String>,
        #[serde(default)]
        api_key: Option<String>,
        #[serde(default)]
        clear_api_key: bool,
        #[serde(default)]
        set_active: bool,
    },
    DeleteAiProvider {
        id: String,
    },
    SetTranslationTargetLang {
        lang: String,
    },
    TestAiProvider {
        id: String,
    },
    FetchAiModels {
        base_url: String,
        #[serde(default)]
        api_key: Option<String>,
    },
    RunAiPrompt {
        mode: String,
        text: String,
        #[serde(default)]
        target_lang: Option<String>,
    },
    CancelAiPrompt,
    ApplyAiResult {
        action: String,
        text: String,
    },
    CopyText {
        text: String,
    },
    SetScriptsConfig {
        enabled: bool,
        #[serde(default)]
        folder: Option<String>,
    },
    RefreshScripts,
    PluginRows {
        rows: u8,
    },
    CancelPlugin {
        id: u64,
    },
    OpenDataDir,
    SetMftAcceleration {
        enabled: bool,
    },
    SetGemmaSemanticEnabled {
        enabled: bool,
    },
    RefreshGemmaStatus,
    DownloadGemmaAssets {
        #[serde(default = "default_true_flag")]
        include_projector: bool,
    },
    CancelGemmaDownload,
    TriggerGemmaIndex,
    OpenGemmaDir,
    SetEmbeddingConfig {
        backend: String,
        local_openai_url: String,
        local_openai_model: String,
        gemma_mirror: String,
    },
    #[serde(rename = "test_local_openai_embedding")]
    TestLocalOpenAiEmbedding {
        url: String,
        model: String,
    },
    ImportOfflineGemmaFile,
    SetAutoCheckUpdates {
        enabled: bool,
    },
    SetUpdateChannel {
        channel: UpdateChannel,
    },
    CheckForUpdates,
    DownloadVerifiedUpdate,
    OpenReleasesPage,
    LaunchVerifiedUpdate,
    SetExplorerQuicklookEnabled {
        enabled: bool,
    },
    SetIndexingPaused {
        paused: bool,
    },
    RestartWatcher,
    RequestContentScopePreview {
        scope: IndexScopeView,
    },
    SubmitScriptArgument {
        script_id: String,
        argument: String,
    },
    OpenSnippetsWithPrefill {
        content: String,
    },
    OpenContextMenuAt {
        index: usize,
        #[serde(default)]
        expected_id: Option<String>,
        #[serde(default)]
        results_gen: Option<u64>,
    },
    FloatingPreviewReady,
    StartPanelDrag,
    ResetPanelPosition,
    StartFileDrag {
        index: usize,
        #[serde(default)]
        expected_id: Option<String>,
        #[serde(default)]
        results_gen: Option<u64>,
    },
    SaveCustomQuicklink {
        #[serde(default)]
        id: Option<String>,
        name: String,
        keyword: String,
        url_template: String,
        #[serde(default)]
        pinned: bool,
    },
    DeleteCustomQuicklink {
        id: String,
    },
    ToggleCustomQuicklinkPin {
        id: String,
    },
    UnpinApp {
        path: String,
    },
    OpenAgentWindow {
        #[serde(default)]
        initial_prompt: Option<String>,
    },
    PromoteQaToAgent,
    AgentWindowReady,
    AgentRpc {
        request_id: String,
        payload_json: String,
    },
    AgentStartRun {
        #[serde(default)]
        session_id: Option<String>,
        prompt: String,
        #[serde(default)]
        workspace_dir: Option<String>,
        #[serde(default)]
        active_skill: Option<String>,
    },
    AgentApprove {
        run_id: String,
        approval_id: String,
        decision: String,
        #[serde(default)]
        note: Option<String>,
    },
    AgentCancel {
        run_id: String,
    },
    AgentPickWorkspace,
    AgentSetApprovalPolicy {
        policy: String,
    },
    AgentSetThinkingLevel {
        level: String,
    },
    AgentSelectModel {
        #[serde(default)]
        provider_id: Option<String>,
        #[serde(default)]
        model_override: Option<String>,
    },
    AgentOpenTerminal {
        command: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    AskAgentWithFiles {
        paths: Vec<String>,
        #[serde(default)]
        prompt: Option<String>,
    },
    CompleteOnboarding {
        #[serde(default)]
        content_folders: Vec<String>,
        #[serde(default)]
        ai_preset: Option<String>,
    },
}

/// Messages pushed from the native Rust host to the WebView2 UI.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostToUi {
    SpaceStatus {
        catalog: serde_json::Value,
        error: Option<String>,
    },
    KnowledgeResult {
        entries: serde_json::Value,
        error: Option<String>,
    },
    AgentActivity {
        running: bool,
    },
    StateUpdate {
        query: String,
        scope_stack: Vec<ScopeBreadcrumb>,
        results: Vec<ResultRow>,
        selected_index: usize,
        panel_mode: String,
        overlay: OverlayState,
        file_dialog_banner: Option<FileDialogBanner>,
        quick_switch_folders: Vec<QuickSwitchFolder>,
        hotkey_status: HotKeyStatusView,
        default_file_action: DefaultFileAction,
        dark_mode: bool,
        locale: String,
        index_status: IndexStatusView,
        #[serde(default)]
        captured_context: Option<CapturedContextView>,
        #[serde(default)]
        pinned_snippets: Vec<SnippetItemView>,
        #[serde(default)]
        theme_mode: String,
        #[serde(default)]
        clipboard_items: Vec<ClipboardItemView>,
        #[serde(default)]
        clipboard_migration_pending: bool,
        #[serde(default)]
        backdrop_active: bool,
        #[serde(default)]
        show_onboarding: bool,
        #[serde(default)]
        query_gen: u64,
        #[serde(default)]
        results_gen: u64,
        #[serde(default)]
        force_query_sync: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search_diagnostic: Option<SearchDiagnostic>,
        #[serde(default)]
        keybindings: Vec<lumen_domain::keybindings::ResolvedKeybinding>,
    },
    /// Lightweight hot-path search results update avoiding cloning `captured_context`,
    /// `pinned_snippets`, and static shell chrome on every keystroke.
    ResultsUpdate {
        query: String,
        scope_stack: Vec<ScopeBreadcrumb>,
        results: Vec<ResultRow>,
        selected_index: usize,
        panel_mode: String,
        #[serde(default)]
        show_onboarding: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clipboard_items: Vec<ClipboardItemView>,
        #[serde(default)]
        query_gen: u64,
        #[serde(default)]
        results_gen: u64,
        #[serde(default)]
        force_query_sync: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search_diagnostic: Option<SearchDiagnostic>,
    },
    InlinePreviewUpdate {
        state: PreviewUiState,
    },
    FloatingPreviewUpdate {
        state: PreviewUiState,
        dark_mode: bool,
        locale: String,
        #[serde(default)]
        from_explorer: bool,
    },
    ScriptArgumentPrompt {
        script_id: String,
        title: String,
        alias: String,
        placeholder: String,
    },
    SelectionUpdate {
        selected_index: usize,
    },
    IconsPatched {
        icons: Vec<(String, String)>,
    },
    ContextMenuUpdate {
        open: bool,
        items: Vec<ContextActionItem>,
    },
    Toast {
        message: String,
        is_error: bool,
    },
    IndexStatusUpdate {
        index_status: IndexStatusView,
        #[serde(default)]
        semantic_chunks: u64,
        #[serde(default)]
        image_vectors: u64,
    },
    SettingsSnapshot(Box<SettingsSnapshot>),
    AiModelsResult {
        models: Vec<String>,
        error: Option<String>,
    },
    AiStreamUpdate(TranslationStateView),
    ScriptOutput(ScriptOutputView),
    PluginTask {
        id: u64,
        title: String,
        output: Option<ScriptOutputView>,
        cancelled: bool,
    },
    PickedFolder {
        target: String,
        path: String,
    },
    AgentInitState {
        dark_mode: bool,
        locale: String,
        workspace_dir: String,
        #[serde(default)]
        approval_policy: String,
        #[serde(default)]
        thinking_level: String,
        #[serde(default)]
        providers: Vec<TranslationProviderView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_provider_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_model_override: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        select_session_id: Option<String>,
        #[serde(default)]
        backdrop_active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_prompt: Option<String>,
    },
    AgentRpcReply {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_json: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    AgentEvent {
        event_json: String,
    },
    /// Navigates and focuses a specific target inside an already-open Settings window
    /// (e.g. `"general-hotkey"` to focus `#hotkey-record-btn`).
    FocusSettingsTarget {
        tab: String,
    },
}

/// Structured search state diagnostic differentiating empty/indexing/restricted/error states
/// without adding extra hot-path SQLite queries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchDiagnosticKind {
    Indexing,
    ScopeRestricted,
    EngineError,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDiagnostic {
    pub kind: SearchDiagnosticKind,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_tab: Option<String>,
}

/// Discriminator for a row displayed in the launcher result list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultKind {
    File,
    App,
    Calculation,
    WebQuicklink,
    SystemAction,
    QuickSwitchFolder,
    Snippet,
    ClipboardItem,
    Bookmark,
    WindowAction,
    Script,
    Dictionary,
    Translation,
    QuickAnswer,
    Settings,
    CommandHint,
}

/// Unified result row serialized from the Rust search pipeline to the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultRow {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub path: Option<String>,
    pub kind: ResultKind,
    pub availability: Option<String>,
    pub category_badge: Option<String>,
    pub icon_data_uri: Option<String>,
    pub symbol: Option<String>,
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_page: Option<u32>,
    pub has_preview: bool,
    #[serde(default)]
    pub highlight_ranges: Vec<(usize, usize)>,
}

/// Active secondary overlay rendered over or alongside the results list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OverlayState {
    #[default]
    None,
    ContextMenu {
        count: usize,
    },
    InlinePreview {
        path: String,
    },
}

/// Banner indicating an active native Open/Save dialog ready for Quick Switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDialogBanner {
    pub app_name: String,
    /// `"open"` or `"save"`.
    pub kind: String,
}

/// Candidate folder surfaced in Quick Switch mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickSwitchFolder {
    pub path: String,
    pub name: String,
    pub pinned: bool,
}

/// Display status of the global launcher shortcut registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotKeyStatusView {
    pub active: bool,
    pub shortcut: String,
    pub conflict: Option<String>,
}

/// Live filesystem scan progress snapshot emitted by `ScanProgressReporter`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanProgressView {
    pub phase: String,
    pub processed: u64,
    pub total: Option<u64>,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
}

/// Document content text-extraction pipeline coverage and status.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentCoverageView {
    pub checked: u64,
    pub total: u64,
    pub pending: u64,
    pub running: bool,
    pub paused: bool,
    pub failed: u64,
    pub error: Option<String>,
}

/// Semantic text embedding pipeline coverage and status.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticCoverageView {
    pub documents_enabled: bool,
    pub embedded_chunks: u64,
    pub chunk_limit: u64,
    pub pending: bool,
    pub limited: bool,
    pub skipped_chunks: u64,
    pub running: bool,
    pub paused: bool,
    pub backend_label: String,
    pub error: Option<String>,
}

/// Multimodal image embedding pipeline coverage and status.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageCoverageView {
    pub vectors: u64,
    pub vector_limit: u64,
    pub pending: bool,
    pub limited: bool,
    pub running: bool,
}

/// High-volume or noisy subfolder detected during content scope preview.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoiseSubfolderView {
    pub name: String,
    pub path: String,
    pub count: u64,
    pub suggested_noise: bool,
    pub noise_reason: Option<String>,
}

/// Read-only filename-catalog preview for proposed document content scope rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentScopePreviewView {
    pub total_files: u64,
    pub pdf: u64,
    pub docx: u64,
    pub text: u64,
    pub images: u64,
    pub code: u64,
    pub top_subfolders: Vec<NoiseSubfolderView>,
}

/// Summary of local catalog readiness and indexing state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexStatusView {
    pub ready: bool,
    pub indexing: bool,
    pub total_items: u64,
    pub message: Option<String>,
    pub documents: u64,
    pub placeholders: u64,
    pub entries_unreadable: u64,
    pub unverified: u64,
    pub documents_not_read: u64,
    pub watcher_state: String,
    pub watcher_error: Option<String>,
    pub indexing_paused: bool,
    pub scan_progress: Option<ScanProgressView>,
    pub content_coverage: Option<ContentCoverageView>,
    pub semantic_coverage: Option<SemanticCoverageView>,
    pub image_coverage: Option<ImageCoverageView>,
}

/// Lifecycle state for the inline or floating local document preview pane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PreviewUiState {
    #[default]
    Hidden,
    Loading {
        path: String,
    },
    Ready(PreviewPayload),
    Placeholder {
        name: String,
        path: String,
        provider: String,
    },
    Downloading {
        name: String,
        path: String,
        provider: String,
        progress: Option<u8>,
    },
    Unavailable {
        path: String,
        reason: String,
    },
}

/// Frontmost selection or clipboard context captured when opening the launcher.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedContextView {
    #[serde(default)]
    pub suggestions: Vec<(String, String)>,
    pub kind: String,
    pub preview: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub app_name: Option<String>,
    #[serde(default)]
    pub can_replace: bool,
    #[serde(default)]
    pub char_count: usize,
}

/// User-defined reusable text snippet view serialized to the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetItemView {
    pub id: String,
    pub title: String,
    pub alias: String,
    pub content: String,
    #[serde(default)]
    pub pinned_to_home: bool,
    #[serde(default)]
    pub updated_at: u64,
}

/// Clipboard history entry serialized to the UI and settings window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItemView {
    pub id: String,
    pub kind: String,
    pub preview: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub source_app: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub captured_at: u64,
    #[serde(default)]
    pub image_data_uri: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Removable or network volume exposed in index settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalVolumeView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub protocol_badge: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub indexed: bool,
    #[serde(default)]
    pub needs_refresh: bool,
}

/// Configured AI/translation provider metadata (never exposes secret keys).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationProviderView {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_format: String,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub active: bool,
}

/// Numbered local document citation attached to a grounded `qa` response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RagCitationView {
    pub index: usize,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page: Option<u32>,
    pub excerpt: String,
}

/// Live translation or quick-answer streaming state pushed to the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationStateView {
    pub mode: String,
    pub status: String,
    pub source_text: String,
    pub target_lang: String,
    pub output: String,
    pub error: Option<String>,
    pub provider_name: Option<String>,
    pub model: Option<String>,
    pub can_replace: bool,
    pub citations: Vec<RagCitationView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rag_notice: Option<String>,
}

/// Discovered user script entry exposed to launcher search and settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptEntryView {
    pub id: String,
    pub title: String,
    pub alias: String,
    pub description: String,
    pub path: String,
    pub mode: String,
    #[serde(default)]
    pub argument: Option<String>,
}

/// Captured stdout/stderr output from executing a custom user script.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptOutputView {
    pub script_id: String,
    pub title: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub truncated: bool,
}

/// Per-file indexing diagnosis returned by `PickFileForDiagnosis`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiagnosisView {
    pub path: String,
    pub name: String,
    pub text: String,
    pub semantic: String,
    #[serde(default)]
    pub error: Option<String>,
}

fn default_true_flag() -> bool {
    true
}

/// Configurable file-name and content indexing scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexScopeView {
    pub roots: Vec<String>,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub documents: bool,
    pub content_roots: Vec<String>,
    #[serde(default)]
    pub image_ocr: bool,
    #[serde(default = "default_true_flag")]
    pub enable_images: bool,
    #[serde(default)]
    pub enable_code: bool,
    #[serde(default = "default_true_flag")]
    pub enable_pdf: bool,
    #[serde(default = "default_true_flag")]
    pub enable_docx: bool,
    #[serde(default = "default_true_flag")]
    pub enable_text: bool,
    #[serde(default)]
    pub allow_extensions: Vec<String>,
    #[serde(default)]
    pub deny_extensions: Vec<String>,
    #[serde(default)]
    pub deny_folders: Vec<String>,
    #[serde(default)]
    pub filename_deny_extensions: Vec<String>,
    #[serde(default)]
    pub filename_deny_folders: Vec<String>,
}

impl Default for IndexScopeView {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            documents: false,
            content_roots: Vec::new(),
            image_ocr: false,
            enable_images: true,
            enable_code: false,
            enable_pdf: true,
            enable_docx: true,
            enable_text: true,
            allow_extensions: Vec::new(),
            deny_extensions: Vec::new(),
            deny_folders: Vec::new(),
            filename_deny_extensions: Vec::new(),
            filename_deny_folders: Vec::new(),
        }
    }
}

/// Hardware acceleration, asset presence, and vector coverage for local EmbeddingGemma 2.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalGemmaStatusView {
    pub vulkan_available: bool,
    pub gpu_name: Option<String>,
    pub vram_mb: u64,
    pub avx2_available: bool,
    pub recommended_backend: String,
    pub home_dir: String,
    pub has_model: bool,
    pub has_projector: bool,
    pub has_runtime: bool,
    pub semantic_chunks: u64,
    pub image_vectors: u64,
    pub downloading: bool,
    pub indexing: bool,
    pub download_progress_pct: Option<u8>,
    pub status_message: Option<String>,
    #[serde(default)]
    pub hardware_advice: String,
    #[serde(default)]
    pub total_ram_gb: u64,
    #[serde(default)]
    pub effective_mirror: String,
}

/// Offline `Windows.Media.Ocr` availability and installed recognizer languages.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageOcrStatusView {
    pub available: bool,
    pub languages: Vec<String>,
}

/// Non-elevated NTFS MFT access state for one fixed Windows drive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MftVolumeView {
    pub drive_letter: String,
    pub root_path: String,
    pub volume_label: String,
    pub filesystem: String,
    pub mft_accessible: bool,
    pub access_state: String,
    pub fallback_reason: Option<String>,
}

/// Opt-in NTFS MFT fast indexing status and per-drive diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MftStatusView {
    pub enabled: bool,
    pub volumes: Vec<MftVolumeView>,
}

/// Windows release update check, SHA-256 verification, and installer readiness state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStatusView {
    pub state: String,
    pub latest_version: Option<String>,
    pub notes: Option<String>,
    pub download_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub installer_path: Option<String>,
    pub sha256_verified: bool,
    pub error: Option<String>,
}

/// User-pinned application metadata serialized in `SettingsSnapshot`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedAppView {
    pub name: String,
    pub path: String,
}

/// Pending panel shortcut conflict surfaced in Settings for one-click Swap / Replace / Cancel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingConflictView {
    pub target_action_id: String,
    pub candidate_canonical: String,
    pub candidate_label: String,
    pub existing_action_id: String,
    pub can_swap: bool,
}

/// Complete settings state snapshot pushed to the native Settings WebView2 window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsSnapshot {
    pub app_version: String,
    #[serde(default)]
    pub app_build: String,
    pub theme_mode: String,
    pub dark_mode: bool,
    pub locale: Option<String>,
    pub launch_at_login: bool,
    pub default_file_action: DefaultFileAction,
    pub hotkey_status: Option<HotKeyStatusView>,
    pub hotkey_modifiers: u32,
    pub hotkey_vk: u32,
    #[serde(default)]
    pub hotkey_recording: bool,
    pub folder_aliases: BTreeMap<String, String>,
    pub quick_switch_folders: Vec<QuickSwitchFolder>,
    pub clipboard_enabled: bool,
    #[serde(default)]
    pub clipboard_migration_pending: bool,
    pub clipboard_limit: usize,
    pub clipboard_items: Vec<ClipboardItemView>,
    pub selection_enabled: bool,
    pub bookmarks_enabled: bool,
    pub currency_auto_refresh: bool,
    pub currency_updated_at: Option<u64>,
    #[serde(default = "default_true_flag")]
    pub explorer_quicklook_enabled: bool,
    #[serde(default)]
    pub show_recent_files: bool,
    pub snippets: Vec<SnippetItemView>,
    #[serde(default)]
    pub pending_snippet_prefill: Option<String>,
    pub index_scope: IndexScopeView,
    #[serde(default)]
    pub content_scope_preview: Option<ContentScopePreviewView>,
    pub index_status: Option<IndexStatusView>,
    pub file_diagnosis: Option<FileDiagnosisView>,
    pub external_volumes: Vec<ExternalVolumeView>,
    pub ai_providers: Vec<TranslationProviderView>,
    pub translation_target_lang: String,
    pub scripts_enabled: bool,
    pub scripts_folder: Option<String>,
    pub scripts: Vec<ScriptEntryView>,
    pub data_dir: String,
    #[serde(default)]
    pub is_portable: bool,
    pub gemma_status: LocalGemmaStatusView,
    pub ocr_status: ImageOcrStatusView,
    pub mft_status: MftStatusView,
    pub mft_acceleration_enabled: bool,
    pub gemma_semantic_enabled: bool,
    #[serde(default)]
    pub embedding_backend: String,
    #[serde(default)]
    pub local_openai_url: String,
    #[serde(default)]
    pub local_openai_model: String,
    #[serde(default)]
    pub gemma_mirror: String,
    #[serde(default)]
    pub local_openai_test_result: Option<String>,
    pub auto_check_updates: bool,
    pub update_channel: UpdateChannel,
    pub update_status: UpdateStatusView,
    #[serde(default)]
    pub last_update_check_at: Option<u64>,
    #[serde(default)]
    pub custom_quicklinks: Vec<CustomQuicklink>,
    #[serde(default)]
    pub pinned_apps: Vec<PinnedAppView>,
    #[serde(default)]
    pub backdrop_active: bool,
    #[serde(default)]
    pub keybindings: Vec<lumen_domain::keybindings::ResolvedKeybinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keybinding_conflict: Option<KeybindingConflictView>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keybinding_external_conflicts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_catalog: Option<lumen_domain::settings_catalog::SettingsCatalogSnapshot>,
}

impl Default for SettingsSnapshot {
    fn default() -> Self {
        Self {
            app_version: String::new(),
            app_build: String::new(),
            theme_mode: String::new(),
            dark_mode: false,
            locale: None,
            launch_at_login: false,
            default_file_action: DefaultFileAction::default(),
            hotkey_status: None,
            hotkey_modifiers: 0,
            hotkey_vk: 0,
            hotkey_recording: false,
            folder_aliases: BTreeMap::new(),
            quick_switch_folders: Vec::new(),
            clipboard_enabled: false,
            clipboard_migration_pending: false,
            clipboard_limit: 0,
            clipboard_items: Vec::new(),
            selection_enabled: false,
            bookmarks_enabled: false,
            currency_auto_refresh: false,
            currency_updated_at: None,
            explorer_quicklook_enabled: true,
            show_recent_files: false,
            snippets: Vec::new(),
            pending_snippet_prefill: None,
            index_scope: IndexScopeView::default(),
            content_scope_preview: None,
            index_status: None,
            file_diagnosis: None,
            external_volumes: Vec::new(),
            ai_providers: Vec::new(),
            translation_target_lang: String::new(),
            scripts_enabled: false,
            scripts_folder: None,
            scripts: Vec::new(),
            data_dir: String::new(),
            is_portable: false,
            gemma_status: LocalGemmaStatusView::default(),
            ocr_status: ImageOcrStatusView::default(),
            mft_status: MftStatusView::default(),
            mft_acceleration_enabled: false,
            gemma_semantic_enabled: false,
            embedding_backend: String::new(),
            local_openai_url: String::new(),
            local_openai_model: String::new(),
            gemma_mirror: String::new(),
            local_openai_test_result: None,
            auto_check_updates: false,
            update_channel: UpdateChannel::default(),
            update_status: UpdateStatusView::default(),
            last_update_check_at: None,
            custom_quicklinks: Vec::new(),
            pinned_apps: Vec::new(),
            backdrop_active: false,
            keybindings: Vec::new(),
            keybinding_conflict: None,
            keybinding_external_conflicts: BTreeMap::new(),
            settings_catalog: None,
        }
    }
}

/// Rendered preview package metadata served over the isolated virtual origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewPayload {
    pub path: String,
    pub title: String,
    pub format: String,
    pub token: String,
    pub url: String,
    pub csp_nonce: String,
    pub viewport_height: i32,
    pub match_count: usize,
    #[serde(default)]
    pub sheet_names: Vec<String>,
    #[serde(default)]
    pub active_sheet: usize,
    #[serde(default)]
    pub total_pages: usize,
    #[serde(default)]
    pub current_page: usize,
}

/// Entry shown in the keyboard-accessible context action menu (`Ctrl+K` / `Alt+Enter`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextActionItem {
    pub id: String,
    pub label: String,
    pub shortcut: Option<String>,
    pub destructive: bool,
}

/// Fixed DPI-independent pixel geometry constants matching Lumen's launcher layout.
pub struct PanelGeometry;

impl PanelGeometry {
    pub const DEFAULT_WIDTH: i32 = 680;
    pub const PREVIEW_WIDTH: i32 = 860;
    pub const HEADER_HEIGHT: i32 = 56;
    pub const FOOTER_HEIGHT: i32 = 28;
    pub const MAX_VISIBLE_ROWS: usize = 8;
    pub const ROW_HEIGHT: i32 = 44;
    pub const PREVIEW_ROW_HEIGHT: i32 = 60;
    pub const EMPTY_HEIGHT: i32 = 56;
    pub const INLINE_PREVIEW_MIN_HEIGHT: i32 = 420;
    pub const BANNER_HEIGHT: i32 = 34;

    /// Returns the expected logical height for a single result row.
    pub fn row_height(row: &ResultRow) -> i32 {
        if row.has_preview {
            Self::PREVIEW_ROW_HEIGHT
        } else {
            Self::ROW_HEIGHT
        }
    }

    /// Computes logical `(width, height)` for the launcher window from the visible rows and overlay.
    pub fn compute_size(
        visible_rows: &[ResultRow],
        overlay: &OverlayState,
        has_banner: bool,
        empty_query: bool,
    ) -> (i32, i32) {
        let width = match overlay {
            OverlayState::InlinePreview { .. } => Self::PREVIEW_WIDTH,
            OverlayState::None | OverlayState::ContextMenu { .. } => Self::DEFAULT_WIDTH,
        };

        let shell = Self::HEADER_HEIGHT
            + Self::FOOTER_HEIGHT
            + if has_banner { Self::BANNER_HEIGHT } else { 0 };

        let body = match overlay {
            OverlayState::ContextMenu { count } => {
                ((*count).min(Self::MAX_VISIBLE_ROWS) as i32) * Self::ROW_HEIGHT
            }
            OverlayState::InlinePreview { .. } => {
                let rows_height: i32 = visible_rows
                    .iter()
                    .take(Self::MAX_VISIBLE_ROWS)
                    .map(Self::row_height)
                    .sum();
                rows_height.max(Self::INLINE_PREVIEW_MIN_HEIGHT)
            }
            OverlayState::None => {
                if visible_rows.is_empty() {
                    if empty_query { 0 } else { Self::EMPTY_HEIGHT }
                } else {
                    visible_rows
                        .iter()
                        .take(Self::MAX_VISIBLE_ROWS)
                        .map(Self::row_height)
                        .sum()
                }
            }
        };

        (width, shell + body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(id: &str, kind: ResultKind, has_preview: bool) -> ResultRow {
        ResultRow {
            id: id.to_string(),
            title: "Budget 2026.xlsx".to_string(),
            subtitle: r"C:\Users\alice\Documents".to_string(),
            path: Some(r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string()),
            kind,
            availability: Some("local".to_string()),
            category_badge: Some("XLSX".to_string()),
            icon_data_uri: None,
            symbol: Some("table".to_string()),
            snippet: has_preview.then(|| "Quarterly revenue".to_string()),
            pdf_page: None,
            has_preview,
            highlight_ranges: vec![(0, 6)],
        }
    }

    #[test]
    fn ui_to_host_roundtrips_all_variants() {
        let messages = vec![
            UiToHost::Ready,
            UiToHost::QueryChanged {
                query: "budget".to_string(),
                scope_stack: vec![ScopeBreadcrumb {
                    path: r"C:\Users\alice\Documents".to_string(),
                    name: "Documents".to_string(),
                }],
                mode: Some("text".to_string()),
                query_gen: 7,
            },
            UiToHost::MoveSelection { delta: -1 },
            UiToHost::Activate {
                index: 2,
                alternate: true,
                expected_id: Some("file:budget".to_string()),
                results_gen: Some(11),
            },
            UiToHost::ToggleContextMenu,
            UiToHost::RunContextAction {
                action_id: "reveal".to_string(),
                path: r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string(),
            },
            UiToHost::RunQuickAction {
                action_id: "copy_name".to_string(),
            },
            UiToHost::PushFolderScope {
                path: r"C:\Users\alice\Documents".to_string(),
                name: "Documents".to_string(),
            },
            UiToHost::PopFolderScope,
            UiToHost::ToggleInlinePreview,
            UiToHost::CloseInlinePreview,
            UiToHost::OpenFloatingPreview,
            UiToHost::CloseFloatingPreview,
            UiToHost::ClosePanel,
            UiToHost::DismissCard,
            UiToHost::QuickSwitchSelect {
                path: r"C:\Users\alice\Downloads".to_string(),
                is_dir: true,
            },
            UiToHost::QuickSwitchDismiss,
            UiToHost::SetDefaultFileAction {
                action: DefaultFileAction::Reveal,
            },
            UiToHost::SetFolderAlias {
                alias: "docs".to_string(),
                path: r"C:\Users\alice\Documents".to_string(),
            },
            UiToHost::RemoveFolderAlias {
                alias: "docs".to_string(),
            },
            UiToHost::SetHotKey {
                modifiers: 0x0001,
                vk: 0x20,
            },
            UiToHost::SetHotKeyRecording { active: true },
            UiToHost::ImeComposition { active: true },
            UiToHost::PreviewSheetSelect { index: 1 },
            UiToHost::HydrateAndPreview {
                path: r"C:\Users\alice\OneDrive\Cloud.docx".to_string(),
                floating: true,
            },
            UiToHost::CancelPreviewHydration,
            UiToHost::OpenSettings {
                tab: Some("ai".to_string()),
            },
            UiToHost::RequestSettingsSnapshot,
            UiToHost::StripCapturedContext,
            UiToHost::SetThemeMode {
                mode: "dark".to_string(),
            },
            UiToHost::SetLocale {
                locale: Some("zh-CN".to_string()),
            },
            UiToHost::SetLaunchAtLogin { enabled: true },
            UiToHost::SetClipboardConfig {
                enabled: true,
                limit: 200,
            },
            UiToHost::ResolveClipboardMigration {
                keep_enabled: false,
                clear_history: true,
            },
            UiToHost::ClipboardAction {
                action: "pin".to_string(),
                id: Some("clip-1".to_string()),
            },
            UiToHost::SetSelectionEnabled { enabled: true },
            UiToHost::SetBookmarksEnabled { enabled: false },
            UiToHost::SetCurrencyAutoRefresh { enabled: true },
            UiToHost::RefreshCurrencyRates,
            UiToHost::SaveSnippet {
                id: Some("snip-1".to_string()),
                title: "Standup".to_string(),
                alias: "!standup".to_string(),
                content: "Yesterday / Today / Blockers".to_string(),
                pinned_to_home: true,
            },
            UiToHost::DeleteSnippet {
                id: "snip-1".to_string(),
            },
            UiToHost::ToggleSnippetPin {
                id: "snip-1".to_string(),
            },
            UiToHost::PickFolderFor {
                target: "scripts".to_string(),
            },
            UiToHost::PickFileForDiagnosis,
            UiToHost::ApplyIndexScope {
                scope: IndexScopeView {
                    roots: vec![r"C:\Users\alice\Documents".to_string()],
                    allow: vec![r"C:\Users\alice\Projects".to_string()],
                    deny: vec![r"C:\Users\alice\Documents\Private".to_string()],
                    documents: true,
                    content_roots: vec![r"C:\Users\alice\Documents".to_string()],
                    image_ocr: true,
                    enable_images: false,
                    ..IndexScopeView::default()
                },
            },
            UiToHost::TriggerReindex,
            UiToHost::VolumeAction {
                action: "index".to_string(),
                path: r"E:\".to_string(),
            },
            UiToHost::RemoveQuickSwitchPin {
                path: r"C:\Users\alice\Downloads".to_string(),
            },
            UiToHost::AddQuickSwitchPin {
                path: r"D:\Work".to_string(),
                name: Some("Work".to_string()),
            },
            UiToHost::SaveAiProvider {
                id: Some("prov-1".to_string()),
                name: "Local oMLX".to_string(),
                base_url: "http://127.0.0.1:8000/v1".to_string(),
                model: "qwen3".to_string(),
                api_format: Some("openai_chat".to_string()),
                api_key: Some("sk-secret".to_string()),
                clear_api_key: false,
                set_active: true,
            },
            UiToHost::DeleteAiProvider {
                id: "prov-1".to_string(),
            },
            UiToHost::SetTranslationTargetLang {
                lang: "simplified_chinese".to_string(),
            },
            UiToHost::TestAiProvider {
                id: "prov-1".to_string(),
            },
            UiToHost::FetchAiModels {
                base_url: "https://api.example.com/v1".to_string(),
                api_key: None,
            },
            UiToHost::RunAiPrompt {
                mode: "translate".to_string(),
                text: "Hello world".to_string(),
                target_lang: Some("japanese".to_string()),
            },
            UiToHost::CancelAiPrompt,
            UiToHost::ApplyAiResult {
                action: "replace".to_string(),
                text: "こんにちは世界".to_string(),
            },
            UiToHost::SetScriptsConfig {
                enabled: true,
                folder: Some(r"C:\Users\alice\.lumen\scripts".to_string()),
            },
            UiToHost::RefreshScripts,
            UiToHost::OpenDataDir,
            UiToHost::SetMftAcceleration { enabled: true },
            UiToHost::SetGemmaSemanticEnabled { enabled: true },
            UiToHost::RefreshGemmaStatus,
            UiToHost::DownloadGemmaAssets {
                include_projector: true,
            },
            UiToHost::DownloadGemmaAssets {
                include_projector: false,
            },
            UiToHost::CancelGemmaDownload,
            UiToHost::TriggerGemmaIndex,
            UiToHost::OpenGemmaDir,
            UiToHost::SetEmbeddingConfig {
                backend: "local_openai".to_string(),
                local_openai_url: "http://127.0.0.1:11434/v1".to_string(),
                local_openai_model: "nomic-embed-text".to_string(),
                gemma_mirror: "hf_mirror".to_string(),
            },
            UiToHost::TestLocalOpenAiEmbedding {
                url: "http://127.0.0.1:11434/v1".to_string(),
                model: "nomic-embed-text".to_string(),
            },
            UiToHost::ImportOfflineGemmaFile,
            UiToHost::SetAutoCheckUpdates { enabled: false },
            UiToHost::SetUpdateChannel {
                channel: UpdateChannel::Prerelease,
            },
            UiToHost::CheckForUpdates,
            UiToHost::DownloadVerifiedUpdate,
            UiToHost::OpenReleasesPage,
            UiToHost::LaunchVerifiedUpdate,
        ];

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serialize UiToHost");
            let decoded: UiToHost = serde_json::from_str(&json).expect("deserialize UiToHost");
            assert_eq!(decoded, msg);
        }

        let tagged: UiToHost =
            serde_json::from_str(r#"{"type":"query_changed","query":"abc"}"#).unwrap();
        assert_eq!(
            tagged,
            UiToHost::QueryChanged {
                query: "abc".to_string(),
                scope_stack: Vec::new(),
                mode: None,
                query_gen: 0,
            }
        );

        let open_settings: UiToHost = serde_json::from_str(r#"{"type":"open_settings"}"#).unwrap();
        assert_eq!(open_settings, UiToHost::OpenSettings { tab: None });

        let dl_default: UiToHost =
            serde_json::from_str(r#"{"type":"download_gemma_assets"}"#).unwrap();
        assert_eq!(
            dl_default,
            UiToHost::DownloadGemmaAssets {
                include_projector: true
            }
        );

        let default_scope = IndexScopeView::default();
        assert!(!default_scope.image_ocr);
        assert!(default_scope.enable_images);
        let legacy_scope: IndexScopeView = serde_json::from_str(
            r#"{"roots":["C:\\Users\\alice"],"allow":[],"deny":[],"documents":true,"content_roots":[]}"#,
        )
        .unwrap();
        assert!(!legacy_scope.image_ocr);
        assert!(legacy_scope.enable_images);

        let legacy_snapshot: SettingsSnapshot = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy_snapshot.app_version, "");
        assert!(!legacy_snapshot.mft_acceleration_enabled);
        assert!(!legacy_snapshot.gemma_semantic_enabled);
        assert!(!legacy_snapshot.auto_check_updates);
        assert!(legacy_snapshot.index_scope.enable_images);
        assert!(!legacy_snapshot.index_scope.image_ocr);
        assert_eq!(
            legacy_snapshot.gemma_status,
            LocalGemmaStatusView::default()
        );
        assert_eq!(legacy_snapshot.ocr_status, ImageOcrStatusView::default());
        assert_eq!(legacy_snapshot.mft_status, MftStatusView::default());
        assert_eq!(legacy_snapshot.update_status, UpdateStatusView::default());
        assert!(!legacy_snapshot.is_portable);
        assert_eq!(legacy_snapshot.embedding_backend, "");
        assert_eq!(legacy_snapshot.local_openai_url, "");
        assert_eq!(legacy_snapshot.local_openai_model, "");
        assert_eq!(legacy_snapshot.gemma_mirror, "");
        assert_eq!(legacy_snapshot.local_openai_test_result, None);
        assert_eq!(legacy_snapshot.update_channel, UpdateChannel::Stable);
        assert_eq!(
            serde_json::to_string(&ResultKind::CommandHint).unwrap(),
            r#""command_hint""#
        );
    }

    #[test]
    fn host_to_ui_and_preview_states_roundtrip() {
        let rows = vec![
            sample_row("1", ResultKind::File, true),
            sample_row("2", ResultKind::App, false),
            sample_row("3", ResultKind::Calculation, false),
            sample_row("4", ResultKind::WebQuicklink, false),
            sample_row("5", ResultKind::SystemAction, false),
            sample_row("6", ResultKind::QuickSwitchFolder, false),
            sample_row("7", ResultKind::Snippet, false),
            sample_row("8", ResultKind::ClipboardItem, false),
            sample_row("9", ResultKind::Bookmark, false),
            sample_row("10", ResultKind::WindowAction, false),
            sample_row("11", ResultKind::Script, false),
            sample_row("12", ResultKind::Dictionary, false),
            sample_row("13", ResultKind::Translation, false),
            sample_row("14", ResultKind::QuickAnswer, false),
            sample_row("15", ResultKind::Settings, false),
            sample_row("16", ResultKind::CommandHint, false),
        ];

        let snippet = SnippetItemView {
            id: "snip-1".to_string(),
            title: "Greeting".to_string(),
            alias: "!hi".to_string(),
            content: "Hello {{clipboard}}".to_string(),
            pinned_to_home: true,
            updated_at: 1_760_000_000,
        };

        let captured_context = CapturedContextView {
            suggestions: vec![],
            kind: "selected_text".to_string(),
            preview: "Quarterly metrics".to_string(),
            text: Some("Quarterly metrics".to_string()),
            paths: Vec::new(),
            app_name: Some("Notepad".to_string()),
            can_replace: true,
            char_count: 17,
        };

        let state_update = HostToUi::StateUpdate {
            query: "budget".to_string(),
            scope_stack: vec![ScopeBreadcrumb {
                path: r"C:\Users\alice".to_string(),
                name: "alice".to_string(),
            }],
            results: rows,
            selected_index: 0,
            panel_mode: "search".to_string(),
            overlay: OverlayState::InlinePreview {
                path: r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string(),
            },
            file_dialog_banner: Some(FileDialogBanner {
                app_name: "Notepad".to_string(),
                kind: "save".to_string(),
            }),
            quick_switch_folders: vec![QuickSwitchFolder {
                path: r"C:\Users\alice\Desktop".to_string(),
                name: "Desktop".to_string(),
                pinned: true,
            }],
            hotkey_status: HotKeyStatusView {
                active: true,
                shortcut: "Alt+Space".to_string(),
                conflict: None,
            },
            default_file_action: DefaultFileAction::Open,
            dark_mode: true,
            locale: "zh-CN".to_string(),
            index_status: IndexStatusView {
                ready: true,
                indexing: false,
                total_items: 4200,
                message: None,
                ..IndexStatusView::default()
            },
            captured_context: Some(captured_context),
            pinned_snippets: vec![snippet.clone()],
            theme_mode: "dark".to_string(),
            clipboard_items: Vec::new(),
            clipboard_migration_pending: false,
            backdrop_active: false,
            show_onboarding: false,
            query_gen: 7,
            results_gen: 11,
            force_query_sync: false,
            search_diagnostic: None,
            keybindings: Vec::new(),
        };

        let preview_states = vec![
            PreviewUiState::Hidden,
            PreviewUiState::Loading {
                path: r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string(),
            },
            PreviewUiState::Ready(PreviewPayload {
                path: r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string(),
                title: "Budget 2026.xlsx".to_string(),
                format: "xlsx".to_string(),
                token: "tok-1".to_string(),
                url: "https://lumen-local.invalid/preview/tok-1".to_string(),
                csp_nonce: "nonce-xyz".to_string(),
                viewport_height: 460,
                match_count: 3,
                sheet_names: vec!["Overview".to_string(), "Q1".to_string()],
                active_sheet: 1,
                total_pages: 0,
                current_page: 0,
            }),
            PreviewUiState::Placeholder {
                name: "Cloud.docx".to_string(),
                path: r"C:\Users\alice\OneDrive\Cloud.docx".to_string(),
                provider: "OneDrive".to_string(),
            },
            PreviewUiState::Downloading {
                name: "Cloud.docx".to_string(),
                path: r"C:\Users\alice\OneDrive\Cloud.docx".to_string(),
                provider: "OneDrive".to_string(),
                progress: Some(42),
            },
            PreviewUiState::Downloading {
                name: "Archive.zip".to_string(),
                path: r"C:\Users\alice\OneDrive\Archive.zip".to_string(),
                provider: "OneDrive".to_string(),
                progress: None,
            },
            PreviewUiState::Unavailable {
                path: r"C:\Users\alice\missing.pdf".to_string(),
                reason: "File not found".to_string(),
            },
        ];

        let snapshot = SettingsSnapshot {
            app_version: "1.0.0".to_string(),
            app_build: "50".to_string(),
            theme_mode: "system".to_string(),
            dark_mode: false,
            locale: Some("en-US".to_string()),
            launch_at_login: true,
            default_file_action: DefaultFileAction::Reveal,
            hotkey_status: Some(HotKeyStatusView {
                active: true,
                shortcut: "Alt+Space".to_string(),
                conflict: None,
            }),
            hotkey_modifiers: 0x0001,
            hotkey_vk: 0x20,
            hotkey_recording: false,
            folder_aliases: BTreeMap::from([(
                "docs".to_string(),
                r"C:\Users\alice\Documents".to_string(),
            )]),
            quick_switch_folders: vec![QuickSwitchFolder {
                path: r"C:\Users\alice\Downloads".to_string(),
                name: "Downloads".to_string(),
                pinned: false,
            }],
            clipboard_enabled: true,
            clipboard_migration_pending: false,
            clipboard_limit: 250,
            clipboard_items: vec![ClipboardItemView {
                id: "clip-1".to_string(),
                kind: "text".to_string(),
                preview: "Hello".to_string(),
                text: Some("Hello".to_string()),
                file_path: None,
                source_app: Some("Code".to_string()),
                pinned: true,
                alias: Some("hello".to_string()),
                captured_at: 1_760_000_123,
                image_data_uri: None,
                paths: Vec::new(),
            }],
            selection_enabled: true,
            bookmarks_enabled: true,
            currency_auto_refresh: false,
            currency_updated_at: Some(1_760_000_200),
            snippets: vec![snippet],
            index_scope: IndexScopeView {
                roots: vec![r"C:\Users\alice".to_string()],
                allow: Vec::new(),
                deny: vec![r"C:\Users\alice\AppData".to_string()],
                documents: true,
                content_roots: vec![r"C:\Users\alice\Documents".to_string()],
                image_ocr: true,
                enable_images: true,
                ..IndexScopeView::default()
            },
            content_scope_preview: None,
            index_status: Some(IndexStatusView {
                ready: true,
                indexing: false,
                total_items: 100,
                message: None,
                ..IndexStatusView::default()
            }),
            file_diagnosis: Some(FileDiagnosisView {
                path: r"C:\Users\alice\notes.md".to_string(),
                name: "indexed".to_string(),
                text: "indexed".to_string(),
                semantic: "skipped".to_string(),
                error: None,
            }),
            external_volumes: vec![ExternalVolumeView {
                id: "vol-e".to_string(),
                name: "Data".to_string(),
                path: r"E:\".to_string(),
                kind: "network".to_string(),
                protocol_badge: Some("SMB".to_string()),
                available: true,
                indexed: false,
                needs_refresh: true,
            }],
            ai_providers: vec![TranslationProviderView {
                id: "prov-1".to_string(),
                name: "oMLX".to_string(),
                base_url: "http://127.0.0.1:8000/v1".to_string(),
                model: "qwen3".to_string(),
                api_format: "openai_chat".to_string(),
                has_api_key: true,
                active: true,
            }],
            translation_target_lang: "simplified_chinese".to_string(),
            scripts_enabled: true,
            scripts_folder: Some(r"C:\Users\alice\.lumen\scripts".to_string()),
            scripts: vec![ScriptEntryView {
                id: "script:clean.ps1".to_string(),
                title: "Clean Temp".to_string(),
                alias: "clean".to_string(),
                description: "Cleans temp cache".to_string(),
                path: r"C:\Users\alice\.lumen\scripts\clean.ps1".to_string(),
                mode: "compact".to_string(),
                argument: Some("target".to_string()),
            }],
            data_dir: r"C:\Users\alice\AppData\Local\Lumen".to_string(),
            is_portable: false,
            gemma_status: LocalGemmaStatusView {
                vulkan_available: true,
                gpu_name: Some("NVIDIA GeForce RTX 4070".to_string()),
                vram_mb: 12288,
                avx2_available: true,
                recommended_backend: "vulkan".to_string(),
                home_dir: r"C:\Users\alice\AppData\Local\Lumen\Gemma2".to_string(),
                has_model: true,
                has_projector: true,
                has_runtime: true,
                semantic_chunks: 42,
                image_vectors: 15,
                downloading: false,
                indexing: false,
                download_progress_pct: None,
                status_message: None,
                hardware_advice: "recommended".to_string(),
                total_ram_gb: 32,
                effective_mirror: "huggingface".to_string(),
            },
            ocr_status: ImageOcrStatusView {
                available: true,
                languages: vec!["en-US".to_string(), "zh-Hans-CN".to_string()],
            },
            mft_status: MftStatusView {
                enabled: true,
                volumes: vec![MftVolumeView {
                    drive_letter: "C:".to_string(),
                    root_path: r"C:\".to_string(),
                    volume_label: "Windows".to_string(),
                    filesystem: "NTFS".to_string(),
                    mft_accessible: false,
                    access_state: "requires_elevation".to_string(),
                    fallback_reason: Some("MFT access requires elevation".to_string()),
                }],
            },
            mft_acceleration_enabled: true,
            gemma_semantic_enabled: true,
            embedding_backend: "gemma".to_string(),
            local_openai_url: "http://127.0.0.1:11434/v1".to_string(),
            local_openai_model: "nomic-embed-text".to_string(),
            gemma_mirror: "huggingface".to_string(),
            local_openai_test_result: Some("Connected (768 dims)".to_string()),
            auto_check_updates: true,
            update_channel: UpdateChannel::Prerelease,
            update_status: UpdateStatusView {
                state: "available".to_string(),
                latest_version: Some("1.0.1".to_string()),
                notes: Some("Bug fixes".to_string()),
                download_url: Some("https://github.com/Surfire/Lumen/releases/download/v1.0.1/Lumen-Setup-1.0.1.exe".to_string()),
                expected_sha256: Some("a".repeat(64)),
                installer_path: None,
                sha256_verified: false,
                error: None,
            },
            explorer_quicklook_enabled: true,
            show_recent_files: false,
            pending_snippet_prefill: None,
            last_update_check_at: Some(1_760_000_300),
            custom_quicklinks: Vec::new(),
            pinned_apps: Vec::new(),
            backdrop_active: false,
            keybindings: Vec::new(),
            keybinding_conflict: None,
            keybinding_external_conflicts: BTreeMap::new(),
            settings_catalog: None,
        };

        let mut messages = vec![
            state_update,
            HostToUi::SelectionUpdate { selected_index: 3 },
            HostToUi::IconsPatched {
                icons: vec![(
                    r"C:\Users\alice\Documents\Budget 2026.xlsx".to_string(),
                    "data:image/png;base64,AA==".to_string(),
                )],
            },
            HostToUi::ContextMenuUpdate {
                open: true,
                items: vec![ContextActionItem {
                    id: "open".to_string(),
                    label: "Open".to_string(),
                    shortcut: Some("Enter".to_string()),
                    destructive: false,
                }],
            },
            HostToUi::Toast {
                message: "Copied path".to_string(),
                is_error: false,
            },
            HostToUi::SettingsSnapshot(Box::new(snapshot)),
            HostToUi::AiModelsResult {
                models: vec!["gpt-4o-mini".to_string(), "qwen3".to_string()],
                error: None,
            },
            HostToUi::AiStreamUpdate(TranslationStateView {
                mode: "translate".to_string(),
                status: "streaming".to_string(),
                source_text: "Hello".to_string(),
                target_lang: "simplified_chinese".to_string(),
                output: "你好".to_string(),
                error: None,
                provider_name: Some("oMLX".to_string()),
                model: Some("qwen3".to_string()),
                can_replace: true,
                citations: vec![RagCitationView {
                    index: 1,
                    path: r"C:\Docs\contract.pdf".to_string(),
                    name: "contract.pdf".to_string(),
                    pdf_page: Some(12),
                    excerpt: "Penalty clause: 2% weekly.".to_string(),
                }],
                rag_notice: Some("Referenced local excerpts (1 snippets)".to_string()),
            }),
            HostToUi::ScriptOutput(ScriptOutputView {
                script_id: "script:clean.ps1".to_string(),
                title: "Clean Temp".to_string(),
                exit_code: 0,
                stdout: "Cleaned 12 MB".to_string(),
                stderr: String::new(),
                truncated: false,
            }),
            HostToUi::PickedFolder {
                target: "scripts".to_string(),
                path: r"D:\Scripts".to_string(),
            },
        ];
        for state in preview_states {
            messages.push(HostToUi::InlinePreviewUpdate { state });
        }

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serialize HostToUi");
            let decoded: HostToUi = serde_json::from_str(&json).expect("deserialize HostToUi");
            assert_eq!(decoded, msg);
        }

        let legacy_state: HostToUi = serde_json::from_str(
            r#"{
                "type": "state_update",
                "query": "",
                "scope_stack": [],
                "results": [],
                "selected_index": 0,
                "panel_mode": "search",
                "overlay": { "type": "none" },
                "file_dialog_banner": null,
                "quick_switch_folders": [],
                "hotkey_status": { "active": true, "shortcut": "Alt+Space", "conflict": null },
                "default_file_action": "open",
                "dark_mode": false,
                "locale": "en-US",
                "index_status": { "ready": true, "indexing": false, "total_items": 0, "message": null }
            }"#,
        )
        .expect("legacy state_update deserializes with Phase 3 defaults");
        assert!(matches!(
            legacy_state,
            HostToUi::StateUpdate {
                captured_context: None,
                pinned_snippets,
                theme_mode,
                ..
            } if pinned_snippets.is_empty() && theme_mode.is_empty()
        ));
    }

    #[test]
    fn panel_geometry_compute_size_matches_layout_rules() {
        let shell = PanelGeometry::HEADER_HEIGHT + PanelGeometry::FOOTER_HEIGHT;

        // Compact idle bar: empty query + no rows -> header + footer only.
        assert_eq!(
            PanelGeometry::compute_size(&[], &OverlayState::None, false, true),
            (PanelGeometry::DEFAULT_WIDTH, shell)
        );

        // Non-empty query with zero results + banner -> empty results row + banner.
        assert_eq!(
            PanelGeometry::compute_size(&[], &OverlayState::None, true, false),
            (
                PanelGeometry::DEFAULT_WIDTH,
                shell + PanelGeometry::BANNER_HEIGHT + PanelGeometry::EMPTY_HEIGHT
            )
        );

        // Mixed standard & preview rows, clamped to MAX_VISIBLE_ROWS (8).
        let mut rows = vec![
            sample_row("p1", ResultKind::File, true),
            sample_row("s1", ResultKind::App, false),
        ];
        for i in 2..10 {
            rows.push(sample_row(&format!("r{i}"), ResultKind::File, false));
        }
        // First 8 rows: 1 preview row (60) + 7 standard rows (7 * 44 = 308) = 368.
        assert_eq!(
            PanelGeometry::compute_size(&rows, &OverlayState::None, false, false),
            (PanelGeometry::DEFAULT_WIDTH, shell + 368)
        );

        // Context menu clamps to MAX_VISIBLE_ROWS.
        assert_eq!(
            PanelGeometry::compute_size(
                &rows,
                &OverlayState::ContextMenu { count: 12 },
                false,
                false
            ),
            (
                PanelGeometry::DEFAULT_WIDTH,
                shell + (PanelGeometry::MAX_VISIBLE_ROWS as i32) * PanelGeometry::ROW_HEIGHT
            )
        );

        // Inline preview widens to PREVIEW_WIDTH and enforces minimum body height.
        let one_row = vec![sample_row("s1", ResultKind::File, false)];
        assert_eq!(
            PanelGeometry::compute_size(
                &one_row,
                &OverlayState::InlinePreview {
                    path: r"C:\a.md".to_string()
                },
                false,
                false
            ),
            (
                PanelGeometry::PREVIEW_WIDTH,
                shell + PanelGeometry::INLINE_PREVIEW_MIN_HEIGHT
            )
        );

        // Inline preview expands beyond minimum when 8 preview rows exceed 420px (8 * 60 = 480).
        let eight_preview_rows: Vec<_> = (0..8)
            .map(|i| sample_row(&format!("p{i}"), ResultKind::File, true))
            .collect();
        assert_eq!(
            PanelGeometry::compute_size(
                &eight_preview_rows,
                &OverlayState::InlinePreview {
                    path: r"C:\a.md".to_string()
                },
                true,
                false
            ),
            (
                PanelGeometry::PREVIEW_WIDTH,
                shell + PanelGeometry::BANNER_HEIGHT + 8 * PanelGeometry::PREVIEW_ROW_HEIGHT
            )
        );
    }

    #[test]
    fn set_hotkey_wire_name_matches_frontend_contract() {
        let decoded: UiToHost =
            serde_json::from_str(r#"{"type":"set_hotkey","modifiers":1,"vk":32}"#)
                .expect("decode set_hotkey from frontend payload");
        assert_eq!(
            decoded,
            UiToHost::SetHotKey {
                modifiers: 1,
                vk: 32
            }
        );
        let encoded = serde_json::to_string(&decoded).expect("encode SetHotKey");
        assert!(encoded.contains(r#""type":"set_hotkey""#), "{encoded}");
    }

    #[test]
    fn wave_b_protocol_variants_and_defaults_roundtrip() {
        let pdf_page: UiToHost = serde_json::from_str(r#"{"type":"preview_pdf_page","page":3}"#)
            .expect("decode preview_pdf_page");
        assert_eq!(pdf_page, UiToHost::PreviewPdfPage { page: 3 });

        let citation_preview: UiToHost = serde_json::from_str(
            r#"{"type":"open_citation_preview","path":"C:\\Docs\\manual.pdf","query":"warranty","pdf_page":2}"#,
        )
        .expect("decode open_citation_preview");
        assert_eq!(
            citation_preview,
            UiToHost::OpenCitationPreview {
                path: r"C:\Docs\manual.pdf".to_string(),
                query: "warranty".to_string(),
                pdf_page: Some(2),
            }
        );

        let patched = HostToUi::IconsPatched {
            icons: vec![(
                "row-1".to_string(),
                "data:image/png;base64,AA==".to_string(),
            )],
        };
        let patched_json = serde_json::to_string(&patched).expect("encode IconsPatched");
        assert!(
            patched_json.contains(r#""type":"icons_patched""#),
            "{patched_json}"
        );
        assert_eq!(
            serde_json::from_str::<HostToUi>(&patched_json).expect("decode IconsPatched"),
            patched
        );

        let legacy_clip: ClipboardItemView =
            serde_json::from_str(r#"{"id":"c1","kind":"text","preview":"hi"}"#)
                .expect("decode legacy clipboard item");
        assert_eq!(legacy_clip.image_data_uri, None);
        assert!(legacy_clip.paths.is_empty());

        let legacy_preview: PreviewPayload = serde_json::from_str(
            r#"{"path":"C:\\a.pdf","title":"a.pdf","format":"pdf","token":"t","url":"https://preview.lumen.local/preview/t","csp_nonce":"n","viewport_height":400,"match_count":0}"#,
        )
        .expect("decode legacy preview payload");
        assert_eq!(legacy_preview.total_pages, 0);
        assert_eq!(legacy_preview.current_page, 0);
    }

    #[test]
    fn wave_c_embedding_and_portable_protocol_roundtrips() {
        let set_cfg: UiToHost = serde_json::from_str(
            r#"{"type":"set_embedding_config","backend":"local_openai","local_openai_url":"http://127.0.0.1:11434/v1","local_openai_model":"nomic-embed-text","gemma_mirror":"hf_mirror"}"#,
        )
        .expect("decode set_embedding_config");
        assert_eq!(
            set_cfg,
            UiToHost::SetEmbeddingConfig {
                backend: "local_openai".to_string(),
                local_openai_url: "http://127.0.0.1:11434/v1".to_string(),
                local_openai_model: "nomic-embed-text".to_string(),
                gemma_mirror: "hf_mirror".to_string(),
            }
        );

        let test_ep: UiToHost = serde_json::from_str(
            r#"{"type":"test_local_openai_embedding","url":"http://127.0.0.1:11434/v1","model":"nomic-embed-text"}"#,
        )
        .expect("decode test_local_openai_embedding");
        assert_eq!(
            test_ep,
            UiToHost::TestLocalOpenAiEmbedding {
                url: "http://127.0.0.1:11434/v1".to_string(),
                model: "nomic-embed-text".to_string(),
            }
        );

        let import_file: UiToHost = serde_json::from_str(r#"{"type":"import_offline_gemma_file"}"#)
            .expect("decode import_offline_gemma_file");
        assert_eq!(import_file, UiToHost::ImportOfflineGemmaFile);

        let snapshot = SettingsSnapshot {
            is_portable: true,
            data_dir: r"D:\Portable\Lumen\data".to_string(),
            embedding_backend: "local_openai".to_string(),
            local_openai_url: "http://127.0.0.1:11434/v1".to_string(),
            local_openai_model: "nomic-embed-text".to_string(),
            gemma_mirror: "hf_mirror".to_string(),
            local_openai_test_result: Some("Connected (768 dims)".to_string()),
            ..SettingsSnapshot::default()
        };
        let encoded = serde_json::to_string(&snapshot).expect("encode SettingsSnapshot");
        let decoded: SettingsSnapshot =
            serde_json::from_str(&encoded).expect("decode SettingsSnapshot");
        assert_eq!(decoded, snapshot);
    }

    #[test]
    fn wave_rc4_protocol_variants_and_defaults_roundtrip() {
        let ui_msgs = vec![
            UiToHost::SetExplorerQuicklookEnabled { enabled: false },
            UiToHost::SetIndexingPaused { paused: true },
            UiToHost::RestartWatcher,
            UiToHost::RequestContentScopePreview {
                scope: IndexScopeView {
                    enable_code: true,
                    enable_pdf: true,
                    enable_docx: false,
                    enable_text: true,
                    allow_extensions: vec!["rs".to_string()],
                    deny_extensions: vec!["log".to_string()],
                    deny_folders: vec!["target".to_string()],
                    ..IndexScopeView::default()
                },
            },
            UiToHost::SubmitScriptArgument {
                script_id: "script:deploy.ps1".to_string(),
                argument: "staging".to_string(),
            },
            UiToHost::OpenSnippetsWithPrefill {
                content: "SELECT * FROM users".to_string(),
            },
            UiToHost::OpenContextMenuAt {
                index: 2,
                expected_id: Some("file:a".to_string()),
                results_gen: Some(4),
            },
            UiToHost::FloatingPreviewReady,
        ];
        for msg in ui_msgs {
            let json = serde_json::to_string(&msg).expect("encode rc4 UiToHost");
            let decoded: UiToHost = serde_json::from_str(&json).expect("decode rc4 UiToHost");
            assert_eq!(decoded, msg);
        }

        let new_msgs = vec![
            UiToHost::StartPanelDrag,
            UiToHost::ResetPanelPosition,
            UiToHost::StartFileDrag {
                index: 3,
                expected_id: Some("file:b".to_string()),
                results_gen: Some(5),
            },
            UiToHost::SaveCustomQuicklink {
                id: Some("rs".to_string()),
                name: "Rust Docs".to_string(),
                keyword: "rs".to_string(),
                url_template: "https://docs.rs/?q={query}".to_string(),
                pinned: true,
            },
            UiToHost::DeleteCustomQuicklink {
                id: "rs".to_string(),
            },
            UiToHost::ToggleCustomQuicklinkPin {
                id: "rs".to_string(),
            },
            UiToHost::UnpinApp {
                path: r"C:\Windows\System32\notepad.exe".to_string(),
            },
        ];
        for msg in new_msgs {
            let json = serde_json::to_string(&msg).expect("encode win-ux UiToHost");
            let decoded: UiToHost = serde_json::from_str(&json).expect("decode win-ux UiToHost");
            assert_eq!(decoded, msg);
        }

        let host_msgs = vec![
            HostToUi::FloatingPreviewUpdate {
                state: PreviewUiState::Hidden,
                dark_mode: true,
                locale: "zh-CN".to_string(),
                from_explorer: true,
            },
            HostToUi::ScriptArgumentPrompt {
                script_id: "script:deploy.ps1".to_string(),
                title: "Deploy".to_string(),
                alias: "dep".to_string(),
                placeholder: "Environment".to_string(),
            },
        ];
        for msg in host_msgs {
            let json = serde_json::to_string(&msg).expect("encode rc4 HostToUi");
            let decoded: HostToUi = serde_json::from_str(&json).expect("decode rc4 HostToUi");
            assert_eq!(decoded, msg);
        }

        let legacy_scope: IndexScopeView = serde_json::from_str(r#"{"documents":true}"#).unwrap();
        assert!(legacy_scope.enable_pdf);
        assert!(legacy_scope.enable_docx);
        assert!(legacy_scope.enable_text);
        assert!(legacy_scope.enable_images);
        assert!(!legacy_scope.enable_code);

        let legacy_snap: SettingsSnapshot = serde_json::from_str("{}").unwrap();
        assert!(legacy_snap.explorer_quicklook_enabled);
        assert_eq!(legacy_snap.content_scope_preview, None);
        assert_eq!(legacy_snap.last_update_check_at, None);
        assert_eq!(legacy_snap.pending_snippet_prefill, None);

        let preview = ContentScopePreviewView {
            total_files: 120,
            pdf: 10,
            docx: 5,
            text: 40,
            images: 30,
            code: 35,
            top_subfolders: vec![NoiseSubfolderView {
                name: "node_modules".to_string(),
                path: r"C:\proj\node_modules".to_string(),
                count: 2500,
                suggested_noise: true,
                noise_reason: Some("noise_dir".to_string()),
            }],
        };
        let encoded_preview = serde_json::to_string(&preview).unwrap();
        assert_eq!(
            serde_json::from_str::<ContentScopePreviewView>(&encoded_preview).unwrap(),
            preview
        );
    }

    #[test]
    fn protocol_dts_covers_all_ui_to_host_and_host_to_ui_variants() {
        const PROTOCOL_DTS: &str = include_str!("../ui/protocol.d.ts");

        // Exhaustive match helpers guarantee that adding any new variant to UiToHost or HostToUi
        // fails compilation until its wire discriminator is also added to `windows/ui/protocol.d.ts`.
        fn ui_to_host_wire_type(msg: &UiToHost) -> &'static str {
            match msg {
                UiToHost::Ready => "ready",
                UiToHost::QueryChanged { .. } => "query_changed",
                UiToHost::MoveSelection { .. } => "move_selection",
                UiToHost::Activate { .. } => "activate",
                UiToHost::ToggleContextMenu => "toggle_context_menu",
                UiToHost::RunContextAction { .. } => "run_context_action",
                UiToHost::RunQuickAction { .. } => "run_quick_action",
                UiToHost::PushFolderScope { .. } => "push_folder_scope",
                UiToHost::PopFolderScope => "pop_folder_scope",
                UiToHost::ToggleInlinePreview => "toggle_inline_preview",
                UiToHost::CloseInlinePreview => "close_inline_preview",
                UiToHost::OpenFloatingPreview => "open_floating_preview",
                UiToHost::CloseFloatingPreview => "close_floating_preview",
                UiToHost::ClosePanel => "close_panel",
                UiToHost::DismissCard => "dismiss_card",
                UiToHost::QuickSwitchSelect { .. } => "quick_switch_select",
                UiToHost::QuickSwitchDismiss => "quick_switch_dismiss",
                UiToHost::SetDefaultFileAction { .. } => "set_default_file_action",
                UiToHost::SetFolderAlias { .. } => "set_folder_alias",
                UiToHost::RemoveFolderAlias { .. } => "remove_folder_alias",
                UiToHost::SetHotKey { .. } => "set_hotkey",
                UiToHost::SetHotKeyRecording { .. } => "set_hotkey_recording",
                UiToHost::SetPanelKeybindingRecording { .. } => "set_panel_keybinding_recording",
                UiToHost::SetKeybinding { .. } => "set_keybinding",
                UiToHost::ResetKeybinding { .. } => "reset_keybinding",
                UiToHost::ResetAllKeybindings => "reset_all_keybindings",
                UiToHost::DismissKeybindingConflict => "dismiss_keybinding_conflict",
                UiToHost::ImeComposition { .. } => "ime_composition",
                UiToHost::PreviewSheetSelect { .. } => "preview_sheet_select",
                UiToHost::PreviewPdfPage { .. } => "preview_pdf_page",
                UiToHost::OpenCitationPreview { .. } => "open_citation_preview",
                UiToHost::HydrateAndPreview { .. } => "hydrate_and_preview",
                UiToHost::CancelPreviewHydration => "cancel_preview_hydration",
                UiToHost::OpenSettings { .. } => "open_settings",
                UiToHost::RequestSettingsSnapshot => "request_settings_snapshot",
                UiToHost::StripCapturedContext => "strip_captured_context",
                UiToHost::SetThemeMode { .. } => "set_theme_mode",
                UiToHost::SetLocale { .. } => "set_locale",
                UiToHost::SetShowRecentFiles { .. } => "set_show_recent_files",
                UiToHost::ImportMigration { .. } => "import_migration",
                UiToHost::ExportConfigBundle { .. } => "export_config_bundle",
                UiToHost::ExportDiagnosticsReport { .. } => "export_diagnostics_report",
                UiToHost::SetLaunchAtLogin { .. } => "set_launch_at_login",
                UiToHost::SetClipboardConfig { .. } => "set_clipboard_config",
                UiToHost::ResolveClipboardMigration { .. } => "resolve_clipboard_migration",
                UiToHost::ClipboardAction { .. } => "clipboard_action",
                UiToHost::SetSelectionEnabled { .. } => "set_selection_enabled",
                UiToHost::SetBookmarksEnabled { .. } => "set_bookmarks_enabled",
                UiToHost::SetCurrencyAutoRefresh { .. } => "set_currency_auto_refresh",
                UiToHost::RefreshCurrencyRates => "refresh_currency_rates",
                UiToHost::SaveSnippet { .. } => "save_snippet",
                UiToHost::DeleteSnippet { .. } => "delete_snippet",
                UiToHost::ToggleSnippetPin { .. } => "toggle_snippet_pin",
                UiToHost::PickFolderFor { .. } => "pick_folder_for",
                UiToHost::PickFileForDiagnosis => "pick_file_for_diagnosis",
                UiToHost::ApplyIndexScope { .. } => "apply_index_scope",
                UiToHost::TriggerReindex => "trigger_reindex",
                UiToHost::VolumeAction { .. } => "volume_action",
                UiToHost::RemoveQuickSwitchPin { .. } => "remove_quick_switch_pin",
                UiToHost::AddQuickSwitchPin { .. } => "add_quick_switch_pin",
                UiToHost::SaveAiProvider { .. } => "save_ai_provider",
                UiToHost::DeleteAiProvider { .. } => "delete_ai_provider",
                UiToHost::SetTranslationTargetLang { .. } => "set_translation_target_lang",
                UiToHost::TestAiProvider { .. } => "test_ai_provider",
                UiToHost::FetchAiModels { .. } => "fetch_ai_models",
                UiToHost::RunAiPrompt { .. } => "run_ai_prompt",
                UiToHost::CancelAiPrompt => "cancel_ai_prompt",
                UiToHost::ApplyAiResult { .. } => "apply_ai_result",
                UiToHost::CopyText { .. } => "copy_text",
                UiToHost::SetScriptsConfig { .. } => "set_scripts_config",
                UiToHost::PluginRows { .. } => "plugin_rows",
                UiToHost::RefreshScripts => "refresh_scripts",
                UiToHost::SpaceControl { .. } => "space_control",
                UiToHost::Knowledge { .. } => "knowledge",
                UiToHost::KnowledgePanel { .. } => "knowledge_panel",
                UiToHost::KnowledgeDraft { .. } => "knowledge_draft",
                UiToHost::RunSuggestion { .. } => "run_suggestion",
                UiToHost::CancelPlugin { .. } => "cancel_plugin",
                UiToHost::OpenDataDir => "open_data_dir",
                UiToHost::SetMftAcceleration { .. } => "set_mft_acceleration",
                UiToHost::SetGemmaSemanticEnabled { .. } => "set_gemma_semantic_enabled",
                UiToHost::RefreshGemmaStatus => "refresh_gemma_status",
                UiToHost::DownloadGemmaAssets { .. } => "download_gemma_assets",
                UiToHost::CancelGemmaDownload => "cancel_gemma_download",
                UiToHost::TriggerGemmaIndex => "trigger_gemma_index",
                UiToHost::OpenGemmaDir => "open_gemma_dir",
                UiToHost::SetEmbeddingConfig { .. } => "set_embedding_config",
                UiToHost::TestLocalOpenAiEmbedding { .. } => "test_local_openai_embedding",
                UiToHost::ImportOfflineGemmaFile => "import_offline_gemma_file",
                UiToHost::SetAutoCheckUpdates { .. } => "set_auto_check_updates",
                UiToHost::SetUpdateChannel { .. } => "set_update_channel",
                UiToHost::CheckForUpdates => "check_for_updates",
                UiToHost::DownloadVerifiedUpdate => "download_verified_update",
                UiToHost::OpenReleasesPage => "open_releases_page",
                UiToHost::LaunchVerifiedUpdate => "launch_verified_update",
                UiToHost::SetExplorerQuicklookEnabled { .. } => "set_explorer_quicklook_enabled",
                UiToHost::SetIndexingPaused { .. } => "set_indexing_paused",
                UiToHost::RestartWatcher => "restart_watcher",
                UiToHost::RequestContentScopePreview { .. } => "request_content_scope_preview",
                UiToHost::SubmitScriptArgument { .. } => "submit_script_argument",
                UiToHost::OpenSnippetsWithPrefill { .. } => "open_snippets_with_prefill",
                UiToHost::OpenContextMenuAt { .. } => "open_context_menu_at",
                UiToHost::FloatingPreviewReady => "floating_preview_ready",
                UiToHost::StartPanelDrag => "start_panel_drag",
                UiToHost::ResetPanelPosition => "reset_panel_position",
                UiToHost::StartFileDrag { .. } => "start_file_drag",
                UiToHost::SaveCustomQuicklink { .. } => "save_custom_quicklink",
                UiToHost::DeleteCustomQuicklink { .. } => "delete_custom_quicklink",
                UiToHost::ToggleCustomQuicklinkPin { .. } => "toggle_custom_quicklink_pin",
                UiToHost::UnpinApp { .. } => "unpin_app",
                UiToHost::OpenAgentWindow { .. } => "open_agent_window",
                UiToHost::PromoteQaToAgent => "promote_qa_to_agent",
                UiToHost::AgentWindowReady => "agent_window_ready",
                UiToHost::AgentRpc { .. } => "agent_rpc",
                UiToHost::AgentStartRun { .. } => "agent_start_run",
                UiToHost::AgentApprove { .. } => "agent_approve",
                UiToHost::AgentCancel { .. } => "agent_cancel",
                UiToHost::AgentPickWorkspace => "agent_pick_workspace",
                UiToHost::AgentSetApprovalPolicy { .. } => "agent_set_approval_policy",
                UiToHost::AgentSetThinkingLevel { .. } => "agent_set_thinking_level",
                UiToHost::AgentSelectModel { .. } => "agent_select_model",
                UiToHost::AgentOpenTerminal { .. } => "agent_open_terminal",
                UiToHost::AskAgentWithFiles { .. } => "ask_agent_with_files",
                UiToHost::CompleteOnboarding { .. } => "complete_onboarding",
            }
        }

        fn host_to_ui_wire_type(msg: &HostToUi) -> &'static str {
            match msg {
                HostToUi::StateUpdate { .. } => "state_update",
                HostToUi::ResultsUpdate { .. } => "results_update",
                HostToUi::InlinePreviewUpdate { .. } => "inline_preview_update",
                HostToUi::FloatingPreviewUpdate { .. } => "floating_preview_update",
                HostToUi::ScriptArgumentPrompt { .. } => "script_argument_prompt",
                HostToUi::SelectionUpdate { .. } => "selection_update",
                HostToUi::IconsPatched { .. } => "icons_patched",
                HostToUi::ContextMenuUpdate { .. } => "context_menu_update",
                HostToUi::Toast { .. } => "toast",
                HostToUi::IndexStatusUpdate { .. } => "index_status_update",
                HostToUi::SettingsSnapshot(_) => "settings_snapshot",
                HostToUi::AiModelsResult { .. } => "ai_models_result",
                HostToUi::AiStreamUpdate(_) => "ai_stream_update",
                HostToUi::ScriptOutput(_) => "script_output",
                HostToUi::SpaceStatus { .. } => "space_status",
                HostToUi::KnowledgeResult { .. } => "knowledge_result",
                HostToUi::AgentActivity { .. } => "agent_activity",
                HostToUi::PluginTask { .. } => "plugin_task",
                HostToUi::PickedFolder { .. } => "picked_folder",
                HostToUi::AgentInitState { .. } => "agent_init_state",
                HostToUi::AgentRpcReply { .. } => "agent_rpc_reply",
                HostToUi::AgentEvent { .. } => "agent_event",
                HostToUi::FocusSettingsTarget { .. } => "focus_settings_target",
            }
        }

        // Cross-check serde wire tags against the exhaustive matchers & protocol.d.ts.
        let sample_ui = [
            UiToHost::Ready,
            UiToHost::SetHotKey {
                modifiers: 1,
                vk: 0x20,
            },
            UiToHost::SetHotKeyRecording { active: true },
            UiToHost::TestLocalOpenAiEmbedding {
                url: "http://127.0.0.1:11434".to_string(),
                model: "nomic".to_string(),
            },
            UiToHost::AgentWindowReady,
        ];
        for msg in &sample_ui {
            let v = serde_json::to_value(msg).unwrap();
            assert_eq!(v["type"].as_str(), Some(ui_to_host_wire_type(msg)));
        }

        let sample_host = [
            HostToUi::ResultsUpdate {
                query: "abc".to_string(),
                scope_stack: vec![],
                results: vec![],
                selected_index: 0,
                panel_mode: "search".to_string(),
                show_onboarding: false,
                clipboard_items: vec![],
                query_gen: 1,
                results_gen: 2,
                force_query_sync: false,
                search_diagnostic: None,
            },
            HostToUi::SelectionUpdate { selected_index: 0 },
            HostToUi::IconsPatched { icons: vec![] },
            HostToUi::AgentInitState {
                dark_mode: true,
                locale: "en".to_string(),
                workspace_dir: String::new(),
                approval_policy: "auto_safe".to_string(),
                thinking_level: "auto".to_string(),
                providers: vec![],
                selected_provider_id: None,
                selected_model_override: None,
                select_session_id: None,
                backdrop_active: true,
                draft_prompt: None,
            },
            HostToUi::AgentEvent {
                event_json: "{}".to_string(),
            },
        ];
        for msg in &sample_host {
            let v = serde_json::to_value(msg).unwrap();
            assert_eq!(v["type"].as_str(), Some(host_to_ui_wire_type(msg)));
        }

        for wire_type in [
            "ready",
            "query_changed",
            "move_selection",
            "activate",
            "toggle_context_menu",
            "run_context_action",
            "run_quick_action",
            "push_folder_scope",
            "pop_folder_scope",
            "toggle_inline_preview",
            "close_inline_preview",
            "open_floating_preview",
            "close_floating_preview",
            "close_panel",
            "dismiss_card",
            "quick_switch_select",
            "quick_switch_dismiss",
            "set_default_file_action",
            "set_folder_alias",
            "remove_folder_alias",
            "set_hotkey",
            "set_hotkey_recording",
            "ime_composition",
            "preview_sheet_select",
            "preview_pdf_page",
            "open_citation_preview",
            "hydrate_and_preview",
            "cancel_preview_hydration",
            "open_settings",
            "request_settings_snapshot",
            "strip_captured_context",
            "set_theme_mode",
            "set_locale",
            "set_show_recent_files",
            "import_migration",
            "export_config_bundle",
            "export_diagnostics_report",
            "set_launch_at_login",
            "set_clipboard_config",
            "resolve_clipboard_migration",
            "clipboard_action",
            "set_selection_enabled",
            "set_bookmarks_enabled",
            "set_currency_auto_refresh",
            "refresh_currency_rates",
            "save_snippet",
            "delete_snippet",
            "toggle_snippet_pin",
            "pick_folder_for",
            "pick_file_for_diagnosis",
            "apply_index_scope",
            "trigger_reindex",
            "volume_action",
            "remove_quick_switch_pin",
            "add_quick_switch_pin",
            "save_ai_provider",
            "delete_ai_provider",
            "set_translation_target_lang",
            "test_ai_provider",
            "fetch_ai_models",
            "run_ai_prompt",
            "cancel_ai_prompt",
            "apply_ai_result",
            "set_scripts_config",
            "refresh_scripts",
            "open_data_dir",
            "set_mft_acceleration",
            "set_gemma_semantic_enabled",
            "refresh_gemma_status",
            "download_gemma_assets",
            "cancel_gemma_download",
            "trigger_gemma_index",
            "open_gemma_dir",
            "set_embedding_config",
            "test_local_openai_embedding",
            "import_offline_gemma_file",
            "set_auto_check_updates",
            "set_update_channel",
            "check_for_updates",
            "download_verified_update",
            "open_releases_page",
            "launch_verified_update",
            "set_explorer_quicklook_enabled",
            "set_indexing_paused",
            "restart_watcher",
            "request_content_scope_preview",
            "submit_script_argument",
            "open_snippets_with_prefill",
            "open_context_menu_at",
            "floating_preview_ready",
            "start_panel_drag",
            "reset_panel_position",
            "start_file_drag",
            "save_custom_quicklink",
            "delete_custom_quicklink",
            "toggle_custom_quicklink_pin",
            "unpin_app",
            "open_agent_window",
            "promote_qa_to_agent",
            "agent_window_ready",
            "agent_rpc",
            "agent_start_run",
            "agent_approve",
            "agent_cancel",
            "agent_pick_workspace",
            "agent_set_approval_policy",
            "agent_set_thinking_level",
            "agent_select_model",
            "agent_open_terminal",
            "ask_agent_with_files",
            "complete_onboarding",
            "state_update",
            "results_update",
            "inline_preview_update",
            "floating_preview_update",
            "script_argument_prompt",
            "selection_update",
            "icons_patched",
            "context_menu_update",
            "toast",
            "index_status_update",
            "settings_snapshot",
            "ai_models_result",
            "ai_stream_update",
            "script_output",
            "picked_folder",
            "agent_init_state",
            "agent_rpc_reply",
            "agent_event",
        ] {
            let needle = format!("type: \"{wire_type}\"");
            assert!(
                PROTOCOL_DTS.contains(&needle),
                "windows/ui/protocol.d.ts missing `{needle}`"
            );
        }
    }
}
