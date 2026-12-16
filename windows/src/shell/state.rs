//! `HostCore` state container, panel geometry, settings snapshots, and virtual icon URLs.

use super::*;

/// Pure, cross-platform state controller behind the Win32 + WebView2 launcher host.
pub struct HostCore {
    pub(super) engine: EngineHandle,
    pub(super) apps: Arc<AppCatalog>,
    pub(super) settings: Arc<WinSettings>,
    pub(super) settings_path: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) dialog_adapter: Box<dyn DialogAdapter>,
    pub(super) preview_registry: Arc<Mutex<PreviewResourceRegistry>>,
    pub(super) file_icons: Arc<FileIconCache>,
    pub(super) frecency: Arc<FrecencyStore>,
    pub(super) currency_store: CurrencyRateStore,
    pub(super) snippets: SnippetLibrary,
    pub(super) clipboard: ClipboardHistoryStore,
    pub(super) clipboard_writer: crate::clipboard::ClipboardAsyncWriter,
    pub(super) clipboard_tracker: Arc<Mutex<ClipboardTracker>>,
    pub(super) bookmarks: BookmarkLibrary,
    pub(super) scripts: ScriptCatalog,
    pub(super) secrets: SecretStore,
    pub(super) captured_context: Option<Arc<CapturedContext>>,
    pub(super) last_foreground_hwnd: isize,
    pub(super) file_diagnosis: Option<FileDiagnosisView>,
    pub(super) content_scope_preview: Option<ContentScopePreviewView>,
    pub(super) cached_external_volumes: Option<Vec<ExternalVolumeView>>,
    pub(super) pending_snippet_prefill: Option<String>,
    pub(super) query: String,
    pub(super) scope_stack: Vec<ScopeBreadcrumb>,
    pub(super) mode: Option<String>,
    pub(super) results: Vec<ResultRow>,
    pub(super) selected_index: usize,
    pub(super) overlay: OverlayState,
    pub(super) context_items: Vec<ContextActionItem>,
    pub(super) preview_state: PreviewUiState,
    pub(super) preview_sheet_index: usize,
    pub(super) preview_pdf_page: usize,
    pub(super) floating_preview_open: bool,
    pub(super) floating_preview_state: PreviewUiState,
    pub(super) floating_preview_from_explorer: bool,
    pub(super) ai_card_open: bool,
    pub(super) plugin_rows: u8,
    pub(super) knowledge_open: bool,
    pub(super) script_card_open: bool,
    pub(super) script_arg_prompt_open: bool,
    pub(super) ime_composing: bool,
    pub(super) hotkey_status: HotKeyStatus,
    pub(super) hotkey_recording: bool,
    pub(super) panel_keybinding_recording: bool,
    pub(super) pending_keybinding_conflict: Option<crate::protocol::KeybindingConflictView>,
    pub(super) system_dark_mode: bool,
    pub(super) system_locale: String,
    pub(super) locale: String,
    pub(super) active_dialog: Option<DialogContext>,
    pub(super) quick_switch_folders: Vec<QuickSwitchFolder>,
    pub(super) search_gen: Arc<AtomicU64>,
    pub(super) client_query_gen: u64,
    pub(super) results_gen: u64,
    pub(super) pending_force_query_sync: AtomicBool,
    pub(super) preview_render_gen: Arc<AtomicU64>,
    pub(super) preview_hydration_gen: u64,
    pub(super) preview_hydration_cancel: Arc<AtomicBool>,
    pub(super) ai_request_gen: u64,
    pub(super) ai_cancel: Arc<AtomicBool>,
    pub(super) cached_mft_volumes: Vec<NtfsVolumeInfo>,
    pub(super) cached_ocr_languages: Vec<String>,
    pub(super) cached_gemma_home: Option<GemmaHomeStatus>,
    pub(super) cached_gemma_counts: (u64, u64),
    pub(super) gemma_downloading: bool,
    pub(super) gemma_indexing: bool,
    pub(super) gemma_progress_pct: Option<u8>,
    pub(super) gemma_status_msg: Option<String>,
    pub(super) gemma_cancel: Arc<AtomicBool>,
    pub(super) local_openai_test_result: Option<String>,
    #[cfg(test)]
    pub(super) gemma_home_override: Option<PathBuf>,
    pub(super) update_status: UpdateStatusView,
    pub(super) update_manifest: Option<WindowsReleaseManifest>,
    pub(super) update_cancel: Arc<AtomicBool>,
    pub(super) last_update_check_at: Option<u64>,
    pub(super) settings_window_visible: bool,
    pub(super) backdrop_active: bool,
    pub(super) settings_backdrop_active: bool,
    pub(super) agent_backdrop_active: bool,
    pub(super) agent_runtime: Option<Arc<lumen::agent::AgentRuntime>>,
    pub(super) last_transient_qa: Option<lumen::agent::types::TransientTurnSnapshot>,
    pub(super) pending_agent_session_id: Option<String>,
    pub(super) pending_agent_draft_prompt: Option<String>,
    pub(super) show_generation: u64,
    pub(super) context_stripped_in_show: bool,
    pub(super) dialog_dismissed_in_show: bool,
    pub(super) cold_selection_retried_in_show: bool,
    pub(super) recent_files_pending_in_show: bool,
    pub(super) search_diagnostic: Option<crate::protocol::SearchDiagnostic>,
    pub(super) diagnostics: lumen_domain::diagnostics::DiagnosticRingBuffer,
}

impl HostCore {
    pub fn new(
        engine: EngineHandle,
        apps: AppCatalog,
        settings: WinSettings,
        settings_path: PathBuf,
        dialog_adapter: Box<dyn DialogAdapter>,
        dark_mode: bool,
        locale: String,
    ) -> Self {
        Self::new_with_options(
            engine,
            apps,
            settings,
            settings_path,
            dialog_adapter,
            dark_mode,
            locale,
            false,
        )
    }

