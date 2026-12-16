//! Frontmost selection, Explorer shell selection, and UI Automation context capture bridge.

use crate::clipboard::{bounded_non_empty_text, collapse_preview, truncate_utf8_boundary};
use crate::protocol::CapturedContextView;
use anyhow::Result;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Maximum UTF-8 byte length captured for selected text or clipboard fallback (16 KiB).
pub const MAX_SELECTION_TEXT_BYTES: usize = 16 * 1024;

/// Maximum number of Explorer files captured in a single selection snapshot.
pub const MAX_SELECTED_FILES: usize = 50;

/// On-demand context captured from the foreground window or clipboard when opening Lumen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedContext {
    SelectedText {
        text: String,
        app_name: Option<String>,
        can_replace: bool,
    },
    SelectedFiles {
        paths: Vec<String>,
        app_name: Option<String>,
    },
    ClipboardText {
        text: String,
    },
}

impl CapturedContext {
    /// Returns a localized short badge label describing the captured context.
    pub fn badge_title(&self, is_zh: bool) -> String {
        match self {
            Self::SelectedText { text, .. } => {
                let count = text.chars().count();
                if is_zh {
                    format!("已选 {count} 字")
                } else {
                    format!(
                        "Selected {count} {}",
                        if count == 1 { "char" } else { "chars" }
                    )
                }
            }
            Self::SelectedFiles { paths, .. } => {
                let count = paths.len();
                if is_zh {
                    format!("已选 {count} 个文件")
                } else {
                    format!(
                        "{count} {} selected",
                        if count == 1 { "file" } else { "files" }
                    )
                }
            }
            Self::ClipboardText { text } => {
                let count = text.chars().count();
                if is_zh {
                    format!("剪贴板 {count} 字")
                } else {
                    format!(
                        "Clipboard {count} {}",
                        if count == 1 { "char" } else { "chars" }
                    )
                }
            }
        }
    }

    /// Returns a compact single-line preview suitable for launcher UI chips/banners.
    pub fn preview_text(&self) -> String {
        match self {
            Self::SelectedText { text, .. } | Self::ClipboardText { text } => {
                collapse_preview(text, 120)
            }
            Self::SelectedFiles { paths, .. } => {
                if paths.is_empty() {
                    return String::new();
                }
                let shown: Vec<String> = paths
                    .iter()
                    .take(3)
                    .map(|p| {
                        Path::new(p)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(p)
                            .to_string()
                    })
                    .collect();
                let mut joined = shown.join(", ");
                if paths.len() > 3 {
                    joined.push_str(&format!(" (+{})", paths.len() - 3));
                }
                joined
            }
        }
    }

    /// Returns the captured text payload for text or clipboard context.
    pub fn text_payload(&self) -> Option<&str> {
        match self {
            Self::SelectedText { text, .. } | Self::ClipboardText { text } => Some(text.as_str()),
            Self::SelectedFiles { .. } => None,
        }
    }

    /// Returns the captured file paths for Explorer selection context.
    pub fn file_paths(&self) -> &[String] {
        match self {
            Self::SelectedFiles { paths, .. } => paths.as_slice(),
            Self::SelectedText { .. } | Self::ClipboardText { .. } => &[],
        }
    }

    /// Returns `true` when replacing the foreground selection in place is supported.
    pub fn can_replace_in_place(&self) -> bool {
        match self {
            Self::SelectedText { can_replace, .. } => *can_replace,
            Self::SelectedFiles { .. } | Self::ClipboardText { .. } => false,
        }
    }

    /// Converts this captured context into the protocol view serialized to the UI.
    pub fn to_view(&self, is_zh: bool) -> CapturedContextView {
        match self {
            Self::SelectedText {
                text,
                app_name,
                can_replace,
            } => CapturedContextView {
                suggestions: vec![],
                kind: "selected_text".to_string(),
                preview: self.preview_text(),
                text: Some(text.clone()),
                paths: Vec::new(),
                app_name: app_name.clone(),
                can_replace: *can_replace,
                char_count: text.chars().count(),
            },
            Self::SelectedFiles { paths, app_name } => {
                let summary = self.badge_title(is_zh);
                let files = self.preview_text();
                let preview = if files.is_empty() {
                    summary
                } else {
                    format!("{summary} · {files}")
                };
                CapturedContextView {
                    suggestions: vec![],
                    kind: "selected_files".to_string(),
                    preview,
                    text: None,
                    paths: paths.clone(),
                    app_name: app_name.clone(),
                    can_replace: false,
                    char_count: 0,
                }
            }
            Self::ClipboardText { text } => CapturedContextView {
                suggestions: vec![],
                kind: "clipboard_text".to_string(),
                preview: self.preview_text(),
                text: Some(text.clone()),
                paths: Vec::new(),
                app_name: None,
                can_replace: false,
                char_count: text.chars().count(),
            },
        }
    }
}

/// Outcome of a single foreground selection probe, distinguishing empty focus from
/// password-protected fields that must abort without clipboard fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionProbe {
    Captured(CapturedContext),
    PasswordBlocked,
    Empty,
}

/// Controls whether foreground selection probing performs a single fast no-sleep pass
/// (passive launcher open) or allows Chromium cold-accessibility wake retries (explicit user action).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionProbeMode {
    /// Single fast UIA/Shell pass with zero sleep — used for passive launcher open.
    #[default]
    Fast,
    /// Explicit user-triggered selection action: allows Chromium cold-accessibility wake retries
    /// when the initial fast probe returns `Empty`.
    ColdWakeOnEmpty,
}

/// Mockable foreground selection / replacement adapter over OS accessibility and Shell APIs.
pub trait SelectionAdapter {
    fn capture_foreground_context(&self, target_hwnd: isize) -> Option<CapturedContext>;
    fn replace_foreground_selection(&self, target_hwnd: isize, replacement: &str) -> Result<bool>;

    /// Single-shot probe distinguishing `PasswordBlocked` from `Empty` without re-querying.
    fn probe_foreground_context(&self, target_hwnd: isize) -> SelectionProbe {
        match self.capture_foreground_context(target_hwnd) {
            Some(ctx) => SelectionProbe::Captured(ctx),
            None => SelectionProbe::Empty,
        }
    }

    /// Probes foreground selection under `mode` (`Fast` = single no-sleep pass;
    /// `ColdWakeOnEmpty` = cold-wake retry allowed on explicit user action).
    fn probe_foreground_context_with_mode(
        &self,
        target_hwnd: isize,
        mode: SelectionProbeMode,
    ) -> SelectionProbe {
        let _ = mode;
        self.probe_foreground_context(target_hwnd)
    }
}

/// Captures active context with strict priority order:
/// `SelectedText` -> `SelectedFiles` -> `ClipboardText`, bounding text cleanly at
/// the 16 KiB UTF-8 character boundary and hard-blocking password fields.
pub fn capture_context_with_fallback(
    adapter: &dyn SelectionAdapter,
    target_hwnd: isize,
    clipboard: Option<&str>,
    selection_enabled: bool,
) -> Option<CapturedContext> {
    capture_context_with_fallback_mode(
        adapter,
        target_hwnd,
        clipboard,
        selection_enabled,
        SelectionProbeMode::Fast,
    )
}

