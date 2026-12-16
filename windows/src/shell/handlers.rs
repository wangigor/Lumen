//! Search, preview, script, Gemma, updater, and settings mutation handlers for [`HostCore`].

use super::*;

impl HostCore {
    pub fn handle_preview_hydration_event(&mut self, msg: PreviewHydrationMsg) -> Vec<HostEffect> {
        if msg.generation != self.preview_hydration_gen {
            return Vec::new();
        }
        match msg.event {
            HydrationEvent::Progress(progress) => {
                let state = PreviewUiState::Downloading {
                    name: msg.name,
                    path: msg.path,
                    provider: msg.provider,
                    progress,
                };
                if msg.floating {
                    self.floating_preview_state = state.clone();
                    if self.floating_preview_from_explorer {
                        return vec![self.floating_preview_update_effect()];
                    }
                    self.preview_state = state.clone();
                    return vec![
                        HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                        self.floating_preview_update_effect(),
                    ];
                }
                self.preview_state = state.clone();
                vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                    state,
                })]
            }
            HydrationEvent::Completed => {
                let cmp = normalize_cmp_path(&msg.path);
                for row in &mut self.results {
                    if row
                        .path
                        .as_deref()
                        .is_some_and(|p| normalize_cmp_path(p) == cmp)
                    {
                        row.availability = Some("local".to_string());
                        if row.snippet.as_deref().is_some_and(|s| !s.is_empty()) {
                            row.has_preview = true;
                        }
                    }
                }
                if msg.floating {
                    if self.floating_preview_from_explorer {
                        self.open_floating_preview_with_options(msg.path, false, true)
                    } else {
                        let mut effects = self.open_floating_preview_for_path(msg.path, false);
                        effects.push(self.state_update_effect());
                        effects
                    }
                } else {
                    let mut effects = self.open_inline_preview_for_path(msg.path, false);
                    effects.push(self.state_update_effect());
                    effects.push(HostEffect::ResizePanel);
                    effects
                }
            }
            HydrationEvent::Cancelled => {
                let state = PreviewUiState::Placeholder {
                    name: msg.name,
                    path: msg.path,
                    provider: msg.provider,
                };
                if msg.floating {
                    self.floating_preview_state = state.clone();
                    if self.floating_preview_from_explorer {
                        return vec![self.floating_preview_update_effect()];
                    }
                    self.preview_state = state.clone();
                    return vec![
                        HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                        self.floating_preview_update_effect(),
                    ];
                }
                self.preview_state = state.clone();
                vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                    state,
                })]
            }
            HydrationEvent::Failed(reason) => {
                let state = PreviewUiState::Unavailable {
                    path: msg.path,
                    reason: reason.clone(),
                };
                if msg.floating {
                    self.floating_preview_state = state.clone();
                    if self.floating_preview_from_explorer {
                        return vec![
                            HostEffect::ShowFloatingPreview(state),
                            self.floating_preview_update_effect(),
                        ];
                    }
                    self.preview_state = state.clone();
                    return vec![
                        HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                        self.floating_preview_update_effect(),
                        toast_error(reason),
                    ];
                }
                self.preview_state = state.clone();
                vec![
                    HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                    toast_error(reason),
                ]
            }
        }
    }

    pub(super) fn handle_preview_sheet_select(&mut self, index: usize) -> Vec<HostEffect> {
        self.preview_sheet_index = index;
        let Some(path) = self.active_or_selected_preview_path() else {
            return Vec::new();
        };
        let floating = self.floating_preview_open
            && !matches!(self.overlay, OverlayState::InlinePreview { .. });
        if let Some(reason) =
            unsupported_quicklook_preview_reason_localized(Path::new(&path), &self.locale)
        {
            let state = PreviewUiState::Unavailable {
                path,
                reason: reason.clone(),
            };
            if floating {
                self.floating_preview_state = state.clone();
                if self.floating_preview_from_explorer {
                    return vec![
                        HostEffect::ShowFloatingPreview(state),
                        self.floating_preview_update_effect(),
                    ];
                }
                self.preview_state = state.clone();
                return vec![
                    HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                    self.floating_preview_update_effect(),
                    toast_error(reason),
                ];
            }
            self.preview_state = state.clone();
            return vec![
                HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                toast_error(reason),
            ];
        }
        let generation = self.next_preview_render_gen();
        let loading = PreviewUiState::Loading { path: path.clone() };
        let query = (!self.floating_preview_from_explorer && !self.query.trim().is_empty())
            .then(|| self.query.trim().to_string());
        let mut effects = if floating {
            self.floating_preview_state = loading.clone();
            if self.floating_preview_from_explorer {
                vec![self.floating_preview_update_effect()]
            } else {
                self.preview_state = loading.clone();
                vec![
                    HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state: loading }),
                    self.floating_preview_update_effect(),
                ]
            }
        } else {
            self.preview_state = loading.clone();
            vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                state: loading,
            })]
        };
        effects.push(HostEffect::StartPreviewRender {
            generation,
            path,
            query,
            sheet_index: index,
            page: self.preview_pdf_page,
            locale: self.locale.clone(),
            floating,
            allow_cloud_download: false,
            debounce_ms: 0,
        });
        effects
    }

    pub(super) fn handle_preview_pdf_page(&mut self, page: usize) -> Vec<HostEffect> {
        let clamped_page = page.max(1);
        self.preview_pdf_page = clamped_page;
        let Some(path) = self.active_or_selected_preview_path() else {
            return Vec::new();
        };
        let floating = self.floating_preview_open
            && !matches!(self.overlay, OverlayState::InlinePreview { .. });
        if let Some(reason) =
            unsupported_quicklook_preview_reason_localized(Path::new(&path), &self.locale)
        {
            let state = PreviewUiState::Unavailable {
                path,
                reason: reason.clone(),
            };
            if floating {
                self.floating_preview_state = state.clone();
                if self.floating_preview_from_explorer {
                    return vec![
                        HostEffect::ShowFloatingPreview(state),
                        self.floating_preview_update_effect(),
                    ];
                }
                self.preview_state = state.clone();
                return vec![
                    HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                    self.floating_preview_update_effect(),
                    toast_error(reason),
                ];
            }
            self.preview_state = state.clone();
            return vec![
                HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                toast_error(reason),
            ];
        }
        let generation = self.next_preview_render_gen();
        let loading = PreviewUiState::Loading { path: path.clone() };
        let query = (!self.floating_preview_from_explorer && !self.query.trim().is_empty())
            .then(|| self.query.trim().to_string());
        let mut effects = if floating {
            self.floating_preview_state = loading.clone();
            if self.floating_preview_from_explorer {
                vec![self.floating_preview_update_effect()]
            } else {
                self.preview_state = loading.clone();
                vec![
                    HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state: loading }),
                    self.floating_preview_update_effect(),
                ]
            }
        } else {
            self.preview_state = loading.clone();
            vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                state: loading,
            })]
        };
        effects.push(HostEffect::StartPreviewRender {
            generation,
            path,
            query,
            sheet_index: self.preview_sheet_index,
            page: clamped_page,
            locale: self.locale.clone(),
            floating,
            allow_cloud_download: false,
            debounce_ms: 0,
        });
        effects
    }

    /// Processes an asynchronous [`PreviewOutcome`] returned by the preview worker thread,
    /// dropping stale results whose `generation` no longer matches `self.preview_render_gen`.
    pub fn handle_preview_render_completed(
        &mut self,
        msg: PreviewRenderResultMsg,
    ) -> Vec<HostEffect> {
        if msg.generation != self.preview_render_gen.load(Ordering::Acquire) {
            return Vec::new();
        }
        match msg.outcome {
            PreviewOutcome::Ready(payload) => {
                self.preview_pdf_page = payload.current_page;
                let state = PreviewUiState::Ready(payload);
                if msg.floating {
                    self.floating_preview_open = true;
                    self.floating_preview_state = state.clone();
                    let floating_msg = self.floating_preview_update_effect();
                    let show = HostEffect::ShowFloatingPreview(state.clone());
                    if self.floating_preview_from_explorer {
                        vec![show, floating_msg]
                    } else if matches!(self.overlay, OverlayState::InlinePreview { .. }) {
                        self.preview_state = state.clone();
                        vec![
                            HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                            show,
                            floating_msg,
                        ]
                    } else {
                        self.preview_state = PreviewUiState::Hidden;
                        vec![
                            HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                                state: PreviewUiState::Hidden,
                            }),
                            show,
                            floating_msg,
                        ]
                    }
                } else {
                    self.overlay = OverlayState::InlinePreview { path: msg.path };
                    self.preview_state = state.clone();
                    vec![
                        HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                        self.state_update_effect(),
                        HostEffect::ResizePanel,
                    ]
                }
            }
            PreviewOutcome::Placeholder {
                name,
                path,
                provider,
            } => {
                if msg.allow_cloud_download {
                    let mut effects =
                        self.begin_preview_hydration(name, path, provider, msg.floating);
                    if !(msg.floating && self.floating_preview_from_explorer) {
                        effects.push(self.state_update_effect());
                        effects.push(HostEffect::ResizePanel);
                    }
                    effects
                } else {
                    let state = PreviewUiState::Placeholder {
                        name: name.clone(),
                        path: path.clone(),
                        provider: provider.clone(),
                    };
                    if !msg.floating {
                        self.preview_state = state.clone();
                        self.overlay = OverlayState::InlinePreview { path };
                        vec![
                            HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                            self.state_update_effect(),
                            HostEffect::ResizePanel,
                        ]
                    } else {
                        self.floating_preview_state = state.clone();
                        if self.floating_preview_from_explorer {
                            self.floating_preview_open = true;
                            return vec![
                                HostEffect::ShowFloatingPreview(state),
                                self.floating_preview_update_effect(),
                            ];
                        }
                        self.preview_state = state.clone();
                        let msg_text = if self.is_zh() {
                            format!("{name}（{provider}）仅云端保存")
                        } else {
                            format!("{name} ({provider}) is cloud-only")
                        };
                        let mut effects =
                            vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                                state,
                            })];
                        if self.floating_preview_open {
                            effects.push(self.floating_preview_update_effect());
                        }
                        effects.push(toast_info(msg_text));
                        effects
                    }
                }
            }
            PreviewOutcome::Unavailable { path, reason } => {
                let state = PreviewUiState::Unavailable {
                    path: path.clone(),
                    reason: reason.clone(),
                };
                if msg.floating {
                    self.floating_preview_state = state.clone();
                    if self.floating_preview_from_explorer {
                        self.floating_preview_open = true;
                        return vec![
                            HostEffect::ShowFloatingPreview(state),
                            self.floating_preview_update_effect(),
                        ];
                    }
                    self.preview_state = state.clone();
                    let mut effects = vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                        state,
                    })];
                    if self.floating_preview_open {
                        effects.push(self.floating_preview_update_effect());
                    }
                    effects.push(toast_error(reason));
                    effects
                } else {
                    self.preview_state = state.clone();
                    self.overlay = OverlayState::InlinePreview { path };
                    vec![
                        HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                        self.state_update_effect(),
                        HostEffect::ResizePanel,
                    ]
                }
            }
        }
    }

    pub(super) fn dispatch_action(&mut self, action_id: &str, path: &str) -> Vec<HostEffect> {
        self.apply_action_outcome(execute_action_localized(action_id, path, self.is_zh()))
    }

    pub fn fill_query_from_host(&mut self, query: String) -> Vec<HostEffect> {
        self.scope_stack.clear();
        self.mode = None;
        self.apply_action_outcome(Ok(ActionOutcome::FillQuery(query)))
    }

    pub(super) fn apply_action_outcome(
        &mut self,
        outcome: Result<ActionOutcome>,
    ) -> Vec<HostEffect> {
        match outcome {
            Ok(ActionOutcome::NoOp) => Vec::new(),
            Ok(ActionOutcome::DismissPanel) => {
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    self.state_update_effect(),
                ]
            }
            Ok(ActionOutcome::FillQuery(prefix)) => {
                self.query = prefix;
                self.selected_index = 0;
                self.overlay = OverlayState::None;
                self.context_items.clear();
                let search_gen = self.next_search_gen();
                self.refresh_results_with_options(true, true);
                let mut effects = Vec::new();
                if let Some(async_effect) = self.build_schedule_async_search_effect(search_gen) {
                    effects.push(async_effect);
                }
                self.pending_force_query_sync.store(true, Ordering::Release);
                effects.push(self.state_update_effect());
                effects.push(HostEffect::ResizePanel);
                effects
            }
            Ok(ActionOutcome::CopyText { text, toast }) => {
                self.mark_clipboard_consumed_or_stripped();
                vec![HostEffect::CopyText {
                    text,
                    toast_message: Some(toast),
                }]
            }
            Ok(ActionOutcome::DeferredShellAction { action_id, path }) => {
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    self.state_update_effect(),
                    HostEffect::PerformShellAction { action_id, path },
                ]
            }
            Ok(ActionOutcome::Toast { message, is_error }) => {
                if !is_error && (message.starts_with("Copied:") || message.starts_with("已复制"))
                {
                    self.mark_clipboard_consumed_or_stripped();
                }
                vec![HostEffect::SendToUi(HostToUi::Toast { message, is_error })]
            }
            Ok(ActionOutcome::PushFolderScope { path, name }) => {
                self.handle_push_folder_scope(path, name)
            }
            Ok(ActionOutcome::OpenInlinePreview { path }) => {
                let mut effects = self.open_inline_preview_for_path(path, true);
                effects.push(self.state_update_effect());
                effects.push(HostEffect::ResizePanel);
                effects
            }
            Ok(ActionOutcome::OpenSettings(tab)) => {
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    HostEffect::OpenSettingsWindow(tab),
                ]
            }
            Ok(ActionOutcome::ActivateSnippet(id)) => self.activate_snippet_by_id(&id),
            Ok(ActionOutcome::PasteClipboard { id, text }) => {
                if let Some(item) = self.clipboard.get_item(&id).cloned() {
                    self.mark_clipboard_consumed_or_stripped();
                    let target_hwnd = self.last_foreground_hwnd;
                    self.dismiss_transient_state();
                    return vec![
                        HostEffect::PasteClipboardItem { item, target_hwnd },
                        HostEffect::HideFloatingPreview,
                        HostEffect::HidePanel,
                    ];
                }
                let resolved = if !text.trim().is_empty() {
                    text
                } else {
                    self.clipboard.get_text(&id).unwrap_or_default().to_string()
                };
                if resolved.is_empty() {
                    return vec![toast_error(self.t(
                        "该剪贴板条目没有可粘贴的内容",
                        "Clipboard entry has no text to paste",
                    ))];
                }
                self.mark_clipboard_consumed_or_stripped();
                let target_hwnd = self.last_foreground_hwnd;
                self.dismiss_transient_state();
                vec![
                    HostEffect::PasteText {
                        text: resolved,
                        target_hwnd,
                    },
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                ]
            }
            Ok(ActionOutcome::RunWindowCommand(cmd_id)) => {
                let target_hwnd = self.last_foreground_hwnd;
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    HostEffect::ExecuteWindowCommand {
                        cmd_id,
                        target_hwnd,
                    },
                ]
            }
            Ok(ActionOutcome::RunScript(id)) => self.handle_run_script(&id),
            Ok(ActionOutcome::RunAi {
                mode,
                text,
                target_lang,
            }) => self.handle_run_ai_prompt(mode, text, target_lang),
            Ok(ActionOutcome::OpenUrl(url)) => {
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    HostEffect::OpenUrl(url),
                ]
            }
            Ok(ActionOutcome::EmptyRecycleBin) => {
                self.dismiss_transient_state();
                vec![
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    HostEffect::EmptyRecycleBin,
                ]
            }
            Err(err) => vec![toast_error(err.to_string())],
        }
    }

    pub(super) fn execute_quick_switch_target(
        &mut self,
        dialog: DialogContext,
        path: &str,
        is_dir: bool,
    ) -> Vec<HostEffect> {
        self.dismiss_transient_state();
        vec![
            HostEffect::HideFloatingPreview,
            HostEffect::ExecuteQuickSwitch {
                dialog,
                path: PathBuf::from(path),
                is_dir,
            },
            HostEffect::HidePanel,
        ]
    }

    pub(super) fn handle_open_citation_preview(
        &mut self,
        path: String,
        query: String,
        pdf_page: Option<u32>,
    ) -> Vec<HostEffect> {
        if Path::new(&path).is_dir() {
            return vec![HostEffect::PerformShellAction {
                action_id: "open".to_string(),
                path,
            }];
        }
        self.preview_sheet_index = 0;
        self.preview_pdf_page = pdf_page.map(|p| p.max(1) as usize).unwrap_or(0);
        if let Some(reason) =
            unsupported_quicklook_preview_reason_localized(Path::new(&path), &self.locale)
        {
            self.cancel_preview_render();
            let state = PreviewUiState::Unavailable {
                path: path.clone(),
                reason,
            };
            self.overlay = OverlayState::InlinePreview { path };
            self.preview_state = state.clone();
            return vec![
                HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state }),
                self.state_update_effect(),
                HostEffect::ResizePanel,
            ];
        }
        let generation = self.next_preview_render_gen();
        let loading = PreviewUiState::Loading { path: path.clone() };
        self.overlay = OverlayState::InlinePreview { path: path.clone() };
        self.preview_state = loading.clone();
        let query_opt = (!query.trim().is_empty()).then(|| query.trim().to_string());
        vec![
            HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state: loading }),
            HostEffect::StartPreviewRender {
                generation,
                path,
                query: query_opt,
                sheet_index: 0,
                page: self.preview_pdf_page,
                locale: self.locale.clone(),
                floating: false,
                allow_cloud_download: false,
                debounce_ms: 0,
            },
            self.state_update_effect(),
            HostEffect::ResizePanel,
        ]
    }

    pub(super) fn open_inline_preview_for_path(
        &mut self,
        path: String,
        allow_cloud_download: bool,
    ) -> Vec<HostEffect> {
        self.open_inline_preview_with_debounce(path, allow_cloud_download, 0)
    }

    pub(super) fn open_inline_preview_with_debounce(
        &mut self,
        path: String,
        allow_cloud_download: bool,
        debounce_ms: u64,
    ) -> Vec<HostEffect> {
        if let Some(reason) =
            unsupported_quicklook_preview_reason_localized(Path::new(&path), &self.locale)
        {
            self.cancel_preview_render();
            let state = PreviewUiState::Unavailable {
                path: path.clone(),
                reason,
            };
            self.overlay = OverlayState::InlinePreview { path };
            self.preview_state = state.clone();
            return vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                state,
            })];
        }
        let generation = self.next_preview_render_gen();
        let loading = PreviewUiState::Loading { path: path.clone() };
        self.overlay = OverlayState::InlinePreview { path: path.clone() };
        self.preview_state = loading.clone();
        let query = (!self.query.trim().is_empty()).then(|| self.query.trim().to_string());
        vec![
            HostEffect::SendToUi(HostToUi::InlinePreviewUpdate { state: loading }),
            HostEffect::StartPreviewRender {
                generation,
                path,
                query,
                sheet_index: self.preview_sheet_index,
                page: self.preview_pdf_page,
                locale: self.locale.clone(),
                floating: false,
                allow_cloud_download,
                debounce_ms,
            },
        ]
    }

    pub(super) fn begin_preview_hydration(
        &mut self,
        name: String,
        path: String,
        provider: String,
        floating: bool,
    ) -> Vec<HostEffect> {
        self.cancel_preview_hydration();
        let generation = self.preview_hydration_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.preview_hydration_cancel = Arc::clone(&cancel);

        let downloading = PreviewUiState::Downloading {
            name: name.clone(),
            path: path.clone(),
            provider: provider.clone(),
            progress: Some(0),
        };
        let mut effects = if floating {
            self.floating_preview_state = downloading.clone();
            if self.floating_preview_from_explorer {
                self.floating_preview_open = true;
                vec![
                    HostEffect::ShowFloatingPreview(downloading),
                    self.floating_preview_update_effect(),
                ]
            } else {
                self.preview_state = downloading.clone();
                let mut list = vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                    state: downloading,
                })];
                if self.floating_preview_open {
                    list.push(self.floating_preview_update_effect());
                }
                list
            }
        } else {
            self.overlay = OverlayState::InlinePreview { path: path.clone() };
            self.preview_state = downloading.clone();
            vec![HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                state: downloading,
            })]
        };

        effects.push(HostEffect::StartPreviewHydration {
            generation,
            path,
            name,
            provider,
            floating,
            cancel,
        });
        effects
    }

    pub(super) fn refresh_inline_preview_for_selection(&mut self) -> Vec<HostEffect> {
        self.cancel_preview_hydration();
        let Some(path) = self.selected_preview_path() else {
            self.cancel_preview_render();
            self.overlay = OverlayState::None;
            self.preview_state = PreviewUiState::Hidden;
            return vec![
                HostEffect::SendToUi(HostToUi::InlinePreviewUpdate {
                    state: PreviewUiState::Hidden,
                }),
                self.state_update_effect(),
                HostEffect::ResizePanel,
            ];
        };
        self.preview_sheet_index = 0;
        self.preview_pdf_page = 0;
        self.open_inline_preview_with_debounce(path, false, 75)
    }

    pub(super) fn clipboard_item_preview_path(&self, row: &ResultRow) -> Option<String> {
        let item = self.clipboard.get_item(&row.id)?;
        if item.kind == "image" {
            item.file_path.clone()
        } else if item.kind == "files" {
            item.paths
                .first()
                .cloned()
                .or_else(|| item.file_path.clone())
        } else {
            None
        }
    }

    pub(super) fn selected_preview_path(&self) -> Option<String> {
        self.results
            .get(self.selected_index)
            .and_then(|row| match row.kind {
                ResultKind::File | ResultKind::QuickSwitchFolder => row.path.clone(),
                ResultKind::ClipboardItem => self.clipboard_item_preview_path(row),
                _ => None,
            })
    }

    pub(super) fn active_or_selected_preview_path(&self) -> Option<String> {
        match &self.overlay {
            OverlayState::InlinePreview { path } => Some(path.clone()),
            _ if self.floating_preview_from_explorer && self.floating_preview_open => {
                self.floating_preview_path()
            }
            _ => self.selected_preview_path().or_else(|| {
                self.floating_preview_open
                    .then(|| self.floating_preview_path())
                    .flatten()
            }),
        }
    }

    pub fn refresh_results(&mut self) {
        self.refresh_results_with_options(false, false);
    }

    pub(super) fn refresh_results_with_options(
        &mut self,
        cached_icons_only: bool,
        fast_lane_only: bool,
    ) {
        self.refresh_results_with_recent(cached_icons_only, fast_lane_only, None);
    }

    pub(super) fn refresh_results_with_recent(
        &mut self,
        cached_icons_only: bool,
        fast_lane_only: bool,
        preloaded_recent: Option<&[lumen::Hit]>,
    ) {
        let state = QueryState {
            query: self.query.clone(),
            scope_stack: self.scope_stack.clone(),
            mode: self.mode.clone(),
        };
        let services = SearchServices {
            engine: &self.engine,
            apps: &self.apps,
            file_icons: &self.file_icons,
            settings: &self.settings,
            currency_rates: self.currency_store.snapshot(),
            snippets: &self.snippets,
            clipboard: &self.clipboard,
            bookmarks: &self.bookmarks,
            scripts: &self.scripts,
            captured_context: self.captured_context.as_deref(),
            resolved_locale: Some(self.locale.as_str()),
        };
        let (mut rows, diagnostic) = evaluate_search_with_diagnostics(
            &state,
            &services,
            SearchEvalOptions {
                cached_icons_only,
                fast_lane_only,
                include_semantic: false,
                frecency: Some(&self.frecency),
                now_ms: current_unix_ms(),
            },
        );
        self.search_diagnostic = diagnostic;

        self.recent_files_pending_in_show = false;
        if self.settings.show_recent_files
            && self.active_dialog.is_none()
            && self.query.trim().is_empty()
            && self.scope_stack.is_empty()
        {
            let recent_hits = if let Some(hits) = preloaded_recent {
                hits.to_vec()
            } else if fast_lane_only {
                match self.engine.recent_files_if_ready(5) {
                    Some(hits) => hits,
                    None => {
                        self.recent_files_pending_in_show = true;
                        Vec::new()
                    }
                }
            } else {
                self.engine.recent_files(5)
            };
            for hit in recent_hits {
                if rows
                    .iter()
                    .any(|r| r.path.as_deref() == Some(hit.path.as_str()))
                {
                    continue;
                }
                let icon_data_uri = if cached_icons_only {
                    self.file_icons.cached_icon_url_for_path(
                        &hit.path,
                        false,
                        false,
                        &self.preview_registry,
                    )
                } else {
                    self.file_icons.icon_url_for_path(
                        &hit.path,
                        false,
                        false,
                        &self.preview_registry,
                    )
                };
                rows.push(ResultRow {
                    id: format!("recent:{}", hit.path),
                    title: hit.name.clone(),
                    subtitle: hit.path.clone(),
                    path: Some(hit.path.clone()),
                    kind: ResultKind::File,
                    availability: Some(hit.availability.clone()),
                    category_badge: Some(
                        crate::i18n::t(&self.locale, "search.recent_section").to_string(),
                    ),
                    icon_data_uri,
                    symbol: Some("doc".to_string()),
                    snippet: None,
                    pdf_page: None,
                    has_preview: true,
                    highlight_ranges: Vec::new(),
                });
            }
            disambiguate_file_subtitles(&mut rows);
        }

        if self.active_dialog.is_some()
            && self.query.trim().is_empty()
            && self.scope_stack.is_empty()
            && !self.quick_switch_folders.is_empty()
        {
            let mut merged = Vec::new();
            for folder in &self.quick_switch_folders {
                let already_present = rows
                    .iter()
                    .any(|r| r.path.as_deref() == Some(folder.path.as_str()));
                if !already_present {
                    let icon_data_uri = if cached_icons_only {
                        self.file_icons.cached_icon_url_for_path(
                            &folder.path,
                            true,
                            false,
                            &self.preview_registry,
                        )
                    } else {
                        self.file_icons.icon_url_for_path(
                            &folder.path,
                            true,
                            false,
                            &self.preview_registry,
                        )
                    };
                    merged.push(ResultRow {
                        id: format!("qs:{}", folder.path),
                        title: folder.name.clone(),
                        subtitle: folder.path.clone(),
                        path: Some(folder.path.clone()),
                        kind: ResultKind::QuickSwitchFolder,
                        availability: Some("local".to_string()),
                        category_badge: Some(if folder.pinned {
                            if self.is_zh() {
                                "置顶目录"
                            } else {
                                "Pinned"
                            }
                            .to_string()
                        } else {
                            if self.is_zh() {
                                "当前窗口"
                            } else {
                                "Explorer"
                            }
                            .to_string()
                        }),
                        icon_data_uri,
                        symbol: Some("folder".to_string()),
                        snippet: None,
                        pdf_page: None,
                        has_preview: false,
                        highlight_ranges: Vec::new(),
                    });
                }
            }
            merged.extend(rows);
            rows = merged;
        }

        self.results = rows;
        self.bump_results_gen();
        if self.results.is_empty() {
            self.selected_index = 0;
        } else if self.selected_index >= self.results.len() {
            self.selected_index = self.results.len() - 1;
        }
    }

    pub(super) fn apply_migration_from_path(&mut self, path: &Path) -> Vec<HostEffect> {
        let mut bundle = match lumen::migrate::import_auto(path) {
            Ok(b) => b,
            Err(err) => {
                let msg = crate::i18n::t_fmt(
                    &self.locale,
                    "migration.error_invalid",
                    &[("reason", &err.to_string())],
                );
                return vec![toast_error(msg)];
            }
        };
        let _ = bundle.dedupe();
        let mut imported_snips = 0usize;
        let mut imported_quicklinks = 0usize;
        let mut imported_aliases = 0usize;
        let mut imported_scripts = 0usize;
        let mut skipped = 0usize;

        for snip in &bundle.snippets {
            let alias = if snip.keyword.trim().is_empty() {
                let cleaned: String = snip
                    .title
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(16)
                    .collect::<String>()
                    .to_ascii_lowercase();
                if cleaned.is_empty() {
                    format!("snip{}", imported_snips + 1)
                } else {
                    cleaned
                }
            } else {
                snip.keyword.trim().to_string()
            };
            if self
                .snippets
                .upsert(None, &snip.title, &alias, &snip.content, snip.pinned)
                .is_ok()
            {
                imported_snips += 1;
            } else {
                skipped += 1;
            }
        }

        for folder in &bundle.folder_aliases {
            let alias = folder.alias.trim().to_ascii_lowercase();
            let p = PathBuf::from(&folder.path);
            if !alias.is_empty() && !self.settings.folder_aliases.contains_key(&alias) && p.exists()
            {
                self.settings_mut().folder_aliases.insert(alias, p);
                imported_aliases += 1;
            } else {
                skipped += 1;
            }
        }

        if !bundle.scripts.is_empty()
            && let Some(scripts_dir) = self.settings.scripts_folder.as_ref()
            && scripts_dir.is_dir()
        {
            for sc in &bundle.scripts {
                let target = scripts_dir.join(&sc.filename);
                if target.exists() {
                    skipped += 1;
                    continue;
                }
                if std::fs::write(&target, &sc.content).is_ok() {
                    imported_scripts += 1;
                } else {
                    skipped += 1;
                }
            }
        } else {
            skipped += bundle.scripts.len();
        }

        for ql in &bundle.quicklinks {
            let Some(keyword) = normalize_quicklink_keyword(&ql.keyword) else {
                skipped += 1;
                continue;
            };
            let Ok(url_template) = validate_quicklink_url_template(&ql.url_template) else {
                skipped += 1;
                continue;
            };
            let duplicate = self.settings.custom_quicklinks.iter().any(|existing| {
                existing.keyword.eq_ignore_ascii_case(&keyword)
                    || existing.url_template == url_template
            });
            if duplicate {
                skipped += 1;
                continue;
            }
            if self
                .settings_mut()
                .upsert_custom_quicklink(None, &ql.name, &keyword, &url_template, false)
                .is_ok()
            {
                imported_quicklinks += 1;
            } else {
                skipped += 1;
            }
        }

        if !bundle.keybindings_windows.is_empty() {
            let settings = self.settings_mut();
            for (action_id, override_val) in &bundle.keybindings_windows {
                settings
                    .keybindings
                    .insert(action_id.clone(), override_val.clone());
            }
            settings.normalize();
        }

        let mut effects = self.persist_settings();
        self.refresh_results();
        effects.push(self.state_update_effect());
        effects.push(self.settings_snapshot_effect());
        let summary = crate::i18n::t_fmt(
            &self.locale,
            "migration.summary",
            &[
                ("snippets", &imported_snips.to_string()),
                ("quicklinks", &imported_quicklinks.to_string()),
                ("aliases", &imported_aliases.to_string()),
                ("scripts", &imported_scripts.to_string()),
                ("skipped", &skipped.to_string()),
            ],
        );
        effects.push(toast_info(summary));
        effects
    }

    pub(super) fn export_config_bundle_to_path(&self, target: &Path) -> Vec<HostEffect> {
        let out_path = if target.is_dir() {
            target.join("lumen-config-bundle.json")
        } else {
            target.to_path_buf()
        };
        let bundle = lumen::migrate::LumenConfigBundle {
            schema_version: lumen::migrate::BUNDLE_SCHEMA_VERSION,
            source: "lumen-windows".to_string(),
            snippets: self
                .snippets
                .all_views()
                .into_iter()
                .map(|s| lumen::migrate::MigratedSnippet {
                    title: s.title,
                    keyword: s.alias,
                    content: s.content,
                    pinned: s.pinned_to_home,
                })
                .collect(),
            quicklinks: self
                .settings
                .custom_quicklinks
                .iter()
                .map(|q| lumen::migrate::MigratedQuicklink {
                    name: q.name.clone(),
                    keyword: q.keyword.clone(),
                    url_template: q.url_template.clone(),
                })
                .collect(),
            folder_aliases: self
                .settings
                .folder_aliases
                .iter()
                .map(|(alias, p)| lumen::migrate::MigratedFolderAlias {
                    alias: alias.clone(),
                    path: p.to_string_lossy().into_owned(),
                })
                .collect(),
            scripts: Vec::new(),
            keybindings_macos: std::collections::BTreeMap::new(),
            keybindings_windows: self.settings.keybindings.clone(),
            warnings: Vec::new(),
        };
        match bundle
            .to_pretty_json()
            .and_then(|json| crate::security::write_private_atomic(&out_path, json.as_bytes()))
        {
            Ok(()) => {
                let path_str = out_path.to_string_lossy().into_owned();
                let msg = crate::i18n::t_fmt(
                    &self.locale,
                    "migration.export_success",
                    &[("path", &path_str)],
                );
                vec![toast_info(msg)]
            }
            Err(err) => {
                let msg = crate::i18n::t_fmt(
                    &self.locale,
                    "migration.error_invalid",
                    &[("reason", &err.to_string())],
                );
                vec![toast_error(msg)]
            }
        }
    }

    /// Builds a redacted, GitHub-Issue-ready plain-text diagnostic report on demand.
    ///
    /// Strictly read-only and never invokes cloud-placeholder hydration or emits user paths/queries.
    pub fn build_diagnostics_report(&self) -> String {
        use lumen_domain::diagnostics::{
            DiagnosticRow, DiagnosticSection, DiagnosticsReport, MAX_EXCERPT_BYTES,
            format_utc_iso8601, render_diagnostics_report,
        };

        let now_secs = current_unix_ms() / 1_000;
        let hw = cached_hardware_capability();
        let total_ram_gb = lumen::effective_memory_gib();
        let memory_tier = if total_ram_gb <= 10 {
            "Low (<=10 GiB)"
        } else if total_ram_gb <= 24 {
            "Balanced (<=24 GiB)"
        } else {
            "High (>24 GiB)"
        };
        let gpu_summary = {
            let gpu_name = hw.gpu_name.as_deref().unwrap_or("none detected");
            format!(
                "{gpu_name} (vram={} MiB, vulkan={}, backend={})",
                hw.vram_mb,
                if hw.vulkan_available { "yes" } else { "no" },
                hw.recommended_backend
            )
        };
        let mut cpu_features = Vec::new();
        if hw.avx2_available {
            cpu_features.push("AVX2".to_string());
        }

        let index_status = self.engine.cached_status();
        let mut index_rows = vec![
            DiagnosticRow::new("Ready", if index_status.ready { "yes" } else { "no" }),
            DiagnosticRow::new("Indexing", if index_status.indexing { "yes" } else { "no" }),
            DiagnosticRow::new(
                "Indexing Paused",
                if index_status.indexing_paused {
                    "yes"
                } else {
                    "no"
                },
            ),
            DiagnosticRow::new("Indexed Items", index_status.total_items.to_string()),
            DiagnosticRow::new("Indexed Documents", index_status.documents.to_string()),
            DiagnosticRow::new(
                "Documents Not Read",
                index_status.documents_not_read.to_string(),
            ),
            DiagnosticRow::new("Cloud Placeholders", index_status.placeholders.to_string()),
            DiagnosticRow::new(
                "Entries Unreadable",
                index_status.entries_unreadable.to_string(),
            ),
            DiagnosticRow::new("Unverified Entries", index_status.unverified.to_string()),
            DiagnosticRow::new("Watcher State", index_status.watcher_state.clone()),
            DiagnosticRow::new(
                "MFT Acceleration",
                format!(
                    "{} ({} NTFS volumes cached)",
                    if self.settings.mft_acceleration_enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    self.cached_mft_volumes.len()
                ),
            ),
        ];
        if let Some(err) = index_status.watcher_error.as_deref() {
            index_rows.push(DiagnosticRow::new("Watcher Error", err));
        }
        if let Some(cov) = index_status.content_coverage.as_ref() {
            index_rows.push(DiagnosticRow::new(
                "Content Coverage",
                format!(
                    "checked={}/{}, pending={}, failed={}, running={}, paused={}",
                    cov.checked, cov.total, cov.pending, cov.failed, cov.running, cov.paused
                ),
            ));
            if let Some(err) = cov.error.as_deref() {
                index_rows.push(DiagnosticRow::new("Content Error", err));
            }
        }
        if let Some(cov) = index_status.semantic_coverage.as_ref() {
            index_rows.push(DiagnosticRow::new(
                "Semantic Coverage",
                format!(
                    "chunks={}/{}, skipped={}, pending={}, limited={}, backend={}",
                    cov.embedded_chunks,
                    cov.chunk_limit,
                    cov.skipped_chunks,
                    cov.pending,
                    cov.limited,
                    cov.backend_label
                ),
            ));
            if let Some(err) = cov.error.as_deref() {
                index_rows.push(DiagnosticRow::new("Semantic Error", err));
            }
        }
        if let Some(cov) = index_status.image_coverage.as_ref() {
            index_rows.push(DiagnosticRow::new(
                "Image Coverage",
                format!(
                    "vectors={}/{}, pending={}, limited={}, running={}",
                    cov.vectors, cov.vector_limit, cov.pending, cov.limited, cov.running
                ),
            ));
        }

        let env_rows = vec![
            DiagnosticRow::new("Global HotKey", self.hotkey_status.shortcut.clone()),
            DiagnosticRow::new(
                "Global HotKey Active",
                if self.hotkey_status.active {
                    "yes"
                } else {
                    "no"
                },
            ),
            DiagnosticRow::new(
                "Global HotKey Conflict",
                self.hotkey_status
                    .conflict
                    .as_deref()
                    .unwrap_or("none")
                    .to_string(),
            ),
            DiagnosticRow::new("Locale", self.locale.clone()),
            DiagnosticRow::new("Theme Mode", self.settings.theme_mode.clone()),
            DiagnosticRow::new(
                "Explorer QuickLook",
                if self.settings.explorer_quicklook_enabled {
                    "enabled"
                } else {
                    "disabled"
                },
            ),
            DiagnosticRow::new(
                "OCR Languages",
                format!("{} installed", self.cached_ocr_languages.len()),
            ),
        ];

        let gemma_home = self
            .cached_gemma_home
            .clone()
            .unwrap_or_else(|| inspect_gemma_home(&self.gemma_home_dir()));
        let (semantic_chunks, image_vectors) = self.cached_gemma_counts;
        let mut gemma_rows = vec![
            DiagnosticRow::new("Embedding Backend", self.settings.embedding_backend.clone()),
            DiagnosticRow::new(
                "Gemma Semantic Enabled",
                if self.settings.gemma_semantic_enabled {
                    "yes"
                } else {
                    "no"
                },
            ),
            DiagnosticRow::new("Gemma Mirror", self.settings.effective_gemma_mirror()),
            DiagnosticRow::new("Recommended Runtime", hw.recommended_backend.clone()),
            DiagnosticRow::new(
                "Assets Present",
                format!(
                    "model={}, projector={}, runtime={}",
                    gemma_home.has_model, gemma_home.has_projector, gemma_home.has_runtime
                ),
            ),
            DiagnosticRow::new(
                "Cached Vectors",
                format!("text_chunks={semantic_chunks}, images={image_vectors}"),
            ),
        ];
        if let Some(msg) = self.gemma_status_msg.as_deref() {
            gemma_rows.push(DiagnosticRow::new("Last Status", msg));
        }

        let channel_str = match self.settings.update_channel {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Prerelease => "prerelease",
        };
        let updater_rows = vec![
            DiagnosticRow::new("Channel", channel_str),
            DiagnosticRow::new(
                "Auto Check",
                if self.settings.auto_check_updates {
                    "yes"
                } else {
                    "no"
                },
            ),
            DiagnosticRow::new("State", self.update_status.state.clone()),
            DiagnosticRow::new(
                "Latest Known Version",
                self.update_status
                    .latest_version
                    .as_deref()
                    .unwrap_or("none")
                    .to_string(),
            ),
            DiagnosticRow::new(
                "Last Error",
                self.update_status
                    .error
                    .as_deref()
                    .unwrap_or("none")
                    .to_string(),
            ),
        ];

        let home_hint = std::env::var("USERPROFILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("HOME").ok().filter(|s| !s.trim().is_empty()));
        let panic_log_tail = read_safe_tail(
            &self.data_dir.join("lumen-win-panic.log"),
            MAX_EXCERPT_BYTES,
        );

        let report = DiagnosticsReport {
            generated_at: format_utc_iso8601(now_secs),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            app_build: Self::app_build_number().to_string(),
            platform: "windows".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            rosetta_translated: None,
            os_version: format!("Windows ({})", std::env::consts::ARCH),
            cpu_model: String::new(),
            cpu_cores: std::thread::available_parallelism()
                .ok()
                .map(|n| n.get() as u32),
            cpu_features,
            ram_mb: Some(total_ram_gb.saturating_mul(1024)),
            memory_tier: memory_tier.to_string(),
            gpu_summary: Some(gpu_summary),
            install_mode: Some(
                if crate::paths::is_portable() {
                    "portable"
                } else {
                    "standard"
                }
                .to_string(),
            ),
            home_hint,
            sections: vec![
                DiagnosticSection {
                    title: "Index & Watcher".to_string(),
                    rows: index_rows,
                },
                DiagnosticSection {
                    title: "HotKey & Environment".to_string(),
                    rows: env_rows,
                },
                DiagnosticSection {
                    title: "Offline Gemma & Embeddings".to_string(),
                    rows: gemma_rows,
                },
                DiagnosticSection {
                    title: "Updater".to_string(),
                    rows: updater_rows,
                },
            ],
            gemma_stderr_tail: lumen::gemma_last_runtime_stderr_excerpt(),
            panic_log_tail,
            events: self.diagnostics.snapshot(),
        };
        render_diagnostics_report(&report)
    }

    pub(super) fn export_diagnostics_report_to_path(&self, target: &Path) -> Vec<HostEffect> {
        let now_secs = current_unix_ms() / 1_000;
        let out_path = if target.is_dir() {
            target.join(lumen_domain::diagnostics::default_diagnostics_filename(
                now_secs,
            ))
        } else {
            target.to_path_buf()
        };
        let rendered = self.build_diagnostics_report();
        match crate::security::write_private_atomic(&out_path, rendered.as_bytes()) {
            Ok(()) => {
                let path_str = out_path.to_string_lossy().into_owned();
                let msg = if self.is_zh() {
                    format!("已导出脱敏诊断报告：{path_str}")
                } else {
                    format!("Exported redacted diagnostics report: {path_str}")
                };
                vec![toast_info(msg)]
            }
            Err(err) => {
                let msg = if self.is_zh() {
                    format!("导出诊断报告失败：{err}")
                } else {
                    format!("Failed to export diagnostics report: {err}")
                };
                vec![toast_error(msg)]
            }
        }
    }

    pub(super) fn persist_settings(&self) -> Vec<HostEffect> {
        if let Err(err) = self.settings.save(&self.settings_path) {
            vec![toast_error(if self.is_zh() {
                format!("保存设置失败：{err}")
            } else {
                format!("Failed to save settings: {err}")
            })]
        } else {
            Vec::new()
        }
    }

    pub(super) fn handle_start_file_drag(
        &self,
        index: usize,
        expected_id: Option<String>,
        results_gen: Option<u64>,
    ) -> Vec<HostEffect> {
        let Some(resolved_index) =
            self.resolve_target_row_index(index, expected_id.as_deref(), results_gen)
        else {
            return Vec::new();
        };
        let Some(row) = self.results.get(resolved_index) else {
            return Vec::new();
        };
        if row.kind != ResultKind::File {
            return Vec::new();
        }
        if row.availability.as_deref() == Some("placeholder") {
            return vec![toast_error(
                crate::i18n::t(self.locale(), "quicklinks.drag_cannot_cloud").to_string(),
            )];
        }
        let Some(raw_path) = row.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) else {
            return Vec::new();
        };
        match crate::drag_drop::validate_draggable_local_file(Path::new(raw_path)) {
            Ok(clean_path) => vec![HostEffect::StartFileDrag { path: clean_path }],
            Err(err) => vec![toast_error(err.to_string())],
        }
    }

    pub(super) fn handle_save_custom_quicklink(
        &mut self,
        id: Option<String>,
        name: String,
        keyword: String,
        url_template: String,
        pinned: bool,
    ) -> Vec<HostEffect> {
        match self.settings_mut().upsert_custom_quicklink(
            id.as_deref(),
            &name,
            &keyword,
            &url_template,
            pinned,
        ) {
            Ok(saved) => {
                let mut effects = self.persist_settings();
                self.refresh_results();
                effects.push(self.state_update_effect());
                effects.push(self.settings_snapshot_effect());
                effects.push(toast_info(crate::i18n::t_fmt(
                    self.locale(),
                    "quicklinks.saved_toast",
                    &[("keyword", &saved.keyword)],
                )));
                effects
            }
            Err(err) => vec![
                self.settings_snapshot_effect(),
                toast_error(err.to_string()),
            ],
        }
    }

    pub(super) fn handle_delete_custom_quicklink(&mut self, id: &str) -> Vec<HostEffect> {
        if self.settings_mut().delete_custom_quicklink(id) {
            let mut effects = self.persist_settings();
            self.refresh_results();
            effects.push(self.state_update_effect());
            effects.push(self.settings_snapshot_effect());
            effects.push(toast_info(
                crate::i18n::t(self.locale(), "quicklinks.deleted_toast").to_string(),
            ));
            effects
        } else {
            vec![toast_error(
                crate::i18n::t(self.locale(), "quicklinks.not_found").to_string(),
            )]
        }
    }

    pub(super) fn handle_toggle_custom_quicklink_pin(&mut self, id: &str) -> Vec<HostEffect> {
        match self.settings_mut().toggle_custom_quicklink_pin(id) {
            Some(pinned) => {
                let mut effects = self.persist_settings();
                self.refresh_results();
                effects.push(self.state_update_effect());
                effects.push(self.settings_snapshot_effect());
                let key = if pinned {
                    "quicklinks.pinned_toast"
                } else {
                    "quicklinks.unpinned_toast"
                };
                effects.push(toast_info(crate::i18n::t(self.locale(), key).to_string()));
                effects
            }
            None => vec![toast_error(
                crate::i18n::t(self.locale(), "quicklinks.not_found").to_string(),
            )],
        }
    }

    pub(super) fn handle_unpin_app(&mut self, path: &str) -> Vec<HostEffect> {
        if self.settings_mut().unpin_app(Path::new(path)) {
            let mut effects = self.persist_settings();
            self.refresh_results();
            effects.push(self.state_update_effect());
            effects.push(self.settings_snapshot_effect());
            effects.push(toast_info(
                crate::i18n::t(self.locale(), "apps.unpinned_toast").to_string(),
            ));
            effects
        } else {
            Vec::new()
        }
    }

    pub(super) fn dismiss_transient_state(&mut self) {
        self.cancel_preview_hydration();
        self.cancel_preview_render();
        self.cancel_ai_prompt();
        self.next_search_gen();
        self.query.clear();
        self.scope_stack.clear();
        self.mode = None;
        self.selected_index = 0;
        self.results.clear();
        self.bump_results_gen();
        self.pending_force_query_sync.store(true, Ordering::Release);
        self.captured_context = None;
        self.overlay = OverlayState::None;
        self.context_items.clear();
        self.preview_state = PreviewUiState::Hidden;
        self.floating_preview_open = false;
        self.floating_preview_state = PreviewUiState::Hidden;
        self.floating_preview_from_explorer = false;
        self.ai_card_open = false;
        self.script_card_open = false;
        self.script_arg_prompt_open = false;
        self.ime_composing = false;
        self.active_dialog = None;
        self.quick_switch_folders.clear();
        self.show_generation = self.show_generation.wrapping_add(1).max(1);
        self.context_stripped_in_show = false;
        self.dialog_dismissed_in_show = false;
        self.cold_selection_retried_in_show = false;
    }

    pub(super) fn activate_snippet_by_id(&mut self, id: &str) -> Vec<HostEffect> {
        let Some(snippet) = self.snippets.get(id).cloned() else {
            return vec![toast_error(self.t("未找到该短语", "Snippet not found"))];
        };
        let safe_clip = read_safe_clipboard_for_snippet();
        let expanded = expand_template_now(&snippet.content, safe_clip.as_deref());
        let _ = self.snippets.note_used(id);
        let target_hwnd = self.last_foreground_hwnd;
        self.dismiss_transient_state();
        vec![
            HostEffect::PasteText {
                text: expanded,
                target_hwnd,
            },
            HostEffect::HideFloatingPreview,
            HostEffect::HidePanel,
            self.state_update_effect(),
            self.settings_snapshot_effect(),
        ]
    }

    pub(super) fn handle_clipboard_action(
        &mut self,
        action: &str,
        id: Option<String>,
    ) -> Vec<HostEffect> {
        match action.trim() {
            "paste" => {
                let Some(target_id) = id else {
                    return vec![toast_error(
                        self.t("缺少剪贴板条目 ID", "Missing clipboard item ID"),
                    )];
                };
                if let Some(item) = self
                    .clipboard
                    .get_item(&target_id)
                    .filter(|i| i.kind != "text")
                    .cloned()
                {
                    self.mark_clipboard_consumed_or_stripped();
                    let target_hwnd = self.last_foreground_hwnd;
                    self.dismiss_transient_state();
                    return vec![
                        HostEffect::PasteClipboardItem { item, target_hwnd },
                        HostEffect::HideFloatingPreview,
                        HostEffect::HidePanel,
                        self.state_update_effect(),
                        self.settings_snapshot_effect(),
                    ];
                }
                let Some(text) = self.clipboard.get_text(&target_id).map(str::to_string) else {
                    return vec![toast_error(
                        self.t("该剪贴板条目已不存在", "Clipboard entry no longer exists"),
                    )];
                };
                self.mark_clipboard_consumed_or_stripped();
                let target_hwnd = self.last_foreground_hwnd;
                self.dismiss_transient_state();
                vec![
                    HostEffect::PasteText { text, target_hwnd },
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                    self.state_update_effect(),
                    self.settings_snapshot_effect(),
                ]
            }
            "copy" => {
                let Some(target_id) = id else {
                    return vec![toast_error(
                        self.t("缺少剪贴板条目 ID", "Missing clipboard item ID"),
                    )];
                };
                let toast_msg = self
                    .t("已复制到剪贴板", "Copied clipboard entry")
                    .to_string();
                if let Some(item) = self
                    .clipboard
                    .get_item(&target_id)
                    .filter(|i| i.kind != "text")
                    .cloned()
                {
                    self.mark_clipboard_consumed_or_stripped();
                    return vec![HostEffect::CopyClipboardItem {
                        item,
                        toast_message: Some(toast_msg),
                    }];
                }
                let Some(text) = self.clipboard.get_text(&target_id).map(str::to_string) else {
                    return vec![toast_error(
                        self.t("该剪贴板条目已不存在", "Clipboard entry no longer exists"),
                    )];
                };
                self.mark_clipboard_consumed_or_stripped();
                vec![HostEffect::CopyText {
                    text,
                    toast_message: Some(toast_msg),
                }]
            }
            "pin" | "unpin" | "toggle_pin" => {
                let Some(target_id) = id else {
                    return vec![toast_error(
                        self.t("缺少剪贴板条目 ID", "Missing clipboard item ID"),
                    )];
                };
                let found = if action == "toggle_pin" {
                    self.clipboard.toggle_pin(&target_id).is_some()
                } else {
                    let desired = action == "pin";
                    if let Some(item) = self.clipboard.items.iter_mut().find(|i| i.id == target_id)
                    {
                        item.pinned = desired;
                        true
                    } else {
                        false
                    }
                };
                if !found {
                    return vec![toast_error(
                        self.t("未找到该剪贴板条目", "Clipboard entry not found"),
                    )];
                }
                if let Err(err) = self.save_clipboard_and_flush() {
                    return vec![toast_error(if self.is_zh() {
                        format!("保存剪贴板历史失败：{err}")
                    } else {
                        format!("Failed to save clipboard: {err}")
                    })];
                }
                self.refresh_results();
                vec![self.state_update_effect(), self.settings_snapshot_effect()]
            }
            "delete" => {
                let Some(target_id) = id else {
                    return vec![toast_error(
                        self.t("缺少剪贴板条目 ID", "Missing clipboard item ID"),
                    )];
                };
                if !self.clipboard.delete(&target_id) {
                    return Vec::new();
                }
                if let Err(err) = self.save_clipboard_and_flush() {
                    return vec![toast_error(if self.is_zh() {
                        format!("保存剪贴板历史失败：{err}")
                    } else {
                        format!("Failed to save clipboard: {err}")
                    })];
                }
                self.refresh_results();
                vec![self.state_update_effect(), self.settings_snapshot_effect()]
            }
            "clear_all" => {
                self.clipboard.clear_all();
                self.mark_clipboard_consumed_or_stripped();
                if matches!(
                    self.captured_context.as_deref(),
                    Some(CapturedContext::ClipboardText { .. })
                ) {
                    self.captured_context = None;
                }
                if let Err(err) = self.save_clipboard_and_flush() {
                    return vec![toast_error(if self.is_zh() {
                        format!("保存剪贴板历史失败：{err}")
                    } else {
                        format!("Failed to save clipboard: {err}")
                    })];
                }
                self.refresh_results();
                vec![
                    self.state_update_effect(),
                    self.settings_snapshot_effect(),
                    toast_info(self.t("已清空剪贴板历史", "Cleared clipboard history")),
                ]
            }
            "clear" | "clear_unpinned" => {
                self.clipboard.clear_unpinned();
                if let Err(err) = self.save_clipboard_and_flush() {
                    return vec![toast_error(if self.is_zh() {
                        format!("保存剪贴板历史失败：{err}")
                    } else {
                        format!("Failed to save clipboard: {err}")
                    })];
                }
                self.refresh_results();
                vec![
                    self.state_update_effect(),
                    self.settings_snapshot_effect(),
                    toast_info(self.t(
                        "已清空未置顶的剪贴板条目",
                        "Cleared unpinned clipboard entries",
                    )),
                ]
            }
            other => vec![toast_error(if self.is_zh() {
                format!("不支持的剪贴板操作：{other}")
            } else {
                format!("Unsupported clipboard action: {other}")
            })],
        }
    }

    pub(super) fn handle_volume_action(&mut self, action: &str, path: &str) -> Vec<HostEffect> {
        match action.trim() {
            "index" => vec![HostEffect::IndexExternalVolume(PathBuf::from(path))],
            "forget" => match self.engine.forget_external_volume(Path::new(path)) {
                Ok(()) => {
                    self.cached_external_volumes = None;
                    self.refresh_results();
                    vec![
                        self.state_update_effect(),
                        self.settings_snapshot_effect(),
                        toast_info(self.t("已移除卷索引", "Removed volume index")),
                    ]
                }
                Err(err) => vec![toast_error(err.to_string())],
            },
            other => vec![toast_error(if self.is_zh() {
                format!("不支持的卷操作：{other}")
            } else {
                format!("Unsupported volume action: {other}")
            })],
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_save_ai_provider(
        &mut self,
        id: Option<String>,
        name: String,
        base_url: String,
        model: String,
        api_format: Option<String>,
        api_key: Option<String>,
        clear_api_key: bool,
        set_active: bool,
    ) -> Vec<HostEffect> {
        if name.trim().is_empty() || base_url.trim().is_empty() {
            return vec![toast_error(self.t(
                "请填写服务商名称和 API Base URL",
                "Provider name and API base URL are required",
            ))];
        }
        if let Err(err) = validate_endpoint(&base_url) {
            return vec![toast_error(err.to_string())];
        }
        let saved = self.settings_mut().upsert_ai_provider(
            id.as_deref(),
            &name,
            &base_url,
            &model,
            api_format.as_deref(),
            set_active,
        );
        let secret_key = ai_provider_secret_key(&saved.id);
        if clear_api_key {
            if let Err(err) = self.secrets.remove_secret(&secret_key) {
                return vec![toast_error(if self.is_zh() {
                    format!("清除 API 密钥失败：{err}")
                } else {
                    format!("Failed to clear API key: {err}")
                })];
            }
        } else if let Some(key_val) = api_key.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Err(err) = self.secrets.set_secret(&secret_key, key_val)
        {
            return vec![toast_error(if self.is_zh() {
                format!("加密保存 API 密钥失败：{err}")
            } else {
                format!("Failed to encrypt API key: {err}")
            })];
        }

        let mut effects = self.persist_settings();
        effects.push(self.settings_snapshot_effect());
        effects.push(toast_info(if self.is_zh() {
            format!("已保存 AI 服务商 '{}'", saved.name)
        } else {
            format!("Saved AI provider '{}'", saved.name)
        }));
        effects
    }

    pub(super) fn handle_test_ai_provider(&self, id: &str) -> Vec<HostEffect> {
        let Some(provider) = self
            .settings
            .ai_providers
            .iter()
            .find(|p| p.id == id)
            .cloned()
        else {
            return vec![toast_error(
                self.t("未找到该 AI 服务商", "AI provider not found"),
            )];
        };
        let api_key = match self
            .secrets
            .get_secret(&ai_provider_secret_key(&provider.id))
        {
            Ok(k) => k,
            Err(err) => {
                return vec![toast_error(if self.is_zh() {
                    format!("读取 API 密钥失败：{err}")
                } else {
                    format!("Failed to read API key: {err}")
                })];
            }
        };
        vec![HostEffect::TestAiProvider {
            provider_name: provider.name,
            base_url: provider.base_url,
            model: provider.model,
            api_key,
        }]
    }

    pub(super) fn find_secret_for_base_url(&self, base_url: &str) -> Option<String> {
        let normalized = base_url.trim().trim_end_matches('/');
        let prov = self
            .settings
            .ai_providers
            .iter()
            .find(|p| p.base_url.eq_ignore_ascii_case(normalized))?;
        self.secrets
            .get_secret(&ai_provider_secret_key(&prov.id))
            .ok()
            .flatten()
    }

    pub(super) fn handle_run_ai_prompt(
        &mut self,
        mode: String,
        text: String,
        target_lang: Option<String>,
    ) -> Vec<HostEffect> {
        let is_tr = matches!(
            mode.trim().to_ascii_lowercase().as_str(),
            "translate" | "translation" | "tr"
        );
        let trimmed = text.trim();
        let resolved_text = if !trimmed.is_empty() {
            if !is_tr
                && let Some(CapturedContext::SelectedText { text: sel, .. }) =
                    self.captured_context.as_deref()
            {
                let sel_trimmed = sel.trim();
                if !sel_trimmed.is_empty()
                    && trimmed != sel_trimmed
                    && !trimmed.contains("\n\n---\n")
                {
                    format!("{trimmed}\n\n---\n{sel_trimmed}")
                } else {
                    text
                }
            } else {
                text
            }
        } else if let Some(ctx_text) = self
            .captured_context
            .as_ref()
            .and_then(|c| c.text_payload())
        {
            ctx_text.to_string()
        } else if self.last_foreground_hwnd != 0
            && self.settings.selection_enabled
            && !self.context_stripped_in_show
            && !self.cold_selection_retried_in_show
        {
            self.cold_selection_retried_in_show = true;
            return vec![HostEffect::RetryColdSelectionForAiPrompt {
                generation: self.show_generation,
                foreground_hwnd: self.last_foreground_hwnd,
                mode,
                text,
                target_lang,
            }];
        } else if !is_tr {
            self.dismiss_transient_state();
            return vec![
                HostEffect::HidePanel,
                HostEffect::OpenAgentWindow {
                    select_session_id: None,
                    initial_prompt: None,
                    draft_prompt: None,
                    attached_files: Vec::new(),
                },
            ];
        } else {
            return vec![toast_error(
                self.t("请先输入或选中文本", "Enter or select text first"),
            )];
        };

        let resolved_lang = target_lang
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if is_tr {
                    resolve_translation_target_lang(
                        &self.query,
                        &resolved_text,
                        &self.settings.translation_target_lang,
                    )
                } else {
                    self.settings.translation_target_lang.clone()
                }
            });

        let Some(provider_cfg) = self.settings.active_ai_provider().cloned() else {
            self.ai_card_open = true;
            self.script_card_open = false;
            self.script_arg_prompt_open = false;
            return vec![
                HostEffect::SendToUi(HostToUi::AiStreamUpdate(TranslationStateView {
                    mode,
                    status: "error".to_string(),
                    source_text: resolved_text,
                    target_lang: resolved_lang,
                    output: String::new(),
                    error: Some(
                        self.t(
                            "尚未配置 AI 服务商，请前往「设置 -> AI 与模型」添加。",
                            "No AI provider configured. Open Settings -> AI to add one.",
                        )
                        .to_string(),
                    ),
                    provider_name: None,
                    model: None,
                    can_replace: false,
                    citations: Vec::new(),
                    rag_notice: None,
                })),
                HostEffect::ResizePanel,
            ];
        };

        let secret_key = ai_provider_secret_key(&provider_cfg.id);
        let has_api_key = self.secrets.has_secret(&secret_key);
        let api_key = self.secrets.get_secret(&secret_key).ok().flatten();
        let can_replace = self
            .captured_context
            .as_ref()
            .is_some_and(|c| c.can_replace_in_place());

        self.cancel_ai_prompt();
        let generation = self.ai_request_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai_cancel = Arc::clone(&cancel);
        self.ai_card_open = true;
        self.script_card_open = false;
        self.script_arg_prompt_open = false;
        self.overlay = OverlayState::None;

        let provider_api_format = provider_cfg.resolved_api_format().to_string();
        let provider_view = TranslationProviderView {
            id: provider_cfg.id,
            name: provider_cfg.name,
            base_url: provider_cfg.base_url,
            model: provider_cfg.model,
            api_format: provider_api_format,
            has_api_key,
            active: true,
        };

        let (grounded_context, citations, rag_notice) = if !is_tr {
            let scope_dir = self.scope_stack.last().map(|s| PathBuf::from(&s.path));
            let selected_files: Vec<PathBuf> = match self.captured_context.as_deref() {
                Some(CapturedContext::SelectedFiles { paths, .. }) => {
                    paths.iter().map(PathBuf::from).collect()
                }
                _ => Vec::new(),
            };
            if scope_dir.is_some() || !selected_files.is_empty() {
                let conn = lumen::open_read(self.engine.db_path()).ok();
                let req = lumen::rag::RagRequest {
                    query: resolved_text.clone(),
                    scope_dir,
                    files: selected_files,
                    ..Default::default()
                };
                match lumen::rag::retrieve(conn.as_ref(), &req) {
                    Ok(ctx) if !ctx.citations.is_empty() => {
                        let count_str = ctx.citations.len().to_string();
                        let mut notice = crate::i18n::t_fmt(
                            &self.locale,
                            "rag.sources_header",
                            &[("count", count_str.as_str())],
                        );
                        if ctx.truncated {
                            notice.push_str(" · ");
                            notice.push_str(crate::i18n::t(&self.locale, "rag.excerpt_truncated"));
                        }
                        let views = ctx
                            .citations
                            .into_iter()
                            .map(|c| RagCitationView {
                                index: c.index,
                                path: c.path,
                                name: c.name,
                                pdf_page: c.pdf_page,
                                excerpt: c.excerpt,
                            })
                            .collect();
                        (Some(ctx.prompt_context), views, Some(notice))
                    }
                    Ok(ctx) => {
                        let empty_notice = if ctx.skipped_cloud > 0 {
                            crate::i18n::t_fmt(
                                &self.locale,
                                "rag.no_local_sources_cloud",
                                &[("count", &ctx.skipped_cloud.to_string())],
                            )
                        } else {
                            crate::i18n::t(&self.locale, "rag.no_local_sources").to_string()
                        };
                        (None, Vec::new(), Some(empty_notice))
                    }
                    Err(_) => (
                        None,
                        Vec::new(),
                        Some(crate::i18n::t(&self.locale, "rag.no_local_sources").to_string()),
                    ),
                }
            } else {
                (None, Vec::new(), None)
            }
        } else {
            (None, Vec::new(), None)
        };

        vec![
            HostEffect::StartAiPrompt {
                generation,
                mode,
                text: resolved_text,
                target_lang: resolved_lang,
                grounded_context,
                citations,
                rag_notice,
                provider: provider_view,
                api_key,
                can_replace,
                cancel,
            },
            HostEffect::ResizePanel,
        ]
    }

    pub(super) fn handle_apply_ai_result(&mut self, action: &str, text: String) -> Vec<HostEffect> {
        if text.is_empty() {
            return Vec::new();
        }
        match action.trim() {
            "replace" => {
                let target_hwnd = self.last_foreground_hwnd;
                self.mark_clipboard_consumed_or_stripped();
                self.dismiss_transient_state();
                vec![
                    HostEffect::ReplaceForegroundSelection { target_hwnd, text },
                    HostEffect::HideFloatingPreview,
                    HostEffect::HidePanel,
                ]
            }
            "copy" => {
                self.mark_clipboard_consumed_or_stripped();
                vec![HostEffect::CopyText {
                    text,
                    toast_message: Some(
                        self.t("已复制到剪贴板", "Copied to clipboard").to_string(),
                    ),
                }]
            }
            other => vec![toast_error(if self.is_zh() {
                format!("不支持的 AI 操作：{other}")
            } else {
                format!("Unsupported AI action: {other}")
            })],
        }
    }

    pub(super) fn handle_run_script(&mut self, id: &str) -> Vec<HostEffect> {
        let Some(entry) = self.scripts.entries().iter().find(|e| e.id == id).cloned() else {
            return vec![toast_error(self.t("未找到该脚本", "Script not found"))];
        };
        let argument = if let Some(placeholder) = entry.argument.clone() {
            match extract_script_argument(&self.query, &entry) {
                Some(arg) => Some(arg),
                None => {
                    self.script_arg_prompt_open = true;
                    return vec![
                        HostEffect::ResizePanel,
                        HostEffect::SendToUi(HostToUi::ScriptArgumentPrompt {
                            script_id: entry.id,
                            title: entry.title,
                            alias: entry.alias,
                            placeholder,
                        }),
                    ];
                }
            }
        } else {
            None
        };
        self.dispatch_script_execution(entry, argument)
    }

    pub(super) fn handle_submit_script_argument(
        &mut self,
        id: &str,
        argument: String,
    ) -> Vec<HostEffect> {
        self.script_arg_prompt_open = false;
        let Some(entry) = self.scripts.entries().iter().find(|e| e.id == id).cloned() else {
            return vec![toast_error(self.t("未找到该脚本", "Script not found"))];
        };
        let resolved_arg = (!argument.trim().is_empty()).then_some(argument);
        self.dispatch_script_execution(entry, resolved_arg)
    }

    pub(super) fn dispatch_script_execution(
        &mut self,
        entry: ScriptEntry,
        argument: Option<String>,
    ) -> Vec<HostEffect> {
        let selected_paths = self
            .captured_context
            .as_ref()
            .map(|c| c.file_paths().to_vec())
            .unwrap_or_default();
        self.script_arg_prompt_open = false;
        self.script_card_open = matches!(entry.mode, ScriptMode::FullOutput | ScriptMode::Inline);
        self.ai_card_open = false;
        self.overlay = OverlayState::None;
        if matches!(entry.mode, ScriptMode::Background(_)) {
            let id = crate::scripts::start_job();
            let mut entry = entry;
            entry.mode = ScriptMode::Background(id);
            return vec![
                HostEffect::SendToUi(HostToUi::PluginTask {
                    id,
                    title: entry.title.clone(),
                    output: None,
                    cancelled: false,
                }),
                HostEffect::RunScript {
                    entry,
                    argument,
                    selected_paths,
                },
                HostEffect::ResizePanel,
            ];
        }
        let mut effects = vec![HostEffect::RunScript {
            entry,
            argument,
            selected_paths,
        }];
        if self.script_card_open {
            effects.push(HostEffect::ResizePanel);
        }
        effects
    }

    pub(super) fn rescan_scripts(&mut self) {
        if !self.settings.scripts_enabled {
            self.scripts = ScriptCatalog::default();
            return;
        }
        let is_default_dir = self.settings_path == WinSettings::default_path();
        if is_default_dir || self.settings.scripts_folder.is_some() {
            self.scripts = ScriptCatalog::scan(self.settings.scripts_folder.as_deref());
        } else {
            self.scripts = ScriptCatalog::default();
        }
    }

    /// Processes Gemma download progress ticks pushed from the WinHTTP background thread.
    pub fn handle_gemma_download_progress(
        &mut self,
        pct: Option<u8>,
        message: String,
    ) -> Vec<HostEffect> {
        if !self.gemma_downloading {
            return Vec::new();
        }
        self.gemma_progress_pct = pct;
        self.gemma_status_msg = Some(message);
        let mut effects = Vec::new();
        self.push_settings_snapshot_into(&mut effects);
        effects
    }

    /// Processes Gemma asset download completion/cancellation/error on the host state machine.
    pub fn handle_gemma_download_finished(
        &mut self,
        result: Result<(), String>,
        cancelled: bool,
    ) -> Vec<HostEffect> {
        self.gemma_downloading = false;
        self.gemma_progress_pct = None;
        self.refresh_gemma_cache();
        let mut effects = Vec::new();
        match result {
            Ok(()) => {
                // Auto-enable and kick off initial local semantic/image indexing right after
                // verified download so one-click setup requires zero follow-up configuration.
                let was_enabled = self.settings.gemma_semantic_enabled;
                self.settings_mut().gemma_semantic_enabled = true;
                self.sync_engine_embedding_config();
                if !was_enabled {
                    effects.extend(self.persist_settings());
                }
                self.gemma_status_msg = Some(
                    self.t(
                        "模型下载与校验完成，已自动启用并开始建立索引…",
                        "Models verified and enabled automatically. Starting indexing...",
                    )
                    .to_string(),
                );
                effects.push(toast_info(self.t(
                    "EmbeddingGemma 2 已自动配置并启用",
                    "EmbeddingGemma 2 configured and enabled automatically",
                )));
                if !self.gemma_indexing {
                    self.gemma_indexing = true;
                    effects.push(HostEffect::TriggerGemmaIndex);
                }
            }
            Err(_) if cancelled => {
                self.gemma_status_msg =
                    Some(self.t("下载已取消", "Download cancelled").to_string());
                effects.push(toast_info(self.t(
                    "已取消 EmbeddingGemma 2 下载",
                    "Cancelled EmbeddingGemma 2 download",
                )));
            }
            Err(err) => {
                self.record_diagnostic("ERROR", "gemma-assets", format!("download failed: {err}"));
                self.gemma_status_msg = Some(if self.is_zh() {
                    format!("下载失败：{err}")
                } else {
                    format!("Download failed: {err}")
                });
                effects.push(toast_error(if self.is_zh() {
                    format!("EmbeddingGemma 2 下载失败：{err}")
                } else {
                    format!("EmbeddingGemma 2 download failed: {err}")
                }));
            }
        }
        self.push_settings_snapshot_into(&mut effects);
        effects
    }

    /// Processes background Gemma semantic/image batch indexing completion.
    pub fn handle_gemma_index_finished(
        &mut self,
        result: Result<(usize, usize), String>,
    ) -> Vec<HostEffect> {
        self.gemma_indexing = false;
        self.refresh_gemma_cache();
        let mut effects = Vec::new();
        match result {
            Ok((chunks, images)) => {
                self.gemma_status_msg = Some(if self.is_zh() {
                    format!("已索引 {chunks} 个语义切片与 {images} 张图片")
                } else {
                    format!("Indexed {chunks} semantic chunks and {images} images")
                });
                self.push_settings_snapshot_into(&mut effects);
                effects.push(toast_info(if self.is_zh() {
                    format!("Gemma 索引完成（{chunks} 个切片，{images} 张图片）")
                } else {
                    format!("Gemma index complete ({chunks} chunks, {images} images)")
                }));
            }
            Err(err) => {
                self.record_diagnostic("ERROR", "gemma", format!("indexing failed: {err}"));
                self.gemma_status_msg = Some(err.clone());
                self.push_settings_snapshot_into(&mut effects);
                effects.push(toast_error(if self.is_zh() {
                    format!("Gemma 索引失败：{err}")
                } else {
                    format!("Gemma indexing failed: {err}")
                }));
            }
        }
        effects
    }

    /// Processes background Local OpenAI embedding endpoint test completion.
    pub fn handle_local_openai_embedding_tested(
        &mut self,
        result: std::result::Result<usize, String>,
    ) -> Vec<HostEffect> {
        let mut effects = Vec::new();
        match result {
            Ok(dims) => {
                let summary = if self.is_zh() {
                    format!("连接成功（向量维度：{dims}）")
                } else {
                    format!("Connected ({dims} dims)")
                };
                self.local_openai_test_result = Some(summary.clone());
                effects.push(self.settings_snapshot_effect());
                effects.push(toast_info(summary));
            }
            Err(err) => {
                let summary = if self.is_zh() {
                    format!("连接失败：{err}")
                } else {
                    format!("Connection failed: {err}")
                };
                self.local_openai_test_result = Some(summary.clone());
                effects.push(self.settings_snapshot_effect());
                effects.push(toast_error(summary));
            }
        }
        effects
    }

    /// Prompts for an offline Gemma asset via `picker` and transitions into background import.
    pub fn pick_and_import_offline_gemma_with(
        &mut self,
        picker: &dyn OfflineGemmaDialogAdapter,
    ) -> Vec<HostEffect> {
        let Some(path) = picker.pick_offline_gemma_file() else {
            return Vec::new();
        };
        self.begin_offline_gemma_import(path)
    }

    /// Transitions state for a selected offline Gemma asset path and emits the background import effect.
    pub fn begin_offline_gemma_import(&mut self, src_path: PathBuf) -> Vec<HostEffect> {
        self.gemma_status_msg = Some(
            self.t(
                "正在校验并导入本地 Gemma 文件…",
                "Verifying and importing local Gemma asset...",
            )
            .to_string(),
        );
        vec![
            self.settings_snapshot_effect(),
            HostEffect::ImportOfflineGemmaFile {
                src_path,
                gemma_home: self.gemma_home_dir(),
            },
        ]
    }

    /// Processes background offline Gemma asset import completion on the host state machine.
    pub fn handle_offline_gemma_imported(
        &mut self,
        result: std::result::Result<OfflineGemmaImportKind, String>,
    ) -> Vec<HostEffect> {
        self.refresh_gemma_cache();
        let mut effects = Vec::new();
        match result {
            Ok(kind) => {
                let kind_label = match kind {
                    OfflineGemmaImportKind::Model => {
                        self.t("EmbeddingGemma 2 文本模型", "EmbeddingGemma 2 text model")
                    }
                    OfflineGemmaImportKind::Projector => self.t(
                        "EmbeddingGemma 2 图像投影模型",
                        "EmbeddingGemma 2 image projector",
                    ),
                    OfflineGemmaImportKind::RuntimeArchive => {
                        self.t("llama.cpp 运行时组件", "llama.cpp runtime")
                    }
                };
                let msg = if self.is_zh() {
                    format!("已校验并导入 {kind_label}")
                } else {
                    format!("Verified and imported {kind_label}")
                };
                self.gemma_status_msg = Some(msg.clone());
                effects.push(self.settings_snapshot_effect());
                effects.push(toast_info(msg));
            }
            Err(err) => {
                self.record_diagnostic(
                    "ERROR",
                    "gemma-assets",
                    format!("offline import failed: {err}"),
                );
                let msg = if self.is_zh() {
                    format!("导入本地 Gemma 文件失败：{err}")
                } else {
                    format!("Offline Gemma import failed: {err}")
                };
                self.gemma_status_msg = Some(msg.clone());
                effects.push(self.settings_snapshot_effect());
                effects.push(toast_error(msg));
            }
        }
        effects
    }

    /// Processes background update feed check results.
    pub fn handle_update_check_completed(
        &mut self,
        outcome: UpdateCheckOutcome,
    ) -> Vec<HostEffect> {
        self.handle_update_check_completed_with_mode(outcome, false)
    }

    /// Processes background update feed check results; when `silent` is `true` (startup auto-check),
    /// only new-version availability emits a toast while up-to-date and transient errors stay silent.
    pub fn handle_update_check_completed_with_mode(
        &mut self,
        outcome: UpdateCheckOutcome,
        silent: bool,
    ) -> Vec<HostEffect> {
        let is_zh = self.is_zh();
        let msg = localized_update_status_message(&outcome, is_zh);
        match outcome {
            UpdateCheckOutcome::Available(manifest) => {
                self.last_update_check_at = Some(current_unix_ms());
                let ver = manifest.version.clone();
                self.update_manifest = Some(manifest.clone());
                self.update_status = UpdateStatusView {
                    state: "available".to_string(),
                    latest_version: Some(ver),
                    notes: (!manifest.notes.trim().is_empty()).then_some(manifest.notes),
                    download_url: Some(manifest.url),
                    expected_sha256: Some(manifest.sha256),
                    installer_path: None,
                    sha256_verified: false,
                    error: None,
                };
                let mut effects = vec![toast_info(msg)];
                self.push_settings_snapshot_into(&mut effects);
                effects
            }
            UpdateCheckOutcome::UpToDate { latest, .. } => {
                self.last_update_check_at = Some(current_unix_ms());
                self.update_manifest = None;
                self.update_status = UpdateStatusView {
                    state: "up_to_date".to_string(),
                    latest_version: Some(latest),
                    ..UpdateStatusView::default()
                };
                let mut effects = Vec::new();
                self.push_settings_snapshot_into(&mut effects);
                if !silent {
                    effects.push(toast_info(msg));
                }
                effects
            }
            UpdateCheckOutcome::Error(err) => {
                self.record_diagnostic(
                    "ERROR",
                    "updater",
                    format!("check failed (silent={silent}): {err}"),
                );
                if silent {
                    return Vec::new();
                }
                self.last_update_check_at = Some(current_unix_ms());
                let localized_err = localize_updater_error(&err, is_zh);
                self.update_status = UpdateStatusView {
                    state: "error".to_string(),
                    error: Some(localized_err),
                    ..UpdateStatusView::default()
                };
                let mut effects = vec![toast_error(msg)];
                self.push_settings_snapshot_into(&mut effects);
                effects
            }
        }
    }

    /// Processes verified installer download completion.
    pub fn handle_update_download_completed(
        &mut self,
        result: Result<PathBuf, String>,
    ) -> Vec<HostEffect> {
        let is_zh = self.is_zh();
        match result {
            Ok(path) => {
                self.update_status.state = "downloaded".to_string();
                self.update_status.sha256_verified = true;
                self.update_status.installer_path = Some(path.to_string_lossy().into_owned());
                self.update_status.error = None;
                vec![
                    self.settings_snapshot_effect(),
                    toast_info(self.t(
                        "已下载并校验更新安装包，可立即安装",
                        "Verified update installer is ready to install",
                    )),
                ]
            }
            Err(err) => {
                self.record_diagnostic("ERROR", "updater", format!("download failed: {err}"));
                let localized_err = localize_updater_error(&err, is_zh);
                self.update_status.state = "error".to_string();
                self.update_status.sha256_verified = false;
                self.update_status.installer_path = None;
                self.update_status.error = Some(localized_err.clone());
                vec![
                    self.settings_snapshot_effect(),
                    toast_error(if is_zh {
                        format!("下载更新失败：{localized_err}")
                    } else {
                        format!("Update download failed: {localized_err}")
                    }),
                ]
            }
        }
    }
}

/// Reads at most the trailing `max_bytes` of a local non-symlink/non-reparse file without
/// triggering cloud-placeholder hydration.
fn read_safe_tail(path: &Path, max_bytes: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    if max_bytes == 0 || !crate::paths::is_regular_non_reparse_file(path) {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let to_read = (len as usize).min(max_bytes);
    let offset = len.saturating_sub(to_read as u64);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::with_capacity(to_read);
    file.take(to_read as u64).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    (!text.is_empty()).then_some(text)
}