    /// Creates `HostCore` without blocking on `ScriptCatalog::scan` at startup; scripts, apps,
    /// and bookmarks are loaded asynchronously by the background startup discovery worker.
    pub fn new_deferred_discovery(
        engine: EngineHandle,
        settings: WinSettings,
        settings_path: PathBuf,
        dialog_adapter: Box<dyn DialogAdapter>,
        dark_mode: bool,
        locale: String,
    ) -> Self {
        Self::new_with_options(
            engine,
            AppCatalog::default(),
            settings,
            settings_path,
            dialog_adapter,
            dark_mode,
            locale,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_options(
        engine: EngineHandle,
        apps: AppCatalog,
        settings: WinSettings,
        settings_path: PathBuf,
        dialog_adapter: Box<dyn DialogAdapter>,
        dark_mode: bool,
        locale: String,
        defer_discovery: bool,
    ) -> Self {
        let mut normalized_settings = settings;
        normalized_settings.normalize();

        let data_dir = settings_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::paths::lumen_data_dir);
        let is_default_dir = settings_path == WinSettings::default_path();

        let frecency = FrecencyStore::load(data_dir.join("frecency.json"));
        let currency_store = CurrencyRateStore::load(
            data_dir.join("currency-rates.json"),
            normalized_settings.currency_auto_refresh,
        );
        let snippets_path = data_dir.join("Snippets").join("snippets.json");
        let snippets = SnippetLibrary::load(&snippets_path).unwrap_or_else(|_| {
            SnippetLibrary::load(data_dir.join("Snippets").join("snippets.recovery.json"))
                .expect("fresh snippet library")
        });
        let clipboard_path = data_dir.join("clipboard-history.json");
        let clipboard =
            ClipboardHistoryStore::load(&clipboard_path, normalized_settings.clipboard_limit)
                .unwrap_or_else(|_| {
                    ClipboardHistoryStore::load(
                        data_dir.join("clipboard-history.recovery.json"),
                        normalized_settings.clipboard_limit,
                    )
                    .expect("fresh clipboard store")
                });
        let secrets_path = data_dir.join("secrets.json");
        let secrets = SecretStore::load(&secrets_path).unwrap_or_else(|_| {
            SecretStore::load(data_dir.join("secrets.recovery.json")).expect("fresh secret store")
        });
        let bookmarks = BookmarkLibrary::new(normalized_settings.bookmarks_enabled);
        let scripts = if !defer_discovery
            && normalized_settings.scripts_enabled
            && (is_default_dir || normalized_settings.scripts_folder.is_some())
        {
            ScriptCatalog::scan(normalized_settings.scripts_folder.as_deref())
        } else {
            ScriptCatalog::default()
        };

        let hotkey_status = HotKeyStatus {
            active: false,
            shortcut: normalized_settings.hotkey.format_shortcut(),
            conflict: None,
        };
        let resolved_locale = normalized_settings
            .locale
            .clone()
            .unwrap_or_else(|| locale.clone());

        let mut core = Self {
            engine,
            apps: Arc::new(apps),
            settings: Arc::new(normalized_settings),
            settings_path,
            data_dir,
            dialog_adapter,
            preview_registry: Arc::new(Mutex::new(PreviewResourceRegistry::new())),
            file_icons: Arc::new(FileIconCache::new()),
            frecency: Arc::new(frecency),
            currency_store,
            snippets,
            clipboard,
            clipboard_writer: crate::clipboard::ClipboardAsyncWriter::new(),
            clipboard_tracker: Arc::new(Mutex::new(ClipboardTracker::new(initial_clipboard_seq()))),
            bookmarks,
            scripts,
            secrets,
            captured_context: None,
            last_foreground_hwnd: 0,
            file_diagnosis: None,
            content_scope_preview: None,
            cached_external_volumes: None,
            pending_snippet_prefill: None,
            query: String::new(),
            scope_stack: Vec::new(),
            mode: None,
            results: Vec::new(),
            selected_index: 0,
            overlay: OverlayState::None,
            context_items: Vec::new(),
            preview_state: PreviewUiState::Hidden,
            preview_sheet_index: 0,
            preview_pdf_page: 0,
            floating_preview_open: false,
            floating_preview_state: PreviewUiState::Hidden,
            floating_preview_from_explorer: false,
            ai_card_open: false,
            plugin_rows: 0,
            knowledge_open: false,
            script_card_open: false,
            script_arg_prompt_open: false,
            ime_composing: false,
            hotkey_status,
            hotkey_recording: false,
            panel_keybinding_recording: false,
            pending_keybinding_conflict: None,
            system_dark_mode: dark_mode,
            system_locale: locale,
            locale: resolved_locale,
            active_dialog: None,
            quick_switch_folders: Vec::new(),
            search_gen: Arc::new(AtomicU64::new(0)),
            client_query_gen: 0,
            results_gen: 0,
            pending_force_query_sync: AtomicBool::new(false),
            preview_render_gen: Arc::new(AtomicU64::new(0)),
            preview_hydration_gen: 0,
            preview_hydration_cancel: Arc::new(AtomicBool::new(false)),
            ai_request_gen: 0,
            ai_cancel: Arc::new(AtomicBool::new(false)),
            cached_mft_volumes: Vec::new(),
            cached_ocr_languages: Vec::new(),
            cached_gemma_home: None,
            cached_gemma_counts: (0, 0),
            gemma_downloading: false,
            gemma_indexing: false,
            gemma_progress_pct: None,
            gemma_status_msg: None,
            gemma_cancel: Arc::new(AtomicBool::new(false)),
            local_openai_test_result: None,
            #[cfg(test)]
            gemma_home_override: None,
            update_status: UpdateStatusView {
                state: "idle".to_string(),
                ..UpdateStatusView::default()
            },
            update_manifest: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            last_update_check_at: None,
            settings_window_visible: true,
            backdrop_active: false,
            settings_backdrop_active: false,
            agent_backdrop_active: false,
            agent_runtime: None,
            last_transient_qa: None,
            pending_agent_session_id: None,
            pending_agent_draft_prompt: None,
            show_generation: 0,
            context_stripped_in_show: false,
            dialog_dismissed_in_show: false,
            cold_selection_retried_in_show: false,
            recent_files_pending_in_show: false,
            search_diagnostic: None,
            diagnostics: lumen_domain::diagnostics::DiagnosticRingBuffer::new(),
        };
        core.record_diagnostic(
            "INFO",
            "startup",
            format!(
                "Lumen Windows {} (build {}) arch={} mode={}",
                env!("CARGO_PKG_VERSION"),
                Self::app_build_number(),
                std::env::consts::ARCH,
                if crate::paths::is_portable() {
                    "portable"
                } else {
                    "standard"
                },
            ),
        );
        if !core.settings.onboarding_completed
            && (core.engine.cached_status().total_items > 0
                || !core.engine.cached_scope_view().content_roots.is_empty()
                || !core.settings.ai_providers.is_empty())
        {
            core.settings_mut().onboarding_completed = true;
        }
        core.sync_engine_embedding_config();
        core.refresh_results();
        core
    }

    pub fn search_gen_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.search_gen)
    }

    pub fn preview_render_gen_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.preview_render_gen)
    }

    pub fn apps_handle(&self) -> Arc<AppCatalog> {
        Arc::clone(&self.apps)
    }

    pub fn file_icons_handle(&self) -> Arc<FileIconCache> {
        Arc::clone(&self.file_icons)
    }

    pub fn preview_registry(&self) -> Arc<Mutex<PreviewResourceRegistry>> {
        Arc::clone(&self.preview_registry)
    }

    pub fn engine(&self) -> &EngineHandle {
        &self.engine
    }

    pub fn settings(&self) -> &WinSettings {
        &self.settings
    }

    pub(super) fn settings_mut(&mut self) -> &mut WinSettings {
        Arc::make_mut(&mut self.settings)
    }

    pub(super) fn frecency_mut(&mut self) -> &mut FrecencyStore {
        Arc::make_mut(&mut self.frecency)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn clipboard_tracker_handle(&self) -> Arc<Mutex<ClipboardTracker>> {
        Arc::clone(&self.clipboard_tracker)
    }

    pub fn hotkey_config(&self) -> HotKeyConfig {
        self.settings.hotkey
    }

    pub fn set_hotkey_status(&mut self, status: HotKeyStatus) {
        if !status.active
            && let Some(conflict) = status.conflict.as_deref()
        {
            self.record_diagnostic(
                "WARN",
                "hotkey",
                format!("registration failed for {}: {conflict}", status.shortcut),
            );
        }
        self.hotkey_status = status;
    }

    pub(super) fn app_build_number() -> &'static str {
        option_env!("LUMEN_BUILD_NUMBER").unwrap_or("82")
    }

    pub fn record_diagnostic(&mut self, level: &str, component: &str, message: impl AsRef<str>) {
        let ts_unix = current_unix_ms() / 1_000;
        self.diagnostics.push(ts_unix, level, component, message);
    }

    pub fn set_settings_window_visible(&mut self, visible: bool) {
        self.settings_window_visible = visible;
        self.engine.set_settings_visible(visible);
    }

    pub fn set_backdrop_active(&mut self, active: bool) {
        self.backdrop_active = active;
    }

    pub fn set_settings_backdrop_active(&mut self, active: bool) {
        self.settings_backdrop_active = active;
    }

    pub fn set_agent_backdrop_active(&mut self, active: bool) {
        self.agent_backdrop_active = active;
    }

    pub fn saved_panel_position(&self, monitor_key: &str) -> Option<(i32, i32)> {
        self.settings
            .saved_panel_positions
            .get(monitor_key)
            .map(|p| (p.x, p.y))
    }

    pub fn save_panel_position(&mut self, monitor_key: &str, x: i32, y: i32) -> Vec<HostEffect> {
        if monitor_key.trim().is_empty() {
            return Vec::new();
        }
        self.settings_mut()
            .saved_panel_positions
            .insert(monitor_key.to_string(), SavedPanelPosition { x, y });
        self.persist_settings()
    }

    pub fn clear_panel_position(&mut self, monitor_key: &str) -> Vec<HostEffect> {
        if self
            .settings_mut()
            .saved_panel_positions
            .remove(monitor_key)
            .is_some()
        {
            self.persist_settings()
        } else {
            Vec::new()
        }
    }

    pub fn handle_hotkey_rebind_failed(
        &mut self,
        previous: HotKeyConfig,
        status: HotKeyStatus,
        conflict_toast: String,
    ) -> Vec<HostEffect> {
        self.settings_mut().hotkey = previous;
        if let Some(conflict) = status.conflict.as_deref() {
            self.record_diagnostic(
                "WARN",
                "hotkey",
                format!("rebind failed ({}): {conflict}", status.shortcut),
            );
        }
        self.hotkey_status = status;
        let mut effects = self.persist_settings();
        effects.push(toast_error(conflict_toast));
        effects.push(self.state_update_effect());
        self.push_settings_snapshot_into(&mut effects);
        effects
    }

    pub fn effective_dark_mode(&self) -> bool {
        match self
            .settings
            .theme_mode
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "dark" => true,
            "light" => false,
            _ => self.system_dark_mode,
        }
    }

    pub fn set_dark_mode(&mut self, dark_mode: bool) {
        self.system_dark_mode = dark_mode;
    }

    pub fn locale(&self) -> &str {
        &self.locale
    }

    pub fn is_zh(&self) -> bool {
        crate::i18n::AppLocale::from_locale_str(&self.locale) == crate::i18n::AppLocale::ZhHans
    }

    pub fn set_ime_composing(&mut self, active: bool) {
        self.ime_composing = active;
    }

    pub fn ime_composing(&self) -> bool {
        self.ime_composing
    }

    pub fn floating_preview_open(&self) -> bool {
        self.floating_preview_open
    }

    pub fn set_floating_preview_open(&mut self, open: bool) {
        self.floating_preview_open = open;
    }

    pub fn floating_preview_from_explorer(&self) -> bool {
        self.floating_preview_from_explorer
    }

    pub fn set_floating_preview_from_explorer(&mut self, from_explorer: bool) {
        self.floating_preview_from_explorer = from_explorer;
    }

    pub fn set_floating_preview_state(&mut self, state: PreviewUiState) {
        self.floating_preview_state = state;
    }

    pub fn update_status(&self) -> &UpdateStatusView {
        &self.update_status
    }

    /// Opens the floating QuickLook window for an Explorer/Desktop selected item (`from_explorer = true`)
    /// with explicit cloud download permission (`allow_cloud_download = true`).
    pub fn open_explorer_quicklook_preview(&mut self, path: String) -> Vec<HostEffect> {
        self.preview_sheet_index = 0;
        self.preview_pdf_page = 0;
        self.open_floating_preview_with_options(path, true, true)
    }

    pub(super) fn floating_preview_update_effect(&self) -> HostEffect {
        HostEffect::SendToUi(HostToUi::FloatingPreviewUpdate {
            state: self.floating_preview_state.clone(),
            dark_mode: self.effective_dark_mode(),
            locale: self.locale.clone(),
            from_explorer: self.floating_preview_from_explorer,
        })
    }

    pub(super) fn floating_preview_path(&self) -> Option<String> {
        match &self.floating_preview_state {
            PreviewUiState::Loading { path }
            | PreviewUiState::Placeholder { path, .. }
            | PreviewUiState::Downloading { path, .. }
            | PreviewUiState::Unavailable { path, .. } => Some(path.clone()),
            PreviewUiState::Ready(payload) => Some(payload.path.clone()),
            PreviewUiState::Hidden => None,
        }
    }

    pub fn ai_request_gen(&self) -> u64 {
        self.ai_request_gen
    }

    pub fn set_script_card_open(&mut self, open: bool) {
        self.script_card_open = open;
        if open {
            self.ai_card_open = false;
        }
    }

    pub fn refresh_apps(&mut self, apps: AppCatalog) {
        self.apps = Arc::new(apps);
        self.refresh_results();
    }

    pub fn update_scripts_catalog(&mut self, scripts: ScriptCatalog) {
        if self.settings.scripts_enabled {
            self.scripts = scripts;
            self.refresh_results();
        }
    }

    pub(super) fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        crate::i18n::pick(&self.locale, zh, en)
    }

    pub(super) fn next_search_gen(&self) -> u64 {
        self.search_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub(super) fn bump_results_gen(&mut self) -> u64 {
        self.results_gen = self.results_gen.wrapping_add(1).max(1);
        self.results_gen
    }

    pub(super) fn resolve_target_row_index(
        &self,
        index: usize,
        expected_id: Option<&str>,
        results_gen: Option<u64>,
    ) -> Option<usize> {
        if let Some(id) = expected_id {
            if self.results.get(index).is_some_and(|row| row.id == id) {
                return Some(index);
            }
            return self.results.iter().position(|row| row.id == id);
        }
        if let Some(expected_gen) = results_gen
            && expected_gen > 0
            && expected_gen != self.results_gen
        {
            return None;
        }
        (index < self.results.len()).then_some(index)
    }

    pub(super) fn next_preview_render_gen(&self) -> u64 {
        self.preview_render_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn cancel_preview_render(&self) {
        self.preview_render_gen.fetch_add(1, Ordering::AcqRel);
    }

    pub fn read_fresh_clipboard_text(
        &self,
        read_text: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let tracker = self.clipboard_tracker.lock().ok()?;
        tracker.fresh_text(self.settings.selection_enabled, Instant::now(), read_text)
    }

    pub(super) fn schedule_clipboard_save(&self) {
        self.clipboard_writer.enqueue(
            self.clipboard.path().to_path_buf(),
            self.clipboard.items.clone(),
        );
    }

    pub(super) fn save_clipboard_and_flush(&self) -> Result<()> {
        self.clipboard_writer.save_and_flush(
            self.clipboard.path().to_path_buf(),
            self.clipboard.items.clone(),
        )
    }

    /// Flushes any pending asynchronous clipboard history persistence to disk.
    pub fn flush_clipboard_persistence(&self) -> Result<()> {
        self.clipboard_writer.flush()
    }

    pub fn record_system_clipboard_change(
        &mut self,
        seq: u32,
        sensitive: bool,
        text: Option<String>,
        source_app: Option<String>,
    ) {
        if let Ok(mut tracker) = self.clipboard_tracker.lock() {
            tracker.record_system_change(seq, sensitive, Instant::now());
        }
        if self.settings.clipboard_enabled
            && !sensitive
            && let Some(raw) = text
            && !raw.trim().is_empty()
        {
            let now_ms = current_unix_ms();
            if self
                .clipboard
                .record_text_with_source(&raw, now_ms, source_app)
                .is_some()
            {
                self.schedule_clipboard_save();
            }
        }
    }

    pub fn record_system_clipboard_image(
        &mut self,
        seq: u32,
        sensitive: bool,
        png_bytes: Vec<u8>,
        thumbnail_data_uri: Option<String>,
        source_app: Option<String>,
    ) {
        if let Ok(mut tracker) = self.clipboard_tracker.lock() {
            tracker.record_system_change(seq, sensitive, Instant::now());
        }
        if self.settings.clipboard_enabled && !sensitive && !png_bytes.is_empty() {
            let now_ms = current_unix_ms();
            if self
                .clipboard
                .record_image(&png_bytes, thumbnail_data_uri, source_app, now_ms)
                .is_some()
            {
                self.schedule_clipboard_save();
            }
        }
    }

    pub fn record_system_clipboard_files(
        &mut self,
        seq: u32,
        sensitive: bool,
        paths: Vec<String>,
        source_app: Option<String>,
    ) {
        if let Ok(mut tracker) = self.clipboard_tracker.lock() {
            tracker.record_system_change(seq, sensitive, Instant::now());
        }
        if self.settings.clipboard_enabled && !sensitive && !paths.is_empty() {
            let now_ms = current_unix_ms();
            if self
                .clipboard
                .record_files(paths, source_app, now_ms)
                .is_some()
            {
                self.schedule_clipboard_save();
            }
        }
    }

    pub fn mark_clipboard_self_write(&mut self, seq: u32, consume: bool) {
        if let Ok(mut tracker) = self.clipboard_tracker.lock() {
            tracker.mark_self_write(seq);
            if consume {
                tracker.mark_consumed_or_stripped();
            }
        }
    }

    pub fn mark_clipboard_consumed_or_stripped(&mut self) {
        if let Ok(mut tracker) = self.clipboard_tracker.lock() {
            tracker.mark_consumed_or_stripped();
        }
    }

    pub fn cancel_preview_hydration(&mut self) {
        self.preview_hydration_cancel.store(true, Ordering::Release);
        self.preview_hydration_gen = self.preview_hydration_gen.wrapping_add(1);
    }

    pub fn cancel_ai_prompt(&mut self) {
        self.ai_cancel.store(true, Ordering::Release);
        self.ai_request_gen = self.ai_request_gen.wrapping_add(1);
    }

    pub fn update_currency_snapshot(&mut self, store: CurrencyRateStore) {
        self.currency_store = store;
        self.refresh_results();
    }

    pub fn currency_cache_path(&self) -> PathBuf {
        self.currency_store.cache_path().to_path_buf()
    }

    pub fn currency_needs_auto_refresh(&self) -> bool {
        self.settings.currency_auto_refresh && self.currency_store.is_stale()
    }

    pub fn update_bookmarks_library(&mut self, bookmarks: BookmarkLibrary) {
        if self.settings.bookmarks_enabled {
            self.bookmarks = bookmarks;
            self.refresh_results();
        }
    }

    pub(super) fn sync_engine_embedding_config(&self) {
        self.engine.set_embedding_config(EmbeddingRuntimeConfig {
            enabled: self.settings.gemma_semantic_enabled,
            backend: self.settings.embedding_backend.clone(),
            local_openai_url: self.settings.local_openai_url.clone(),
            local_openai_model: self.settings.local_openai_model.clone(),
        });
    }

    pub fn update_file_diagnosis(&mut self, path: &Path) {
        self.file_diagnosis = Some(self.engine.diagnose_file(path));
    }

    pub fn set_file_diagnosis(&mut self, diagnosis: FileDiagnosisView) {
        self.file_diagnosis = Some(diagnosis);
    }

    pub fn set_external_volumes(&mut self, volumes: Vec<ExternalVolumeView>) {
        self.cached_external_volumes = Some(volumes);
    }

    pub fn handle_content_scope_preview_ready(
        &mut self,
        result: Result<ContentScopePreviewView, String>,
    ) -> Vec<HostEffect> {
        let mut effects = Vec::new();
        match result {
            Ok(preview) => {
                self.content_scope_preview = Some(preview);
                self.push_settings_snapshot_into(&mut effects);
            }
            Err(err) => {
                self.content_scope_preview = None;
                self.push_settings_snapshot_into(&mut effects);
                effects.push(toast_error(err));
            }
        }
        effects
    }

    pub fn handle_script_output(
        &mut self,
        mode: ScriptMode,
        output: ScriptOutputView,
    ) -> Vec<HostEffect> {
        let first_line = |raw: &str| -> Option<String> {
            raw.lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_string)
        };
        match mode {
            ScriptMode::Background(id) => vec![HostEffect::SendToUi(HostToUi::PluginTask {
                id,
                title: output.title.clone(),
                output: Some(output),
                cancelled: crate::scripts::finish_job(id),
            })],
            ScriptMode::Silent => {
                self.script_card_open = false;
                let mut effects = Vec::new();
                if output.exit_code != 0 {
                    let detail = first_line(&output.stderr)
                        .or_else(|| first_line(&output.stdout))
                        .unwrap_or_else(|| format!("exit {}", output.exit_code));
                    effects.push(toast_error(if self.is_zh() {
                        format!("脚本「{}」执行失败：{detail}", output.title)
                    } else {
                        format!("Script '{}' failed: {detail}", output.title)
                    }));
                } else {
                    let summary = first_line(&output.stdout).unwrap_or_else(|| {
                        if self.is_zh() {
                            format!("已执行「{}」", output.title)
                        } else {
                            format!("Completed '{}'", output.title)
                        }
                    });
                    effects.push(toast_info(summary));
                }
                effects.push(HostEffect::ResizePanel);
                effects
            }
            ScriptMode::Compact if output.exit_code == 0 => {
                self.script_card_open = false;
                let summary = first_line(&output.stdout).unwrap_or_else(|| {
                    if self.is_zh() {
                        format!("已执行「{}」", output.title)
                    } else {
                        format!("Completed '{}'", output.title)
                    }
                });
                vec![toast_info(summary), HostEffect::ResizePanel]
            }
            ScriptMode::Compact | ScriptMode::FullOutput | ScriptMode::Inline => {
                self.script_card_open = true;
                self.ai_card_open = false;
                vec![
                    HostEffect::SendToUi(HostToUi::ScriptOutput(output)),
                    HostEffect::ResizePanel,
                ]
            }
        }
    }

    /// Probes active native Open/Save dialog before showing the launcher panel.
    pub fn prepare_for_show(&mut self) -> Vec<HostEffect> {
        self.prepare_for_show_with_context(0, None)
    }

    /// Instant (<1ms) panel show preparation: snapshots `foreground_hwnd`, bumps monotonic
    /// `show_generation`, and skips synchronous UIA / Explorer / File Dialog COM probes so
    /// `ShowWindow` and search-box focus happen immediately. Background probe results are merged
    /// via [`Self::apply_async_show_probe`].
    pub fn prepare_for_instant_show(
        &mut self,
        foreground_hwnd: isize,
        immediate_context: Option<CapturedContext>,
    ) -> (u64, Vec<HostEffect>) {
        self.show_generation = self.show_generation.wrapping_add(1).max(1);
        self.context_stripped_in_show = false;
        self.dialog_dismissed_in_show = false;
        self.cold_selection_retried_in_show = false;
        self.recent_files_pending_in_show = false;
        self.last_foreground_hwnd = foreground_hwnd;
        self.captured_context = immediate_context.map(Arc::new);
        self.ai_card_open = false;
        self.script_card_open = false;
        self.active_dialog = None;
        self.quick_switch_folders.clear();
        self.refresh_results_with_options(false, true);
        self.pending_force_query_sync.store(true, Ordering::Release);
        // `show_panel()` calls `reposition_and_resize_main()` before `execute_effects()`,
        // so emitting `ResizePanel` here would trigger a duplicate synchronous `SetWindowPos`.
        (self.show_generation, vec![self.state_update_effect()])
    }

    pub fn recent_files_pending_in_show(&self) -> bool {
        self.recent_files_pending_in_show
    }

    /// Merges asynchronous foreground selection / Explorer / Quick Switch probe results for
    /// `generation`, discarding stale results if the panel was hidden or re-opened since.
    pub fn apply_async_show_probe(
        &mut self,
        generation: u64,
        captured_context: Option<CapturedContext>,
        active_dialog: Option<DialogContext>,
        explorer_folders: Vec<QuickSwitchFolder>,
        recent_files: Option<Vec<lumen::Hit>>,
    ) -> Vec<HostEffect> {
        if generation != self.show_generation {
            return Vec::new();
        }
        let mut changed = false;
        if !self.context_stripped_in_show
            && let Some(ctx) = captured_context
            && self.captured_context.as_deref() != Some(&ctx)
        {
            self.captured_context = Some(Arc::new(ctx));
            changed = true;
        }
        if !self.dialog_dismissed_in_show && active_dialog.is_some() {
            let merged =
                merge_quick_switch_folders(&self.settings.quick_switch_folders, explorer_folders);
            if self.active_dialog != active_dialog || self.quick_switch_folders != merged {
                self.active_dialog = active_dialog;
                self.quick_switch_folders = merged;
                changed = true;
            }
        }
        let apply_recent = recent_files.as_deref().filter(|hits| {
            !hits.is_empty()
                && self.settings.show_recent_files
                && self.active_dialog.is_none()
                && self.query.trim().is_empty()
                && self.scope_stack.is_empty()
        });
        if apply_recent.is_some() {
            changed = true;
        }
        if !changed {
            return Vec::new();
        }
        self.refresh_results_with_recent(false, true, apply_recent);
        vec![self.state_update_effect(), HostEffect::ResizePanel]
    }

    /// Applies an on-demand cold-wake selection retry triggered by an explicit selection action
    /// (e.g., translate / Ask AI with empty prompt) when the passive fast probe returned empty.
    pub fn apply_cold_selection_retry_for_ai(
        &mut self,
        generation: u64,
        captured_context: Option<CapturedContext>,
        mode: String,
        text: String,
        target_lang: Option<String>,
    ) -> Vec<HostEffect> {
        if generation != self.show_generation {
            return Vec::new();
        }
        self.cold_selection_retried_in_show = true;
        if !self.context_stripped_in_show && captured_context.is_some() {
            self.captured_context = captured_context.map(Arc::new);
            self.refresh_results();
        }
        let mut effects = self.handle_run_ai_prompt(mode, text, target_lang);
        if self.captured_context.is_some() {
            effects.insert(0, self.state_update_effect());
        }
        effects
    }

    /// Captures foreground dialog, selection/clipboard context, and prepares the panel to show.
    pub fn prepare_for_show_with_context(
        &mut self,
        foreground_hwnd: isize,
        captured_context: Option<CapturedContext>,
    ) -> Vec<HostEffect> {
        self.show_generation = self.show_generation.wrapping_add(1).max(1);
        self.context_stripped_in_show = false;
        self.dialog_dismissed_in_show = false;
        self.cold_selection_retried_in_show = false;
        self.last_foreground_hwnd = foreground_hwnd;
        self.captured_context = captured_context.map(Arc::new);
        self.ai_card_open = false;
        self.script_card_open = false;

        self.active_dialog = self.dialog_adapter.active_dialog_for_hwnd(foreground_hwnd);
        self.quick_switch_folders = if self.active_dialog.is_some() {
            let explorer = {
                let adapter_folders = self.dialog_adapter.open_explorer_folders();
                if adapter_folders.is_empty() {
                    open_explorer_folders()
                } else {
                    adapter_folders
                }
            };
            merge_quick_switch_folders(&self.settings.quick_switch_folders, explorer)
        } else {
            Vec::new()
        };
        self.refresh_results();
        self.pending_force_query_sync.store(true, Ordering::Release);
        vec![self.state_update_effect(), HostEffect::ResizePanel]
    }

    /// Computes logical `(width, height)` for the current launcher panel state.
    pub fn is_clipboard_panel_mode(&self) -> bool {
        self.active_dialog.is_none()
            && (self.mode.as_deref() == Some("clipboard")
                || (self.scope_stack.is_empty() && clipboard_command_tail(&self.query).is_some()))
    }

    pub fn should_show_onboarding(&self) -> bool {
        !self.settings.onboarding_completed
            && self.active_dialog.is_none()
            && self.query.trim().is_empty()
            && self.scope_stack.is_empty()
            && !self.ai_card_open
            && !self.script_card_open
            && !self.script_arg_prompt_open
            && !self.is_clipboard_panel_mode()
            && self.captured_context.is_none()
            && matches!(self.overlay, OverlayState::None)
    }

    pub fn current_logical_size(&self) -> (i32, i32) {
        if self.knowledge_open {
            return (760, 560);
        }
        let has_banner = self.file_dialog_banner().is_some();
        let empty_query = self.query.trim().is_empty() && self.scope_stack.is_empty();
        let (mut w, mut h) =
            PanelGeometry::compute_size(&self.results, &self.overlay, has_banner, empty_query);
        let migration_banner_h = if self.settings.clipboard_migration_pending {
            40
        } else {
            0
        };
        let shell_chrome = PanelGeometry::HEADER_HEIGHT
            + PanelGeometry::FOOTER_HEIGHT
            + if has_banner {
                PanelGeometry::BANNER_HEIGHT
            } else {
                0
            }
            + migration_banner_h;
        h += migration_banner_h;
        let showing_context_quick_actions = self.captured_context.is_some()
            && empty_query
            && !self.ai_card_open
            && !self.script_card_open
            && !self.script_arg_prompt_open
            && !self.is_clipboard_panel_mode()
            && matches!(self.overlay, OverlayState::None);
        if self.captured_context.is_some() {
            h += 32;
        }
        if showing_context_quick_actions {
            h += 38;
        }
        if self.should_show_onboarding() {
            h = h.max(shell_chrome + 268);
        }
        let showing_filter_hints = !empty_query
            && !self.ai_card_open
            && !self.script_card_open
            && !self.is_clipboard_panel_mode()
            && crate::search::has_query_filter_hints(&self.query);
        if showing_filter_hints {
            h += 32;
        }
        let showing_pinned_snippets = empty_query
            && self.active_dialog.is_none()
            && !self.ai_card_open
            && !self.script_card_open
            && !self.snippets.pinned_views().is_empty();
        if showing_pinned_snippets {
            h += 36;
        }
        if self.is_clipboard_panel_mode()
            && !self.results.is_empty()
            && matches!(self.overlay, OverlayState::None)
        {
            w = w.max(760);
            let cb_min_h = shell_chrome
                + if self.captured_context.is_some() {
                    32
                } else {
                    0
                }
                + 340;
            h = h.max(cb_min_h);
        }
        if self.script_arg_prompt_open {
            h = h.max(
                shell_chrome
                    + if self.captured_context.is_some() {
                        32
                    } else {
                        0
                    }
                    + 180,
            );
        }
        if self.ai_card_open || self.script_card_open {
            let card_min_h = shell_chrome
                + if self.captured_context.is_some() {
                    32
                } else {
                    0
                }
                + 300;
            h = h.max(card_min_h);
        }
        (w, h + 48 * i32::from(self.plugin_rows))
    }

    pub(super) fn enrich_clipboard_view_image_url(
        &self,
        view: &mut crate::protocol::ClipboardItemView,
    ) -> bool {
        let safe_id: String = view
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if safe_id.is_empty() {
            return false;
        }
        let token = format!("res/cb-{safe_id}");
        let url = format!("{PREVIEW_ORIGIN}/{token}");

        if let Ok(reg) = self.preview_registry.lock()
            && reg.has_entry_or_resident_file(&token)
        {
            view.image_data_uri = Some(url);
            return true;
        }

        let (path_candidate, mime) = if view.kind == "image" {
            let Some(fp) = view.file_path.as_deref() else {
                return false;
            };
            (PathBuf::from(fp), "image/png")
        } else if view.kind == "files" && view.paths.len() == 1 {
            let p = PathBuf::from(&view.paths[0]);
            let Some(mime) = clipboard_image_mime_for_path(&p) else {
                return false;
            };
            (p, mime)
        } else {
            return false;
        };

        if is_path_cloud_placeholder_or_disallowed(&path_candidate) {
            return false;
        }
        let Ok(meta) = fs::symlink_metadata(&path_candidate) else {
            return false;
        };
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.len() == 0
            || meta.len() > MAX_IMAGE_PNG_BYTES as u64
        {
            return false;
        }
        // Register the validated local resident file path reference only (zero eager fs::read on
        // the Win32 main UI thread); WebView2 streams bytes on demand when `/res/cb-{id}` loads.
        if let Ok(mut reg) = self.preview_registry.lock() {
            reg.register_resident_file(
                token,
                mime.to_string(),
                path_candidate,
                MAX_IMAGE_PNG_BYTES,
            );
            view.image_data_uri = Some(url);
            true
        } else {
            false
        }
    }

    fn resolve_panel_mode_and_clipboard_items(
        &self,
    ) -> (&'static str, Vec<crate::protocol::ClipboardItemView>) {
        let clipboard_tail = if self.active_dialog.is_none() {
            if self.mode.as_deref() == Some("clipboard") {
                Some(self.query.trim())
            } else if self.scope_stack.is_empty() {
                clipboard_command_tail(&self.query)
            } else {
                None
            }
        } else {
            None
        };
        let panel_mode = if self.active_dialog.is_some() {
            "quick_switch"
        } else if clipboard_tail.is_some() {
            "clipboard"
        } else {
            "search"
        };
        let mut clipboard_items = if panel_mode == "clipboard" && self.settings.clipboard_enabled {
            self.clipboard
                .search(clipboard_tail.unwrap_or(""), self.settings.clipboard_limit)
        } else {
            Vec::new()
        };
        if !clipboard_items.is_empty() {
            let len = clipboard_items.len();
            let selected = self.selected_index.min(len.saturating_sub(1));
            for (idx, item) in clipboard_items.iter_mut().enumerate() {
                let near_head = idx < 12;
                let near_sel = idx.abs_diff(selected) <= 4;
                if (near_head || near_sel) && matches!(item.kind.as_str(), "image" | "files") {
                    self.enrich_clipboard_view_image_url(item);
                }
            }
        }
        (panel_mode, clipboard_items)
    }

    fn clone_results_with_virtual_icons(&self) -> Vec<ResultRow> {
        let mut results = self.results.clone();
        if let Ok(mut reg) = self.preview_registry.lock() {
            for row in &mut results {
                if row.id == "hint:shortcuts" {
                    row.subtitle = self.settings.format_shortcuts_legend(self.is_zh());
                }
                if let Some(uri) = row.icon_data_uri.as_deref()
                    && uri.starts_with("data:image/png;base64,")
                    && let Some(url) = reg.register_icon_data_uri(&row.id, uri)
                {
                    row.icon_data_uri = Some(url);
                }
            }
        }
        results
    }

    /// Lightweight hot-path message emitted on keystroke searches and Lane 2 results arrival,
    /// avoiding cloning `captured_context` (up to 16 KiB) and `pinned_snippets` twice per keystroke.
    pub fn results_update_message(&self) -> HostToUi {
        let (panel_mode, clipboard_items) = self.resolve_panel_mode_and_clipboard_items();
        let results = self.clone_results_with_virtual_icons();
        HostToUi::ResultsUpdate {
            query: self.query.clone(),
            scope_stack: self.scope_stack.clone(),
            results,
            selected_index: self.selected_index,
            panel_mode: panel_mode.to_string(),
            show_onboarding: self.should_show_onboarding(),
            clipboard_items,
            query_gen: self.client_query_gen,
            results_gen: self.results_gen,
            force_query_sync: false,
            search_diagnostic: self.search_diagnostic.clone(),
        }
    }

    pub(super) fn results_update_effect(&self) -> HostEffect {
        HostEffect::SendToUi(self.results_update_message())
    }

    pub fn state_update_message(&self) -> HostToUi {
        let force_query_sync = self.pending_force_query_sync.swap(false, Ordering::AcqRel);
        let (panel_mode, clipboard_items) = self.resolve_panel_mode_and_clipboard_items();
        let is_zh = self.is_zh();
        let results = self.clone_results_with_virtual_icons();
        HostToUi::StateUpdate {
            query: self.query.clone(),
            scope_stack: self.scope_stack.clone(),
            results,
            selected_index: self.selected_index,
            panel_mode: panel_mode.to_string(),
            overlay: self.overlay.clone(),
            file_dialog_banner: self.file_dialog_banner(),
            quick_switch_folders: self.quick_switch_folders.clone(),
            hotkey_status: HotKeyStatusView::from(&self.hotkey_status),
            default_file_action: self.settings.default_file_action,
            dark_mode: self.effective_dark_mode(),
            locale: self.locale.clone(),
            index_status: self.engine.cached_status(),
            captured_context: self.captured_context.as_ref().map(|c| {
                let mut view = c.to_view(is_zh);
                view.suggestions = self
                    .scripts
                    .entries()
                    .iter()
                    .filter(|s| s.suggested(&view))
                    .take(4)
                    .map(|s| (s.id.clone(), s.title.clone()))
                    .collect();
                view
            }),
            pinned_snippets: self.snippets.pinned_views(),
            theme_mode: self.settings.theme_mode.clone(),
            clipboard_items,
            clipboard_migration_pending: self.settings.clipboard_migration_pending,
            backdrop_active: self.backdrop_active,
            show_onboarding: self.should_show_onboarding(),
            query_gen: self.client_query_gen,
            results_gen: self.results_gen,
            force_query_sync,
            search_diagnostic: self.search_diagnostic.clone(),
            keybindings: self.settings.resolved_keybindings(),
        }
    }

    pub(super) fn gemma_home_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(ref override_dir) = self.gemma_home_override {
            return override_dir.clone();
        }
        crate::paths::gemma_home()
    }

    pub fn refresh_gemma_cache(&mut self) {
        self.cached_gemma_home = Some(inspect_gemma_home(&self.gemma_home_dir()));
        self.cached_gemma_counts = self.engine.gemma_coverage_counts();
    }

    pub fn refresh_settings_probes(&mut self) {
        self.cached_mft_volumes = detect_ntfs_volumes();
        self.cached_ocr_languages = lumen::available_ocr_languages();
        self.refresh_gemma_cache();
    }

    pub fn settings_snapshot(&self) -> SettingsSnapshot {
        let active_id = self.settings.active_ai_provider().map(|p| p.id.as_str());
        let ai_providers = self
            .settings
            .ai_providers
            .iter()
            .map(|p| TranslationProviderView {
                id: p.id.clone(),
                name: p.name.clone(),
                base_url: p.base_url.clone(),
                model: p.model.clone(),
                api_format: p.resolved_api_format().to_string(),
                has_api_key: self.secrets.has_secret(&ai_provider_secret_key(&p.id)),
                active: active_id == Some(p.id.as_str()),
            })
            .collect();

        let hw = cached_hardware_capability();
        let gemma_home = self
            .cached_gemma_home
            .clone()
            .unwrap_or_else(|| inspect_gemma_home(&self.gemma_home_dir()));
        let (semantic_chunks, image_vectors) = self.cached_gemma_counts;
        let total_ram_gb = lumen::effective_memory_gib();
        let hardware_advice = crate::gemma_runtime::classify_hardware_advice(
            hw.vulkan_available,
            hw.vram_mb,
            total_ram_gb,
        )
        .to_string();
        let effective_mirror = self.settings.effective_gemma_mirror().to_string();
        let gemma_status = LocalGemmaStatusView {
            vulkan_available: hw.vulkan_available,
            gpu_name: hw.gpu_name.clone(),
            vram_mb: hw.vram_mb,
            avx2_available: hw.avx2_available,
            recommended_backend: hw.recommended_backend.clone(),
            home_dir: gemma_home.home.to_string_lossy().into_owned(),
            has_model: gemma_home.has_model,
            has_projector: gemma_home.has_projector,
            has_runtime: gemma_home.has_runtime,
            semantic_chunks,
            image_vectors,
            downloading: self.gemma_downloading,
            indexing: self.gemma_indexing,
            download_progress_pct: self.gemma_progress_pct,
            status_message: self.gemma_status_msg.clone(),
            hardware_advice,
            total_ram_gb,
            effective_mirror,
        };
        let ocr_status = ImageOcrStatusView {
            available: !self.cached_ocr_languages.is_empty(),
            languages: self.cached_ocr_languages.clone(),
        };
        let mft_status = MftStatusView {
            enabled: self.settings.mft_acceleration_enabled,
            volumes: self
                .cached_mft_volumes
                .iter()
                .map(mft_volume_to_view)
                .collect(),
        };

        let resolved_keybindings = self.settings.resolved_keybindings();
        let keybinding_external_conflicts = crate::hotkey::probe_external_keybinding_conflicts(
            &resolved_keybindings,
            self.settings.hotkey,
        );
        SettingsSnapshot {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            app_build: Self::app_build_number().to_string(),
            theme_mode: self.settings.theme_mode.clone(),
            dark_mode: self.effective_dark_mode(),
            locale: self.settings.locale.clone(),
            launch_at_login: get_launch_at_login(),
            default_file_action: self.settings.default_file_action,
            hotkey_status: Some(HotKeyStatusView::from(&self.hotkey_status)),
            hotkey_modifiers: self.settings.hotkey.modifiers,
            hotkey_vk: self.settings.hotkey.vk,
            hotkey_recording: self.hotkey_recording,
            folder_aliases: self
                .settings
                .folder_aliases
                .iter()
                .map(|(k, v)| (k.clone(), v.to_string_lossy().into_owned()))
                .collect(),
            quick_switch_folders: self.settings.quick_switch_folders.clone(),
            clipboard_enabled: self.settings.clipboard_enabled,
            clipboard_migration_pending: self.settings.clipboard_migration_pending,
            clipboard_limit: self.settings.clipboard_limit,
            clipboard_items: self.clipboard.items.iter().map(|i| i.to_view()).collect(),
            selection_enabled: self.settings.selection_enabled,
            bookmarks_enabled: self.settings.bookmarks_enabled,
            currency_auto_refresh: self.settings.currency_auto_refresh,
            currency_updated_at: self.currency_store.updated_at(),
            explorer_quicklook_enabled: self.settings.explorer_quicklook_enabled,
            show_recent_files: self.settings.show_recent_files,
            snippets: self.snippets.all_views(),
            pending_snippet_prefill: self.pending_snippet_prefill.clone(),
            index_scope: self.engine.cached_scope_view(),
            content_scope_preview: self.content_scope_preview.clone(),
            index_status: Some(self.engine.cached_status()),
            file_diagnosis: self.file_diagnosis.clone(),
            external_volumes: self.cached_external_volumes.clone().unwrap_or_default(),
            ai_providers,
            translation_target_lang: self.settings.translation_target_lang.clone(),
            scripts_enabled: self.settings.scripts_enabled,
            scripts_folder: self
                .settings
                .scripts_folder
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            scripts: self.scripts.views(),
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            is_portable: crate::paths::is_portable(),
            gemma_status,
            ocr_status,
            mft_status,
            mft_acceleration_enabled: self.settings.mft_acceleration_enabled,
            gemma_semantic_enabled: self.settings.gemma_semantic_enabled,
            embedding_backend: self.settings.embedding_backend.clone(),
            local_openai_url: self.settings.local_openai_url.clone(),
            local_openai_model: self.settings.local_openai_model.clone(),
            gemma_mirror: self.settings.gemma_mirror.clone(),
            local_openai_test_result: self.local_openai_test_result.clone(),
            auto_check_updates: self.settings.auto_check_updates,
            update_channel: self.settings.update_channel,
            update_status: self.update_status.clone(),
            last_update_check_at: self.last_update_check_at,
            custom_quicklinks: self.settings.custom_quicklinks.clone(),
            pinned_apps: self
                .settings
                .pinned_apps
                .iter()
                .map(|app| PinnedAppView {
                    name: app.name.clone(),
                    path: app.path.to_string_lossy().into_owned(),
                })
                .collect(),
            backdrop_active: self.settings_backdrop_active,
            keybindings: resolved_keybindings,
            keybinding_conflict: self.pending_keybinding_conflict.clone(),
            keybinding_external_conflicts,
            settings_catalog: Some(lumen_domain::settings_catalog::snapshot_for_platform(
                lumen_domain::keybindings::Platform::Windows,
            )),
        }
    }

    pub(super) fn state_update_effect(&self) -> HostEffect {
        HostEffect::SendToUi(self.state_update_message())
    }

    pub(super) fn settings_snapshot_effect(&self) -> HostEffect {
        HostEffect::SendToSettings(HostToUi::SettingsSnapshot(Box::new(
            self.settings_snapshot(),
        )))
    }

    pub(super) fn push_settings_snapshot_into(&self, effects: &mut Vec<HostEffect>) {
        if self.settings_window_visible {
            effects.push(self.settings_snapshot_effect());
        }
    }

    pub(super) fn file_dialog_banner(&self) -> Option<FileDialogBanner> {
        self.active_dialog.as_ref().map(|dialog| FileDialogBanner {
            app_name: dialog.app_name.clone(),
            kind: match dialog.kind {
                DialogKind::Open => "open".to_string(),
                DialogKind::Save => "save".to_string(),
            },
        })
    }
}