/// Captures active context using the explicit [`SelectionProbeMode`] (`Fast` for passive
/// window open; `ColdWakeOnEmpty` for explicit user-triggered selection actions).
pub fn capture_context_with_fallback_mode(
    adapter: &dyn SelectionAdapter,
    target_hwnd: isize,
    clipboard: Option<&str>,
    selection_enabled: bool,
    mode: SelectionProbeMode,
) -> Option<CapturedContext> {
    if selection_enabled && target_hwnd != 0 {
        match adapter.probe_foreground_context_with_mode(target_hwnd, mode) {
            SelectionProbe::PasswordBlocked => return None,
            SelectionProbe::Captured(ctx) => {
                if let Some(normalized) = normalize_captured_context(ctx) {
                    return Some(normalized);
                }
            }
            SelectionProbe::Empty => {}
        }
    }

    clipboard
        .and_then(|raw| bounded_non_empty_text(raw, MAX_SELECTION_TEXT_BYTES))
        .map(|text| CapturedContext::ClipboardText { text })
}

fn normalize_captured_context(ctx: CapturedContext) -> Option<CapturedContext> {
    match ctx {
        CapturedContext::SelectedText {
            text,
            app_name,
            can_replace,
        } => {
            let bounded = bounded_non_empty_text(&text, MAX_SELECTION_TEXT_BYTES)?;
            Some(CapturedContext::SelectedText {
                text: bounded,
                app_name,
                can_replace,
            })
        }
        CapturedContext::SelectedFiles { paths, app_name } => {
            let mut seen = HashSet::new();
            let mut deduped = Vec::new();
            for raw in paths {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let key = trimmed.to_ascii_lowercase();
                if seen.insert(key) {
                    deduped.push(trimmed.to_string());
                    if deduped.len() >= MAX_SELECTED_FILES {
                        break;
                    }
                }
            }
            if deduped.is_empty() {
                None
            } else {
                Some(CapturedContext::SelectedFiles {
                    paths: deduped,
                    app_name,
                })
            }
        }
        CapturedContext::ClipboardText { text } => {
            let bounded = bounded_non_empty_text(&text, MAX_SELECTION_TEXT_BYTES)?;
            Some(CapturedContext::ClipboardText { text: bounded })
        }
    }
}

/// Narrow UIA element probe checked in strict security order (`is_password` before any
/// pattern/text read). Used directly by `Win32SelectionAdapter` and unit regression tests.
#[cfg(any(windows, test))]
trait UiaElementProbe {
    fn is_password(&self) -> Result<bool>;
    fn is_enabled(&self) -> bool;
    fn read_selected_text(&self) -> Option<String>;
    fn can_replace(&self, is_enabled: bool) -> bool;
}

#[cfg(any(windows, test))]
fn probe_uia_element(probe: &dyn UiaElementProbe, app_name: Option<String>) -> SelectionProbe {
    // HARD SECURITY BOUNDARY: Check `CurrentIsPassword()` BEFORE touching `TextPattern`
    // or `ValuePattern` so password-box contents can never be queried or leaked.
    let Ok(is_password) = probe.is_password() else {
        return SelectionProbe::Empty;
    };
    if is_password {
        return SelectionProbe::PasswordBlocked;
    }

    let Some(raw_text) = probe.read_selected_text() else {
        return SelectionProbe::Empty;
    };
    let Some(text) = bounded_non_empty_text(&raw_text, MAX_SELECTION_TEXT_BYTES) else {
        return SelectionProbe::Empty;
    };
    let enabled = probe.is_enabled();
    let can_replace = probe.can_replace(enabled);
    SelectionProbe::Captured(CapturedContext::SelectedText {
        text,
        app_name,
        can_replace,
    })
}

#[cfg(any(windows, test))]
const MAX_UIA_ANCESTOR_HOPS: usize = 64;

#[cfg(any(windows, test))]
const MAX_CHROMIUM_DOCUMENTS: usize = 16;

#[cfg(any(windows, test))]
const CHROMIUM_WAKE_RETRIES: usize = 4;

#[cfg(any(windows, test))]
const CHROMIUM_WAKE_RETRY_DELAY_MS: u64 = 35;

/// Evaluates up to `MAX_CHROMIUM_DOCUMENTS` descendant Chromium/Electron `Document` probes in order,
/// aborting immediately on password fields or the first captured selection.
#[cfg(any(windows, test))]
fn probe_documents_in_order<I>(probes: I) -> SelectionProbe
where
    I: IntoIterator<Item = SelectionProbe>,
{
    for probe in probes.into_iter().take(MAX_CHROMIUM_DOCUMENTS) {
        match probe {
            SelectionProbe::PasswordBlocked => return SelectionProbe::PasswordBlocked,
            SelectionProbe::Captured(ctx) => return SelectionProbe::Captured(ctx),
            SelectionProbe::Empty => {}
        }
    }
    SelectionProbe::Empty
}

#[cfg(any(windows, test))]
fn retry_cold_probe<P, W, S>(
    initial: SelectionProbe,
    max_retries: usize,
    mut wake: W,
    mut sleep_step: S,
    mut probe_once: P,
) -> SelectionProbe
where
    P: FnMut() -> SelectionProbe,
    W: FnMut(),
    S: FnMut(),
{
    match initial {
        SelectionProbe::Captured(_) | SelectionProbe::PasswordBlocked => return initial,
        SelectionProbe::Empty => {}
    }

    wake();
    for _ in 0..max_retries {
        sleep_step();
        let outcome = probe_once();
        match outcome {
            SelectionProbe::Captured(_) | SelectionProbe::PasswordBlocked => return outcome,
            SelectionProbe::Empty => {}
        }
    }
    SelectionProbe::Empty
}

#[cfg(any(windows, test))]
fn probe_with_mode<P, W, S>(
    mode: SelectionProbeMode,
    initial: SelectionProbe,
    max_retries: usize,
    wake: W,
    sleep_step: S,
    probe_once: P,
) -> SelectionProbe
where
    P: FnMut() -> SelectionProbe,
    W: FnMut(),
    S: FnMut(),
{
    match mode {
        SelectionProbeMode::Fast => initial,
        SelectionProbeMode::ColdWakeOnEmpty => {
            retry_cold_probe(initial, max_retries, wake, sleep_step, probe_once)
        }
    }
}

#[cfg(any(windows, test))]
fn probe_uia_with_next<F>(initial: SelectionProbe, mut next_probe: F) -> SelectionProbe
where
    F: FnMut() -> Option<SelectionProbe>,
{
    match initial {
        SelectionProbe::PasswordBlocked => return SelectionProbe::PasswordBlocked,
        SelectionProbe::Captured(ctx) => return SelectionProbe::Captured(ctx),
        SelectionProbe::Empty => {}
    }
    for _ in 0..MAX_UIA_ANCESTOR_HOPS {
        let Some(outcome) = next_probe() else {
            break;
        };
        match outcome {
            SelectionProbe::PasswordBlocked => return SelectionProbe::PasswordBlocked,
            SelectionProbe::Captured(ctx) => return SelectionProbe::Captured(ctx),
            SelectionProbe::Empty => {}
        }
    }
    SelectionProbe::Empty
}

