/**
 * Lumen Windows WebView2 <-> Rust Host IPC Protocol Contract.
 *
 * Kept in lockstep with `windows/src/protocol.rs` (`UiToHost` & `HostToUi`).
 * Automated drift detection runs in `protocol::tests::protocol_dts_covers_all_ui_to_host_and_host_to_ui_variants`.
 */

export type DefaultFileAction = "open" | "reveal";
export type UpdateChannel = "stable" | "prerelease";

export interface ScopeBreadcrumb {
  path: string;
  name: string;
}

export interface IndexScopeView {
  documents?: boolean;
  roots?: string[];
  allow?: string[];
  deny?: string[];
  content_roots?: string[];
  enable_pdf?: boolean;
  enable_docx?: boolean;
  enable_text?: boolean;
  enable_images?: boolean;
  enable_code?: boolean;
  extra_allow_ext?: string[];
  extra_deny_ext?: string[];
  extra_deny_folders?: string[];
  filename_deny_extensions?: string[];
  filename_deny_folders?: string[];
  image_ocr_enabled?: boolean;
  ocr_languages?: string[];
}

export interface ResultRow {
  id: string;
  title: string;
  subtitle: string;
  path: string;
  kind: string;
  availability: string;
  category_badge: string | null;
  icon_data_uri: string | null;
  symbol: string | null;
  snippet: string | null;
  has_preview: boolean;
  highlight_ranges: Array<[number, number]>;
}

export type OverlayState =
  | { type: "none" }
  | { type: "context_menu"; items: ContextActionItem[] }
  | { type: "inline_preview"; state: PreviewUiState };

export interface ContextActionItem {
  id: string;
  title: string;
  subtitle?: string | null;
  shortcut?: string | null;
  destructive?: boolean;
}

export type PreviewUiState =
  | { type: "hidden" }
  | { type: "loading"; path: string; title: string }
  | {
      type: "ready";
      path: string;
      title: string;
      format: string;
      token: string;
      url: string;
      csp_nonce: string;
      viewport_height: number;
      match_count: number;
      sheet_names: string[];
      active_sheet: number;
      total_pages: number;
      current_page: number;
    }
  | { type: "placeholder"; path: string; name: string; provider: string }
  | { type: "downloading"; path: string; name: string; provider: string; progress_pct: number | null }
  | { type: "unavailable"; path: string; title: string; reason: string };

export interface FileDialogBanner {
  app_name: string;
  kind: string;
  hwnd: number;
}

export interface QuickSwitchFolder {
  path: string;
  name: string;
  pinned: boolean;
}

export interface HotKeyStatusView {
  active: boolean;
  shortcut: string;
  conflict: string | null;
}

export interface IndexStatusView {
  ready: boolean;
  indexing: boolean;
  total_items: number;
  message: string | null;
  indexing_paused?: boolean;
  content_coverage?: Record<string, unknown> | null;
  semantic_coverage?: Record<string, unknown> | null;
  image_coverage?: Record<string, unknown> | null;
}

export interface CapturedContextView {
  suggestions?: [string, string][];
  kind: string;
  app_name?: string | null;
  text?: string | null;
  preview?: string | null;
  paths?: string[];
  char_count?: number;
}

export interface SnippetItemView {
  id: string;
  title: string;
  alias: string;
  content: string;
  pinned_to_home: boolean;
}

export interface ClipboardItemView {
  id: string;
  kind: string;
  preview: string;
  text?: string | null;
  paths?: string[];
  image_data_uri?: string | null;
  pinned: boolean;
  source_app?: string | null;
  created_at_ms?: number;
}

export interface TranslationProviderView {
  id: string;
  name: string;
  base_url: string;
  model: string;
  api_format?: string | null;
  active: boolean;
  has_api_key: boolean;
}

export interface TranslationStateView {
  mode: string;
  status: string;
  source_text?: string | null;
  output?: string | null;
  error?: string | null;
  provider_name?: string | null;
  target_lang?: string | null;
  can_replace?: boolean;
  citations?: Array<Record<string, unknown>>;
}

