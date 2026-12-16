//! Background search, preview, AI streaming, script, Gemma, and updater workers for [`ShellRuntime`].

use super::runtime::*;
use super::*;
use crate::actions::perform_deferred_shell_action;
use crate::clipboard::read_clipboard_text_if_safe;
use crate::gemma_runtime::{
    GEMMA_MODEL_FILENAME, GEMMA_MODEL_SHA256, GEMMA_MODEL_SIZE, GEMMA_PROJECTOR_FILENAME,
    GEMMA_PROJECTOR_SHA256, GEMMA_PROJECTOR_SIZE, GemmaMirror, download_verified_file,
    import_offline_gemma_asset, install_verified_runtime_archive, model_download_url,
    projector_download_url, runtime_archive_spec, verify_file_size_and_sha256,
};
use crate::preview::hydrate_cloud_placeholder;
use crate::scripts::execute_script_with_selected_paths;
use crate::search::{
    apply_frecency_bonus, fuse_lane2_lexical_rows, hit_to_row_with_options,
    merge_semantic_hits_into_rows, normalize_cmp_path as normalize_search_cmp_path,
    plan_lane2_query, score_for_hit,
};
use crate::security::ensure_private_dir;
use crate::translation::{list_models, test_provider};
use crate::updater::{check_for_updates_for_channel, download_verified_installer};
use lumen::Mode;
use std::collections::HashSet;
use std::sync::mpsc::Sender;