/// Truncates `text` safely at a UTF-8 character boundary within `MAX_SELECTION_TEXT_BYTES`.
pub fn truncate_selection_text(text: &str) -> &str {
    truncate_utf8_boundary(text, MAX_SELECTION_TEXT_BYTES)
}

/// Permits `ValuePattern::SetValue` ONLY when a non-empty `TextPattern` selection covers 100%
/// of the control's current value, preventing partial multi-word selections from being overwritten.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn value_pattern_covers_entire_field(
    selected: Option<&str>,
    current_value: Option<&str>,
) -> bool {
    matches!((selected, current_value), (Some(sel), Some(val)) if !sel.is_empty() && sel == val)
}

/// Queries the currently selected file paths on the Windows Desktop shell view without
/// triggering cloud placeholder hydration (`SIGDN_FILESYSPATH` metadata only).
pub fn query_desktop_selected_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        win32::query_desktop_selected_paths()
            .into_iter()
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Queries the currently selected file paths in an Explorer window (`target_hwnd`) without
/// triggering cloud placeholder hydration (`SIGDN_FILESYSPATH` metadata only).
pub fn query_explorer_selected_paths(target_hwnd: isize) -> Vec<PathBuf> {
    query_explorer_selected_paths_for_tab(target_hwnd, 0)
}