export interface ScriptOutputView {
  title: string;
  exit_code: number;
  stdout: string;
  stderr: string;
  truncated: boolean;
}

export interface SettingsSnapshot {
  [key: string]: unknown;
}

/** Messages sent from WebView2 UI -> Native Rust host (`UiToHost`). */
export type UiToHost =
  | { type: "ready" }
  | { type: "query_changed"; query: string; scope_stack?: ScopeBreadcrumb[]; mode?: string | null; query_gen?: number }
  | { type: "move_selection"; delta: number }
  | { type: "activate"; index: number; alternate?: boolean; expected_id?: string | null; results_gen?: number | null }
  | { type: "toggle_context_menu" }
  | { type: "run_context_action"; action_id: string; path: string }
  | { type: "run_quick_action"; action_id: string }
  | { type: "push_folder_scope"; path: string; name: string }
  | { type: "pop_folder_scope" }
  | { type: "toggle_inline_preview" }
  | { type: "close_inline_preview" }
  | { type: "open_floating_preview" }
  | { type: "close_floating_preview" }
  | { type: "close_panel" }
  | { type: "dismiss_card" }
  | { type: "quick_switch_select"; path: string; is_dir: boolean }
  | { type: "quick_switch_dismiss" }
  | { type: "set_default_file_action"; action: DefaultFileAction }
  | { type: "set_folder_alias"; alias: string; path: string }
  | { type: "remove_folder_alias"; alias: string }
  | { type: "set_hotkey"; modifiers: number; vk: number }
  | { type: "set_hotkey_recording"; active: boolean }
  | { type: "set_panel_keybinding_recording"; active: boolean }
  | { type: "set_keybinding"; action_id: string; chord?: string | null; conflict_mode?: "reject" | "replace" | "swap" | null }
  | { type: "reset_keybinding"; action_id: string }
  | { type: "reset_all_keybindings" }
  | { type: "dismiss_keybinding_conflict" }
  | { type: "ime_composition"; active: boolean }
  | { type: "preview_sheet_select"; index: number }
  | { type: "preview_pdf_page"; page: number }
  | { type: "open_citation_preview"; path: string; query?: string; pdf_page?: number | null }
  | { type: "hydrate_and_preview"; path: string; floating?: boolean }
  | { type: "cancel_preview_hydration" }
  | { type: "open_settings"; tab?: string | null }
  | { type: "request_settings_snapshot" }
  | { type: "strip_captured_context" }
  | { type: "set_theme_mode"; mode: string }
  | { type: "set_locale"; locale?: string | null }
  | { type: "set_show_recent_files"; enabled: boolean }
  | { type: "import_migration"; path?: string | null }
  | { type: "export_config_bundle"; path?: string | null }
  | { type: "export_diagnostics_report"; path?: string | null }
  | { type: "set_launch_at_login"; enabled: boolean }
  | { type: "set_clipboard_config"; enabled: boolean; limit: number }
  | { type: "resolve_clipboard_migration"; keep_enabled: boolean; clear_history?: boolean }
  | { type: "clipboard_action"; action: string; id?: string | null }
  | { type: "set_selection_enabled"; enabled: boolean }
  | { type: "set_bookmarks_enabled"; enabled: boolean }
  | { type: "set_currency_auto_refresh"; enabled: boolean }
  | { type: "refresh_currency_rates" }
  | { type: "save_snippet"; id?: string | null; title: string; alias: string; content: string; pinned_to_home?: boolean }
  | { type: "delete_snippet"; id: string }
  | { type: "toggle_snippet_pin"; id: string }
  | { type: "pick_folder_for"; target: string }
  | { type: "pick_file_for_diagnosis" }
  | { type: "apply_index_scope"; scope: IndexScopeView }
  | { type: "trigger_reindex" }
  | { type: "volume_action"; action: string; path: string }
  | { type: "remove_quick_switch_pin"; path: string }
  | { type: "add_quick_switch_pin"; path: string; name?: string | null }
  | {
      type: "save_ai_provider";
      id?: string | null;
      name: string;
      base_url: string;
      model: string;
      api_format?: string | null;
      api_key?: string | null;
      clear_api_key?: boolean;
      set_active?: boolean;
    }
  | { type: "delete_ai_provider"; id: string }
  | { type: "set_translation_target_lang"; lang: string }
  | { type: "test_ai_provider"; id: string }
  | { type: "fetch_ai_models"; base_url: string; api_key?: string | null }
  | { type: "run_ai_prompt"; mode: string; text: string; target_lang?: string | null }
  | { type: "cancel_ai_prompt" }
  | { type: "apply_ai_result"; action: string; text: string }
  | { type: "copy_text"; text: string }
  | { type: "set_scripts_config"; enabled: boolean; folder?: string | null }
  | { type: "refresh_scripts" }
  | { type: "space_control"; request: {op:string; space?:number; id?:number; name?:string; paused?:boolean; ocr?:boolean} }
  | { type: "knowledge"; request: {action: string; spaces?:number[]; request?:object; query?: string; url?: string; files?: string[]; text?: string; id?: number} }
  | { type: "knowledge_panel"; open: boolean }
  | { type: "knowledge_draft"; text: string }
  | { type: "run_suggestion"; id: string }
  | { type: "plugin_rows"; rows: number }
  | { type: "cancel_plugin"; id: number }
  | { type: "open_data_dir" }
  | { type: "set_mft_acceleration"; enabled: boolean }
  | { type: "set_gemma_semantic_enabled"; enabled: boolean }
  | { type: "refresh_gemma_status" }
  | { type: "download_gemma_assets"; include_projector?: boolean }
  | { type: "cancel_gemma_download" }
  | { type: "trigger_gemma_index" }
  | { type: "open_gemma_dir" }
  | {
      type: "set_embedding_config";
      backend: string;
      local_openai_url: string;
      local_openai_model: string;
      gemma_mirror: string;
    }
  | { type: "test_local_openai_embedding"; url: string; model: string }
  | { type: "import_offline_gemma_file" }
  | { type: "set_auto_check_updates"; enabled: boolean }
  | { type: "set_update_channel"; channel: UpdateChannel }
  | { type: "check_for_updates" }
  | { type: "download_verified_update" }
  | { type: "open_releases_page" }
  | { type: "launch_verified_update" }
  | { type: "set_explorer_quicklook_enabled"; enabled: boolean }
  | { type: "set_indexing_paused"; paused: boolean }
  | { type: "restart_watcher" }
  | { type: "request_content_scope_preview"; scope: IndexScopeView }
  | { type: "submit_script_argument"; script_id: string; argument: string }
  | { type: "open_snippets_with_prefill"; content: string }
  | { type: "open_context_menu_at"; index: number; expected_id?: string | null; results_gen?: number | null }
  | { type: "floating_preview_ready" }
  | { type: "start_panel_drag" }
  | { type: "reset_panel_position" }
  | { type: "start_file_drag"; index: number; expected_id?: string | null; results_gen?: number | null }
  | {
      type: "save_custom_quicklink";
      id?: string | null;
      name: string;
      keyword: string;
      url_template: string;
      pinned?: boolean;
    }
  | { type: "delete_custom_quicklink"; id: string }
  | { type: "toggle_custom_quicklink_pin"; id: string }
  | { type: "unpin_app"; path: string }
  | { type: "open_agent_window"; initial_prompt?: string | null }
  | { type: "promote_qa_to_agent" }
  | { type: "agent_window_ready" }
  | { type: "agent_rpc"; request_id: string; payload_json: string }
  | {
      type: "agent_start_run";
      session_id?: string | null;
      prompt: string;
      workspace_dir?: string | null;
      active_skill?: string | null;
    }
  | { type: "agent_approve"; run_id: string; approval_id: string; decision: string; note?: string | null }
  | { type: "agent_cancel"; run_id: string }
  | { type: "agent_pick_workspace" }
  | { type: "agent_set_approval_policy"; policy: string }
  | { type: "agent_set_thinking_level"; level: string }
  | { type: "agent_select_model"; provider_id?: string | null; model_override?: string | null }
  | { type: "agent_open_terminal"; command: string; cwd?: string | null }
  | { type: "ask_agent_with_files"; paths: string[]; prompt?: string | null }
  | { type: "complete_onboarding"; content_folders?: string[]; ai_preset?: string | null };