impl ShellRuntime {
    pub(super) fn schedule_async_search(&self, job: AsyncSearchJob) {
        let (lock, cvar) = &*self.pending_search;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poison) => poison.into_inner(),
        };
        *guard = Some(job);
        cvar.notify_all();
    }

    pub(super) fn schedule_preview_render(&self, job: PreviewRenderJob) {
        let (lock, cvar) = &*self.pending_preview_render;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poison) => poison.into_inner(),
        };
        *guard = Some(job);
        cvar.notify_all();
    }

    pub(super) fn schedule_show_probe(&self, job: ShowProbeJob) {
        let (lock, cvar) = &*self.pending_show_probe;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poison) => poison.into_inner(),
        };
        *guard = Some(job);
        cvar.notify_all();
    }

    pub(super) fn spawn_show_probe_worker(&self) {
        let pending = Arc::clone(&self.pending_show_probe);
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        let tx = self.show_probe_tx.clone();
        let hwnd_raw = self.hwnd.get();

        let _ = std::thread::Builder::new()
            .name("lumen-win-show-probe".to_string())
            .spawn(move || {
                let _com = ComStaGuard::enter().ok();
                loop {
                    let job = {
                        let (lock, cvar) = &*pending;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poison) => poison.into_inner(),
                        };
                        loop {
                            if shutdown_flag.load(Ordering::Acquire) {
                                return;
                            }
                            if let Some(next) = guard.take() {
                                break next;
                            }
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(poison) => poison.into_inner(),
                            };
                        }
                    };
                    if shutdown_flag.load(Ordering::Acquire) {
                        return;
                    }
                    match job {
                        ShowProbeJob::PassiveShow {
                            generation,
                            foreground_hwnd,
                            selection_enabled,
                            tracker,
                            recent_files_engine,
                        } => {
                            let dialog_adapter = crate::quick_switch::Win32DialogAdapter;
                            let active_dialog =
                                dialog_adapter.active_dialog_for_hwnd(foreground_hwnd);
                            let explorer_folders = if active_dialog.is_some() {
                                dialog_adapter.open_explorer_folders()
                            } else {
                                Vec::new()
                            };
                            let fresh_clip = tracker.lock().ok().and_then(|t| {
                                t.fresh_text(
                                    selection_enabled,
                                    Instant::now(),
                                    read_clipboard_text_if_safe,
                                )
                            });
                            let sel_adapter =
                                crate::selection::Win32SelectionAdapter::with_clipboard_tracker(
                                    tracker,
                                );
                            let captured_context =
                                crate::selection::capture_context_with_fallback_mode(
                                    &sel_adapter,
                                    foreground_hwnd,
                                    fresh_clip.as_deref(),
                                    selection_enabled,
                                    crate::selection::SelectionProbeMode::Fast,
                                );
                            let recent_files =
                                recent_files_engine.map(|engine| engine.recent_files(5));
                            if !shutdown_flag.load(Ordering::Acquire) {
                                let _ = tx.send(ShowProbeResult::PassiveShow {
                                    generation,
                                    captured_context,
                                    active_dialog,
                                    explorer_folders,
                                    recent_files,
                                });
                                post_wakeup(hwnd_raw, WM_APP_SHOW_PROBE_EVENT);
                            }
                        }
                        ShowProbeJob::ColdRetryForAi {
                            generation,
                            foreground_hwnd,
                            selection_enabled,
                            tracker,
                            mode,
                            text,
                            target_lang,
                        } => {
                            let sel_adapter =
                                crate::selection::Win32SelectionAdapter::with_clipboard_tracker(
                                    tracker,
                                );
                            let captured_context =
                                crate::selection::capture_context_with_fallback_mode(
                                    &sel_adapter,
                                    foreground_hwnd,
                                    None,
                                    selection_enabled,
                                    crate::selection::SelectionProbeMode::ColdWakeOnEmpty,
                                );
                            if !shutdown_flag.load(Ordering::Acquire) {
                                let _ = tx.send(ShowProbeResult::ColdRetryForAi {
                                    generation,
                                    captured_context,
                                    mode,
                                    text,
                                    target_lang,
                                });
                                post_wakeup(hwnd_raw, WM_APP_SHOW_PROBE_EVENT);
                            }
                        }
                    }
                }
            });
    }

    pub(super) fn normalize_cmp_key(s: &str) -> String {
        normalize_search_cmp_path(s)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_semantic_hits(
        sem_hits: Vec<lumen::Hit>,
        merged_rows: &mut Vec<ResultRow>,
        weak_path_keys: &mut HashSet<String>,
        seen_paths: &mut HashSet<String>,
        seen_ids: &mut HashSet<String>,
        highlight_terms: &[String],
        file_icons: &Arc<FileIconCache>,
        is_zh: bool,
        frecency: &FrecencyStore,
        now_ms: u64,
        generation: u64,
        tx: &Sender<SearchWorkerEvent>,
        hwnd_raw: isize,
    ) {
        if merge_semantic_hits_into_rows(
            sem_hits,
            merged_rows,
            weak_path_keys,
            seen_paths,
            seen_ids,
            highlight_terms,
            file_icons,
            is_zh,
            Some(frecency),
            now_ms,
            24,
        ) {
            let _ = tx.send(SearchWorkerEvent::ResultsReady {
                generation,
                rows: merged_rows.clone(),
                diagnostic: None,
            });
            post_wakeup(hwnd_raw, WM_APP_SEARCH_EVENT);
        }
    }

    pub(super) fn spawn_search_worker(&self) {
        let pending = Arc::clone(&self.pending_search);
        let engine = self.core.borrow().engine().clone();
        let file_icons = self.core.borrow().file_icons_handle();
        let preview_registry = self.core.borrow().preview_registry();
        let search_gen = self.core.borrow().search_gen_handle();
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        let tx = self.search_tx.clone();
        let hwnd_raw = self.hwnd.get();

        let normalize_cmp_key = Self::normalize_cmp_key;
        let is_row_dir = |row: &ResultRow| -> bool {
            matches!(row.kind, ResultKind::QuickSwitchFolder)
                || matches!(
                    row.category_badge.as_deref(),
                    Some("Folder") | Some("文件夹")
                )
        };

        let _ = std::thread::Builder::new()
            .name("lumen-win-search".to_string())
            .spawn(move || {
                loop {
                    let mut job = {
                        let (lock, cvar) = &*pending;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poison) => poison.into_inner(),
                        };
                        while guard.is_none() && !shutdown_flag.load(Ordering::Acquire) {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(poison) => poison.into_inner(),
                            };
                        }
                        if shutdown_flag.load(Ordering::Acquire) {
                            return;
                        }
                        match guard.take() {
                            Some(job) => job,
                            None => continue,
                        }
                    };

                    let is_stale = |gen_id: u64| -> bool {
                        shutdown_flag.load(Ordering::Acquire)
                            || search_gen.load(Ordering::Acquire) != gen_id
                    };

                    // Wait 25ms debounce (abort immediately if a newer search_gen supersedes this one).
                    {
                        let (lock, cvar) = &*pending;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poison) => poison.into_inner(),
                        };
                        let deadline = Instant::now() + Duration::from_millis(25);
                        while guard.is_none() && !is_stale(job.generation) {
                            let now = Instant::now();
                            if now >= deadline {
                                break;
                            }
                            let (next_guard, _) = match cvar.wait_timeout(guard, deadline - now) {
                                Ok(res) => res,
                                Err(poison) => poison.into_inner(),
                            };
                            guard = next_guard;
                        }
                        if is_stale(job.generation) || guard.is_some() {
                            continue;
                        }
                    }

                    // Hydrate missing icons for visible Lane 1 rows off the UI thread.
                    let mut patched_icons = Vec::new();
                    for row in job.lane1_rows.iter_mut().take(24) {
                        if is_stale(job.generation) {
                            break;
                        }
                        if row.icon_data_uri.is_some() {
                            continue;
                        }
                        if !matches!(
                            row.kind,
                            ResultKind::File | ResultKind::QuickSwitchFolder | ResultKind::App
                        ) {
                            continue;
                        }
                        let Some(ref path) = row.path else {
                            continue;
                        };
                        if row.kind == ResultKind::App
                            && (path.starts_with("shell:") || !Path::new(path).exists())
                        {
                            continue;
                        }
                        let is_dir = is_row_dir(row);
                        let is_placeholder = row.availability.as_deref() == Some("placeholder");
                        if let Some(uri) = file_icons.icon_url_for_path(
                            path,
                            is_dir,
                            is_placeholder,
                            &preview_registry,
                        ) {
                            row.icon_data_uri = Some(uri.clone());
                            patched_icons.push((row.id.clone(), uri));
                        }
                    }
                    if is_stale(job.generation) {
                        continue;
                    }
                    if !patched_icons.is_empty() {
                        let _ = tx.send(SearchWorkerEvent::IconsPatched {
                            generation: job.generation,
                            icons: patched_icons,
                        });
                        post_wakeup(hwnd_raw, WM_APP_SEARCH_EVENT);
                    }

                    let Some(plan) = plan_lane2_query(
                        &job.state,
                        &job.settings,
                        job.captured_context.as_deref(),
                    ) else {
                        continue;
                    };
                    let is_zh = job.locale.to_ascii_lowercase().starts_with("zh");

                    if let Some(ref img_query) = plan.is_image_query {
                        match engine.search_images(img_query, 24) {
                            Ok(hits) => {
                                if is_stale(job.generation) {
                                    continue;
                                }
                                let mut ranked: Vec<(i32, usize, ResultRow)> = hits
                                    .into_iter()
                                    .enumerate()
                                    .map(|(idx, hit)| {
                                        let base = score_for_hit(&hit);
                                        let row = hit_to_row_with_options(
                                            hit,
                                            &plan.highlight_terms,
                                            &file_icons,
                                            is_zh,
                                            false,
                                        );
                                        let score = apply_frecency_bonus(
                                            base,
                                            &row,
                                            Some(&job.frecency),
                                            job.now_ms,
                                        );
                                        (score, idx, row)
                                    })
                                    .collect();
                                ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                                let mut rows: Vec<ResultRow> =
                                    ranked.into_iter().take(24).map(|x| x.2).collect();
                                disambiguate_file_subtitles(&mut rows);
                                if !is_stale(job.generation) {
                                    let _ = tx.send(SearchWorkerEvent::ResultsReady {
                                        generation: job.generation,
                                        rows,
                                        diagnostic: None,
                                    });
                                    post_wakeup(hwnd_raw, WM_APP_SEARCH_EVENT);
                                }
                            }
                            Err(err) => {
                                if !is_stale(job.generation) {
                                    let diagnostic = diagnose_search_state(
                                        &job.state.query,
                                        Some(&err.to_string()),
                                        &engine.cached_status(),
                                        false,
                                        is_zh,
                                    );
                                    let _ = tx.send(SearchWorkerEvent::ResultsReady {
                                        generation: job.generation,
                                        rows: Vec::new(),
                                        diagnostic,
                                    });
                                    post_wakeup(hwnd_raw, WM_APP_SEARCH_EVENT);
                                }
                            }
                        }
                        continue;
                    }

                    let mut merged_rows = std::mem::take(&mut job.lane1_rows);
                    let mut weak_path_keys: HashSet<String> = HashSet::new();
                    let mut lexical_count = merged_rows
                        .iter()
                        .filter(|r| {
                            matches!(r.kind, ResultKind::File | ResultKind::QuickSwitchFolder)
                        })
                        .count();

                    if plan.allow_text && !plan.engine_query.is_empty() {
                        let mut lane2_err: Option<String> = None;
                        let name_hits = if plan.allow_name {
                            match engine.search(&plan.engine_query, Mode::Name, 24) {
                                Ok(hits) => hits,
                                Err(err) => {
                                    lane2_err = Some(err.to_string());
                                    Vec::new()
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        if is_stale(job.generation) {
                            continue;
                        }
                        let text_hits = match engine.search_lane_slow_cancellable(
                            &plan.engine_query,
                            Mode::Text,
                            24,
                            job.generation,
                            &search_gen,
                        ) {
                            Ok(hits) => hits,
                            Err(err) => {
                                if lane2_err.is_none() {
                                    lane2_err = Some(err.to_string());
                                }
                                Vec::new()
                            }
                        };
                        if is_stale(job.generation) {
                            continue;
                        }
                        let prev_rows = merged_rows.clone();
                        let fused = fuse_lane2_lexical_rows(
                            merged_rows,
                            name_hits,
                            text_hits,
                            &plan.highlight_terms,
                            &file_icons,
                            is_zh,
                            Some(&job.frecency),
                            job.now_ms,
                            24,
                        );
                        merged_rows = fused.rows;
                        weak_path_keys = fused.weak_path_keys;
                        lexical_count = fused.strong_lexical_count;
                        let has_file_hits = merged_rows.iter().any(|r| r.kind == ResultKind::File);
                        let diagnostic = diagnose_search_state(
                            &job.state.query,
                            lane2_err.as_deref(),
                            &engine.cached_status(),
                            has_file_hits,
                            is_zh,
                        );
                        if (merged_rows != prev_rows || diagnostic.is_some())
                            && !is_stale(job.generation)
                        {
                            let _ = tx.send(SearchWorkerEvent::ResultsReady {
                                generation: job.generation,
                                rows: merged_rows.clone(),
                                diagnostic,
                            });
                            post_wakeup(hwnd_raw, WM_APP_SEARCH_EVENT);
                        }
                    }

                    let mut seen_paths: HashSet<String> = merged_rows
                        .iter()
                        .filter_map(|r| r.path.as_deref())
                        .map(&normalize_cmp_key)
                        .collect();
                    let mut seen_ids: HashSet<String> =
                        merged_rows.iter().map(|r| r.id.clone()).collect();

                    // Try cached/warm semantic search first, then 120ms total debounce (95ms remaining)
                    // before cold/remote semantic search (supporting both Gemma and local_openai).
                    if plan.allow_semantic
                        && job.settings.gemma_semantic_enabled
                        && lexical_count < 5
                    {
                        let backend = job.settings.embedding_backend.as_str();
                        let local_url = job.settings.local_openai_url.as_str();
                        let local_model = job.settings.local_openai_model.as_str();
                        let mut handled_semantic = false;
                        if let Some(sem_hits) = engine.try_search_semantic_cached_with_config(
                            &plan.engine_query,
                            24,
                            backend,
                            local_url,
                            local_model,
                        ) {
                            handled_semantic = true;
                            if !is_stale(job.generation) {
                                Self::emit_semantic_hits(
                                    sem_hits,
                                    &mut merged_rows,
                                    &mut weak_path_keys,
                                    &mut seen_paths,
                                    &mut seen_ids,
                                    &plan.highlight_terms,
                                    &file_icons,
                                    is_zh,
                                    &job.frecency,
                                    job.now_ms,
                                    job.generation,
                                    &tx,
                                    hwnd_raw,
                                );
                            }
                        }
                        let semantic_ready = if backend == "local_openai" {
                            !local_model.trim().is_empty()
                        } else {
                            engine.is_gemma_semantic_searchable()
                        };
                        if !handled_semantic && semantic_ready {
                            let abort_semantic = {
                                let (lock, cvar) = &*pending;
                                let mut guard = match lock.lock() {
                                    Ok(g) => g,
                                    Err(poison) => poison.into_inner(),
                                };
                                let deadline = Instant::now() + Duration::from_millis(95);
                                while guard.is_none() && !is_stale(job.generation) {
                                    let now = Instant::now();
                                    if now >= deadline {
                                        break;
                                    }
                                    let (next_guard, _) =
                                        match cvar.wait_timeout(guard, deadline - now) {
                                            Ok(res) => res,
                                            Err(poison) => poison.into_inner(),
                                        };
                                    guard = next_guard;
                                }
                                is_stale(job.generation) || guard.is_some()
                            };
                            if abort_semantic {
                                continue;
                            }
                            if let Ok(sem_hits) = engine.search_semantic_with_config(
                                &plan.engine_query,
                                24,
                                backend,
                                local_url,
                                local_model,
                            ) && !is_stale(job.generation)
                            {
                                Self::emit_semantic_hits(
                                    sem_hits,
                                    &mut merged_rows,
                                    &mut weak_path_keys,
                                    &mut seen_paths,
                                    &mut seen_ids,
                                    &plan.highlight_terms,
                                    &file_icons,
                                    is_zh,
                                    &job.frecency,
                                    job.now_ms,
                                    job.generation,
                                    &tx,
                                    hwnd_raw,
                                );
                            }
                        }
                    }
                }
            });
    }

    pub(super) fn spawn_preview_worker(&self) {
        let pending = Arc::clone(&self.pending_preview_render);
        let engine = self.core.borrow().engine().clone();
        let registry = self.core.borrow().preview_registry();
        let preview_gen = self.core.borrow().preview_render_gen_handle();
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        let tx = self.preview_tx.clone();
        let hwnd_raw = self.hwnd.get();

        let _ = std::thread::Builder::new()
            .name("lumen-win-preview".to_string())
            .spawn(move || {
                loop {
                    let job = {
                        let (lock, cvar) = &*pending;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poison) => poison.into_inner(),
                        };
                        while guard.is_none() && !shutdown_flag.load(Ordering::Acquire) {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(poison) => poison.into_inner(),
                            };
                        }
                        if shutdown_flag.load(Ordering::Acquire) {
                            return;
                        }
                        let Some(mut candidate) = guard.take() else {
                            continue;
                        };
                        // Coalesce rapid arrow-key navigation so skipped Word/PDF files are never parsed.
                        while candidate.debounce_ms > 0 && !shutdown_flag.load(Ordering::Acquire) {
                            let wait_dur = Duration::from_millis(candidate.debounce_ms);
                            let (next_guard, timeout_res) = match cvar.wait_timeout(guard, wait_dur)
                            {
                                Ok(pair) => pair,
                                Err(poison) => poison.into_inner(),
                            };
                            guard = next_guard;
                            if shutdown_flag.load(Ordering::Acquire) {
                                return;
                            }
                            if let Some(newer) = guard.take() {
                                candidate = newer;
                                continue;
                            }
                            if timeout_res.timed_out() {
                                break;
                            }
                        }
                        candidate
                    };

                    if shutdown_flag.load(Ordering::Acquire)
                        || preview_gen.load(Ordering::Acquire) != job.generation
                    {
                        continue;
                    }

                    // Render into a thread-local staged registry without holding the shared
                    // WebView2 resource mutex so the UI thread never blocks on disk/ZIP/DOCX work.
                    let mut staged = crate::preview::PreviewResourceRegistry::new();
                    let Some(outcome) =
                        crate::preview::render_quicklook_preview_with_options_cancellable(
                            Path::new(&job.path),
                            job.query.as_deref(),
                            &mut staged,
                            job.sheet_index,
                            job.page,
                            &job.locale,
                            Some(&engine),
                            Some((preview_gen.as_ref(), job.generation)),
                        )
                    else {
                        continue;
                    };

                    if shutdown_flag.load(Ordering::Acquire)
                        || preview_gen.load(Ordering::Acquire) != job.generation
                    {
                        continue;
                    }

                    {
                        let mut reg_guard = match registry.lock() {
                            Ok(g) => g,
                            Err(poison) => poison.into_inner(),
                        };
                        if preview_gen.load(Ordering::Acquire) != job.generation {
                            continue;
                        }
                        reg_guard.merge_from(staged);
                    }

                    let _ = tx.send(PreviewWorkerMsg::Render(PreviewRenderResultMsg {
                        generation: job.generation,
                        path: job.path,
                        floating: job.floating,
                        allow_cloud_download: job.allow_cloud_download,
                        outcome,
                    }));
                    post_wakeup(hwnd_raw, WM_APP_PREVIEW_EVENT);
                }
            });
    }

    pub(super) fn spawn_preview_hydration(
        &self,
        generation: u64,
        path: String,
        name: String,
        provider: String,
        floating: bool,
        cancel: Arc<AtomicBool>,
    ) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.preview_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-hydrate".to_string())
            .spawn(move || {
                let send_event = |event: HydrationEvent| {
                    let _ = tx.send(PreviewWorkerMsg::Hydration(PreviewHydrationMsg {
                        generation,
                        path: path.clone(),
                        name: name.clone(),
                        provider: provider.clone(),
                        floating,
                        event,
                    }));
                    post_wakeup(hwnd_raw, WM_APP_PREVIEW_EVENT);
                };

                let final_event = hydrate_cloud_placeholder(Path::new(&path), &cancel, |pct| {
                    send_event(HydrationEvent::Progress(pct));
                });
                send_event(final_event);
            });
    }

    pub(super) fn spawn_ai_prompt(&self, task: AiPromptTask) {
        let AiPromptTask {
            generation,
            mode,
            text,
            target_lang,
            grounded_context,
            citations,
            rag_notice,
            provider,
            api_key,
            can_replace,
            cancel,
        } = task;
        let is_translation = matches!(
            mode.trim().to_ascii_lowercase().as_str(),
            "translation" | "translate" | "tr"
        );
        let hwnd_raw = self.hwnd.get();
        let tx = self.ai_tx.clone();

        if !is_translation {
            let (rt_res, locale, scope_dir) = {
                let mut core = self.core.borrow_mut();
                (
                    core.ensure_agent_runtime(),
                    core.locale().to_string(),
                    core.scope_stack.last().map(|s| PathBuf::from(&s.path)),
                )
            };
            if let Ok(rt) = rt_res {
                let rag_cites: Vec<lumen::rag::RagCitation> = citations
                    .iter()
                    .map(|c| lumen::rag::RagCitation {
                        index: c.index,
                        path: c.path.clone(),
                        name: c.name.clone(),
                        pdf_page: c.pdf_page,
                        excerpt: c.excerpt.clone(),
                        matched_by: "rag".to_string(),
                    })
                    .collect();
                let (approval_policy, thinking_level) = {
                    let core = self.core.borrow();
                    (
                        crate::settings::parse_agent_approval_policy(
                            &core.settings.agent_approval_policy,
                        ),
                        crate::settings::parse_agent_thinking_level(
                            &core.settings.agent_thinking_level,
                        ),
                    )
                };
                let req = lumen::agent::types::RunRequest {
                    session_id: None,
                    prompt: text.clone(),
                    mode: lumen::agent::types::AgentRunMode::LauncherQuick,
                    approval_policy,
                    thinking_level,
                    workspace_dir: scope_dir.clone(),
                    provider: lumen::agent::types::AgentProviderConfig {
                        id: provider.id.clone(),
                        name: provider.name.clone(),
                        base_url: provider.base_url.clone(),
                        model: provider.model.clone(),
                        api_key: api_key.clone(),
                        api_format: crate::settings::parse_provider_api_format(
                            &provider.api_format,
                        ),
                    },
                    context: lumen::agent::types::ContextAttachment {
                        scope_dir,
                        rag_citations: rag_cites,
                        grounded_context: grounded_context.clone(),
                        ..Default::default()
                    },
                    max_steps: None,
                    locale: Some(locale),
                };
                let quick_tx = tx.clone();
                let agent_tx = self.agent_tx.clone();
                let escalated_cb = Arc::new(AtomicBool::new(false));
                let output_buf = Arc::new(Mutex::new(String::new()));
                let cites_buf = Arc::new(Mutex::new(citations.clone()));
                let p_name = provider.name.clone();
                let p_model = provider.model.clone();
                let src_text = text.clone();
                let t_lang = target_lang.clone();
                let r_notice = rag_notice.clone();
                let m_clone = mode.clone();

                let _ = tx.send(AiStreamMsg {
                    generation,
                    state: TranslationStateView {
                        mode: m_clone.clone(),
                        status: "streaming".to_string(),
                        source_text: src_text.clone(),
                        target_lang: t_lang.clone(),
                        output: String::new(),
                        error: None,
                        provider_name: Some(p_name.clone()),
                        model: Some(p_model.clone()),
                        can_replace: false,
                        citations: citations.clone(),
                        rag_notice: r_notice.clone(),
                    },
                    transient: None,
                });
                post_wakeup(hwnd_raw, WM_APP_AI_EVENT);

                self.cancel_active_quick_agent_run();
                if let Ok(run_id) = rt.start_run(req, move |ev| {
                    if escalated_cb.load(Ordering::Acquire) {
                        if let Ok(json) = serde_json::to_string(&ev) {
                            let _ = agent_tx.send(AgentUiMsg::ForwardEvent(json));
                            post_wakeup(hwnd_raw, WM_APP_AGENT_EVENT);
                        }
                        return;
                    }
                    match ev {
                        lumen::agent::types::AgentEvent::EscalatedToWindow {
                            ref session_id,
                            ..
                        } => {
                            escalated_cb.store(true, Ordering::Release);
                            if let Ok(json) = serde_json::to_string(&ev) {
                                let _ = agent_tx.send(AgentUiMsg::Escalate {
                                    session_id: session_id.clone(),
                                    event_json: json,
                                });
                                post_wakeup(hwnd_raw, WM_APP_AGENT_EVENT);
                            }
                        }
                        lumen::agent::types::AgentEvent::TextDelta { delta, .. } => {
                            let mut out = output_buf.lock().unwrap_or_else(|e| e.into_inner());
                            out.push_str(&delta);
                            let cur_cites =
                                cites_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let _ = quick_tx.send(AiStreamMsg {
                                generation,
                                state: TranslationStateView {
                                    mode: m_clone.clone(),
                                    status: "streaming".to_string(),
                                    source_text: src_text.clone(),
                                    target_lang: t_lang.clone(),
                                    output: out.clone(),
                                    error: None,
                                    provider_name: Some(p_name.clone()),
                                    model: Some(p_model.clone()),
                                    can_replace: false,
                                    citations: cur_cites,
                                    rag_notice: r_notice.clone(),
                                },
                                transient: None,
                            });
                            post_wakeup(hwnd_raw, WM_APP_AI_EVENT);
                        }
                        lumen::agent::types::AgentEvent::Citations { citations: c, .. } => {
                            let views: Vec<RagCitationView> = c
                                .into_iter()
                                .map(|x| RagCitationView {
                                    index: x.index,
                                    path: x.path,
                                    name: x.name,
                                    pdf_page: x.pdf_page,
                                    excerpt: x.excerpt,
                                })
                                .collect();
                            *cites_buf.lock().unwrap_or_else(|e| e.into_inner()) = views;
                        }
                        lumen::agent::types::AgentEvent::TurnDone {
                            answer,
                            transient,
                            cancelled,
                            ..
                        } => {
                            let cur_cites =
                                cites_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let _ = quick_tx.send(AiStreamMsg {
                                generation,
                                state: TranslationStateView {
                                    mode: m_clone.clone(),
                                    status: if cancelled {
                                        "cancelled".to_string()
                                    } else {
                                        "done".to_string()
                                    },
                                    source_text: src_text.clone(),
                                    target_lang: t_lang.clone(),
                                    output: answer,
                                    error: None,
                                    provider_name: Some(p_name.clone()),
                                    model: Some(p_model.clone()),
                                    can_replace: false,
                                    citations: cur_cites,
                                    rag_notice: r_notice.clone(),
                                },
                                transient,
                            });
                            post_wakeup(hwnd_raw, WM_APP_AI_EVENT);
                        }
                        lumen::agent::types::AgentEvent::Error { message, .. } => {
                            let cur_cites =
                                cites_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let _ = quick_tx.send(AiStreamMsg {
                                generation,
                                state: TranslationStateView {
                                    mode: m_clone.clone(),
                                    status: "error".to_string(),
                                    source_text: src_text.clone(),
                                    target_lang: t_lang.clone(),
                                    output: String::new(),
                                    error: Some(message),
                                    provider_name: Some(p_name.clone()),
                                    model: Some(p_model.clone()),
                                    can_replace: false,
                                    citations: cur_cites,
                                    rag_notice: r_notice.clone(),
                                },
                                transient: None,
                            });
                            post_wakeup(hwnd_raw, WM_APP_AI_EVENT);
                        }
                        _ => {}
                    }
                }) {
                    *self.active_quick_agent_run.borrow_mut() = Some((Arc::clone(&rt), run_id));
                    return;
                }
            }
        }

        let _ = std::thread::Builder::new()
            .name("lumen-win-ai".to_string())
            .spawn(move || {
                let res = stream_prompt_grounded(
                    &mode,
                    &text,
                    &target_lang,
                    grounded_context.as_deref(),
                    &provider,
                    api_key.as_deref(),
                    &cancel,
                    |mut state| {
                        state.can_replace = can_replace && state.status == "done";
                        state.citations = citations.clone();
                        state.rag_notice = rag_notice.clone();
                        let _ = tx.send(AiStreamMsg {
                            generation,
                            state,
                            transient: None,
                        });
                        post_wakeup(hwnd_raw, WM_APP_AI_EVENT);
                    },
                );
                if let Err(err) = res {
                    let status = if cancel.load(Ordering::Relaxed) {
                        "cancelled"
                    } else {
                        "error"
                    };
                    let _ = tx.send(AiStreamMsg {
                        generation,
                        state: TranslationStateView {
                            mode,
                            status: status.to_string(),
                            source_text: text,
                            target_lang,
                            output: String::new(),
                            error: (!cancel.load(Ordering::Relaxed)).then(|| err.to_string()),
                            provider_name: Some(provider.name),
                            model: Some(provider.model),
                            can_replace: false,
                            citations,
                            rag_notice,
                        },
                        transient: None,
                    });
                    post_wakeup(hwnd_raw, WM_APP_AI_EVENT);
                }
            });
    }

    pub(super) fn spawn_currency_refresh(&self, notify_user: bool) {
        if self.currency_refreshing.replace(true) {
            return;
        }
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let (cache_path, auto_refresh) = {
            let core = self.core.borrow();
            (
                core.currency_cache_path(),
                core.settings().currency_auto_refresh,
            )
        };
        let _ = std::thread::Builder::new()
            .name("lumen-win-fx".to_string())
            .spawn(move || {
                let mut store = CurrencyRateStore::load(cache_path, auto_refresh);
                let refresh_err = store.refresh_now().err().map(|e| e.to_string());
                let result = match refresh_err {
                    None => Ok(store),
                    Some(err) => Err(err),
                };
                let _ = tx.send(AuxHostEvent::CurrencyUpdated {
                    result,
                    notify_user,
                });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_bookmarks_refresh(&self) {
        if self.bookmarks_refreshing.replace(true) {
            return;
        }
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let mut lib = self.core.borrow().bookmarks.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-bookmarks".to_string())
            .spawn(move || {
                lib.refresh_if_needed();
                let _ = tx.send(AuxHostEvent::BookmarksUpdated(lib));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_fetch_ai_models(&self, base_url: String, api_key: Option<String>) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-ai-models".to_string())
            .spawn(move || {
                let event = match list_models(&base_url, api_key.as_deref()) {
                    Ok(models) => AuxHostEvent::AiModels {
                        models,
                        error: None,
                    },
                    Err(err) => AuxHostEvent::AiModels {
                        models: Vec::new(),
                        error: Some(err.to_string()),
                    },
                };
                let _ = tx.send(event);
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_test_ai_provider(
        &self,
        name: String,
        base_url: String,
        model: String,
        api_key: Option<String>,
    ) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-ai-test".to_string())
            .spawn(move || {
                let result =
                    test_provider(&base_url, &model, api_key.as_deref()).map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::AiProviderTest { name, result });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_run_script(
        &self,
        entry: ScriptEntry,
        argument: Option<String>,
        selected_paths: Vec<String>,
    ) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.script_tx.clone();
        let mode = entry.mode;
        let id = entry.id.clone();
        let title = entry.title.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("lumen-win-script".to_string())
            .spawn(move || {
                let out = execute_script_with_selected_paths(
                    &entry,
                    argument.as_deref(),
                    &selected_paths,
                    Duration::from_secs(30),
                );
                let _ = tx.send((mode, out));
                post_wakeup(hwnd_raw, WM_APP_SCRIPT_EVENT);
            })
        {
            let _ = self.script_tx.send((
                mode,
                crate::protocol::ScriptOutputView {
                    script_id: id,
                    title,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: error.to_string(),
                    truncated: false,
                },
            ));
            post_wakeup(hwnd_raw, WM_APP_SCRIPT_EVENT);
        }
    }

    pub(super) fn spawn_content_scope_preview(&self, scope: IndexScopeView) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let engine = self.core.borrow().engine().clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-scope-preview".to_string())
            .spawn(move || {
                let result = engine
                    .preview_content_scope(&scope)
                    .map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::ContentScopePreviewReady(result));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_diagnose_file(&self, path: PathBuf) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let engine = self.core.borrow().engine().clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-diagnose".to_string())
            .spawn(move || {
                let diag = engine.diagnose_file(&path);
                let _ = tx.send(AuxHostEvent::FileDiagnosisReady(diag));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_refresh_external_volumes(&self) {
        if self.volumes_refreshing.replace(true) {
            return;
        }
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let engine = self.core.borrow().engine().clone();
        if std::thread::Builder::new()
            .name("lumen-win-volumes".to_string())
            .spawn(move || {
                let volumes = engine.list_external_volumes();
                let _ = tx.send(AuxHostEvent::ExternalVolumesRefreshed(volumes));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            })
            .is_err()
        {
            self.volumes_refreshing.set(false);
        }
    }

    pub(super) fn spawn_refresh_settings_probes(&self) {
        if self.settings_probes_refreshing.replace(true) {
            return;
        }
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let (engine, gemma_home_dir) = {
            let core = self.core.borrow();
            (core.engine().clone(), core.gemma_home_dir())
        };
        if std::thread::Builder::new()
            .name("lumen-win-probes".to_string())
            .spawn(move || {
                let mft_volumes = detect_ntfs_volumes();
                let ocr_languages = lumen::available_ocr_languages();
                let gemma_home = inspect_gemma_home(&gemma_home_dir);
                let gemma_counts = engine.gemma_coverage_counts();
                let external_volumes = engine.list_external_volumes();
                let _ = engine.refresh_cached_scope_view();
                let _ = engine.refresh_cached_status();
                let _ = tx.send(AuxHostEvent::SettingsProbesReady {
                    mft_volumes,
                    ocr_languages,
                    gemma_home,
                    gemma_counts,
                    external_volumes,
                });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            })
            .is_err()
        {
            self.settings_probes_refreshing.set(false);
        }
    }

    pub(super) fn spawn_gemma_download(
        &self,
        include_projector: bool,
        mirror: &str,
        cancel: Arc<AtomicBool>,
    ) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let is_zh = self.core.borrow().is_zh();
        let (primary_mirror, fallback_mirror) =
            if WinSettings::normalize_gemma_mirror(mirror) == "hf_mirror" {
                (GemmaMirror::HfMirror, GemmaMirror::HuggingFace)
            } else {
                (GemmaMirror::HuggingFace, GemmaMirror::HfMirror)
            };
        let _ = std::thread::Builder::new()
            .name("lumen-win-gemma-dl".to_string())
            .spawn(move || {
                let home = crate::paths::gemma_home();
                let status = inspect_gemma_home(&home);
                let mut assets = vec![(
                    if is_zh { "文本模型" } else { "text model" },
                    home.join(GEMMA_MODEL_FILENAME),
                    GEMMA_MODEL_SIZE,
                    GEMMA_MODEL_SHA256,
                    model_download_url(primary_mirror),
                    model_download_url(fallback_mirror),
                )];
                if include_projector {
                    assets.push((
                        if is_zh {
                            "图像投影模型"
                        } else {
                            "image projector"
                        },
                        home.join(GEMMA_PROJECTOR_FILENAME),
                        GEMMA_PROJECTOR_SIZE,
                        GEMMA_PROJECTOR_SHA256,
                        projector_download_url(primary_mirror),
                        projector_download_url(fallback_mirror),
                    ));
                }
                let runtime_spec = if !status.has_runtime {
                    Some(runtime_archive_spec(cached_hardware_capability()))
                } else {
                    None
                };
                let total_all: u64 = assets
                    .iter()
                    .map(|a| a.2)
                    .sum::<u64>()
                    .saturating_add(runtime_spec.map_or(0, |(_, sz, _)| sz));
                let mut completed: u64 = 0;
                let mut last_pct: Option<u8> = None;
                let mut last_emit = Instant::now() - Duration::from_secs(1);

                let run = || -> Result<()> {
                    ensure_private_dir(&home)?;
                    for (label, dest, size, sha256, primary_url, mirror_url) in assets {
                        if cancel.load(Ordering::Relaxed) {
                            anyhow::bail!("download cancelled");
                        }
                        if verify_file_size_and_sha256(&dest, size, sha256).is_ok() {
                            completed = completed.saturating_add(size);
                            let pct = ((completed.saturating_mul(100)) / total_all.max(1)).min(100) as u8;
                            last_pct = Some(pct);
                            let msg = if is_zh {
                                format!("已校验{label} ({pct}%)")
                            } else {
                                format!("Verified {label} ({pct}%)")
                            };
                            let _ = tx.send(AuxHostEvent::GemmaDownloadProgress {
                                pct: Some(pct),
                                message: msg,
                            });
                            post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                            continue;
                        }

                        let mut emit_progress = |dl: u64, _total: u64| {
                            let overall = completed.saturating_add(dl);
                            let pct =
                                ((overall.saturating_mul(100)) / total_all.max(1)).min(100) as u8;
                            if last_pct != Some(pct)
                                && last_emit.elapsed() >= Duration::from_millis(200)
                            {
                                last_pct = Some(pct);
                                last_emit = Instant::now();
                                let mb_done = overall / (1024 * 1024);
                                let mb_total = total_all / (1024 * 1024);
                                let msg = if is_zh {
                                    format!(
                                        "正在下载{label}：{mb_done}/{mb_total} MB ({pct}%)"
                                    )
                                } else {
                                    format!(
                                        "Downloading {label}: {mb_done}/{mb_total} MB ({pct}%)"
                                    )
                                };
                                let _ = tx.send(AuxHostEvent::GemmaDownloadProgress {
                                    pct: Some(pct),
                                    message: msg,
                                });
                                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                            }
                        };

                        let primary_res = download_verified_file(
                            primary_url,
                            &dest,
                            size,
                            sha256,
                            &cancel,
                            false,
                            &mut emit_progress,
                        );
                        if let Err(primary_err) = primary_res {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(primary_err);
                            }
                            download_verified_file(
                                mirror_url,
                                &dest,
                                size,
                                sha256,
                                &cancel,
                                false,
                                &mut emit_progress,
                            )
                            .with_context(|| {
                                format!(
                                    "primary mirror failed ({primary_err}); fallback mirror failed"
                                )
                            })?;
                        }
                        completed = completed.saturating_add(size);
                    }

                    if let Some((runtime_url, runtime_size, runtime_sha256)) = runtime_spec {
                        if cancel.load(Ordering::Relaxed) {
                            anyhow::bail!("download cancelled");
                        }
                        let archive_dest = home.join("runtime-archive.zip");
                        let mut emit_runtime_progress = |dl: u64, _total: u64| {
                            let overall = completed.saturating_add(dl);
                            let pct =
                                ((overall.saturating_mul(100)) / total_all.max(1)).min(100) as u8;
                            if last_pct != Some(pct)
                                && last_emit.elapsed() >= Duration::from_millis(200)
                            {
                                last_pct = Some(pct);
                                last_emit = Instant::now();
                                let mb_done = overall / (1024 * 1024);
                                let mb_total = total_all / (1024 * 1024);
                                let msg = if is_zh {
                                    format!(
                                        "正在下载 llama.cpp 运行时：{mb_done}/{mb_total} MB ({pct}%)"
                                    )
                                } else {
                                    format!(
                                        "Downloading llama.cpp runtime: {mb_done}/{mb_total} MB ({pct}%)"
                                    )
                                };
                                let _ = tx.send(AuxHostEvent::GemmaDownloadProgress {
                                    pct: Some(pct),
                                    message: msg,
                                });
                                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                            }
                        };
                        let dl_res = download_verified_file(
                            runtime_url,
                            &archive_dest,
                            runtime_size,
                            runtime_sha256,
                            &cancel,
                            false,
                            &mut emit_runtime_progress,
                        );
                        if let Err(err) = dl_res {
                            let _ = fs::remove_file(&archive_dest);
                            return Err(err);
                        }
                        let _ = tx.send(AuxHostEvent::GemmaDownloadProgress {
                            pct: Some(99),
                            message: if is_zh {
                                "正在安装 llama.cpp 运行时…".to_string()
                            } else {
                                "Installing llama.cpp runtime...".to_string()
                            },
                        });
                        post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                        let install_res = install_verified_runtime_archive(
                            &archive_dest,
                            &home.join("runtime"),
                        );
                        let _ = fs::remove_file(&archive_dest);
                        install_res?;
                    }
                    Ok(())
                };

                let res = run();
                let cancelled = cancel.load(Ordering::Relaxed);
                let _ = tx.send(AuxHostEvent::GemmaDownloadFinished {
                    result: res.map_err(|e| e.to_string()),
                    cancelled,
                });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_empty_recycle_bin(&self) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-empty-trash".to_string())
            .spawn(move || {
                let result = crate::actions::empty_recycle_bin().map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::EmptyRecycleBinFinished(result));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_gemma_index(&self) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let (engine, backend, local_url, local_model) = {
            let core = self.core.borrow();
            let s = core.settings();
            (
                core.engine().clone(),
                s.embedding_backend.clone(),
                s.local_openai_url.clone(),
                s.local_openai_model.clone(),
            )
        };
        let _ = std::thread::Builder::new()
            .name("lumen-win-gemma-idx".to_string())
            .spawn(move || {
                let result = engine
                    .run_embedding_index_now(&backend, &local_url, &local_model)
                    .map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::GemmaIndexFinished { result });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_test_local_openai_embedding(&self, url: String, model: String) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-embed-test".to_string())
            .spawn(move || {
                let result = EngineHandle::test_local_openai_embedding(&url, &model);
                let _ = tx.send(AuxHostEvent::LocalOpenAiEmbeddingTested { result });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_import_offline_gemma(&self, src_path: PathBuf, gemma_home: PathBuf) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-gemma-import".to_string())
            .spawn(move || {
                let result =
                    import_offline_gemma_asset(&src_path, &gemma_home).map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::OfflineGemmaImported { result });
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_warm_gemma_session(&self) {
        if self.gemma_warming.replace(true) {
            return;
        }
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let engine = self.core.borrow().engine().clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-gemma-warm".to_string())
            .spawn(move || {
                let _ = engine.warm_gemma_session();
                let _ = tx.send(AuxHostEvent::GemmaSessionWarmed);
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_deferred_shell_action(&self, action_id: String, path: String) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-action".to_string())
            .spawn(move || {
                if let Err(err) = perform_deferred_shell_action(&action_id, &path) {
                    let _ = tx.send(AuxHostEvent::ActionError(err.to_string()));
                    post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                }
            });
    }

    pub(super) fn spawn_check_for_updates(&self) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let channel = self.core.borrow().settings().update_channel;
        let _ = std::thread::Builder::new()
            .name("lumen-win-update-check".to_string())
            .spawn(move || {
                let outcome =
                    check_for_updates_for_channel(None, env!("CARGO_PKG_VERSION"), channel, false);
                let _ = tx.send(AuxHostEvent::UpdateCheckCompleted(outcome));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    pub(super) fn spawn_download_verified_update(
        &self,
        manifest: WindowsReleaseManifest,
        dest_dir: PathBuf,
        cancel: Arc<AtomicBool>,
    ) {
        let hwnd_raw = self.hwnd.get();
        let tx = self.aux_tx.clone();
        let _ = std::thread::Builder::new()
            .name("lumen-win-update-dl".to_string())
            .spawn(move || {
                let res = ensure_private_dir(&dest_dir)
                    .and_then(|()| {
                        download_verified_installer(&manifest, &dest_dir, &cancel, false)
                    })
                    .map_err(|e| e.to_string());
                let _ = tx.send(AuxHostEvent::UpdateDownloadCompleted(res));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }
}