/// Queries the currently selected file paths in an Explorer window (`target_hwnd`), preferring the
/// active `ShellTabWindowClass` tab (`active_tab_hwnd` if non-zero, else the focused tab).
pub fn query_explorer_selected_paths_for_tab(
    target_hwnd: isize,
    active_tab_hwnd: isize,
) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        win32::query_explorer_selected_paths_with_com(target_hwnd, active_tab_hwnd)
            .into_iter()
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(windows))]
    {
        let _ = (target_hwnd, active_tab_hwnd);
        Vec::new()
    }
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use crate::clipboard::{ClipboardTracker, write_clipboard_text_with_seq};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HWND, LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, IServiceProvider,
    };
    use windows::Win32::System::Ole::IOleWindow;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextEditPattern,
        IUIAutomationTextPattern, IUIAutomationValuePattern, TreeScope_Descendants,
        UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_TextEditPatternId,
        UIA_TextPatternId, UIA_ValuePatternId,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
        VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_V,
    };
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellItemArray, IShellView, IShellWindows, IWebBrowserApp,
        SID_STopLevelBrowser, SIGDN_FILESYSPATH, SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
        ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GA_PARENT, GA_ROOT, GUITHREADINFO, GetAncestor, GetClassNameW,
        GetForegroundWindow, GetGUIThreadInfo, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsChild, IsWindow, IsWindowVisible, OBJID_CLIENT,
        SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetForegroundWindow, WM_GETOBJECT,
    };
    use windows_core::{BSTR, Interface, PCWSTR, PWSTR, w};

    const MAX_UIA_GET_TEXT_CHARS: i32 = 16_384;

    struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        fn enter() -> Option<Self> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Some(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Some(Self {
                    should_uninit: false,
                })
            } else {
                None
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct CoTaskPwstrGuard(PWSTR);

    impl Drop for CoTaskPwstrGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
            }
        }
    }

    struct LiveUiaElement<'a> {
        elem: &'a IUIAutomationElement,
    }

    impl UiaElementProbe for LiveUiaElement<'_> {
        fn is_password(&self) -> Result<bool> {
            let is_pw = unsafe { self.elem.CurrentIsPassword() }?;
            Ok(is_pw.as_bool())
        }

        fn is_enabled(&self) -> bool {
            unsafe { self.elem.CurrentIsEnabled() }.is_ok_and(|b| b.as_bool())
        }

        fn read_selected_text(&self) -> Option<String> {
            let text_pattern: IUIAutomationTextPattern =
                unsafe { self.elem.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
            let ranges = unsafe { text_pattern.GetSelection() }.ok()?;
            let count = unsafe { ranges.Length() }.ok()?;
            if count <= 0 {
                return None;
            }
            let mut combined = String::new();
            for idx in 0..count {
                let Ok(range) = (unsafe { ranges.GetElement(idx) }) else {
                    continue;
                };
                let Ok(bstr) = (unsafe { range.GetText(MAX_UIA_GET_TEXT_CHARS) }) else {
                    continue;
                };
                let piece = String::from_utf16_lossy(&bstr);
                if !piece.is_empty() {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&piece);
                    if combined.len() >= MAX_SELECTION_TEXT_BYTES {
                        break;
                    }
                }
            }
            (!combined.is_empty()).then_some(combined)
        }

        fn can_replace(&self, is_enabled: bool) -> bool {
            if !is_enabled {
                return false;
            }
            if let Ok(value_pattern) = unsafe {
                self.elem
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            } {
                return !unsafe { value_pattern.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool());
            }
            unsafe {
                self.elem
                    .GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
            }
            .is_ok()
        }
    }

    /// Native Windows foreground selection and replacement adapter backed by Shell COM and UIA.
    #[derive(Clone, Default)]
    pub struct Win32SelectionAdapter {
        clipboard_tracker: Option<Arc<Mutex<ClipboardTracker>>>,
    }

    impl Win32SelectionAdapter {
        pub fn new() -> Self {
            Self::default()
        }

        /// Attaches a shared [`ClipboardTracker`] so fallback `Ctrl+V` paste writes are
        /// immediately excluded from freshness tracking.
        pub fn with_clipboard_tracker(tracker: Arc<Mutex<ClipboardTracker>>) -> Self {
            Self {
                clipboard_tracker: Some(tracker),
            }
        }
    }

    impl SelectionAdapter for Win32SelectionAdapter {
        fn capture_foreground_context(&self, target_hwnd: isize) -> Option<CapturedContext> {
            match self.probe_foreground_context(target_hwnd) {
                SelectionProbe::Captured(ctx) => Some(ctx),
                SelectionProbe::PasswordBlocked | SelectionProbe::Empty => None,
            }
        }

        fn probe_foreground_context(&self, target_hwnd: isize) -> SelectionProbe {
            self.probe_foreground_context_with_mode(target_hwnd, SelectionProbeMode::Fast)
        }

        fn probe_foreground_context_with_mode(
            &self,
            target_hwnd: isize,
            mode: SelectionProbeMode,
        ) -> SelectionProbe {
            let Some((hwnd, pid)) = validate_target_window(target_hwnd) else {
                return SelectionProbe::Empty;
            };
            let class_name = window_class_name(hwnd);
            let app_name = resolve_app_name(hwnd, pid);

            let Some(_com) = ComInitGuard::enter() else {
                return SelectionProbe::Empty;
            };

            if class_name == "CabinetWClass" || class_name == "ExploreWClass" {
                let paths = query_explorer_selected_paths(target_hwnd, 0);
                if !paths.is_empty() {
                    return SelectionProbe::Captured(CapturedContext::SelectedFiles {
                        paths,
                        app_name,
                    });
                }
            }

            let Ok(automation) =
                (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL) })
            else {
                return SelectionProbe::Empty;
            };

            if class_name != "Chrome_WidgetWin_1" {
                let Some(ref elem) = focused_element_for_target(&automation, hwnd, pid) else {
                    return SelectionProbe::Empty;
                };
                return probe_element_with_ancestors(&automation, elem, pid, app_name);
            }

            let initial = probe_chromium_once(&automation, hwnd, pid, app_name.clone());
            probe_with_mode(
                mode,
                initial,
                CHROMIUM_WAKE_RETRIES,
                || wake_chromium_accessibility(hwnd),
                || {
                    std::thread::sleep(std::time::Duration::from_millis(
                        CHROMIUM_WAKE_RETRY_DELAY_MS,
                    ))
                },
                || probe_chromium_once(&automation, hwnd, pid, app_name.clone()),
            )
        }

        fn replace_foreground_selection(
            &self,
            target_hwnd: isize,
            replacement: &str,
        ) -> Result<bool> {
            if replacement.is_empty() {
                return Ok(false);
            }
            let Some((hwnd, pid)) = validate_target_window(target_hwnd) else {
                return Ok(false);
            };
            if !wait_for_foreground_window(hwnd) {
                return Ok(false);
            }

            if let Some(_com) = ComInitGuard::enter()
                && let Ok(automation) = unsafe {
                    CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL)
                }
                && let Some(focused) = focused_element_for_target(&automation, hwnd, pid)
            {
                let is_pw = unsafe { focused.CurrentIsPassword() }.is_ok_and(|b| b.as_bool());
                if is_pw || is_explicitly_read_only_element(&focused) {
                    return Ok(false);
                }

                if try_value_pattern_replace(&focused, replacement) {
                    return Ok(true);
                }
            }

            // Fallback: write replacement safely to clipboard, suppress tracker re-capture,
            // release any held modifier keys, and synthesize Ctrl+V so only the active selection is replaced.
            let seq = write_clipboard_text_with_seq(replacement)?;
            if let Some(tracker_lock) = &self.clipboard_tracker
                && let Ok(mut tracker) = tracker_lock.lock()
            {
                tracker.mark_self_write(seq);
            }

            release_held_modifiers();
            let inputs = [
                keyboard_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
                keyboard_input(VK_V, KEYBD_EVENT_FLAGS(0)),
                keyboard_input(VK_V, KEYEVENTF_KEYUP),
                keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP),
            ];
            let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
            Ok(sent == inputs.len() as u32)
        }
    }

    fn wait_for_foreground_window(hwnd: HWND) -> bool {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        let target_root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let expected_root = if target_root.0.is_null() {
            hwnd
        } else {
            target_root
        };
        for _ in 0..12 {
            let fg = unsafe { GetForegroundWindow() };
            if !fg.0.is_null() {
                let fg_root = unsafe { GetAncestor(fg, GA_ROOT) };
                let actual_root = if fg_root.0.is_null() { fg } else { fg_root };
                if fg == hwnd || actual_root == expected_root {
                    return true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    fn release_held_modifiers() {
        let mut ups = Vec::new();
        for vk in [
            VK_LSHIFT,
            VK_RSHIFT,
            VK_SHIFT,
            VK_LMENU,
            VK_RMENU,
            VK_MENU,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_CONTROL,
            VK_LWIN,
            VK_RWIN,
        ] {
            if unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0 {
                ups.push(keyboard_input(vk, KEYEVENTF_KEYUP));
            }
        }
        if !ups.is_empty() {
            unsafe {
                let _ = SendInput(&ups, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }

    fn is_explicitly_read_only_element(focused: &IUIAutomationElement) -> bool {
        if unsafe { focused.CurrentIsEnabled() }.is_ok_and(|b| !b.as_bool()) {
            return true;
        }
        if let Ok(vp) =
            unsafe { focused.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
            && unsafe { vp.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool())
        {
            return true;
        }
        false
    }

    fn try_value_pattern_replace(focused: &IUIAutomationElement, replacement: &str) -> bool {
        let Ok(enabled) = (unsafe { focused.CurrentIsEnabled() }) else {
            return false;
        };
        if !enabled.as_bool() {
            return false;
        }
        let Ok(vp) = (unsafe {
            focused.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        }) else {
            return false;
        };
        if unsafe { vp.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool()) {
            return false;
        }

        // Only replace via `ValuePattern::SetValue` when we can prove `TextPattern` selection
        // covers 100% of `CurrentValue()`, so multi-word input boxes aren't overwritten whole.
        let selected = (LiveUiaElement { elem: focused }).read_selected_text();
        let current_val = unsafe { vp.CurrentValue() }
            .ok()
            .map(|bstr| String::from_utf16_lossy(&bstr));
        if !value_pattern_covers_entire_field(selected.as_deref(), current_val.as_deref()) {
            return false;
        }

        let bstr = BSTR::from(replacement);
        unsafe { vp.SetValue(&bstr) }.is_ok()
    }

    fn keyboard_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn validate_target_window(target_hwnd: isize) -> Option<(HWND, u32)> {
        if target_hwnd == 0 {
            return None;
        }
        let hwnd = HWND(target_hwnd as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        Some((hwnd, pid))
    }

    fn element_matches_pid(elem: &IUIAutomationElement, target_pid: u32) -> bool {
        unsafe { elem.CurrentProcessId() }.is_ok_and(|pid| pid > 0 && (pid as u32) == target_pid)
    }

    fn element_for_hwnd(
        automation: &IUIAutomation,
        hwnd: HWND,
        target_pid: u32,
    ) -> Option<IUIAutomationElement> {
        let elem = unsafe { automation.ElementFromHandle(hwnd) }.ok()?;
        element_matches_pid(&elem, target_pid).then_some(elem)
    }

    fn variant_i4(val: i32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: val },
                }),
            },
        }
    }

    fn focused_element_for_target(
        automation: &IUIAutomation,
        hwnd: HWND,
        target_pid: u32,
    ) -> Option<IUIAutomationElement> {
        if let Ok(elem) = unsafe { automation.GetFocusedElement() }
            && element_matches_pid(&elem, target_pid)
        {
            return Some(elem);
        }

        let target_tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
        if target_tid != 0 {
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetGUIThreadInfo(target_tid, &mut gui) }.is_ok() {
                for candidate in [gui.hwndFocus, gui.hwndActive] {
                    if !candidate.0.is_null()
                        && unsafe { IsWindow(Some(candidate)).as_bool() }
                        && let Some(elem) = element_for_hwnd(automation, candidate, target_pid)
                    {
                        return Some(elem);
                    }
                }
            }
        }

        element_for_hwnd(automation, hwnd, target_pid)
    }

    fn probe_chromium_document(
        automation: &IUIAutomation,
        hwnd: HWND,
        target_pid: u32,
        app_name: Option<String>,
    ) -> SelectionProbe {
        let Some(root) = element_for_hwnd(automation, hwnd, target_pid) else {
            return SelectionProbe::Empty;
        };
        let doc_type = variant_i4(UIA_DocumentControlTypeId.0);
        let Ok(cond) =
            (unsafe { automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &doc_type) })
        else {
            return SelectionProbe::Empty;
        };
        let Ok(docs) = (unsafe { root.FindAll(TreeScope_Descendants, &cond) }) else {
            return SelectionProbe::Empty;
        };
        let count = unsafe { docs.Length() }.unwrap_or(0).max(0) as usize;
        let probes = (0..count.min(MAX_CHROMIUM_DOCUMENTS)).filter_map(|idx| {
            let doc = unsafe { docs.GetElement(idx as i32) }.ok()?;
            if !element_matches_pid(&doc, target_pid) {
                return None;
            }
            Some(probe_uia_element(
                &LiveUiaElement { elem: &doc },
                app_name.clone(),
            ))
        });
        probe_documents_in_order(probes)
    }

    fn probe_chromium_once(
        automation: &IUIAutomation,
        hwnd: HWND,
        target_pid: u32,
        app_name: Option<String>,
    ) -> SelectionProbe {
        if let Some(ref elem) = focused_element_for_target(automation, hwnd, target_pid) {
            match probe_element_with_ancestors(automation, elem, target_pid, app_name.clone()) {
                SelectionProbe::PasswordBlocked => return SelectionProbe::PasswordBlocked,
                SelectionProbe::Captured(ctx) => return SelectionProbe::Captured(ctx),
                SelectionProbe::Empty => {}
            }
        }
        probe_chromium_document(automation, hwnd, target_pid, app_name)
    }

    fn wake_chromium_accessibility(hwnd: HWND) {
        let mut wake_targets = vec![hwnd];
        let target_tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
        if target_tid != 0 {
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetGUIThreadInfo(target_tid, &mut gui) }.is_ok()
                && !gui.hwndFocus.0.is_null()
                && !wake_targets.contains(&gui.hwndFocus)
                && unsafe { IsWindow(Some(gui.hwndFocus)).as_bool() }
            {
                wake_targets.push(gui.hwndFocus);
            }
        }

        let mut child_after: Option<HWND> = None;
        for _ in 0..16 {
            let Ok(child) = (unsafe {
                FindWindowExW(
                    Some(hwnd),
                    child_after,
                    w!("Chrome_RenderWidgetHostHWND"),
                    PCWSTR::null(),
                )
            }) else {
                break;
            };
            if child.0.is_null() {
                break;
            }
            if unsafe { IsWindow(Some(child)) }.as_bool() && !wake_targets.contains(&child) {
                wake_targets.push(child);
            }
            child_after = Some(child);
        }

        for target in wake_targets {
            unsafe {
                let _ = SendMessageTimeoutW(
                    target,
                    WM_GETOBJECT,
                    WPARAM(0),
                    LPARAM(OBJID_CLIENT.0 as isize),
                    SMTO_ABORTIFHUNG,
                    150,
                    None,
                );
            }
        }
    }

    fn probe_element_with_ancestors(
        automation: &IUIAutomation,
        start: &IUIAutomationElement,
        target_pid: u32,
        app_name: Option<String>,
    ) -> SelectionProbe {
        let initial = probe_uia_element(&LiveUiaElement { elem: start }, app_name.clone());
        let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
            return initial;
        };
        let mut current = start.clone();
        probe_uia_with_next(initial, || {
            let parent = unsafe { walker.GetParentElement(&current) }.ok()?;
            if !element_matches_pid(&parent, target_pid) {
                return None;
            }
            let outcome = probe_uia_element(&LiveUiaElement { elem: &parent }, app_name.clone());
            current = parent;
            Some(outcome)
        })
    }

    fn extract_shell_view_selected_paths(shell_view: &IShellView) -> Vec<String> {
        let Ok(items) = (unsafe { shell_view.GetItemObject::<IShellItemArray>(SVGIO_SELECTION) })
        else {
            return Vec::new();
        };
        let Ok(item_count) = (unsafe { items.GetCount() }) else {
            return Vec::new();
        };

        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for i in 0..item_count {
            if paths.len() >= MAX_SELECTED_FILES {
                break;
            }
            let Ok(item) = (unsafe { items.GetItemAt(i) }) else {
                continue;
            };
            // SIGDN_FILESYSPATH reads shell item path metadata only — zero cloud hydration.
            let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                continue;
            };
            let _guard = CoTaskPwstrGuard(pwstr);
            if let Ok(path_str) = unsafe { pwstr.to_string() } {
                let trimmed = path_str.trim();
                if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
                    paths.push(trimmed.to_string());
                }
            }
        }
        paths
    }

    fn focused_shell_tab_in_window(target_window: HWND) -> Option<HWND> {
        let mut gui = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(0, &mut gui) }.is_err() || gui.hwndFocus.is_invalid() {
            return None;
        }
        if gui.hwndFocus != target_window
            && !unsafe { IsChild(target_window, gui.hwndFocus).as_bool() }
        {
            return None;
        }
        let mut cur = gui.hwndFocus;
        for _ in 0..12 {
            if cur.is_invalid() || cur == target_window {
                break;
            }
            if window_class_name(cur) == "ShellTabWindowClass" {
                return Some(cur);
            }
            cur = unsafe { GetAncestor(cur, GA_PARENT) };
        }
        None
    }

    pub(super) fn query_explorer_selected_paths(
        target_hwnd: isize,
        active_tab_hwnd: isize,
    ) -> Vec<String> {
        if target_hwnd == 0 {
            return Vec::new();
        }
        let shell_windows: IShellWindows =
            match unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) } {
                Ok(sw) => sw,
                Err(_) => return Vec::new(),
            };
        let Ok(count) = (unsafe { shell_windows.Count() }) else {
            return Vec::new();
        };

        let target_window = HWND(target_hwnd as *mut core::ffi::c_void);
        let explicit_tab = (active_tab_hwnd != 0)
            .then_some(HWND(active_tab_hwnd as *mut core::ffi::c_void))
            .filter(|h| unsafe { IsWindow(Some(*h)).as_bool() });
        let mut active_tab: Option<HWND> =
            explicit_tab.or_else(|| focused_shell_tab_in_window(target_window));
        if active_tab.is_none() {
            let mut prev_tab: Option<HWND> = None;
            while let Ok(tab) = unsafe {
                FindWindowExW(
                    Some(target_window),
                    prev_tab,
                    w!("ShellTabWindowClass"),
                    PCWSTR::null(),
                )
            } {
                if tab.0.is_null() {
                    break;
                }
                if unsafe { IsWindowVisible(tab).as_bool() } {
                    active_tab = Some(tab);
                    break;
                }
                if active_tab.is_none() {
                    active_tab = Some(tab);
                }
                prev_tab = Some(tab);
            }
        }
        let active_defview = active_tab.and_then(|tab| {
            unsafe { FindWindowExW(Some(tab), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }.ok()
        });
        let mut fallback: Option<Vec<String>> = None;

        for idx in 0..count {
            let var = variant_i4(idx);
            let Ok(disp) = (unsafe { shell_windows.Item(&var) }) else {
                continue;
            };
            let Ok(browser) = disp.cast::<IWebBrowserApp>() else {
                continue;
            };
            let Ok(bw_hwnd) = (unsafe { browser.HWND() }) else {
                continue;
            };
            if bw_hwnd.0 != target_hwnd {
                continue;
            }
            let Ok(sp) = browser.cast::<IServiceProvider>() else {
                continue;
            };
            let Ok(shell_browser) =
                (unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) })
            else {
                continue;
            };
            let browser_tab_hwnd = shell_browser
                .cast::<IOleWindow>()
                .ok()
                .and_then(|w| unsafe { w.GetWindow().ok() });
            let Ok(shell_view) = (unsafe { shell_browser.QueryActiveShellView() }) else {
                continue;
            };
            let view_hwnd = shell_view
                .cast::<IOleWindow>()
                .ok()
                .and_then(|w| unsafe { w.GetWindow().ok() });
            let paths = extract_shell_view_selected_paths(&shell_view);
            let is_active_tab = active_tab.is_some_and(|tab| {
                browser_tab_hwnd == Some(tab)
                    || view_hwnd.is_some_and(|vh| unsafe { IsChild(tab, vh).as_bool() })
            }) || active_defview.is_some_and(|dv| view_hwnd == Some(dv));
            if is_active_tab {
                return paths;
            }
            if fallback.is_none()
                || (!paths.is_empty() && fallback.as_ref().is_some_and(Vec::is_empty))
            {
                fallback = Some(paths);
            }
        }
        fallback.unwrap_or_default()
    }

    pub(super) fn query_desktop_selected_paths() -> Vec<String> {
        let Some(_com) = ComInitGuard::enter() else {
            return Vec::new();
        };
        let shell_windows: IShellWindows =
            match unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) } {
                Ok(sw) => sw,
                Err(_) => return Vec::new(),
            };
        let loc = VARIANT::default();
        let loc_root = VARIANT::default();
        let mut hwnd_out: i32 = 0;
        let Ok(disp) = (unsafe {
            shell_windows.FindWindowSW(
                &loc,
                &loc_root,
                SWC_DESKTOP,
                &mut hwnd_out,
                SWFO_NEEDDISPATCH,
            )
        }) else {
            return Vec::new();
        };
        let Ok(sp) = disp.cast::<IServiceProvider>() else {
            return Vec::new();
        };
        let Ok(shell_browser) =
            (unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) })
        else {
            return Vec::new();
        };
        let Ok(shell_view) = (unsafe { shell_browser.QueryActiveShellView() }) else {
            return Vec::new();
        };
        extract_shell_view_selected_paths(&shell_view)
    }

    pub(super) fn query_explorer_selected_paths_with_com(
        target_hwnd: isize,
        active_tab_hwnd: isize,
    ) -> Vec<String> {
        let Some(_com) = ComInitGuard::enter() else {
            return Vec::new();
        };
        query_explorer_selected_paths(target_hwnd, active_tab_hwnd)
    }

    fn window_class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }

    fn window_title(hwnd: HWND) -> Option<String> {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..copied as usize]);
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    fn resolve_app_name(hwnd: HWND, pid: u32) -> Option<String> {
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            let _guard = HandleGuard(handle);
            let mut buf = [0u16; 512];
            let mut size = buf.len() as u32;
            if unsafe {
                QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_FORMAT(0),
                    PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
            }
            .is_ok()
            {
                let exe_path = String::from_utf16_lossy(&buf[..size as usize]);
                if let Some(stem) = Path::new(&exe_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                {
                    return Some(stem.to_string());
                }
            }
        }
        window_title(hwnd)
    }
}