/** Messages pushed from Native Rust host -> WebView2 UI (`HostToUi`). */
export type HostToUi =
  | {
      type: "state_update";
      query: string;
      scope_stack: ScopeBreadcrumb[];
      results: ResultRow[];
      selected_index: number;
      panel_mode: string;
      overlay: OverlayState;
      file_dialog_banner: FileDialogBanner | null;
      quick_switch_folders: QuickSwitchFolder[];
      hotkey_status: HotKeyStatusView;
      default_file_action: DefaultFileAction;
      dark_mode: boolean;
      locale: string;
      index_status: IndexStatusView;
      captured_context?: CapturedContextView | null;
      pinned_snippets?: SnippetItemView[];
      theme_mode?: string;
      clipboard_items?: ClipboardItemView[];
      clipboard_migration_pending?: boolean;
      backdrop_active?: boolean;
      show_onboarding?: boolean;
      query_gen?: number;
      results_gen?: number;
      force_query_sync?: boolean;
    }
  | {
      type: "results_update";
      query: string;
      scope_stack: ScopeBreadcrumb[];
      results: ResultRow[];
      selected_index: number;
      panel_mode: string;
      show_onboarding?: boolean;
      clipboard_items?: ClipboardItemView[];
      query_gen?: number;
      results_gen?: number;
      force_query_sync?: boolean;
    }
  | { type: "inline_preview_update"; state: PreviewUiState }
  | {
      type: "floating_preview_update";
      state: PreviewUiState;
      dark_mode: boolean;
      locale: string;
      from_explorer?: boolean;
    }
  | { type: "script_argument_prompt"; script_id: string; title: string; alias: string; placeholder: string }
  | { type: "selection_update"; selected_index: number }
  | { type: "icons_patched"; icons: Array<[string, string]> }
  | { type: "context_menu_update"; open: boolean; items: ContextActionItem[] }
  | { type: "toast"; message: string; is_error: boolean }
  | {
      type: "index_status_update";
      index_status: IndexStatusView;
      semantic_chunks?: number;
      image_vectors?: number;
    }
  | ({ type: "settings_snapshot" } & SettingsSnapshot)
  | { type: "ai_models_result"; models: string[]; error: string | null }
  | ({ type: "ai_stream_update" } & TranslationStateView)
  | ({ type: "script_output" } & ScriptOutputView)
  | { type: "space_status"; catalog: {history:{folder:number;ts:number;state:string;total:number;failed:number;detail:string}[]; spaces:{id:number; name:string}[]; folders:{id:number; space:number; path:string; count:number; failed:number; updated:number|null; state:string; detail:string; ocr:boolean}[]; running:boolean; paused:boolean; done:number; total:number; current:string; revision:number; error:string} | null; error:string|null }
  | { type: "knowledge_result"; entries: {id:number; title:string; kind:string; source:string; text:string; related:boolean; sources:string[]; entities:string[]; page?:number|null}[] | null; error: string | null }
  | { type: "agent_activity"; running: boolean }
  | { type: "plugin_task"; id: number; title: string; output: ScriptOutputView | null; cancelled: boolean }
  | { type: "picked_folder"; target: string; path: string }
  | {
      type: "agent_init_state";
      dark_mode: boolean;
      locale: string;
      workspace_dir: string;
      approval_policy?: string;
      thinking_level?: string;
      providers?: TranslationProviderView[];
      selected_provider_id?: string | null;
      selected_model_override?: string | null;
      select_session_id?: string | null;
      backdrop_active?: boolean;
      draft_prompt?: string | null;
    }
  | { type: "agent_rpc_reply"; request_id: string; result_json?: string | null; error?: string | null }
  | { type: "agent_event"; event_json: string };