#[cfg(windows)]
pub use win32::Win32SelectionAdapter;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct MockSelectionAdapter {
        probe: SelectionProbe,
    }

    impl SelectionAdapter for MockSelectionAdapter {
        fn capture_foreground_context(&self, _target_hwnd: isize) -> Option<CapturedContext> {
            match &self.probe {
                SelectionProbe::Captured(ctx) => Some(ctx.clone()),
                SelectionProbe::PasswordBlocked | SelectionProbe::Empty => None,
            }
        }

        fn replace_foreground_selection(
            &self,
            _target_hwnd: isize,
            _replacement: &str,
        ) -> Result<bool> {
            Ok(true)
        }

        fn probe_foreground_context(&self, _target_hwnd: isize) -> SelectionProbe {
            self.probe.clone()
        }
    }

    struct MockUiaProbe {
        is_password: bool,
        is_enabled: bool,
        can_replace: bool,
        secret_text: &'static str,
        pattern_accessed: Cell<bool>,
    }

    impl UiaElementProbe for MockUiaProbe {
        fn is_password(&self) -> Result<bool> {
            Ok(self.is_password)
        }

        fn is_enabled(&self) -> bool {
            self.is_enabled
        }

        fn read_selected_text(&self) -> Option<String> {
            self.pattern_accessed.set(true);
            Some(self.secret_text.to_string())
        }

        fn can_replace(&self, is_enabled: bool) -> bool {
            self.pattern_accessed.set(true);
            is_enabled && self.can_replace
        }
    }

    #[test]
    fn is_password_hard_blocks_before_pattern_access_and_blocks_clipboard_fallback() {
        let uia_probe = MockUiaProbe {
            is_password: true,
            is_enabled: true,
            can_replace: true,
            secret_text: "super-secret-password",
            pattern_accessed: Cell::new(false),
        };
        let outcome = probe_uia_element(&uia_probe, Some("Browser".to_string()));
        assert_eq!(outcome, SelectionProbe::PasswordBlocked);
        assert!(
            !uia_probe.pattern_accessed.get(),
            "TextPattern/ValuePattern MUST NOT be touched when CurrentIsPassword() is true"
        );

        let adapter = MockSelectionAdapter {
            probe: SelectionProbe::PasswordBlocked,
        };
        let captured = capture_context_with_fallback(&adapter, 100, Some("fresh clipboard"), true);
        assert_eq!(
            captured, None,
            "password field must abort cleanly without clipboard fallback"
        );
    }

    #[test]
    fn explorer_multi_file_badges_zh_and_en() {
        let ctx_one = CapturedContext::SelectedFiles {
            paths: vec![r"C:\Users\alice\Report.pdf".to_string()],
            app_name: Some("explorer".to_string()),
        };
        assert_eq!(ctx_one.badge_title(true), "已选 1 个文件");
        assert_eq!(ctx_one.badge_title(false), "1 file selected");

        let ctx_many = CapturedContext::SelectedFiles {
            paths: vec![
                r"C:\Users\alice\Report.pdf".to_string(),
                r"C:\Users\alice\Budget.xlsx".to_string(),
                r"C:\Users\alice\Notes.md".to_string(),
            ],
            app_name: Some("explorer".to_string()),
        };
        assert_eq!(ctx_many.badge_title(true), "已选 3 个文件");
        assert_eq!(ctx_many.badge_title(false), "3 files selected");
        assert_eq!(ctx_many.file_paths().len(), 3);
        assert!(!ctx_many.can_replace_in_place());

        let view_zh = ctx_many.to_view(true);
        assert_eq!(view_zh.kind, "selected_files");
        assert!(view_zh.preview.contains("已选 3 个文件"));
        assert!(view_zh.preview.contains("Report.pdf"));
        assert_eq!(view_zh.paths.len(), 3);

        let view_en = ctx_many.to_view(false);
        assert!(view_en.preview.contains("3 files selected"));
    }

    #[test]
    fn priority_order_prefers_selected_text_then_files_then_clipboard() {
        let text_adapter = MockSelectionAdapter {
            probe: SelectionProbe::Captured(CapturedContext::SelectedText {
                text: "selected phrase".to_string(),
                app_name: Some("Code".to_string()),
                can_replace: true,
            }),
        };
        let hit1 = capture_context_with_fallback(&text_adapter, 1, Some("clipboard text"), true);
        assert_eq!(
            hit1,
            Some(CapturedContext::SelectedText {
                text: "selected phrase".to_string(),
                app_name: Some("Code".to_string()),
                can_replace: true,
            })
        );

        let files_adapter = MockSelectionAdapter {
            probe: SelectionProbe::Captured(CapturedContext::SelectedFiles {
                paths: vec![r"D:\Docs\a.txt".to_string()],
                app_name: Some("explorer".to_string()),
            }),
        };
        let hit2 = capture_context_with_fallback(&files_adapter, 2, Some("clipboard text"), true);
        assert_eq!(
            hit2,
            Some(CapturedContext::SelectedFiles {
                paths: vec![r"D:\Docs\a.txt".to_string()],
                app_name: Some("explorer".to_string()),
            })
        );

        let empty_adapter = MockSelectionAdapter {
            probe: SelectionProbe::Empty,
        };
        let hit3 = capture_context_with_fallback(&empty_adapter, 3, Some("clipboard text"), true);
        assert_eq!(
            hit3,
            Some(CapturedContext::ClipboardText {
                text: "clipboard text".to_string(),
            })
        );

        // When selection capture is disabled, skip foreground adapter and fall back to clipboard.
        let hit4 = capture_context_with_fallback(&text_adapter, 1, Some("clipboard only"), false);
        assert_eq!(
            hit4,
            Some(CapturedContext::ClipboardText {
                text: "clipboard only".to_string(),
            })
        );
    }

    #[test]
    fn utf8_safe_truncation_caps_at_16kib_char_boundary() {
        let cjk = "汉".repeat(6000); // 18,000 bytes (> 16 KiB)
        let adapter = MockSelectionAdapter {
            probe: SelectionProbe::Captured(CapturedContext::SelectedText {
                text: cjk,
                app_name: Some("Notepad".to_string()),
                can_replace: true,
            }),
        };
        let ctx = capture_context_with_fallback(&adapter, 42, None, true).unwrap();
        let payload = ctx.text_payload().unwrap();
        assert!(payload.len() <= MAX_SELECTION_TEXT_BYTES);
        assert_eq!(payload.len() % 3, 0);
        assert_eq!(payload.len(), (MAX_SELECTION_TEXT_BYTES / 3) * 3);

        // Also test clipboard fallback UTF-8 truncation.
        let empty_adapter = MockSelectionAdapter {
            probe: SelectionProbe::Empty,
        };
        let emoji = "😀".repeat(5000); // 4-byte scalars, 20,000 bytes
        let clip_ctx =
            capture_context_with_fallback(&empty_adapter, 0, Some(&emoji), true).unwrap();
        let clip_payload = clip_ctx.text_payload().unwrap();
        assert!(clip_payload.len() <= MAX_SELECTION_TEXT_BYTES);
        assert_eq!(clip_payload.len() % 4, 0);
    }

    #[test]
    fn uia_ancestor_walk_recovers_selection_but_hard_stops_on_password_field() {
        let leaf_empty = MockUiaProbe {
            is_password: false,
            is_enabled: true,
            can_replace: false,
            secret_text: "",
            pattern_accessed: Cell::new(false),
        };
        let parent_selected = MockUiaProbe {
            is_password: false,
            is_enabled: true,
            can_replace: true,
            secret_text: "selected from ancestor TextPattern",
            pattern_accessed: Cell::new(false),
        };
        let mut hops = 0usize;
        let recovered = probe_uia_with_next(
            probe_uia_element(&leaf_empty, Some("Edge".to_string())),
            || {
                hops += 1;
                if hops == 1 {
                    Some(probe_uia_element(
                        &parent_selected,
                        Some("Edge".to_string()),
                    ))
                } else {
                    None
                }
            },
        );
        assert_eq!(
            recovered,
            SelectionProbe::Captured(CapturedContext::SelectedText {
                text: "selected from ancestor TextPattern".to_string(),
                app_name: Some("Edge".to_string()),
                can_replace: true,
            })
        );

        let leaf_password = MockUiaProbe {
            is_password: true,
            is_enabled: true,
            can_replace: true,
            secret_text: "secret",
            pattern_accessed: Cell::new(false),
        };
        let mut climbed_after_password = false;
        let blocked = probe_uia_with_next(
            probe_uia_element(&leaf_password, Some("Vault".to_string())),
            || {
                climbed_after_password = true;
                Some(probe_uia_element(
                    &parent_selected,
                    Some("Vault".to_string()),
                ))
            },
        );
        assert_eq!(blocked, SelectionProbe::PasswordBlocked);
        assert!(
            !climbed_after_password,
            "ancestor walk MUST abort immediately when focused element is a password field"
        );
        assert!(!leaf_password.pattern_accessed.get());
    }

    #[test]
    fn value_pattern_replace_guard_rejects_partial_or_unproven_selections() {
        assert!(!value_pattern_covers_entire_field(
            None,
            Some("hello world")
        ));
        assert!(!value_pattern_covers_entire_field(
            Some("world"),
            Some("hello world")
        ));
        assert!(!value_pattern_covers_entire_field(Some(""), Some("")));
        assert!(!value_pattern_covers_entire_field(Some("hello"), None));
        assert!(value_pattern_covers_entire_field(
            Some("hello world"),
            Some("hello world")
        ));
    }

    #[test]
    fn deep_ancestor_traversal_beyond_six_hops_captures_selected_text() {
        let leaf_empty = MockUiaProbe {
            is_password: false,
            is_enabled: true,
            can_replace: false,
            secret_text: "",
            pattern_accessed: Cell::new(false),
        };
        let ancestor_selected = MockUiaProbe {
            is_password: false,
            is_enabled: true,
            can_replace: false,
            secret_text: "selected inside deep Chromium DOM",
            pattern_accessed: Cell::new(false),
        };

        // 12 hops exceeds the old 6-hop cap while staying within MAX_UIA_ANCESTOR_HOPS (20).
        let mut hops = 0usize;
        let recovered = probe_uia_with_next(
            probe_uia_element(&leaf_empty, Some("msedge".to_string())),
            || {
                hops += 1;
                if hops < 12 {
                    Some(probe_uia_element(&leaf_empty, Some("msedge".to_string())))
                } else if hops == 12 {
                    Some(probe_uia_element(
                        &ancestor_selected,
                        Some("msedge".to_string()),
                    ))
                } else {
                    None
                }
            },
        );
        assert_eq!(hops, 12);
        assert_eq!(
            recovered,
            SelectionProbe::Captured(CapturedContext::SelectedText {
                text: "selected inside deep Chromium DOM".to_string(),
                app_name: Some("msedge".to_string()),
                can_replace: false,
            })
        );

        // Selection beyond MAX_UIA_ANCESTOR_HOPS (20) still terminates cleanly at 20 hops.
        let mut too_deep_hops = 0usize;
        let capped = probe_uia_with_next(
            probe_uia_element(&leaf_empty, Some("msedge".to_string())),
            || {
                too_deep_hops += 1;
                if too_deep_hops <= MAX_UIA_ANCESTOR_HOPS {
                    Some(probe_uia_element(&leaf_empty, Some("msedge".to_string())))
                } else {
                    Some(probe_uia_element(
                        &ancestor_selected,
                        Some("msedge".to_string()),
                    ))
                }
            },
        );
        assert_eq!(too_deep_hops, MAX_UIA_ANCESTOR_HOPS);
        assert_eq!(capped, SelectionProbe::Empty);
    }

    #[test]
    fn bounded_retry_helper_captures_on_retry_stops_on_password_and_skips_when_warm() {
        assert_eq!(CHROMIUM_WAKE_RETRIES, 4);
        assert_eq!(CHROMIUM_WAKE_RETRY_DELAY_MS, 35);

        let warm_ctx = CapturedContext::SelectedText {
            text: "already warm".to_string(),
            app_name: Some("msedge".to_string()),
            can_replace: false,
        };
        let mut wake_calls = 0usize;
        let mut sleep_calls = 0usize;
        let mut probe_calls = 0usize;
        let warm_result = retry_cold_probe(
            SelectionProbe::Captured(warm_ctx.clone()),
            CHROMIUM_WAKE_RETRIES,
            || wake_calls += 1,
            || sleep_calls += 1,
            || {
                probe_calls += 1;
                SelectionProbe::Empty
            },
        );
        assert_eq!(warm_result, SelectionProbe::Captured(warm_ctx));
        assert_eq!((wake_calls, sleep_calls, probe_calls), (0, 0, 0));

        // Captures on retry #3 after cold wake.
        let delayed_ctx = CapturedContext::SelectedText {
            text: "woken edge selection".to_string(),
            app_name: Some("msedge".to_string()),
            can_replace: false,
        };
        let mut wake_calls = 0usize;
        let mut sleep_calls = 0usize;
        let mut probe_calls = 0usize;
        let delayed_result = retry_cold_probe(
            SelectionProbe::Empty,
            CHROMIUM_WAKE_RETRIES,
            || wake_calls += 1,
            || sleep_calls += 1,
            || {
                probe_calls += 1;
                if probe_calls == 3 {
                    SelectionProbe::Captured(delayed_ctx.clone())
                } else {
                    SelectionProbe::Empty
                }
            },
        );
        assert_eq!(delayed_result, SelectionProbe::Captured(delayed_ctx));
        assert_eq!((wake_calls, sleep_calls, probe_calls), (1, 3, 3));

        // Stops immediately when PasswordBlocked is encountered on retry #2 without continuing.
        let mut wake_calls = 0usize;
        let mut sleep_calls = 0usize;
        let mut probe_calls = 0usize;
        let blocked_on_retry = retry_cold_probe(
            SelectionProbe::Empty,
            CHROMIUM_WAKE_RETRIES,
            || wake_calls += 1,
            || sleep_calls += 1,
            || {
                probe_calls += 1;
                if probe_calls == 2 {
                    SelectionProbe::PasswordBlocked
                } else {
                    SelectionProbe::Empty
                }
            },
        );
        assert_eq!(blocked_on_retry, SelectionProbe::PasswordBlocked);
        assert_eq!((wake_calls, sleep_calls, probe_calls), (1, 2, 2));

        // Stops immediately with zero wakes/sleeps/retries if initial probe is PasswordBlocked.
        let mut wake_calls = 0usize;
        let mut sleep_calls = 0usize;
        let mut probe_calls = 0usize;
        let blocked_initial = retry_cold_probe(
            SelectionProbe::PasswordBlocked,
            CHROMIUM_WAKE_RETRIES,
            || wake_calls += 1,
            || sleep_calls += 1,
            || {
                probe_calls += 1;
                SelectionProbe::Empty
            },
        );
        assert_eq!(blocked_initial, SelectionProbe::PasswordBlocked);
        assert_eq!((wake_calls, sleep_calls, probe_calls), (0, 0, 0));
    }

    #[test]
    fn fast_probe_mode_never_sleeps_or_wakes_while_cold_wake_retries_on_demand() {
        // Passive show mode (`Fast`): zero wakes, zero sleeps, zero retry probes even on Empty.
        let mut wake_calls = 0usize;
        let mut sleep_calls = 0usize;
        let mut retry_probes = 0usize;
        let fast_res = probe_with_mode(
            SelectionProbeMode::Fast,
            SelectionProbe::Empty,
            CHROMIUM_WAKE_RETRIES,
            || wake_calls += 1,
            || sleep_calls += 1,
            || {
                retry_probes += 1;
                SelectionProbe::Captured(CapturedContext::SelectedText {
                    text: "should not run in fast mode".to_string(),
                    app_name: Some("Chrome".to_string()),
                    can_replace: false,
                })
            },
        );
        assert_eq!(fast_res, SelectionProbe::Empty);
        assert_eq!((wake_calls, sleep_calls, retry_probes), (0, 0, 0));

        // Explicit user-triggered mode (`ColdWakeOnEmpty`): wakes and retries when initial probe is Empty.
        let mut cold_wakes = 0usize;
        let mut cold_sleeps = 0usize;
        let mut cold_probes = 0usize;
        let cold_res = probe_with_mode(
            SelectionProbeMode::ColdWakeOnEmpty,
            SelectionProbe::Empty,
            CHROMIUM_WAKE_RETRIES,
            || cold_wakes += 1,
            || cold_sleeps += 1,
            || {
                cold_probes += 1;
                if cold_probes == 2 {
                    SelectionProbe::Captured(CapturedContext::SelectedText {
                        text: "woken selection".to_string(),
                        app_name: Some("Chrome".to_string()),
                        can_replace: false,
                    })
                } else {
                    SelectionProbe::Empty
                }
            },
        );
        assert!(matches!(
            cold_res,
            SelectionProbe::Captured(CapturedContext::SelectedText { ref text, .. })
                if text == "woken selection"
        ));
        assert_eq!((cold_wakes, cold_sleeps, cold_probes), (1, 2, 2));
    }

    #[test]
    fn probe_documents_in_order_scans_nested_webviews_and_respects_password_boundary() {
        let nested_hit = probe_documents_in_order([
            SelectionProbe::Empty,
            SelectionProbe::Empty,
            SelectionProbe::Captured(CapturedContext::SelectedText {
                text: "Nested webview reply".to_string(),
                app_name: Some("Antigravity".to_string()),
                can_replace: false,
            }),
        ]);
        assert!(matches!(
            nested_hit,
            SelectionProbe::Captured(CapturedContext::SelectedText { ref text, .. })
                if text == "Nested webview reply"
        ));

        let password_first = probe_documents_in_order([
            SelectionProbe::Empty,
            SelectionProbe::PasswordBlocked,
            SelectionProbe::Captured(CapturedContext::SelectedText {
                text: "must not leak".to_string(),
                app_name: None,
                can_replace: false,
            }),
        ]);
        assert_eq!(password_first, SelectionProbe::PasswordBlocked);
    }

    #[cfg(not(windows))]
    #[test]
    fn desktop_and_explorer_selection_queries_return_empty_on_non_windows() {
        assert!(query_desktop_selected_paths().is_empty());
        assert!(query_explorer_selected_paths(0).is_empty());
        assert!(query_explorer_selected_paths(12345).is_empty());
        assert!(query_explorer_selected_paths_for_tab(0, 0).is_empty());
        assert!(query_explorer_selected_paths_for_tab(12345, 67890).is_empty());
    }
}
