//! Native Win32 desktop shell runtime, shared WebView2 lifecycle, and message loop.

use super::*;
use crate::actions::{RecycleBinOutcome, open_validated_url, perform_deferred_shell_action};
use crate::agent_window::AgentWindow;
use crate::clipboard::{
    CapturedClipboardPayload, ClipboardUpdateCoalescer, capture_clipboard_for_background_update,
    last_internal_clipboard_seq, restore_clipboard_item_with_seq, write_clipboard_text_with_seq,
};
use crate::engine::EngineEvent;
use crate::hotkey::{HotKeyRegistration, WinTapRecorderGuard};
use crate::icons::load_embedded_app_icon;
use crate::protocol::{IndexStatusView, ScriptOutputView};
use crate::quicklook::{
    QuickLookHook, resolve_quicklook_selected_path_for_tab, set_quicklook_floating_preview_state,
};
use crate::security::ensure_private_dir;
use crate::selection::Win32SelectionAdapter;
use crate::settings_window::SettingsWindow;
use crate::tray::{
    CMD_TRAY_CHECK_UPDATES, CMD_TRAY_QUIT, CMD_TRAY_REINDEX, CMD_TRAY_SETTINGS, CMD_TRAY_SHOW,
    CMD_TRAY_TRANSLATE, TrayController,
};
use crate::updater::{check_for_updates_for_channel, launch_verified_installer};
use crate::webview::{SharedWebViewEnvironment, WebViewConfig, WebViewHost};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Condvar;
use std::sync::atomic::AtomicIsize;
use std::sync::mpsc::{self, Receiver, Sender};
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HINSTANCE,
    HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_TRANSIENTWINDOW, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, HBRUSH, HDC, HGDIOBJ, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardSequenceNumber, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, ReleaseCapture, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_SPACE, VK_UP, VK_V,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CREATESTRUCTW, CreateWindowExW, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE,
    DBT_DEVNODES_CHANGED, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
    FindWindowW, GA_ROOT, GW_HWNDNEXT, GWL_EXSTYLE, GWLP_USERDATA, GetAncestor, GetClassNameW,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HTCAPTION, HWND_TOPMOST, IDC_ARROW, IDOK, IsChild, IsIconic,
    IsWindow, IsWindowVisible, KillTimer, LoadCursorW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
    MB_OKCANCEL, MSG, MessageBoxW, OBJID_WINDOW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WA_INACTIVE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_ACTIVATE,
    WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DEVICECHANGE, WM_DPICHANGED,
    WM_ENDSESSION, WM_ERASEBKGND, WM_HOTKEY, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
    WM_KEYDOWN, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NCLBUTTONDOWN, WM_PAINT,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

const TRAY_NIN_SELECT: u32 = 0x0400;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;

const HOTKEY_ID: i32 = 0x4C55;
const DEVICE_CHANGE_TIMER_ID: usize = 0x4C56;
const DEVICE_CHANGE_DEBOUNCE_MS: u32 = 450;
const IDLE_SUSPEND_TIMER_ID: usize = 0x4C57;
const IDLE_SUSPEND_DELAY_MS: u32 = 5_000;
const CLIPBOARD_DEBOUNCE_TIMER_ID: usize = 0x4C58;
const CLIPBOARD_DEBOUNCE_MS: u32 = 120;
const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_WEB_MESSAGE: u32 = WM_APP + 2;
const WM_APP_ENGINE_EVENT: u32 = WM_APP + 3;
const WM_APP_SHOW_EXISTING: u32 = WM_APP + 4;
pub(super) const WM_APP_PREVIEW_EVENT: u32 = WM_APP + 5;
pub(super) const WM_APP_AI_EVENT: u32 = WM_APP + 6;
pub(super) const WM_APP_SCRIPT_EVENT: u32 = WM_APP + 7;
pub(super) const WM_APP_AUX_EVENT: u32 = WM_APP + 8;
pub(super) const WM_APP_SEARCH_EVENT: u32 = WM_APP + 9;
const WM_APP_QUICKLOOK_TRIGGER: u32 = WM_APP + 10;
pub(super) const WM_APP_AGENT_EVENT: u32 = WM_APP + 11;
pub(super) const WM_APP_SHOW_PROBE_EVENT: u32 = WM_APP + 12;
const WM_APP_WIN_TAP_HOTKEY: u32 = WM_APP + 13;
const WM_APP_WIN_TAP_RECORDED: u32 = WM_APP + 14;

const MAIN_CLASS_NAME: PCWSTR = w!("LumenWinLauncherHost");
const MAIN_WINDOW_TITLE: PCWSTR = w!("Lumen");
const FLOATING_CLASS_NAME: PCWSTR = w!("LumenWinFloatingPreview");
const FLOATING_WINDOW_TITLE: PCWSTR = w!("Lumen Preview");
const FLOATING_WINDOW_TITLE_ZH: PCWSTR = w!("Lumen 预览");
const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\LumenWinLauncher");

unsafe extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const core::ffi::c_void,
        b_initial_owner: i32,
        lp_name: PCWSTR,
    ) -> *mut core::ffi::c_void;
    fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
}

pub(super) enum ShowProbeJob {
    PassiveShow {
        generation: u64,
        foreground_hwnd: isize,
        selection_enabled: bool,
        tracker: Arc<Mutex<ClipboardTracker>>,
        recent_files_engine: Option<EngineHandle>,
    },
    ColdRetryForAi {
        generation: u64,
        foreground_hwnd: isize,
        selection_enabled: bool,
        tracker: Arc<Mutex<ClipboardTracker>>,
        mode: String,
        text: String,
        target_lang: Option<String>,
    },
}

pub(super) enum ShowProbeResult {
    PassiveShow {
        generation: u64,
        captured_context: Option<CapturedContext>,
        active_dialog: Option<DialogContext>,
        explorer_folders: Vec<QuickSwitchFolder>,
        recent_files: Option<Vec<lumen::Hit>>,
    },
    ColdRetryForAi {
        generation: u64,
        captured_context: Option<CapturedContext>,
        mode: String,
        text: String,
        target_lang: Option<String>,
    },
}

pub(super) enum PreviewWorkerMsg {
    Hydration(PreviewHydrationMsg),
    Render(PreviewRenderResultMsg),
}

pub(super) struct AsyncSearchJob {
    pub(super) generation: u64,
    pub(super) state: QueryState,
    pub(super) lane1_rows: Vec<ResultRow>,
    pub(super) settings: Arc<WinSettings>,
    pub(super) captured_context: Option<Arc<CapturedContext>>,
    pub(super) locale: String,
    pub(super) frecency: Arc<FrecencyStore>,
    pub(super) now_ms: u64,
}

pub(super) struct PreviewRenderJob {
    pub(super) generation: u64,
    pub(super) path: String,
    pub(super) query: Option<String>,
    pub(super) sheet_index: usize,
    pub(super) page: usize,
    pub(super) locale: String,
    pub(super) floating: bool,
    pub(super) allow_cloud_download: bool,
    pub(super) debounce_ms: u64,
}

pub(super) struct AiStreamMsg {
    pub(super) generation: u64,
    pub(super) state: TranslationStateView,
    pub(super) transient: Option<lumen::agent::types::TransientTurnSnapshot>,
}

pub(super) enum AgentUiMsg {
    ForwardEvent(String),
    Escalate {
        session_id: String,
        event_json: String,
    },
}

pub(super) struct AiPromptTask {
    pub(super) generation: u64,
    pub(super) mode: String,
    pub(super) text: String,
    pub(super) target_lang: String,
    pub(super) grounded_context: Option<String>,
    pub(super) citations: Vec<RagCitationView>,
    pub(super) rag_notice: Option<String>,
    pub(super) provider: TranslationProviderView,
    pub(super) api_key: Option<String>,
    pub(super) can_replace: bool,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) enum AuxHostEvent {
    Knowledge(HostToUi),
    AppsDiscovered(AppCatalog),
    ScriptsLoaded(ScriptCatalog),
    CurrencyUpdated {
        result: Result<CurrencyRateStore, String>,
        notify_user: bool,
    },
    BookmarksUpdated(BookmarkLibrary),
    AiModels {
        models: Vec<String>,
        error: Option<String>,
    },
    AiProviderTest {
        name: String,
        result: Result<(), String>,
    },
    GemmaDownloadProgress {
        pct: Option<u8>,
        message: String,
    },
    GemmaDownloadFinished {
        result: Result<(), String>,
        cancelled: bool,
    },
    GemmaIndexFinished {
        result: Result<(usize, usize), String>,
    },
    GemmaSessionWarmed,
    LocalOpenAiEmbeddingTested {
        result: std::result::Result<usize, String>,
    },
    OfflineGemmaImported {
        result: std::result::Result<OfflineGemmaImportKind, String>,
    },
    UpdateCheckCompleted(UpdateCheckOutcome),
    AutoUpdateCheckCompleted(UpdateCheckOutcome),
    UpdateDownloadCompleted(Result<PathBuf, String>),
    EmptyRecycleBinFinished(Result<RecycleBinOutcome, String>),
    ContentScopePreviewReady(Result<ContentScopePreviewView, String>),
    FileDiagnosisReady(FileDiagnosisView),
    ExternalVolumesRefreshed(Vec<ExternalVolumeView>),
    SettingsProbesReady {
        mft_volumes: Vec<NtfsVolumeInfo>,
        ocr_languages: Vec<String>,
        gemma_home: GemmaHomeStatus,
        gemma_counts: (u64, u64),
        external_volumes: Vec<ExternalVolumeView>,
    },
    ActionError(String),
}

struct SingleInstanceGuard(HANDLE);
impl SingleInstanceGuard {
    fn acquire() -> Result<Option<Self>> {
        let raw = unsafe { CreateMutexW(core::ptr::null(), 0, SINGLE_INSTANCE_MUTEX) };
        let handle = HANDLE(raw);
        if handle.is_invalid() {
            return Err(windows::core::Error::from_thread().into());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OleStaGuard(bool);
impl OleStaGuard {
    fn enter() -> Result<Self> {
        match unsafe { OleInitialize(None) } {
            Ok(()) => Ok(Self(true)),
            Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
            Err(err) => Err(err.into()),
        }
    }
}
impl Drop for OleStaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

struct CellFlagGuard<'a>(&'a Cell<bool>);
impl<'a> CellFlagGuard<'a> {
    fn enter(flag: &'a Cell<bool>) -> Self {
        flag.set(true);
        Self(flag)
    }
}
impl Drop for CellFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

pub(super) struct ComStaGuard;
impl ComStaGuard {
    pub(super) fn enter() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        hr.ok()?;
        Ok(Self)
    }
}
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Win32OfflineGemmaDialog<'a> {
    owner: Option<HWND>,
    title: &'a str,
}

impl OfflineGemmaDialogAdapter for Win32OfflineGemmaDialog<'_> {
    fn pick_offline_gemma_file(&self) -> Option<PathBuf> {
        struct FlexCoGuard(bool);
        impl Drop for FlexCoGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        struct PwstrGuard(PWSTR);
        impl Drop for PwstrGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
                }
            }
        }

        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _co = if hr == S_OK || hr == S_FALSE {
            FlexCoGuard(true)
        } else if hr == RPC_E_CHANGED_MODE {
            FlexCoGuard(false)
        } else {
            return None;
        };

        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let mut opts = unsafe { dialog.GetOptions() }.ok()?;
        opts |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST;
        unsafe { dialog.SetOptions(opts) }.ok()?;

        let filter_pairs = parse_win32_filter_specs(OFFLINE_GEMMA_FILE_FILTER);
        let filter_hstrings: Vec<(HSTRING, HSTRING)> = filter_pairs
            .into_iter()
            .map(|(name, spec)| (HSTRING::from(name), HSTRING::from(spec)))
            .collect();
        let filter_specs: Vec<COMDLG_FILTERSPEC> = filter_hstrings
            .iter()
            .map(|(name, spec)| COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(spec.as_ptr()),
            })
            .collect();
        if !filter_specs.is_empty() {
            let _ = unsafe { dialog.SetFileTypes(&filter_specs) };
            let _ = unsafe { dialog.SetFileTypeIndex(1) };
        }

        let trimmed_title = self.title.trim();
        if !trimmed_title.is_empty() {
            let title_h = HSTRING::from(trimmed_title);
            let _ = unsafe { dialog.SetTitle(&title_h) };
        }

        if unsafe { dialog.Show(self.owner) }.is_err() {
            return None;
        }
        let item = unsafe { dialog.GetResult() }.ok()?;
        let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
        let _pwstr_guard = PwstrGuard(pwstr);
        if pwstr.is_null() {
            return None;
        }
        let path_str = unsafe { pwstr.to_string() }.ok()?;
        let trimmed = path_str.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
}

struct BrushGuard(HBRUSH);
impl Drop for BrushGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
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

pub fn enable_per_monitor_dpi() -> bool {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

pub fn monitor_info_and_dpi(
    monitor: HMONITOR,
    fallback_hwnd: Option<HWND>,
) -> (String, (i32, i32, i32, i32), u32) {
    let mut info_ex = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        szDevice: [0u16; 32],
    };
    let (monitor_key, work_area) = if unsafe {
        GetMonitorInfoW(monitor, (&mut info_ex as *mut MONITORINFOEXW).cast()).as_bool()
    } {
        let end = info_ex
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info_ex.szDevice.len());
        let device = String::from_utf16_lossy(&info_ex.szDevice[..end]);
        let mon_rect = (
            info_ex.monitorInfo.rcMonitor.left,
            info_ex.monitorInfo.rcMonitor.top,
            info_ex.monitorInfo.rcMonitor.right,
            info_ex.monitorInfo.rcMonitor.bottom,
        );
        let work = (
            info_ex.monitorInfo.rcWork.left,
            info_ex.monitorInfo.rcWork.top,
            info_ex.monitorInfo.rcWork.right,
            info_ex.monitorInfo.rcWork.bottom,
        );
        (super::format_monitor_key(&device, mon_rect), work)
    } else {
        (
            super::format_monitor_key("", (0, 0, 1920, 1080)),
            (0, 0, 1920, 1080),
        )
    };

    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let dpi = if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .is_ok()
        && dpi_x >= 96
    {
        dpi_x
    } else {
        fallback_hwnd
            .map(|h| unsafe { GetDpiForWindow(h) })
            .unwrap_or(96)
            .max(96)
    };

    (monitor_key, work_area, dpi)
}

fn point_monitor_info_and_dpi(
    pt: POINT,
    fallback_hwnd: Option<HWND>,
) -> (String, (i32, i32, i32, i32), u32) {
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    monitor_info_and_dpi(monitor, fallback_hwnd)
}

fn cursor_monitor_info_and_dpi(fallback_hwnd: Option<HWND>) -> (String, (i32, i32, i32, i32), u32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    point_monitor_info_and_dpi(pt, fallback_hwnd)
}

fn window_monitor_info_and_dpi(hwnd: HWND) -> (String, (i32, i32, i32, i32), u32) {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_info_and_dpi(monitor, Some(hwnd))
}

pub fn cursor_monitor_work_area() -> (i32, i32, i32, i32) {
    cursor_monitor_info_and_dpi(None).1
}

fn window_monitor_work_area(hwnd: HWND) -> (i32, i32, i32, i32) {
    window_monitor_info_and_dpi(hwnd).1
}

fn show_fatal_error_dialog(owner: Option<HWND>, is_zh: bool, err: &anyhow::Error) {
    let title = if is_zh {
        "Lumen 启动失败"
    } else {
        "Lumen Startup Error"
    };
    let body = if is_zh {
        format!(
            "无法初始化 Microsoft Edge WebView2 运行时，Lumen 无法启动。\n\n请安装 Evergreen WebView2 Runtime 后重试：\nhttps://developer.microsoft.com/microsoft-edge/webview2/\n\n详细信息：{err}"
        )
    } else {
        format!(
            "Lumen failed to initialize the Microsoft Edge WebView2 runtime.\n\nPlease install the Evergreen WebView2 Runtime and try again:\nhttps://developer.microsoft.com/microsoft-edge/webview2/\n\nDetails: {err}"
        )
    };
    let title_h = HSTRING::from(title);
    let body_h = HSTRING::from(body);
    unsafe {
        let _ = MessageBoxW(owner, &body_h, &title_h, MB_OK | MB_ICONERROR);
    }
}

pub fn is_dark_mode_enabled() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    status == ERROR_SUCCESS && value == 0
}

fn detect_user_locale() -> String {
    let mut buf = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        String::from_utf16_lossy(&buf[..(len as usize - 1)])
    } else {
        "en-US".to_string()
    }
}

fn apply_window_theme_and_corners(hwnd: HWND, dark_mode: bool) -> bool {
    super::apply_dwm_window_theme_and_backdrop(hwnd, dark_mode, DWMSBT_TRANSIENTWINDOW)
}

fn apply_window_corners_and_dark_mode(hwnd: HWND, dark_mode: bool) {
    let corner = DWMWCP_ROUND;
    let dark_val: i32 = i32::from(dark_mode);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub(super) fn post_wakeup(hwnd_raw: isize, msg: u32) {
    if hwnd_raw == 0 {
        return;
    }
    let target = HWND(hwnd_raw as *mut core::ffi::c_void);
    unsafe {
        let _ = PostMessageW(Some(target), msg, WPARAM(0), LPARAM(0));
    }
}

pub(super) fn post_engine_event(pending: &Arc<AtomicBool>, hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    if pending
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        post_wakeup(hwnd_raw, WM_APP_ENGINE_EVENT);
    }
}

fn foreground_app_name() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != 0
        && let Ok(handle) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
    {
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
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&buf[..copied as usize]);
    let trimmed = title.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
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

fn wait_for_foreground_hwnd(target: HWND) -> bool {
    unsafe {
        let _ = SetForegroundWindow(target);
    }
    let target_root = unsafe { GetAncestor(target, GA_ROOT) };
    let expected_root = if target_root.0.is_null() {
        target
    } else {
        target_root
    };
    for _ in 0..12 {
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let fg_root = unsafe { GetAncestor(fg, GA_ROOT) };
            let actual_root = if fg_root.0.is_null() { fg } else { fg_root };
            if fg == target || actual_root == expected_root {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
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

fn send_ctrl_v() {
    release_held_modifiers();
    let inputs = [
        keyboard_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        keyboard_input(VK_V, KEYBD_EVENT_FLAGS(0)),
        keyboard_input(VK_V, KEYEVENTF_KEYUP),
        keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

static LAST_EXTERNAL_HWND: AtomicIsize = AtomicIsize::new(0);

fn hwnd_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

unsafe extern "system" fn foreground_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND
        || id_object != OBJID_WINDOW.0
        || hwnd.0.is_null()
        || !unsafe { IsWindow(Some(hwnd)).as_bool() }
    {
        return;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let target = if root.0.is_null() { hwnd } else { root };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(target, Some(&mut pid));
    }
    if pid == 0 || pid == std::process::id() {
        return;
    }
    let class_name = hwnd_class_name(target);
    if super::is_ignored_shell_window_class(&class_name) {
        return;
    }
    LAST_EXTERNAL_HWND.store(target.0 as isize, Ordering::Release);
}

pub(super) struct ShellRuntime {
    pub(super) hwnd: Cell<isize>,
    pub(super) floating_hwnd: Cell<isize>,
    pub(super) floating_owner_hwnd: Cell<isize>,
    pub(super) floating_showing: Cell<bool>,
    pub(super) win_event_hook: Cell<isize>,
    pub(super) quicklook_hook: RefCell<QuickLookHook>,
    pub(super) core: RefCell<HostCore>,
    pub(super) shared_webview_env: RefCell<Option<SharedWebViewEnvironment>>,
    pub(super) main_webview: RefCell<Option<WebViewHost>>,
    pub(super) floating_webview: RefCell<Option<WebViewHost>>,
    pub(super) settings_window: SettingsWindow,
    pub(super) agent_window: AgentWindow,
    pub(super) agent_rx: Receiver<AgentUiMsg>,
    pub(super) agent_tx: Sender<AgentUiMsg>,
    pub(super) active_quick_agent_run: RefCell<Option<(Arc<lumen::agent::AgentRuntime>, String)>>,
    pub(super) tray: RefCell<TrayController>,
    pub(super) hotkey: RefCell<Option<HotKeyRegistration>>,
    pub(super) hotkey_recorder: RefCell<Option<WinTapRecorderGuard>>,
    pub(super) window_controller: RefCell<WindowController>,
    pub(super) inbound_rx: Receiver<UiToHost>,
    pub(super) inbound_tx: Sender<UiToHost>,
    pub(super) preview_rx: Receiver<PreviewWorkerMsg>,
    pub(super) preview_tx: Sender<PreviewWorkerMsg>,
    pub(super) search_rx: Receiver<SearchWorkerEvent>,
    pub(super) search_tx: Sender<SearchWorkerEvent>,
    pub(super) pending_search: Arc<(Mutex<Option<AsyncSearchJob>>, Condvar)>,
    pub(super) pending_preview_render: Arc<(Mutex<Option<PreviewRenderJob>>, Condvar)>,
    pub(super) show_probe_rx: Receiver<ShowProbeResult>,
    pub(super) show_probe_tx: Sender<ShowProbeResult>,
    pub(super) pending_show_probe: Arc<(Mutex<Option<ShowProbeJob>>, Condvar)>,
    pub(super) ai_rx: Receiver<AiStreamMsg>,
    pub(super) ai_tx: Sender<AiStreamMsg>,
    pub(super) script_rx: Receiver<(ScriptMode, ScriptOutputView)>,
    pub(super) script_tx: Sender<(ScriptMode, ScriptOutputView)>,
    pub(super) aux_rx: Receiver<AuxHostEvent>,
    pub(super) aux_tx: Sender<AuxHostEvent>,
    pub(super) bookmarks_refreshing: Cell<bool>,
    pub(super) currency_refreshing: Cell<bool>,
    pub(super) gemma_warming: Cell<bool>,
    pub(super) volumes_refreshing: Cell<bool>,
    pub(super) settings_probes_refreshing: Cell<bool>,
    pub(super) engine_event_pending: Arc<AtomicBool>,
    pub(super) last_engine_indexing: Cell<bool>,
    pub(super) last_bookmarks_refresh: Cell<Option<Instant>>,
    pub(super) last_inactive_hide_at: Cell<Option<Instant>>,
    pub(super) clipboard_coalescer: RefCell<ClipboardUpdateCoalescer>,
    pub(super) last_active_hotkey: Cell<Option<HotKeyConfig>>,
    pub(super) user_data_dir: PathBuf,
    pub(super) dragging_panel: Cell<bool>,
    pub(super) dragging_file: Cell<bool>,
    pub(super) repositioning_panel: Cell<bool>,
    pub(super) main_backdrop_active: Cell<bool>,
    pub(super) shutting_down: Cell<bool>,
    pub(super) quitting: Cell<bool>,
    pub(super) shutdown_flag: Arc<AtomicBool>,
}

impl ShellRuntime {
    pub(super) fn main_hwnd(&self) -> Option<HWND> {
        let raw = self.hwnd.get();
        (raw != 0).then_some(HWND(raw as *mut core::ffi::c_void))
    }

    pub(super) fn ensure_shared_webview_env(&self) -> Option<SharedWebViewEnvironment> {
        if let Some(env) = self.shared_webview_env.borrow().as_ref() {
            return Some(env.clone());
        }
        if let Ok(env) = SharedWebViewEnvironment::create(&self.user_data_dir) {
            *self.shared_webview_env.borrow_mut() = Some(env.clone());
            return Some(env);
        }
        None
    }

    pub(super) fn ensure_main_webview(&self) -> Result<()> {
        if self.main_webview.borrow().is_some() {
            return Ok(());
        }
        let Some(hwnd) = self.main_hwnd() else {
            anyhow::bail!("main launcher window unavailable");
        };
        let registry = self.core.borrow().preview_registry();
        let shared_env = self.ensure_shared_webview_env();
        let host = WebViewHost::create_with_env(
            WebViewConfig {
                parent_hwnd: hwnd,
                user_data_dir: self.user_data_dir.clone(),
                initial_url: UI_ORIGIN.to_string(),
                enable_web_messages: true,
                transparent_background: self.main_backdrop_active.get(),
                registry,
                inbound_tx: self.inbound_tx.clone(),
                notify_msg: WM_APP_WEB_MESSAGE,
            },
            shared_env.as_ref(),
        )
        .context("create launcher WebView2 host")?;
        *self.main_webview.borrow_mut() = Some(host);
        Ok(())
    }

    pub(super) fn cancel_active_quick_agent_run(&self) {
        if let Some((rt, run_id)) = self.active_quick_agent_run.borrow_mut().take() {
            let _ = rt.cancel_run(&run_id);
        }
    }

    fn floating_hwnd(&self) -> Option<HWND> {
        let raw = self.floating_hwnd.get();
        (raw != 0).then_some(HWND(raw as *mut core::ffi::c_void))
    }

    fn set_hotkey_recording(self: &Rc<Self>, active: bool) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        if active {
            // Pause active wake hotkey while recording so tapping the current shortcut does not
            // toggle the launcher mid-recording, and arm low-level capture for standalone Win taps.
            *self.hotkey.borrow_mut() = None;
            *self.hotkey_recorder.borrow_mut() = None;
            if let Ok(guard) = WinTapRecorderGuard::install(hwnd, WM_APP_WIN_TAP_RECORDED) {
                *self.hotkey_recorder.borrow_mut() = Some(guard);
            }
            return;
        }
        *self.hotkey_recorder.borrow_mut() = None;
        if !self.shutting_down.get() && self.hotkey.borrow().is_none() {
            let cfg = self.core.borrow().hotkey_config();
            self.register_hotkey(cfg);
        }
    }

    fn set_panel_keybinding_recording(self: &Rc<Self>, active: bool) {
        if active {
            // Pause active wake hotkey while recording an in-panel shortcut (no Win-tap hook needed).
            *self.hotkey.borrow_mut() = None;
            return;
        }
        if !self.shutting_down.get()
            && self.hotkey.borrow().is_none()
            && !self.core.borrow().hotkey_recording
        {
            let cfg = self.core.borrow().hotkey_config();
            self.register_hotkey(cfg);
        }
    }

    fn register_hotkey(self: &Rc<Self>, config: HotKeyConfig) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        let prev_cfg = self.last_active_hotkey.get();
        // Drop any active recorder guard and previous registration before binding the new shortcut.
        *self.hotkey_recorder.borrow_mut() = None;
        *self.hotkey.borrow_mut() = None;
        let reg = HotKeyRegistration::register_with_win_tap(
            Some(hwnd),
            HOTKEY_ID,
            config,
            WM_APP_WIN_TAP_HOTKEY,
        );
        let mut status = reg.status().clone();
        if !status.active {
            if self.core.borrow().is_zh()
                && let Some(raw) = status.conflict.as_deref()
            {
                let zh_msg = if raw.contains("already registered") {
                    format!(
                        "{} 已被其他程序或远程桌面占用，请更换快捷键（如 Ctrl+Space）",
                        status.shortcut
                    )
                } else {
                    format!("注册快捷键 {} 失败：{raw}", status.shortcut)
                };
                status.conflict = Some(zh_msg);
            }

            if let Some(prev) = prev_cfg
                && prev != config
            {
                drop(reg);
                let prev_reg = HotKeyRegistration::register_with_win_tap(
                    Some(hwnd),
                    HOTKEY_ID,
                    prev,
                    WM_APP_WIN_TAP_HOTKEY,
                );
                if prev_reg.status().active {
                    let prev_status = prev_reg.status().clone();
                    *self.hotkey.borrow_mut() = Some(prev_reg);
                    self.last_active_hotkey.set(Some(prev));
                    let conflict = status.conflict.unwrap_or_else(|| {
                        if self.core.borrow().is_zh() {
                            format!("注册快捷键 {} 失败", config.format_shortcut())
                        } else {
                            format!("Failed to register {}", config.format_shortcut())
                        }
                    });
                    let toast = if self.core.borrow().is_zh() {
                        format!("{conflict}，已恢复为 {}", prev.format_shortcut())
                    } else {
                        format!("{conflict} — reverted to {}", prev.format_shortcut())
                    };
                    self.core
                        .borrow_mut()
                        .set_settings_window_visible(self.settings_window.is_visible());
                    let effects = self.core.borrow_mut().handle_hotkey_rebind_failed(
                        prev,
                        prev_status,
                        toast,
                    );
                    self.execute_effects_without_rebind(effects);
                    return;
                }
                *self.hotkey.borrow_mut() = Some(prev_reg);
            } else {
                *self.hotkey.borrow_mut() = Some(reg);
            }
        } else {
            *self.hotkey.borrow_mut() = Some(reg);
            self.last_active_hotkey.set(Some(config));
        }
        self.core.borrow_mut().set_hotkey_status(status.clone());
        if let Some(conflict) = status.conflict {
            self.send_toast(conflict, true);
        }
        let state_msg = self.core.borrow().state_update_message();
        self.send_to_ui(state_msg);
        self.push_settings_snapshot();
    }

    fn execute_effects_without_rebind(self: &Rc<Self>, effects: Vec<HostEffect>) {
        for effect in effects {
            if !matches!(effect, HostEffect::RebindHotKey(_)) {
                self.execute_effects(vec![effect]);
            }
        }
    }

    pub(super) fn send_to_ui(&self, msg: HostToUi) {
        if matches!(msg, HostToUi::Toast { .. }) {
            self.settings_window.send_to_ui(&msg);
        }
        if matches!(msg, HostToUi::FloatingPreviewUpdate { .. }) {
            if let Some(wv) = self.floating_webview.borrow().as_ref() {
                let _ = wv.post_message(&msg);
            }
            return;
        }
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.post_message(&msg);
        }
    }

    pub(super) fn send_toast(&self, message: impl Into<String>, is_error: bool) {
        self.send_to_ui(HostToUi::Toast {
            message: message.into(),
            is_error,
        });
    }

    fn push_settings_snapshot(&self) {
        if self.settings_window.is_visible()
            && let Ok(core) = self.core.try_borrow()
        {
            let snap = core.settings_snapshot();
            self.settings_window
                .send_to_ui(&HostToUi::SettingsSnapshot(Box::new(snap)));
        }
    }

    fn open_agent_window(
        &self,
        select_session_id: Option<&str>,
        initial_prompt: Option<String>,
        draft_prompt: Option<String>,
        attached_files: Vec<String>,
    ) {
        self.hide_panel();
        let (dark_mode, is_zh, locale, registry, ws) = {
            let mut core = self.core.borrow_mut();
            if let Some(sid) = select_session_id {
                core.pending_agent_session_id = Some(sid.to_string());
            }
            if draft_prompt.is_some() {
                core.pending_agent_draft_prompt = draft_prompt.clone();
            }
            let derived_ws = core
                .scope_stack
                .last()
                .map(|s| s.path.clone())
                .or_else(|| {
                    attached_files
                        .first()
                        .and_then(|p| Path::new(p).parent())
                        .map(|p| p.to_string_lossy().into_owned())
                })
                .or_else(|| {
                    lumen::agent::policy::user_home_dir().map(|p| p.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            (
                core.effective_dark_mode(),
                core.is_zh(),
                core.locale().to_string(),
                core.preview_registry(),
                derived_ws,
            )
        };
        self.agent_window
            .set_title(crate::i18n::t(&locale, "agent.window_title"));
        let shared_env = self.ensure_shared_webview_env();
        match self.agent_window.show(
            self.main_hwnd(),
            &self.user_data_dir,
            shared_env.as_ref(),
            registry,
            self.inbound_tx.clone(),
            WM_APP_WEB_MESSAGE,
            dark_mode,
        ) {
            Ok(()) => {
                self.core
                    .borrow_mut()
                    .set_agent_backdrop_active(self.agent_window.backdrop_active());
                let init_state = self
                    .core
                    .borrow()
                    .build_agent_init_state(select_session_id.map(str::to_string), draft_prompt);
                self.agent_window.send_to_ui(&init_state);
                if let Some(prompt) = initial_prompt
                    && !prompt.trim().is_empty()
                {
                    self.start_agent_workspace_run_with_files(
                        None,
                        prompt,
                        Some(ws),
                        None,
                        attached_files,
                    );
                }
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("打开 AI 窗口失败：{err}")
                } else {
                    format!("Failed to open AI window: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn start_agent_workspace_run(
        &self,
        session_id: Option<String>,
        prompt: String,
        workspace_dir: Option<String>,
        active_skill: Option<String>,
    ) {
        self.start_agent_workspace_run_with_files(
            session_id,
            prompt,
            workspace_dir,
            active_skill,
            Vec::new(),
        );
    }

    fn start_agent_workspace_run_with_files(
        &self,
        session_id: Option<String>,
        prompt: String,
        workspace_dir: Option<String>,
        active_skill: Option<String>,
        attached_files: Vec<String>,
    ) {
        let (rt_res, provider_opt, locale, approval_policy, thinking_level) = {
            let mut core = self.core.borrow_mut();
            (
                core.ensure_agent_runtime(),
                core.active_agent_provider(),
                core.locale().to_string(),
                crate::settings::parse_agent_approval_policy(&core.settings.agent_approval_policy),
                crate::settings::parse_agent_thinking_level(&core.settings.agent_thinking_level),
            )
        };
        let Some(provider) = provider_opt else {
            let err_json = serde_json::json!({
                "type": "error",
                "run_id": "",
                "code": "no_provider",
                "message": crate::i18n::t(&locale, "agent.configure_provider_hint"),
            })
            .to_string();
            self.agent_window.send_to_ui(&HostToUi::AgentEvent {
                event_json: err_json,
            });
            return;
        };
        let Ok(rt) = rt_res else {
            return;
        };
        let req = lumen::agent::types::RunRequest {
            session_id,
            prompt,
            mode: lumen::agent::types::AgentRunMode::WorkspaceAgent,
            approval_policy,
            thinking_level,
            workspace_dir: workspace_dir.map(PathBuf::from),
            provider,
            context: lumen::agent::types::ContextAttachment {
                selected_files: attached_files.into_iter().map(PathBuf::from).collect(),
                active_skill,
                ..Default::default()
            },
            max_steps: None,
            locale: Some(locale),
        };
        let tx = self.agent_tx.clone();
        let hwnd_raw = self.hwnd.get();
        match rt.start_run(req, move |ev| {
            if let Ok(json) = serde_json::to_string(&ev) {
                let _ = tx.send(AgentUiMsg::ForwardEvent(json));
                post_wakeup(hwnd_raw, WM_APP_AGENT_EVENT);
            }
        }) {
            Ok(run_id) => {
                self.agent_window.mark_run_started(&run_id);
            }
            Err(err) => {
                let err_json = serde_json::json!({
                    "type": "error",
                    "run_id": "",
                    "code": "start_failed",
                    "message": err.to_string(),
                })
                .to_string();
                self.agent_window.send_to_ui(&HostToUi::AgentEvent {
                    event_json: err_json,
                });
            }
        }
    }

    fn open_settings_window(&self, tab: Option<&str>) {
        self.hide_panel();
        let (dark_mode, is_zh, locale, registry) = {
            let core = self.core.borrow();
            (
                core.effective_dark_mode(),
                core.is_zh(),
                core.locale().to_string(),
                core.preview_registry(),
            )
        };
        self.settings_window
            .set_title(settings_window_title_for_locale(&locale));
        let shared_env = self.ensure_shared_webview_env();
        match self.settings_window.show_with_env(
            self.main_hwnd(),
            &self.user_data_dir,
            shared_env.as_ref(),
            registry,
            self.inbound_tx.clone(),
            WM_APP_WEB_MESSAGE,
            dark_mode,
            tab,
        ) {
            Ok(()) => {
                {
                    let mut core = self.core.borrow_mut();
                    core.set_settings_window_visible(true);
                    core.set_settings_backdrop_active(self.settings_window.is_backdrop_active());
                }
                let snap = self.core.borrow().settings_snapshot();
                self.settings_window
                    .send_to_ui(&HostToUi::SettingsSnapshot(Box::new(snap)));
                self.spawn_refresh_settings_probes();
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("打开设置窗口失败：{err}")
                } else {
                    format!("Failed to open Settings: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn reposition_and_resize_main(&self) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        let logical = self.core.borrow().current_logical_size();
        let (monitor_key, work, dpi) = cursor_monitor_info_and_dpi(Some(hwnd));
        let saved_pos = self.core.borrow().saved_panel_position(&monitor_key);
        let (x, y, w, h) = compute_restored_panel_rect(work, saved_pos, logical, dpi);
        let _reposition_guard = CellFlagGuard::enter(&self.repositioning_panel);
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drop(_reposition_guard);
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.resize(w, h);
        }
    }

    fn resize_main_only(&self) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        let logical = self.core.borrow().current_logical_size();
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let work = window_monitor_work_area(hwnd);
        let mut cur = RECT::default();
        let current_rect = unsafe { GetWindowRect(hwnd, &mut cur).is_ok() }.then_some((
            cur.left,
            cur.top,
            (cur.right - cur.left).max(1),
        ));
        let (x, y, phys_w, phys_h) = compute_resized_window_rect(work, current_rect, logical, dpi);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                phys_w,
                phys_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn start_panel_drag(self: &Rc<Self>) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        {
            let _drag_guard = CellFlagGuard::enter(&self.dragging_panel);
            unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
            let center = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
            let (monitor_key, _work, _dpi) = point_monitor_info_and_dpi(center, Some(hwnd));
            let effects =
                self.core
                    .borrow_mut()
                    .save_panel_position(&monitor_key, rect.left, rect.top);
            self.execute_effects(effects);
        }
    }

    fn reset_panel_position(self: &Rc<Self>) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        let (monitor_key, work, dpi) = window_monitor_info_and_dpi(hwnd);
        let effects = self.core.borrow_mut().clear_panel_position(&monitor_key);
        let logical = self.core.borrow().current_logical_size();
        let (x, y, w, h) = compute_panel_window_rect(work, logical, dpi);
        {
            let _reposition_guard = CellFlagGuard::enter(&self.repositioning_panel);
            unsafe {
                let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.resize(w, h);
        }
        self.execute_effects(effects);
    }

    fn start_file_drag(self: &Rc<Self>, path: &Path) {
        let clean_path = match crate::drag_drop::validate_draggable_local_file(path) {
            Ok(p) => p,
            Err(err) => {
                self.send_toast(err.to_string(), true);
                return;
            }
        };
        let drag_result = {
            let _drag_guard = CellFlagGuard::enter(&self.dragging_file);
            crate::drag_drop::start_native_file_drag(&clean_path)
        };
        match drag_result {
            Ok(true) => self.hide_panel(),
            Ok(false) => {}
            Err(err) => self.send_toast(err.to_string(), true),
        }
    }

    fn is_main_or_floating_family(&self, candidate: HWND) -> bool {
        if candidate.0.is_null() {
            return false;
        }
        let root = unsafe { GetAncestor(candidate, GA_ROOT) };
        let target = if root.0.is_null() { candidate } else { root };
        for own in [self.main_hwnd(), self.floating_hwnd()]
            .into_iter()
            .flatten()
        {
            if candidate == own || target == own || unsafe { IsChild(own, candidate).as_bool() } {
                return true;
            }
        }
        false
    }

    fn is_own_window(&self, hwnd: HWND) -> bool {
        !hwnd.0.is_null()
            && (Some(hwnd) == self.main_hwnd()
                || Some(hwnd) == self.floating_hwnd()
                || Some(hwnd) == self.settings_window.hwnd()
                || Some(hwnd) == self.agent_window.hwnd())
    }

    fn is_usable_external_root(&self, root: HWND, check_toolwindow: bool) -> bool {
        if root.0.is_null()
            || self.is_own_window(root)
            || !unsafe { IsWindow(Some(root)).as_bool() }
            || !unsafe { IsWindowVisible(root).as_bool() }
            || unsafe { IsIconic(root).as_bool() }
        {
            return false;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(root, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let class_name = hwnd_class_name(root);
        if super::is_ignored_shell_window_class(&class_name) {
            return false;
        }
        if check_toolwindow && class_name != "#32770" {
            let ex_style = unsafe { GetWindowLongW(root, GWL_EXSTYLE) } as u32;
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return false;
            }
        }
        true
    }

    fn resolve_target_foreground_hwnd(&self) -> isize {
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let root = unsafe { GetAncestor(fg, GA_ROOT) };
            let target = if root.0.is_null() { fg } else { root };
            if self.is_usable_external_root(target, false) {
                LAST_EXTERNAL_HWND.store(target.0 as isize, Ordering::Release);
                return target.0 as isize;
            }
        }

        let tracked_raw = LAST_EXTERNAL_HWND.load(Ordering::Acquire);
        if tracked_raw != 0 {
            let tracked = HWND(tracked_raw as *mut core::ffi::c_void);
            let root = unsafe { GetAncestor(tracked, GA_ROOT) };
            let target = if root.0.is_null() { tracked } else { root };
            if self.is_usable_external_root(target, false) {
                return target.0 as isize;
            }
        }

        let mut cur = match unsafe { GetTopWindow(None) } {
            Ok(hwnd) => hwnd,
            Err(_) => return 0,
        };
        for _ in 0..64 {
            if cur.0.is_null() {
                break;
            }
            if self.is_usable_external_root(cur, true) {
                return cur.0 as isize;
            }
            cur = match unsafe { GetWindow(cur, GW_HWNDNEXT) } {
                Ok(next) => next,
                Err(_) => break,
            };
        }
        0
    }

    fn show_panel(self: &Rc<Self>) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        // Fast (<1ms) foreground HWND snapshot only — zero synchronous UIA/COM/dialog probing before ShowWindow.
        let prev_isize = self.resolve_target_foreground_hwnd();

        unsafe {
            let _ = KillTimer(Some(hwnd), IDLE_SUSPEND_TIMER_ID);
        }
        if let Err(err) = self.ensure_main_webview() {
            let is_zh = self.core.borrow().is_zh();
            show_fatal_error_dialog(Some(hwnd), is_zh, &err);
            return;
        }
        let (show_generation, selection_enabled, tracker_handle, recent_files_engine, effects) = {
            let mut core = self.core.borrow_mut();
            let (show_gen, effects) = core.prepare_for_instant_show(prev_isize, None);
            let recent_files_engine = core
                .recent_files_pending_in_show()
                .then(|| core.engine().clone());
            (
                show_gen,
                core.settings().selection_enabled,
                core.clipboard_tracker_handle(),
                recent_files_engine,
                effects,
            )
        };
        // `reposition_and_resize_main()` already sizes the window + WebView2 to the updated
        // `current_logical_size()`, so skip any redundant `ResizePanel` before `ShowWindow`.
        self.reposition_and_resize_main();
        let effects: Vec<HostEffect> = effects
            .into_iter()
            .filter(|e| !matches!(e, HostEffect::ResizePanel))
            .collect();
        self.execute_effects(effects);
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.set_visible(true);
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.focus();
            // Restore normal WebView2 memory target after ShowWindow so the visible frame paints first.
            let _ = wv.set_normal_memory_target();
        }

        // Offload foreground selection, Explorer selected files, and Quick Switch file-dialog probing
        // to the single serial background worker thread (fast single-pass, zero sleep, monotonic generation).
        self.schedule_show_probe(ShowProbeJob::PassiveShow {
            generation: show_generation,
            foreground_hwnd: prev_isize,
            selection_enabled,
            tracker: tracker_handle,
            recent_files_engine,
        });

        if self.core.borrow().settings().bookmarks_enabled
            && self
                .last_bookmarks_refresh
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
        {
            self.spawn_bookmarks_refresh();
        }
        if self.core.borrow().currency_needs_auto_refresh() {
            self.spawn_currency_refresh(false);
        }
    }

    fn hide_panel(&self) {
        self.cancel_active_quick_agent_run();
        let state_msg = self.core.try_borrow_mut().ok().map(|mut core| {
            core.dismiss_transient_state();
            core.state_update_message()
        });
        self.hide_floating_preview(false);
        if let Some(msg) = state_msg {
            self.send_to_ui(msg);
        }
        if let Some(wv) = self.main_webview.borrow().as_ref() {
            let _ = wv.set_visible(false);
            let _ = wv.set_low_memory_target();
        }
        if let Some(hwnd) = self.main_hwnd() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = SetTimer(
                    Some(hwnd),
                    IDLE_SUSPEND_TIMER_ID,
                    IDLE_SUSPEND_DELAY_MS,
                    None,
                );
            }
        }
    }

    fn toggle_panel(self: &Rc<Self>) {
        let Some(hwnd) = self.main_hwnd() else {
            return;
        };
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    fn schedule_clipboard_update(&self, hwnd: HWND) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if last_internal_clipboard_seq() == Some(seq) {
            self.clipboard_coalescer.borrow_mut().mark_ignored(seq);
            if let Ok(mut core) = self.core.try_borrow_mut() {
                core.mark_clipboard_self_write(seq, false);
            }
            return;
        }
        let Ok((clipboard_enabled, selection_enabled)) = self.core.try_borrow().map(|core| {
            (
                core.settings().clipboard_enabled,
                core.settings().selection_enabled,
            )
        }) else {
            return;
        };
        if !clipboard_enabled && !selection_enabled {
            return;
        }
        if !self.clipboard_coalescer.borrow_mut().on_update(seq) {
            return;
        }
        // Debounce background clipboard inspection so remote-desktop bridges (`rdpclip.exe`)
        // can complete clipboard synchronization at t=0ms without lock contention.
        unsafe {
            let _ = KillTimer(Some(hwnd), CLIPBOARD_DEBOUNCE_TIMER_ID);
            let _ = SetTimer(
                Some(hwnd),
                CLIPBOARD_DEBOUNCE_TIMER_ID,
                CLIPBOARD_DEBOUNCE_MS,
                None,
            );
        }
    }

    fn handle_clipboard_update(&self) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if last_internal_clipboard_seq() == Some(seq) {
            self.clipboard_coalescer.borrow_mut().mark_ignored(seq);
            if let Ok(mut core) = self.core.try_borrow_mut() {
                core.mark_clipboard_self_write(seq, false);
            }
            return;
        }
        let Some(seq) = self.clipboard_coalescer.borrow_mut().take_ready(seq) else {
            return;
        };
        let Ok((clipboard_enabled, selection_enabled)) = self.core.try_borrow().map(|core| {
            (
                core.settings().clipboard_enabled,
                core.settings().selection_enabled,
            )
        }) else {
            return;
        };
        if !clipboard_enabled && !selection_enabled {
            return;
        }
        let capture = capture_clipboard_for_background_update(clipboard_enabled, selection_enabled);
        let source_app = if capture.payload.is_some() {
            foreground_app_name()
        } else {
            None
        };
        let Ok(mut core) = self.core.try_borrow_mut() else {
            return;
        };
        match capture.payload {
            Some(CapturedClipboardPayload::Text(text)) => {
                core.record_system_clipboard_change(seq, capture.sensitive, Some(text), source_app);
            }
            Some(CapturedClipboardPayload::Image {
                png_bytes,
                thumbnail_data_uri,
            }) => {
                core.record_system_clipboard_image(
                    seq,
                    capture.sensitive,
                    png_bytes,
                    thumbnail_data_uri,
                    source_app,
                );
            }
            Some(CapturedClipboardPayload::Files(paths)) => {
                core.record_system_clipboard_files(seq, capture.sensitive, paths, source_app);
            }
            None => {
                core.record_system_clipboard_change(seq, capture.sensitive, None, None);
            }
        }
        drop(core);
        if clipboard_enabled && !capture.skipped_for_remote_bridge {
            self.push_settings_snapshot();
        }
    }

    fn sync_quicklook_hook(&self, enabled: bool) {
        if enabled {
            if self.quicklook_hook.borrow().is_installed() {
                return;
            }
            let target_raw = self.hwnd.get();
            if target_raw == 0 {
                return;
            }
            if let Err(err) = self
                .quicklook_hook
                .borrow_mut()
                .install(target_raw, WM_APP_QUICKLOOK_TRIGGER)
            {
                let is_zh = self.core.borrow().is_zh();
                let msg = if is_zh {
                    format!("启用资源管理器空格快速预览失败：{err}")
                } else {
                    format!("Failed to enable Explorer Quick Look hook: {err}")
                };
                if self.main_webview.borrow().is_some() {
                    self.send_toast(msg, true);
                }
            }
        } else {
            self.quicklook_hook.borrow_mut().uninstall();
        }
    }

    fn show_floating_preview(self: &Rc<Self>, state: PreviewUiState) {
        struct ResetShowing<'a>(&'a Cell<bool>);
        impl Drop for ResetShowing<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.floating_showing.set(true);
        let _reset_showing = ResetShowing(&self.floating_showing);

        let (is_zh, from_explorer) = {
            let core = self.core.borrow();
            (core.is_zh(), core.floating_preview_from_explorer())
        };
        if !from_explorer {
            self.floating_owner_hwnd.set(0);
        }
        let Some(floating_hwnd) = self.ensure_floating_window() else {
            set_quicklook_floating_preview_state(0, false);
            let msg = if is_zh {
                "无法打开悬浮预览窗口"
            } else {
                "Failed to open floating preview window"
            };
            self.send_toast(msg, true);
            return;
        };
        set_quicklook_floating_preview_state(floating_hwnd.0 as isize, from_explorer);
        let title = if is_zh {
            FLOATING_WINDOW_TITLE_ZH
        } else {
            FLOATING_WINDOW_TITLE
        };
        unsafe {
            let _ = SetWindowTextW(floating_hwnd, title);
        }

        let owner_hwnd = if from_explorer {
            let raw = self.floating_owner_hwnd.get();
            (raw != 0)
                .then_some(HWND(raw as *mut core::ffi::c_void))
                .filter(|h| unsafe { IsWindow(Some(*h)).as_bool() })
        } else {
            None
        };
        let anchor = owner_hwnd
            .or_else(|| self.main_hwnd())
            .unwrap_or(floating_hwnd);
        let dpi = unsafe { GetDpiForWindow(anchor) }.max(96);
        let (logical_w, logical_h) = match &state {
            PreviewUiState::Ready(payload) if payload.format.eq_ignore_ascii_case("pdf") => {
                (880, (payload.viewport_height + 44).clamp(520, 780))
            }
            PreviewUiState::Ready(payload) => (820, (payload.viewport_height + 44).clamp(360, 760)),
            _ => (820, 480),
        };
        let work = window_monitor_work_area(anchor);
        let (x, y, w, h) = compute_panel_window_rect(work, (logical_w, logical_h), dpi);
        let was_visible = unsafe { IsWindowVisible(floating_hwnd).as_bool() };
        unsafe {
            let flags = if was_visible {
                SWP_NOZORDER | SWP_NOACTIVATE
            } else {
                SWP_SHOWWINDOW | SWP_NOACTIVATE
            };
            let insert_after = (!was_visible).then_some(HWND_TOPMOST);
            let _ = SetWindowPos(floating_hwnd, insert_after, x, y, w, h, flags);
        }

        let needs_create = self.floating_webview.borrow().is_none();
        if needs_create {
            let registry = self.core.borrow().preview_registry();
            let preview_shell_url = format!("{UI_ORIGIN}/preview.html");
            let config = WebViewConfig {
                parent_hwnd: floating_hwnd,
                user_data_dir: self.user_data_dir.clone(),
                initial_url: preview_shell_url,
                enable_web_messages: true,
                transparent_background: false,
                registry,
                inbound_tx: self.inbound_tx.clone(),
                notify_msg: WM_APP_WEB_MESSAGE,
            };
            let shared_env = self.ensure_shared_webview_env();
            match WebViewHost::create_with_env(config, shared_env.as_ref()) {
                Ok(host) => {
                    *self.floating_webview.borrow_mut() = Some(host);
                }
                Err(err) => {
                    set_quicklook_floating_preview_state(0, false);
                    let mut core = self.core.borrow_mut();
                    core.set_floating_preview_open(false);
                    core.set_floating_preview_from_explorer(false);
                    core.set_floating_preview_state(PreviewUiState::Hidden);
                    drop(core);
                    self.floating_owner_hwnd.set(0);
                    unsafe {
                        let _ = ShowWindow(floating_hwnd, SW_HIDE);
                    }
                    let msg = if is_zh {
                        format!("悬浮预览加载失败：{err}")
                    } else {
                        format!("Floating preview failed: {err}")
                    };
                    self.send_toast(msg, true);
                    return;
                }
            }
        } else if let Some(wv) = self.floating_webview.borrow().as_ref() {
            let _ = wv.set_normal_memory_target();
            let _ = wv.set_visible(true);
        }

        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(floating_hwnd, &mut client);
        }
        if let Some(wv) = self.floating_webview.borrow().as_ref() {
            let _ = wv.resize(client.right.max(1), client.bottom.max(1));
        }
        if !was_visible {
            unsafe {
                let _ = ShowWindow(floating_hwnd, SW_SHOW);
                let _ = BringWindowToTop(floating_hwnd);
                let _ = SetForegroundWindow(floating_hwnd);
            }
            if let Some(wv) = self.floating_webview.borrow().as_ref() {
                let _ = wv.focus();
            }
        }
    }

    fn hide_floating_preview(&self, restore_focus: bool) {
        set_quicklook_floating_preview_state(0, false);
        let from_explorer = self
            .core
            .try_borrow()
            .map(|c| c.floating_preview_from_explorer())
            .unwrap_or(false);
        let owner_raw = self.floating_owner_hwnd.replace(0);
        if let Ok(mut core) = self.core.try_borrow_mut() {
            core.set_floating_preview_open(false);
            core.set_floating_preview_state(PreviewUiState::Hidden);
            core.set_floating_preview_from_explorer(false);
        }
        if let Some(wv) = self.floating_webview.borrow().as_ref() {
            let _ = wv.set_visible(false);
            let _ = wv.set_low_memory_target();
            let _ = wv.try_suspend();
        }
        if let Some(floating_hwnd) = self.floating_hwnd() {
            unsafe {
                let _ = ShowWindow(floating_hwnd, SW_HIDE);
            }
        }
        if restore_focus {
            if (from_explorer || owner_raw != 0) && owner_raw != 0 {
                let owner = HWND(owner_raw as *mut core::ffi::c_void);
                if unsafe { IsWindow(Some(owner)).as_bool() } {
                    unsafe {
                        let _ = SetForegroundWindow(owner);
                    }
                }
            } else if let Some(main_hwnd) = self.main_hwnd()
                && unsafe { IsWindowVisible(main_hwnd).as_bool() }
            {
                unsafe {
                    let _ = SetForegroundWindow(main_hwnd);
                }
                if let Some(wv) = self.main_webview.borrow().as_ref() {
                    let _ = wv.focus();
                }
            }
        }
    }

    fn ensure_floating_window(self: &Rc<Self>) -> Option<HWND> {
        if let Some(existing) = self.floating_hwnd() {
            return Some(existing);
        }
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None).ok()? }.into();
        let raw_ptr = Rc::as_ptr(self) as *const core::ffi::c_void;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                FLOATING_CLASS_NAME,
                FLOATING_WINDOW_TITLE,
                WS_POPUP | WS_CLIPCHILDREN | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
                0,
                0,
                820,
                540,
                None,
                None,
                Some(hinstance),
                Some(raw_ptr),
            )
            .ok()?
        };
        let dark_mode = self.core.borrow().effective_dark_mode();
        apply_window_corners_and_dark_mode(hwnd, dark_mode);
        self.floating_hwnd.set(hwnd.0 as isize);
        Some(hwnd)
    }

    fn execute_window_command(&self, cmd_id: &str, target_hwnd: isize) {
        let is_zh = self.core.borrow().is_zh();
        self.hide_panel();
        let Some(cmd) = parse_window_command_id(cmd_id) else {
            let msg = if is_zh {
                format!("不支持的窗口指令：{cmd_id}")
            } else {
                format!("Unsupported window command: {cmd_id}")
            };
            self.send_toast(msg, true);
            return;
        };
        let target_opt = (target_hwnd != 0).then_some(target_hwnd);
        let launcher_opt = self.main_hwnd().map(|h| h.0 as isize);
        match self.window_controller.borrow_mut().execute_localized(
            &cmd,
            target_opt,
            launcher_opt,
            is_zh,
        ) {
            Ok(report) => {
                if let Some(msg) = report.message {
                    self.send_toast(msg, false);
                }
            }
            Err(err) => {
                self.send_toast(err.to_string(), true);
            }
        }
    }

    fn execute_quick_switch_effect(&self, dialog: &DialogContext, path: &Path, is_dir: bool) {
        self.hide_floating_preview(false);
        if !crate::quick_switch::Win32DialogAdapter::restore_dialog_focus_and_wait(dialog, || {
            self.hide_panel();
        }) {
            let msg = if self.core.borrow().is_zh() {
                "目标文件对话框已失去焦点或已关闭，无法完成快速切换"
            } else {
                "Target file dialog lost focus; Quick Switch aborted"
            };
            self.send_toast(msg, true);
            return;
        }
        let adapter = crate::quick_switch::Win32DialogAdapter::new();
        match crate::quick_switch::execute_quick_switch(&adapter, dialog, path, is_dir) {
            Ok(
                SwitchOutcome::Switched
                | SwitchOutcome::SwitchedFolder
                | SwitchOutcome::SelectedFile
                | SwitchOutcome::SwitchedDirectoryPreservingName,
            ) => {}
            Ok(SwitchOutcome::AbortedFocusLost | SwitchOutcome::NoActiveDialog) => {
                let msg = if self.core.borrow().is_zh() {
                    "目标文件对话框已失去焦点或已关闭，无法完成快速切换"
                } else {
                    "Target file dialog lost focus or closed"
                };
                self.send_toast(msg, true);
            }
            Ok(SwitchOutcome::Unsupported(reason)) => self.send_toast(reason, true),
            Err(err) => self.send_toast(err.to_string(), true),
        }
    }

    fn paste_text_into_target(&self, text: &str, target_hwnd: isize) {
        let is_zh = self.core.borrow().is_zh();
        match write_clipboard_text_with_seq(text) {
            Ok(seq) => {
                self.core.borrow_mut().mark_clipboard_self_write(seq, true);
                self.hide_panel();
                if target_hwnd != 0 {
                    let target = HWND(target_hwnd as *mut core::ffi::c_void);
                    if unsafe { IsWindow(Some(target)).as_bool() }
                        && wait_for_foreground_hwnd(target)
                    {
                        send_ctrl_v();
                        return;
                    }
                }
                let msg = if is_zh {
                    "已复制到剪贴板（目标窗口未就绪，请按 Ctrl+V 粘贴）"
                } else {
                    "Copied to clipboard (press Ctrl+V to paste)"
                };
                self.send_toast(msg, false);
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("写入剪贴板失败：{err}")
                } else {
                    format!("Failed to write clipboard: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn paste_clipboard_item_into_target(&self, item: &ClipboardHistoryItem, target_hwnd: isize) {
        let is_zh = self.core.borrow().is_zh();
        match restore_clipboard_item_with_seq(item) {
            Ok(seq) => {
                self.core.borrow_mut().mark_clipboard_self_write(seq, true);
                self.hide_panel();
                if target_hwnd != 0 {
                    let target = HWND(target_hwnd as *mut core::ffi::c_void);
                    if unsafe { IsWindow(Some(target)).as_bool() }
                        && wait_for_foreground_hwnd(target)
                    {
                        send_ctrl_v();
                        return;
                    }
                }
                let msg = if is_zh {
                    "已复制到剪贴板（目标窗口未就绪，请按 Ctrl+V 粘贴）"
                } else {
                    "Copied to clipboard (press Ctrl+V to paste)"
                };
                self.send_toast(msg, false);
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("写入剪贴板失败：{err}")
                } else {
                    format!("Failed to write clipboard: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn copy_text_with_toast(&self, text: &str, toast_message: Option<String>) {
        let is_zh = self.core.borrow().is_zh();
        match write_clipboard_text_with_seq(text) {
            Ok(seq) => {
                self.core.borrow_mut().mark_clipboard_self_write(seq, true);
                if let Some(msg) = toast_message {
                    self.send_toast(msg, false);
                }
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("复制文本失败：{err}")
                } else {
                    format!("Failed to copy text: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn copy_clipboard_item_with_toast(
        &self,
        item: &ClipboardHistoryItem,
        toast_message: Option<String>,
    ) {
        let is_zh = self.core.borrow().is_zh();
        match restore_clipboard_item_with_seq(item) {
            Ok(seq) => {
                self.core.borrow_mut().mark_clipboard_self_write(seq, true);
                if let Some(msg) = toast_message {
                    self.send_toast(msg, false);
                }
            }
            Err(err) => {
                let msg = if is_zh {
                    format!("复制剪贴板条目失败：{err}")
                } else {
                    format!("Failed to copy clipboard item: {err}")
                };
                self.send_toast(msg, true);
            }
        }
    }

    fn replace_foreground_selection(&self, target_hwnd: isize, text: &str) {
        self.hide_panel();
        let tracker_handle = self.core.borrow().clipboard_tracker_handle();
        let adapter = Win32SelectionAdapter::with_clipboard_tracker(tracker_handle);
        match adapter.replace_foreground_selection(target_hwnd, text) {
            Ok(true) => {
                self.core.borrow_mut().mark_clipboard_consumed_or_stripped();
            }
            Ok(false) | Err(_) => {
                let msg = if self.core.borrow().is_zh() {
                    "已复制到剪贴板（当前控件为只读或不支持原地替换）"
                } else {
                    "Copied result (foreground control is read-only)"
                };
                self.copy_text_with_toast(text, Some(msg.to_string()));
            }
        }
    }

    fn drain_inbound_messages(self: &Rc<Self>) {
        while let Ok(msg) = self.inbound_rx.try_recv() {
            if matches!(msg, UiToHost::AgentWindowReady) {
                let _ = self.agent_window.mark_ready();
            } else if matches!(msg, UiToHost::CancelAiPrompt) {
                self.cancel_active_quick_agent_run();
            }
            self.core
                .borrow_mut()
                .set_settings_window_visible(self.settings_window.is_visible());
            let effects = self.core.borrow_mut().handle_ui_message(msg);
            self.execute_effects(effects);
        }
    }

    fn drain_preview_events(self: &Rc<Self>) {
        while let Ok(msg) = self.preview_rx.try_recv() {
            let effects = match msg {
                PreviewWorkerMsg::Hydration(hyd) => {
                    self.core.borrow_mut().handle_preview_hydration_event(hyd)
                }
                PreviewWorkerMsg::Render(render) => self
                    .core
                    .borrow_mut()
                    .handle_preview_render_completed(render),
            };
            self.execute_effects(effects);
        }
    }

    fn drain_search_events(self: &Rc<Self>) {
        while let Ok(ev) = self.search_rx.try_recv() {
            let effects = self.core.borrow_mut().handle_search_worker_event(ev);
            self.execute_effects(effects);
        }
    }

    fn drain_ai_events(&self) {
        while let Ok(msg) = self.ai_rx.try_recv() {
            if matches!(msg.state.status.as_str(), "done" | "error" | "cancelled") {
                *self.active_quick_agent_run.borrow_mut() = None;
            }
            if msg.generation == self.core.borrow().ai_request_gen() {
                if msg.transient.is_some() {
                    self.core.borrow_mut().set_last_transient_qa(msg.transient);
                }
                self.send_to_ui(HostToUi::AiStreamUpdate(msg.state));
            }
        }
    }

    fn drain_agent_events(&self) {
        while let Ok(msg) = self.agent_rx.try_recv() {
            let running = self.agent_window.has_active_run();
            match msg {
                AgentUiMsg::ForwardEvent(event_json) => {
                    let action = self.agent_window.note_agent_event(&event_json);
                    if action.requires_foreground_approval
                        && (!self.agent_window.is_visible() || self.agent_window.is_minimized())
                    {
                        if self.agent_window.hwnd().is_some() {
                            let (dark_mode, registry) = {
                                let core = self.core.borrow();
                                (core.effective_dark_mode(), core.preview_registry())
                            };
                            let shared_env = self.ensure_shared_webview_env();
                            let _ = self.agent_window.show(
                                self.main_hwnd(),
                                &self.user_data_dir,
                                shared_env.as_ref(),
                                registry,
                                self.inbound_tx.clone(),
                                WM_APP_WEB_MESSAGE,
                                dark_mode,
                            );
                        } else {
                            self.open_agent_window(
                                action.session_id.as_deref(),
                                None,
                                None,
                                Vec::new(),
                            );
                        }
                    }
                    self.agent_window
                        .send_to_ui(&HostToUi::AgentEvent { event_json });
                }
                AgentUiMsg::Escalate {
                    session_id,
                    event_json,
                } => {
                    let _ = self.agent_window.note_agent_event(&event_json);
                    self.open_agent_window(Some(&session_id), None, None, Vec::new());
                    self.agent_window
                        .send_to_ui(&HostToUi::AgentEvent { event_json });
                }
            }
            if running != self.agent_window.has_active_run() {
                self.send_to_ui(HostToUi::AgentActivity { running: !running });
            }
        }
    }

    fn drain_show_probe_events(self: &Rc<Self>) {
        while let Ok(res) = self.show_probe_rx.try_recv() {
            let effects = match res {
                ShowProbeResult::PassiveShow {
                    generation,
                    captured_context,
                    active_dialog,
                    explorer_folders,
                    recent_files,
                } => self.core.borrow_mut().apply_async_show_probe(
                    generation,
                    captured_context,
                    active_dialog,
                    explorer_folders,
                    recent_files,
                ),
                ShowProbeResult::ColdRetryForAi {
                    generation,
                    captured_context,
                    mode,
                    text,
                    target_lang,
                } => self.core.borrow_mut().apply_cold_selection_retry_for_ai(
                    generation,
                    captured_context,
                    mode,
                    text,
                    target_lang,
                ),
            };
            if !effects.is_empty() {
                self.execute_effects(effects);
            }
        }
    }

    fn drain_script_events(self: &Rc<Self>) {
        while let Ok((mode, output)) = self.script_rx.try_recv() {
            let effects = self.core.borrow_mut().handle_script_output(mode, output);
            self.execute_effects(effects);
        }
    }

    fn drain_aux_events(self: &Rc<Self>) {
        while let Ok(event) = self.aux_rx.try_recv() {
            let is_zh = self.core.borrow().is_zh();
            match event {
                AuxHostEvent::AppsDiscovered(apps) => {
                    self.core.borrow_mut().refresh_apps(apps);
                    let msg = self.core.borrow().state_update_message();
                    self.send_to_ui(msg);
                    self.resize_main_only();
                }
                AuxHostEvent::ScriptsLoaded(scripts) => {
                    self.core.borrow_mut().update_scripts_catalog(scripts);
                    let msg = self.core.borrow().state_update_message();
                    self.send_to_ui(msg);
                    self.resize_main_only();
                }
                AuxHostEvent::CurrencyUpdated {
                    result,
                    notify_user,
                } => {
                    self.currency_refreshing.set(false);
                    match result {
                        Ok(store) => {
                            self.core.borrow_mut().update_currency_snapshot(store);
                            let msg = self.core.borrow().state_update_message();
                            self.send_to_ui(msg);
                            self.push_settings_snapshot();
                            if notify_user {
                                let msg = if is_zh {
                                    "已更新汇率"
                                } else {
                                    "Updated exchange rates"
                                };
                                self.send_toast(msg, false);
                            }
                        }
                        Err(err) => {
                            if notify_user {
                                let msg = if is_zh {
                                    format!("刷新汇率失败：{err}")
                                } else {
                                    format!("Exchange rate refresh failed: {err}")
                                };
                                self.send_toast(msg, true);
                            }
                        }
                    }
                }
                AuxHostEvent::BookmarksUpdated(lib) => {
                    self.bookmarks_refreshing.set(false);
                    self.last_bookmarks_refresh.set(Some(Instant::now()));
                    self.core.borrow_mut().update_bookmarks_library(lib);
                    let msg = self.core.borrow().state_update_message();
                    self.send_to_ui(msg);
                }
                AuxHostEvent::AiModels { models, error } => {
                    self.settings_window
                        .send_to_ui(&HostToUi::AiModelsResult { models, error });
                }
                AuxHostEvent::AiProviderTest { name, result } => match result {
                    Ok(()) => {
                        let msg = if is_zh {
                            format!("AI 服务商“{name}”连接正常")
                        } else {
                            format!("AI provider '{name}' is ready")
                        };
                        self.send_toast(msg, false);
                    }
                    Err(err) => {
                        let msg = if is_zh {
                            format!("AI 连接测试失败（{name}）：{err}")
                        } else {
                            format!("AI test failed ({name}): {err}")
                        };
                        self.send_toast(msg, true);
                    }
                },
                AuxHostEvent::GemmaDownloadProgress { pct, message } => {
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_gemma_download_progress(pct, message);
                    self.execute_effects(effects);
                }
                AuxHostEvent::GemmaDownloadFinished { result, cancelled } => {
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_gemma_download_finished(result, cancelled);
                    self.execute_effects(effects);
                }
                AuxHostEvent::GemmaIndexFinished { result } => {
                    let effects = self.core.borrow_mut().handle_gemma_index_finished(result);
                    self.execute_effects(effects);
                }
                AuxHostEvent::GemmaSessionWarmed => {
                    self.gemma_warming.set(false);
                    self.core.borrow_mut().refresh_results();
                    let msg = self.core.borrow().state_update_message();
                    self.send_to_ui(msg);
                    self.resize_main_only();
                }
                AuxHostEvent::LocalOpenAiEmbeddingTested { result } => {
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_local_openai_embedding_tested(result);
                    self.execute_effects(effects);
                }
                AuxHostEvent::OfflineGemmaImported { result } => {
                    let effects = self.core.borrow_mut().handle_offline_gemma_imported(result);
                    self.execute_effects(effects);
                }
                AuxHostEvent::UpdateCheckCompleted(outcome) => {
                    self.core
                        .borrow_mut()
                        .set_settings_window_visible(self.settings_window.is_visible());
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_update_check_completed_with_mode(outcome, false);
                    self.execute_effects(effects);
                }
                AuxHostEvent::AutoUpdateCheckCompleted(outcome) => {
                    self.core
                        .borrow_mut()
                        .set_settings_window_visible(self.settings_window.is_visible());
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_update_check_completed_with_mode(outcome, true);
                    self.execute_effects(effects);
                }
                AuxHostEvent::UpdateDownloadCompleted(result) => {
                    self.core
                        .borrow_mut()
                        .set_settings_window_visible(self.settings_window.is_visible());
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_update_download_completed(result);
                    self.execute_effects(effects);
                }
                AuxHostEvent::EmptyRecycleBinFinished(res) => {
                    let is_zh = self.core.borrow().is_zh();
                    match res {
                        Ok(RecycleBinOutcome::Emptied) => {
                            let msg = if is_zh {
                                "已清空回收站"
                            } else {
                                "Emptied Recycle Bin"
                            };
                            self.send_toast(msg, false);
                        }
                        Ok(RecycleBinOutcome::AlreadyEmpty) => {
                            let msg = if is_zh {
                                "回收站已为空"
                            } else {
                                "Recycle Bin is already empty"
                            };
                            self.send_toast(msg, false);
                        }
                        Ok(RecycleBinOutcome::Cancelled) => {}
                        Err(err) => {
                            let msg = if is_zh {
                                format!("清空回收站失败：{err}")
                            } else {
                                format!("Failed to empty Recycle Bin: {err}")
                            };
                            self.send_toast(msg, true);
                        }
                    }
                }
                AuxHostEvent::Knowledge(message) => self.send_to_ui(message),
                AuxHostEvent::ContentScopePreviewReady(result) => {
                    self.core
                        .borrow_mut()
                        .set_settings_window_visible(self.settings_window.is_visible());
                    let effects = self
                        .core
                        .borrow_mut()
                        .handle_content_scope_preview_ready(result);
                    self.execute_effects(effects);
                }
                AuxHostEvent::FileDiagnosisReady(diag) => {
                    self.core.borrow_mut().set_file_diagnosis(diag);
                    self.push_settings_snapshot();
                }
                AuxHostEvent::ExternalVolumesRefreshed(volumes) => {
                    self.volumes_refreshing.set(false);
                    self.core.borrow_mut().set_external_volumes(volumes);
                    self.push_settings_snapshot();
                }
                AuxHostEvent::SettingsProbesReady {
                    mft_volumes,
                    ocr_languages,
                    gemma_home,
                    gemma_counts,
                    external_volumes,
                } => {
                    self.settings_probes_refreshing.set(false);
                    {
                        let mut core = self.core.borrow_mut();
                        core.cached_mft_volumes = mft_volumes;
                        core.cached_ocr_languages = ocr_languages;
                        core.cached_gemma_home = Some(gemma_home);
                        core.cached_gemma_counts = gemma_counts;
                        core.set_external_volumes(external_volumes);
                    }
                    self.push_settings_snapshot();
                }
                AuxHostEvent::ActionError(err) => {
                    self.send_toast(err, true);
                }
            }
        }
    }

    fn execute_effects(self: &Rc<Self>, effects: Vec<HostEffect>) {
        let hiding_panel = effects
            .iter()
            .any(|e| matches!(e, HostEffect::HidePanel | HostEffect::OpenSettingsWindow(_)));
        for effect in effects {
            match effect {
                HostEffect::SendToUi(msg) => self.send_to_ui(msg),
                HostEffect::SendToSettings(msg) => {
                    if self.settings_window.is_visible()
                        || !matches!(msg, HostToUi::SettingsSnapshot(_))
                    {
                        self.settings_window.send_to_ui(&msg);
                    }
                }
                HostEffect::PushSelectionUpdate(selected_index) => {
                    self.send_to_ui(HostToUi::SelectionUpdate { selected_index });
                }
                HostEffect::ResizePanel => self.resize_main_only(),
                HostEffect::HidePanel => self.hide_panel(),
                HostEffect::ShowFloatingPreview(state) => {
                    self.show_floating_preview(state);
                }
                HostEffect::HideFloatingPreview => self.hide_floating_preview(!hiding_panel),
                HostEffect::RebindHotKey(cfg) => self.register_hotkey(cfg),
                HostEffect::SetHotKeyRecording(active) => self.set_hotkey_recording(active),
                HostEffect::SetPanelKeybindingRecording(active) => {
                    self.set_panel_keybinding_recording(active);
                }
                HostEffect::SyncQuickLookHook(enabled) => self.sync_quicklook_hook(enabled),
                HostEffect::PerformShellAction { action_id, path } => {
                    self.spawn_deferred_shell_action(action_id, path);
                }
                HostEffect::EmptyRecycleBin => self.spawn_empty_recycle_bin(),
                HostEffect::OpenSettingsWindow(tab) => {
                    self.open_settings_window(tab.as_deref());
                }
                HostEffect::OpenAgentWindow {
                    select_session_id,
                    initial_prompt,
                    draft_prompt,
                    attached_files,
                } => {
                    self.open_agent_window(
                        select_session_id.as_deref(),
                        initial_prompt,
                        draft_prompt,
                        attached_files,
                    );
                }
                HostEffect::SendToAgent(msg) => {
                    self.agent_window.send_to_ui(&msg);
                }
                HostEffect::StartAgentWorkspaceRun {
                    session_id,
                    prompt,
                    workspace_dir,
                    active_skill,
                } => {
                    self.start_agent_workspace_run(session_id, prompt, workspace_dir, active_skill);
                }
                HostEffect::PickAgentWorkspaceFolder => {
                    let is_zh = self.core.borrow().is_zh();
                    let title = if is_zh {
                        "选择工作区目录"
                    } else {
                        "Select Workspace Folder"
                    };
                    if let Some(picked) =
                        SettingsWindow::pick_folder_dialog(self.agent_window.hwnd(), title)
                    {
                        self.agent_window.send_to_ui(&HostToUi::PickedFolder {
                            target: "agent_workspace".to_string(),
                            path: picked.to_string_lossy().into_owned(),
                        });
                    }
                }
                HostEffect::LaunchAgentTerminal { command, cwd } => {
                    let _ = crate::agent_window::launch_terminal_handoff(&command, cwd.as_deref());
                }
                HostEffect::RefreshSettingsProbes => {
                    self.spawn_refresh_settings_probes();
                }
                HostEffect::UpdateTheme(dark) => {
                    let main_backdrop = if let Some(mh) = self.main_hwnd() {
                        let active = apply_window_theme_and_corners(mh, dark);
                        self.main_backdrop_active.set(active);
                        if let Some(wv) = self.main_webview.borrow().as_ref() {
                            wv.set_transparent_background(active);
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(mh), None, true);
                        }
                        active
                    } else {
                        false
                    };
                    if let Some(fh) = self.floating_hwnd() {
                        apply_window_corners_and_dark_mode(fh, dark);
                    }
                    self.settings_window.set_dark_mode(dark);
                    self.agent_window.set_dark_mode(dark);
                    self.core
                        .borrow_mut()
                        .set_agent_backdrop_active(self.agent_window.backdrop_active());
                    let settings_backdrop = self.settings_window.is_backdrop_active();
                    let state_msg = {
                        let mut core = self.core.borrow_mut();
                        core.set_backdrop_active(main_backdrop);
                        core.set_settings_backdrop_active(settings_backdrop);
                        core.state_update_message()
                    };
                    self.send_to_ui(state_msg);
                    self.push_settings_snapshot();
                }
                HostEffect::UpdateLocale(is_zh) => {
                    let locale = self.core.borrow().locale().to_string();
                    self.settings_window
                        .set_title(settings_window_title_for_locale(&locale));
                    self.agent_window
                        .set_title(crate::i18n::t(&locale, "agent.window_title"));
                    if let Some(fh) = self.floating_hwnd() {
                        let title = if is_zh {
                            FLOATING_WINDOW_TITLE_ZH
                        } else {
                            FLOATING_WINDOW_TITLE
                        };
                        unsafe {
                            let _ = SetWindowTextW(fh, title);
                        }
                    }
                    let idx_status = self.core.borrow().engine().cached_status();
                    let tip = format_tray_tooltip(&idx_status, is_zh);
                    self.tray.borrow().update_tooltip(&tip);
                }
                HostEffect::ScheduleAsyncSearch {
                    generation,
                    state,
                    lane1_rows,
                    settings,
                    captured_context,
                    locale,
                    frecency,
                    now_ms,
                } => {
                    self.schedule_async_search(AsyncSearchJob {
                        generation,
                        state,
                        lane1_rows,
                        settings,
                        captured_context,
                        locale,
                        frecency,
                        now_ms,
                    });
                }
                HostEffect::StartPreviewRender {
                    generation,
                    path,
                    query,
                    sheet_index,
                    page,
                    locale,
                    floating,
                    allow_cloud_download,
                    debounce_ms,
                } => {
                    self.schedule_preview_render(PreviewRenderJob {
                        generation,
                        path,
                        query,
                        sheet_index,
                        page,
                        locale,
                        floating,
                        allow_cloud_download,
                        debounce_ms,
                    });
                }
                HostEffect::StartPreviewHydration {
                    generation,
                    path,
                    name,
                    provider,
                    floating,
                    cancel,
                } => {
                    self.spawn_preview_hydration(
                        generation, path, name, provider, floating, cancel,
                    );
                }
                HostEffect::ExecuteWindowCommand {
                    cmd_id,
                    target_hwnd,
                } => {
                    self.execute_window_command(&cmd_id, target_hwnd);
                }
                HostEffect::StartAiPrompt {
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
                } => {
                    self.spawn_ai_prompt(AiPromptTask {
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
                    });
                }
                HostEffect::RetryColdSelectionForAiPrompt {
                    generation,
                    foreground_hwnd,
                    mode,
                    text,
                    target_lang,
                } => {
                    let (selection_enabled, tracker) = {
                        let core = self.core.borrow();
                        (
                            core.settings().selection_enabled,
                            core.clipboard_tracker_handle(),
                        )
                    };
                    self.schedule_show_probe(ShowProbeJob::ColdRetryForAi {
                        generation,
                        foreground_hwnd,
                        selection_enabled,
                        tracker,
                        mode,
                        text,
                        target_lang,
                    });
                }
                HostEffect::FetchAiModels { base_url, api_key } => {
                    self.spawn_fetch_ai_models(base_url, api_key);
                }
                HostEffect::TestAiProvider {
                    provider_name,
                    base_url,
                    model,
                    api_key,
                } => {
                    self.spawn_test_ai_provider(provider_name, base_url, model, api_key);
                }
                HostEffect::RefreshCurrencyRates => self.spawn_currency_refresh(true),
                HostEffect::RefreshBookmarks => self.spawn_bookmarks_refresh(),
                HostEffect::SpaceControl(mut request) => {
                    if request["op"] == "bind" {
                        let Some(path) = SettingsWindow::pick_folder_dialog(
                            self.main_hwnd(),
                            "选择文件夹 / Select folder",
                        ) else {
                            continue;
                        };
                        request["path"] = serde_json::json!(path);
                    }
                    let hwnd = self.hwnd.get();
                    let tx = self.aux_tx.clone();
                    if let Err(e) =
                        std::thread::Builder::new()
                            .name("lumen-folders".into())
                            .spawn(move || {
                                let result = serde_json::from_value::<
                                    lumen::knowledge::FolderRequest,
                                >(request)
                                .map_err(|e| e.to_string())
                                .and_then(|req| {
                                    lumen::knowledge::manage(&crate::paths::database_path(), req)
                                        .map_err(|e| e.to_string())
                                });
                                let message = match result {
                                    Ok(entries) => HostToUi::SpaceStatus {
                                        catalog: serde_json::json!(entries),
                                        error: None,
                                    },
                                    Err(error) => HostToUi::SpaceStatus {
                                        catalog: serde_json::Value::Null,
                                        error: Some(error.to_string()),
                                    },
                                };
                                let _ = tx.send(AuxHostEvent::Knowledge(message));
                                post_wakeup(hwnd, WM_APP_AUX_EVENT);
                            })
                    {
                        self.send_to_ui(HostToUi::SpaceStatus {
                            catalog: serde_json::Value::Null,
                            error: Some(e.to_string()),
                        });
                    }
                }

                HostEffect::Knowledge(request) => {
                    let hwnd = self.hwnd.get();
                    let tx = self.aux_tx.clone();
                    if let Err(e) = std::thread::Builder::new()
                        .name("lumen-knowledge".into())
                        .spawn(move || {
                            let result =
                                lumen::knowledge::run(&crate::paths::database_path(), request);
                            let message = match result {
                                Ok(entries) => HostToUi::KnowledgeResult {
                                    entries: serde_json::json!(entries),
                                    error: None,
                                },
                                Err(error) => HostToUi::KnowledgeResult {
                                    entries: serde_json::Value::Null,
                                    error: Some(error.to_string()),
                                },
                            };
                            let _ = tx.send(AuxHostEvent::Knowledge(message));
                            post_wakeup(hwnd, WM_APP_AUX_EVENT);
                        })
                    {
                        self.send_to_ui(HostToUi::KnowledgeResult {
                            entries: serde_json::Value::Null,
                            error: Some(e.to_string()),
                        });
                    }
                }
                HostEffect::RunScript {
                    entry,
                    argument,
                    selected_paths,
                } => {
                    self.spawn_run_script(entry, argument, selected_paths);
                }
                HostEffect::PasteText { text, target_hwnd } => {
                    self.paste_text_into_target(&text, target_hwnd);
                }
                HostEffect::PasteClipboardItem { item, target_hwnd } => {
                    self.paste_clipboard_item_into_target(&item, target_hwnd);
                }
                HostEffect::CopyText {
                    text,
                    toast_message,
                } => {
                    self.copy_text_with_toast(&text, toast_message);
                }
                HostEffect::CopyClipboardItem {
                    item,
                    toast_message,
                } => {
                    self.copy_clipboard_item_with_toast(&item, toast_message);
                }
                HostEffect::ReplaceForegroundSelection { target_hwnd, text } => {
                    self.replace_foreground_selection(target_hwnd, &text);
                }
                HostEffect::PickFolderFor(target) => {
                    let is_zh = self.core.borrow().is_zh();
                    let title = if is_zh {
                        "选择文件夹"
                    } else {
                        "Select Folder"
                    };
                    if let Some(path) =
                        SettingsWindow::pick_folder_dialog(self.settings_window.hwnd(), title)
                    {
                        self.settings_window.send_to_ui(&HostToUi::PickedFolder {
                            target,
                            path: path.to_string_lossy().into_owned(),
                        });
                    }
                }
                HostEffect::PickFileForDiagnosis => {
                    let is_zh = self.core.borrow().is_zh();
                    let title = if is_zh {
                        "选择要诊断的文件"
                    } else {
                        "Select File to Diagnose"
                    };
                    if let Some(path) =
                        SettingsWindow::pick_file_dialog(self.settings_window.hwnd(), title)
                    {
                        self.spawn_diagnose_file(path);
                    }
                }
                HostEffect::PickMigrationImport => {
                    let locale = self.core.borrow().locale().to_string();
                    let title = crate::i18n::t(&locale, "migration.section_title");
                    if let Some(path) =
                        SettingsWindow::pick_file_dialog(self.settings_window.hwnd(), title)
                    {
                        match lumen::migrate::import_auto(&path) {
                            Ok(bundle) => {
                                let total = bundle.snippets.len()
                                    + bundle.quicklinks.len()
                                    + bundle.folder_aliases.len()
                                    + bundle.scripts.len();
                                if total == 0 {
                                    self.execute_effects(vec![toast_info(crate::i18n::t(
                                        &locale,
                                        "migration.confirm_empty",
                                    ))]);
                                } else {
                                    let source_label = if bundle.source.trim().is_empty() {
                                        path.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| "Lumen".to_string())
                                    } else {
                                        bundle.source.clone()
                                    };
                                    let confirm_title =
                                        crate::i18n::t(&locale, "migration.confirm_title");
                                    let confirm_body = crate::i18n::t_fmt(
                                        &locale,
                                        "migration.confirm_body",
                                        &[
                                            ("source", &source_label),
                                            ("snippets", &bundle.snippets.len().to_string()),
                                            ("quicklinks", &bundle.quicklinks.len().to_string()),
                                            ("aliases", &bundle.folder_aliases.len().to_string()),
                                            ("scripts", &bundle.scripts.len().to_string()),
                                        ],
                                    );
                                    let title_h = HSTRING::from(confirm_title);
                                    let body_h = HSTRING::from(confirm_body);
                                    let resp = unsafe {
                                        MessageBoxW(
                                            self.settings_window.hwnd(),
                                            &body_h,
                                            &title_h,
                                            MB_OKCANCEL | MB_ICONINFORMATION,
                                        )
                                    };
                                    if resp == IDOK {
                                        let follow = self.core.borrow_mut().handle_ui_message(
                                            UiToHost::ImportMigration {
                                                path: Some(path.to_string_lossy().into_owned()),
                                            },
                                        );
                                        self.execute_effects(follow);
                                    }
                                }
                            }
                            Err(err) => {
                                let msg = crate::i18n::t_fmt(
                                    &locale,
                                    "migration.error_invalid",
                                    &[("reason", &err.to_string())],
                                );
                                self.execute_effects(vec![toast_error(msg)]);
                            }
                        }
                    }
                }
                HostEffect::PickMigrationExport => {
                    let locale = self.core.borrow().locale().to_string();
                    let title = crate::i18n::t(&locale, "migration.export_bundle");
                    if let Some(dir) =
                        SettingsWindow::pick_folder_dialog(self.settings_window.hwnd(), title)
                    {
                        let follow = self.core.borrow_mut().handle_ui_message(
                            UiToHost::ExportConfigBundle {
                                path: Some(
                                    dir.join("lumen-config-bundle.json")
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                            },
                        );
                        self.execute_effects(follow);
                    }
                }
                HostEffect::PickDiagnosticsExport => {
                    let is_zh = self.core.borrow().is_zh();
                    let title = if is_zh {
                        "选择保存脱敏诊断报告的文件夹"
                    } else {
                        "Choose folder to save diagnostics report"
                    };
                    if let Some(dir) =
                        SettingsWindow::pick_folder_dialog(self.settings_window.hwnd(), title)
                    {
                        let filename = lumen_domain::diagnostics::default_diagnostics_filename(
                            current_unix_ms() / 1_000,
                        );
                        let follow = self.core.borrow_mut().handle_ui_message(
                            UiToHost::ExportDiagnosticsReport {
                                path: Some(dir.join(filename).to_string_lossy().into_owned()),
                            },
                        );
                        self.execute_effects(follow);
                    }
                }
                HostEffect::TriggerReindex => {
                    let engine = self.core.borrow().engine().clone();
                    let hwnd_raw = self.hwnd.get();
                    let pending = Arc::clone(&self.engine_event_pending);
                    engine.trigger_reindex(move |_| {
                        post_engine_event(&pending, hwnd_raw);
                    });
                }
                HostEffect::ApplyIndexScope(scope) => {
                    let engine = self.core.borrow().engine().clone();
                    let hwnd_raw = self.hwnd.get();
                    let pending = Arc::clone(&self.engine_event_pending);
                    if let Err(err) = engine.apply_scope_and_reindex(scope, move |_| {
                        post_engine_event(&pending, hwnd_raw);
                    }) {
                        self.send_toast(err.to_string(), true);
                    } else {
                        self.push_settings_snapshot();
                    }
                }
                HostEffect::RequestContentScopePreview(scope) => {
                    self.spawn_content_scope_preview(scope);
                }
                HostEffect::IndexExternalVolume(root) => {
                    let engine = self.core.borrow().engine().clone();
                    let hwnd_raw = self.hwnd.get();
                    let pending = Arc::clone(&self.engine_event_pending);
                    engine.index_external_volume(root, move |_| {
                        post_engine_event(&pending, hwnd_raw);
                    });
                }
                HostEffect::OpenDataDir(dir) => {
                    let _ = ensure_private_dir(&dir);
                    if let Err(err) = perform_deferred_shell_action("open", &dir.to_string_lossy())
                    {
                        let is_zh = self.core.borrow().is_zh();
                        let msg = if is_zh {
                            format!("无法打开数据目录：{err}")
                        } else {
                            format!("Failed to open data folder: {err}")
                        };
                        self.send_toast(msg, true);
                    }
                }
                HostEffect::OpenUrl(url) => {
                    if let Err(err) = open_validated_url(&url) {
                        self.send_toast(err.to_string(), true);
                    }
                }
                HostEffect::StartGemmaDownload {
                    include_projector,
                    mirror,
                    cancel,
                } => {
                    self.spawn_gemma_download(include_projector, &mirror, cancel);
                }
                HostEffect::TriggerGemmaIndex => {
                    self.spawn_gemma_index();
                }
                HostEffect::WarmGemmaSession => {
                    self.spawn_warm_gemma_session();
                }
                HostEffect::OpenGemmaDir(dir) => {
                    let _ = ensure_private_dir(&dir);
                    if let Err(err) = perform_deferred_shell_action("open", &dir.to_string_lossy())
                    {
                        let is_zh = self.core.borrow().is_zh();
                        let msg = if is_zh {
                            format!("无法打开 Gemma 模型目录：{err}")
                        } else {
                            format!("Failed to open Gemma folder: {err}")
                        };
                        self.send_toast(msg, true);
                    }
                }
                HostEffect::TestLocalOpenAiEmbedding { url, model } => {
                    self.spawn_test_local_openai_embedding(url, model);
                }
                HostEffect::PickOfflineGemmaFile => {
                    let is_zh = self.core.borrow().is_zh();
                    let title = if is_zh {
                        "选择本地 Gemma 模型或运行时文件"
                    } else {
                        "Select Local Gemma Asset (.gguf / .zip)"
                    };
                    let picker = Win32OfflineGemmaDialog {
                        owner: self.settings_window.hwnd(),
                        title,
                    };
                    if let Some(src_path) = picker.pick_offline_gemma_file() {
                        let next = self.core.borrow_mut().begin_offline_gemma_import(src_path);
                        self.execute_effects(next);
                    }
                }
                HostEffect::ImportOfflineGemmaFile {
                    src_path,
                    gemma_home,
                } => {
                    self.spawn_import_offline_gemma(src_path, gemma_home);
                }
                HostEffect::CheckForUpdates => {
                    self.spawn_check_for_updates();
                }
                HostEffect::DownloadVerifiedUpdate {
                    manifest,
                    dest_dir,
                    cancel,
                } => {
                    self.spawn_download_verified_update(manifest, dest_dir, cancel);
                }
                HostEffect::LaunchVerifiedUpdate {
                    path,
                    expected_sha256,
                } => match launch_verified_installer(&path, &expected_sha256) {
                    Ok(()) => {
                        self.quitting.set(true);
                        unsafe { PostQuitMessage(0) };
                    }
                    Err(err) => {
                        let is_zh = self.core.borrow().is_zh();
                        let msg = if is_zh {
                            format!("启动更新安装程序失败：{err}")
                        } else {
                            format!("Failed to launch verified update: {err}")
                        };
                        self.send_toast(msg, true);
                    }
                },
                HostEffect::ExecuteQuickSwitch {
                    dialog,
                    path,
                    is_dir,
                } => {
                    self.execute_quick_switch_effect(&dialog, &path, is_dir);
                }
                HostEffect::StartPanelDrag => self.start_panel_drag(),
                HostEffect::ResetPanelPosition => self.reset_panel_position(),
                HostEffect::StartFileDrag { path } => self.start_file_drag(&path),
            }
        }
    }

    fn shutdown(&self) {
        if self.shutting_down.replace(true) {
            return;
        }
        self.shutdown_flag.store(true, Ordering::Release);
        self.pending_search.1.notify_all();
        self.pending_preview_render.1.notify_all();
        self.pending_show_probe.1.notify_all();
        let hook_raw = self.win_event_hook.replace(0);
        if hook_raw != 0 {
            unsafe {
                let _ = UnhookWinEvent(HWINEVENTHOOK(hook_raw as *mut core::ffi::c_void));
            }
        }
        {
            let mut core = self.core.borrow_mut();
            core.cancel_preview_hydration();
            core.cancel_preview_render();
            core.next_search_gen();
            core.cancel_ai_prompt();
            core.shutdown_agent_runtime();
            let _ = core.flush_clipboard_persistence();
            core.gemma_cancel.store(true, Ordering::Release);
            core.update_cancel.store(true, Ordering::Release);
        }
        self.tray.borrow_mut().remove();
        self.quicklook_hook.borrow_mut().uninstall();
        if let Some(mut rec) = self.hotkey_recorder.borrow_mut().take() {
            rec.uninstall();
        }
        if let Some(mut hk) = self.hotkey.borrow_mut().take() {
            hk.unregister();
        }
        self.agent_window.close_and_destroy();
        self.settings_window.close_and_destroy();
        if let Some(mut wv) = self.floating_webview.borrow_mut().take() {
            wv.close();
        }
        if let Some(mut wv) = self.main_webview.borrow_mut().take() {
            wv.close();
        }
        crate::webview::clear_pdf_deferral_dispatcher_on_current_thread();
        if let Some(fh) = self.floating_hwnd() {
            unsafe {
                let _ = DestroyWindow(fh);
            }
        }
        if let Some(mh) = self.main_hwnd() {
            unsafe {
                let _ = KillTimer(Some(mh), DEVICE_CHANGE_TIMER_ID);
                let _ = KillTimer(Some(mh), IDLE_SUSPEND_TIMER_ID);
                let _ = KillTimer(Some(mh), CLIPBOARD_DEBOUNCE_TIMER_ID);
                let _ = RemoveClipboardFormatListener(mh);
                let _ = DestroyWindow(mh);
            }
        }
    }
}

fn format_tray_tooltip(status: &IndexStatusView, is_zh: bool) -> String {
    if status.indexing {
        if is_zh {
            "Lumen (正在索引…)".to_string()
        } else {
            "Lumen (Indexing...)".to_string()
        }
    } else if is_zh {
        format!("Lumen (已索引 {} 项)", status.total_items)
    } else {
        format!("Lumen ({} items)", status.total_items)
    }
}

pub fn run_desktop_shell(start_hidden: bool) -> Result<()> {
    let Some(_instance_guard) = SingleInstanceGuard::acquire()? else {
        if let Ok(existing) = unsafe { FindWindowW(MAIN_CLASS_NAME, MAIN_WINDOW_TITLE) }
            && !existing.0.is_null()
        {
            unsafe {
                let _ = PostMessageW(Some(existing), WM_APP_SHOW_EXISTING, WPARAM(0), LPARAM(0));
            }
        }
        return Ok(());
    };

    let _ = enable_per_monitor_dpi();
    let _ole = OleStaGuard::enter()?;

    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };
    let app_icon_big = load_embedded_app_icon(false).unwrap_or_default();
    let app_icon_small = load_embedded_app_icon(true).unwrap_or_default();
    let dark_mode = is_dark_mode_enabled();
    let bg_color = if dark_mode {
        COLORREF(0x0018_1B1C)
    } else {
        COLORREF(0x00EC_F3F7)
    };
    let bg_brush = BrushGuard(unsafe { CreateSolidBrush(bg_color) });

    let main_cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(main_wnd_proc),
        hInstance: hinstance,
        hIcon: app_icon_big,
        hCursor: cursor,
        hbrBackground: bg_brush.0,
        lpszClassName: MAIN_CLASS_NAME,
        hIconSm: app_icon_small,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&main_cls) } == 0 {
        return Err(windows::core::Error::from_thread().into());
    }

    let float_cls = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(floating_wnd_proc),
        hInstance: hinstance,
        hIcon: app_icon_big,
        hCursor: cursor,
        hbrBackground: bg_brush.0,
        lpszClassName: FLOATING_CLASS_NAME,
        hIconSm: app_icon_small,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&float_cls) } == 0 {
        return Err(windows::core::Error::from_thread().into());
    }

    let settings_path = WinSettings::default_path();
    let settings = WinSettings::load(&settings_path).unwrap_or_default();
    let engine = EngineHandle::open(&crate::paths::database_path())?;
    let locale = settings.locale.clone().unwrap_or_else(detect_user_locale);
    let startup_bookmarks_enabled = settings.bookmarks_enabled;
    let startup_scripts_enabled = settings.scripts_enabled;
    let startup_scripts_folder = settings.scripts_folder.clone();

    let core = HostCore::new_deferred_discovery(
        engine.clone(),
        settings,
        settings_path,
        Box::new(crate::quick_switch::Win32DialogAdapter),
        dark_mode,
        locale,
    );
    let effective_dark = core.effective_dark_mode();

    let (inbound_tx, inbound_rx) = mpsc::channel();
    let (preview_tx, preview_rx) = mpsc::channel();
    let (search_tx, search_rx) = mpsc::channel();
    let (show_probe_tx, show_probe_rx) = mpsc::channel();
    let (ai_tx, ai_rx) = mpsc::channel();
    let (agent_tx, agent_rx) = mpsc::channel();
    let (script_tx, script_rx) = mpsc::channel();
    let (aux_tx, aux_rx) = mpsc::channel();
    let _user_data_dir_init = crate::webview::default_user_data_dir();

    let runtime = Rc::new(ShellRuntime {
        hwnd: Cell::new(0),
        floating_hwnd: Cell::new(0),
        floating_owner_hwnd: Cell::new(0),
        floating_showing: Cell::new(false),
        win_event_hook: Cell::new(0),
        quicklook_hook: RefCell::new(QuickLookHook::new()),
        core: RefCell::new(core),
        shared_webview_env: RefCell::new(None),
        main_webview: RefCell::new(None),
        floating_webview: RefCell::new(None),
        settings_window: SettingsWindow::new(),
        agent_window: AgentWindow::new(),
        agent_rx,
        agent_tx,
        active_quick_agent_run: RefCell::new(None),
        tray: RefCell::new(TrayController::new()),
        hotkey: RefCell::new(None),
        hotkey_recorder: RefCell::new(None),
        window_controller: RefCell::new(WindowController::new()),
        inbound_rx,
        inbound_tx: inbound_tx.clone(),
        preview_rx,
        preview_tx,
        search_rx,
        search_tx,
        pending_search: Arc::new((Mutex::new(None), Condvar::new())),
        pending_preview_render: Arc::new((Mutex::new(None), Condvar::new())),
        show_probe_rx,
        show_probe_tx,
        pending_show_probe: Arc::new((Mutex::new(None), Condvar::new())),
        ai_rx,
        ai_tx,
        script_rx,
        script_tx,
        aux_rx,
        aux_tx,
        bookmarks_refreshing: Cell::new(false),
        currency_refreshing: Cell::new(false),
        gemma_warming: Cell::new(false),
        volumes_refreshing: Cell::new(false),
        settings_probes_refreshing: Cell::new(false),
        engine_event_pending: Arc::new(AtomicBool::new(false)),
        last_engine_indexing: Cell::new(false),
        last_bookmarks_refresh: Cell::new(None),
        last_inactive_hide_at: Cell::new(None),
        clipboard_coalescer: RefCell::new(ClipboardUpdateCoalescer::default()),
        last_active_hotkey: Cell::new(None),
        user_data_dir: _user_data_dir_init.clone(),
        dragging_panel: Cell::new(false),
        dragging_file: Cell::new(false),
        repositioning_panel: Cell::new(false),
        main_backdrop_active: Cell::new(false),
        shutting_down: Cell::new(false),
        quitting: Cell::new(false),
        shutdown_flag: Arc::new(AtomicBool::new(false)),
    });

    let runtime_ptr = Rc::as_ptr(&runtime) as *const core::ffi::c_void;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            MAIN_CLASS_NAME,
            MAIN_WINDOW_TITLE,
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            PanelGeometry::DEFAULT_WIDTH,
            PanelGeometry::HEADER_HEIGHT + PanelGeometry::FOOTER_HEIGHT,
            None,
            None,
            Some(hinstance),
            Some(runtime_ptr),
        )?
    };
    runtime.hwnd.set(hwnd.0 as isize);
    let backdrop_active = apply_window_theme_and_corners(hwnd, effective_dark);
    runtime.main_backdrop_active.set(backdrop_active);
    runtime
        .core
        .borrow_mut()
        .set_backdrop_active(backdrop_active);

    let _ = unsafe { AddClipboardFormatListener(hwnd) };

    // Track non-Lumen/non-taskbar foreground windows so tray clicks retain Quick Switch & selection targets.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if !hook.is_invalid() {
        runtime.win_event_hook.set(hook.0 as isize);
    }

    // Install system tray icon and global hotkey.
    runtime.tray.borrow_mut().install(hwnd, WM_APP_TRAY)?;
    {
        let is_zh = runtime.core.borrow().is_zh();
        let idx_status = runtime.core.borrow().engine().cached_status();
        let tip = format_tray_tooltip(&idx_status, is_zh);
        runtime.tray.borrow().update_tooltip(&tip);
    }
    let hotkey_cfg = runtime.core.borrow().hotkey_config();
    runtime.register_hotkey(hotkey_cfg);
    if runtime.core.borrow().settings().explorer_quicklook_enabled {
        runtime.sync_quicklook_hook(true);
    }

    // Defer WebView2 creation when launched with `--background` / `--hidden` so cold login stays lightweight;
    // otherwise eagerly initialize the shared environment + launcher WebView2 surface.
    if !start_hidden && let Err(err) = runtime.ensure_main_webview() {
        let is_zh = runtime.core.borrow().is_zh();
        show_fatal_error_dialog(Some(hwnd), is_zh, &err);
        runtime.shutdown();
        return Err(err);
    }

    // Start persistent Lane 2 search worker, async preview worker, and serial show-probe worker.
    runtime.spawn_search_worker();
    runtime.spawn_preview_worker();
    runtime.spawn_show_probe_worker();

    // Start in-process background scanner + watcher notifying UI thread via coalesced PostMessageW.
    let hwnd_raw = hwnd.0 as isize;
    {
        let pending = Arc::clone(&runtime.engine_event_pending);
        engine.ensure_background_watch(move |_event: EngineEvent| {
            post_engine_event(&pending, hwnd_raw);
        });
    }

    // Discover apps, bookmarks, scripts, and initial settings probes off the UI thread.
    {
        let tx = runtime.aux_tx.clone();
        let stop = Arc::clone(&runtime.shutdown_flag);
        let startup_engine = engine.clone();
        let gemma_home_dir = runtime.core.borrow().gemma_home_dir();
        let _ = std::thread::Builder::new()
            .name("lumen-win-startup".to_string())
            .spawn(move || {
                let _com = ComStaGuard::enter().ok();
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let apps = AppCatalog::discover();
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let _ = tx.send(AuxHostEvent::AppsDiscovered(apps));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);

                if startup_bookmarks_enabled && !stop.load(Ordering::Acquire) {
                    let mut lib = BookmarkLibrary::new(true);
                    lib.refresh_if_needed();
                    if !stop.load(Ordering::Acquire) {
                        let _ = tx.send(AuxHostEvent::BookmarksUpdated(lib));
                        post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                    }
                }

                if startup_scripts_enabled && !stop.load(Ordering::Acquire) {
                    let scripts = ScriptCatalog::scan(startup_scripts_folder.as_deref());
                    if !stop.load(Ordering::Acquire) {
                        let _ = tx.send(AuxHostEvent::ScriptsLoaded(scripts));
                        post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                    }
                }

                if !stop.load(Ordering::Acquire) {
                    let mft_volumes = detect_ntfs_volumes();
                    let ocr_languages = lumen::available_ocr_languages();
                    let gemma_home = inspect_gemma_home(&gemma_home_dir);
                    let gemma_counts = startup_engine.gemma_coverage_counts();
                    let external_volumes = startup_engine.list_external_volumes();
                    let _ = startup_engine.refresh_cached_scope_view();
                    let _ = tx.send(AuxHostEvent::SettingsProbesReady {
                        mft_volumes,
                        ocr_languages,
                        gemma_home,
                        gemma_counts,
                        external_volumes,
                    });
                    post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
                }
            });
    }

    // Show panel initially unless launched with `--background` / `--hidden`.
    if !start_hidden {
        runtime.show_panel();
    }

    // Schedule a single delayed (~5s) silent update check when `auto_check_updates` is enabled.
    let (auto_check_updates, update_channel) = {
        let core = runtime.core.borrow();
        let s = core.settings();
        (s.auto_check_updates, s.update_channel)
    };
    if auto_check_updates {
        let tx = runtime.aux_tx.clone();
        let stop = Arc::clone(&runtime.shutdown_flag);
        let _ = std::thread::Builder::new()
            .name("lumen-win-auto-update".to_string())
            .spawn(move || {
                for _ in 0..50 {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let outcome = check_for_updates_for_channel(
                    None,
                    env!("CARGO_PKG_VERSION"),
                    update_channel,
                    false,
                );
                let _ = tx.send(AuxHostEvent::AutoUpdateCheckCompleted(outcome));
                post_wakeup(hwnd_raw, WM_APP_AUX_EVENT);
            });
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0).as_bool() } {
        if msg.message == WM_KEYDOWN
            && (msg.wParam.0 == VK_UP.0 as usize || msg.wParam.0 == VK_DOWN.0 as usize)
            && let Some(fh) = runtime.floating_hwnd()
            && (msg.hwnd == fh || unsafe { IsChild(fh, msg.hwnd).as_bool() })
            && !runtime
                .core
                .try_borrow()
                .map(|c| c.floating_preview_from_explorer())
                .unwrap_or(false)
            && unsafe {
                GetAsyncKeyState(i32::from(VK_CONTROL.0)) >= 0
                    && GetAsyncKeyState(i32::from(VK_MENU.0)) >= 0
                    && GetAsyncKeyState(i32::from(VK_SHIFT.0)) >= 0
            }
        {
            let delta = if msg.wParam.0 == VK_UP.0 as usize {
                -1
            } else {
                1
            };
            runtime
                .core
                .borrow_mut()
                .set_settings_window_visible(runtime.settings_window.is_visible());
            let effects = runtime
                .core
                .borrow_mut()
                .handle_ui_message(UiToHost::MoveSelection { delta });
            runtime.execute_effects(effects);
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    runtime.shutdown();
    Ok(())
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ShellRuntime;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    unsafe { Rc::increment_strong_count(ptr) };
    let runtime = unsafe { Rc::from_raw(ptr) };

    let result = handle_main_message(&runtime, hwnd, msg, wparam, lparam);

    if msg == WM_NCDESTROY {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        runtime.hwnd.set(0);
    }
    result
}

fn handle_main_message(
    runtime: &Rc<ShellRuntime>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if wparam.0 == HOTKEY_ID as usize {
                runtime.toggle_panel();
            }
            LRESULT(0)
        }
        WM_APP_WIN_TAP_HOTKEY => {
            runtime.toggle_panel();
            LRESULT(0)
        }
        WM_APP_WIN_TAP_RECORDED => {
            let vk = wparam.0 as u32;
            *runtime.hotkey_recorder.borrow_mut() = None;
            if runtime.settings_window.is_visible() {
                let effects = runtime
                    .core
                    .borrow_mut()
                    .handle_ui_message(UiToHost::SetHotKey { modifiers: 0, vk });
                runtime.execute_effects(effects);
            } else {
                let effects = runtime
                    .core
                    .borrow_mut()
                    .handle_ui_message(UiToHost::SetHotKeyRecording { active: false });
                runtime.execute_effects(effects);
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            runtime.schedule_clipboard_update(hwnd);
            LRESULT(0)
        }
        WM_APP_SHOW_EXISTING => {
            runtime.show_panel();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 as u32) & 0xFFFF;
            if event == WM_RBUTTONUP {
                runtime.last_inactive_hide_at.set(None);
            } else if event == WM_LBUTTONUP || event == TRAY_NIN_SELECT {
                if let Some(hidden_at) = runtime.last_inactive_hide_at.get()
                    && hidden_at.elapsed() <= Duration::from_millis(250)
                {
                    runtime.last_inactive_hide_at.set(None);
                    return LRESULT(0);
                }
                runtime.last_inactive_hide_at.set(None);
                if event == TRAY_NIN_SELECT {
                    runtime.show_panel();
                    return LRESULT(0);
                }
            }
            let tray_state = {
                let core = runtime.core.borrow();
                let idx_status = core.engine().cached_status();
                let mut st = build_tray_menu_state(core.is_zh(), &idx_status, core.update_status());
                st.locale = Some(core.locale().to_string());
                st
            };
            runtime
                .tray
                .borrow()
                .handle_callback_with_state(hwnd, lparam, &tray_state);
            LRESULT(0)
        }
        WM_APP_QUICKLOOK_TRIGGER => {
            let fg_hwnd = wparam.0 as isize;
            let active_tab_hwnd = lparam.0;
            let floating_visible = runtime
                .floating_hwnd()
                .is_some_and(|fh| unsafe { IsWindowVisible(fh).as_bool() });
            let from_explorer = runtime
                .core
                .try_borrow()
                .map(|c| c.floating_preview_from_explorer())
                .unwrap_or(false);
            if floating_visible && from_explorer {
                runtime.hide_floating_preview(true);
                return LRESULT(0);
            }
            if fg_hwnd == 0 {
                return LRESULT(0);
            }
            let Some(path) = resolve_quicklook_selected_path_for_tab(fg_hwnd, active_tab_hwnd)
            else {
                return LRESULT(0);
            };
            runtime.floating_owner_hwnd.set(fg_hwnd);
            let effects = runtime
                .core
                .borrow_mut()
                .open_explorer_quicklook_preview(path.to_string_lossy().into_owned());
            runtime.execute_effects(effects);
            LRESULT(0)
        }
        WM_APP_WEB_MESSAGE => {
            runtime.drain_inbound_messages();
            LRESULT(0)
        }
        WM_APP_PREVIEW_EVENT => {
            runtime.drain_preview_events();
            LRESULT(0)
        }
        WM_APP_AI_EVENT => {
            runtime.drain_ai_events();
            LRESULT(0)
        }
        WM_APP_AGENT_EVENT => {
            runtime.drain_agent_events();
            LRESULT(0)
        }
        WM_APP_SHOW_PROBE_EVENT => {
            runtime.drain_show_probe_events();
            LRESULT(0)
        }
        WM_APP_SCRIPT_EVENT => {
            runtime.drain_script_events();
            LRESULT(0)
        }
        WM_APP_AUX_EVENT => {
            runtime.drain_aux_events();
            LRESULT(0)
        }
        WM_APP_SEARCH_EVENT => {
            runtime.drain_search_events();
            LRESULT(0)
        }
        WM_APP_ENGINE_EVENT => {
            runtime.engine_event_pending.store(false, Ordering::Release);
            let idx_status = runtime.core.borrow().engine().cached_status();
            let is_zh = runtime.core.borrow().is_zh();
            let tip = format_tray_tooltip(&idx_status, is_zh);
            runtime.tray.borrow().update_tooltip(&tip);

            if runtime.settings_window.is_visible() {
                let (semantic_chunks, image_vectors) = {
                    let mut core = runtime.core.borrow_mut();
                    let sem = idx_status
                        .semantic_coverage
                        .as_ref()
                        .map(|c| c.embedded_chunks)
                        .unwrap_or(core.cached_gemma_counts.0);
                    let img = idx_status
                        .image_coverage
                        .as_ref()
                        .map(|c| c.vectors)
                        .unwrap_or(core.cached_gemma_counts.1);
                    core.cached_gemma_counts = (sem, img);
                    (sem, img)
                };
                runtime
                    .settings_window
                    .send_to_ui(&HostToUi::IndexStatusUpdate {
                        index_status: idx_status.clone(),
                        semantic_chunks,
                        image_vectors,
                    });
            }

            let main_visible = runtime
                .main_hwnd()
                .is_some_and(|mh| unsafe { IsWindowVisible(mh).as_bool() });
            if main_visible {
                if !idx_status.indexing {
                    runtime.core.borrow_mut().refresh_results();
                }
                let msg = runtime.core.borrow().state_update_message();
                runtime.send_to_ui(msg);
            }

            let was_indexing = runtime.last_engine_indexing.replace(idx_status.indexing);
            if was_indexing && !idx_status.indexing {
                if runtime.settings_window.is_visible() {
                    runtime.push_settings_snapshot();
                }
                runtime.spawn_refresh_settings_probes();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = (wparam.0 & 0xFFFF) as u16;
            match cmd {
                CMD_TRAY_SHOW => runtime.show_panel(),
                CMD_TRAY_TRANSLATE => {
                    runtime.show_panel();
                    let effects = runtime
                        .core
                        .borrow_mut()
                        .fill_query_from_host("tr ".to_string());
                    runtime.execute_effects(effects);
                }
                CMD_TRAY_SETTINGS => runtime.open_settings_window(None),
                CMD_TRAY_CHECK_UPDATES => {
                    runtime.open_settings_window(Some("about"));
                    let effects = runtime
                        .core
                        .borrow_mut()
                        .handle_ui_message(UiToHost::CheckForUpdates);
                    runtime.execute_effects(effects);
                }
                CMD_TRAY_REINDEX => {
                    let engine = runtime.core.borrow().engine().clone();
                    let hwnd_raw = hwnd.0 as isize;
                    let pending = Arc::clone(&runtime.engine_event_pending);
                    engine.trigger_reindex(move |_| {
                        post_engine_event(&pending, hwnd_raw);
                    });
                }
                CMD_TRAY_QUIT => {
                    runtime.quitting.set(true);
                    runtime.shutdown();
                    unsafe { PostQuitMessage(0) };
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            if let Ok(mut core) = runtime.core.try_borrow_mut() {
                core.set_ime_composing(true);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            if let Ok(mut core) = runtime.core.try_borrow_mut() {
                core.set_ime_composing(false);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_ERASEBKGND => {
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            if runtime.main_backdrop_active.get() {
                let black = HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0);
                unsafe {
                    let _ = FillRect(hdc, &rect, black);
                }
            } else {
                let dark = runtime
                    .core
                    .try_borrow()
                    .map(|c| c.effective_dark_mode())
                    .unwrap_or(false);
                let color = if dark {
                    COLORREF(0x0018_1B1C)
                } else {
                    COLORREF(0x00EC_F3F7)
                };
                let brush = BrushGuard(unsafe { CreateSolidBrush(color) });
                unsafe {
                    let _ = FillRect(hdc, &rect, brush.0);
                }
            }
            LRESULT(1)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_invalid() && runtime.main_backdrop_active.get() {
                    let black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                    let _ = FillRect(hdc, &ps.rcPaint, black);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                let ime_composing = runtime
                    .core
                    .try_borrow()
                    .map(|core| core.ime_composing())
                    .unwrap_or(false);
                let other = HWND(lparam.0 as *mut core::ffi::c_void);
                if !ime_composing
                    && !runtime.dragging_panel.get()
                    && !runtime.dragging_file.get()
                    && !runtime.is_main_or_floating_family(other)
                {
                    if unsafe { IsWindowVisible(hwnd).as_bool() } {
                        runtime.last_inactive_hide_at.set(Some(Instant::now()));
                    }
                    runtime.hide_panel();
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !runtime.repositioning_panel.get() {
                if lparam.0 != 0 {
                    let suggested = unsafe { &*(lparam.0 as *const RECT) };
                    let (_key, work, _dpi) = window_monitor_info_and_dpi(hwnd);
                    let avail_w = (work.2 - work.0).max(320);
                    let avail_h = (work.3 - work.1).max(240);
                    let w = (suggested.right - suggested.left).clamp(320, avail_w);
                    let h = (suggested.bottom - suggested.top).clamp(100, avail_h);
                    let x = suggested.left.clamp(work.0, (work.2 - w).max(work.0));
                    let y = suggested.top.clamp(work.1, (work.3 - h).max(work.1));
                    unsafe {
                        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    if let Some(wv) = runtime.main_webview.borrow().as_ref() {
                        let _ = wv.resize(w, h);
                    }
                } else {
                    let new_dpi = ((wparam.0 >> 16) as u32).max(96);
                    let (_key, work, _mon_dpi) = window_monitor_info_and_dpi(hwnd);
                    let logical = runtime.core.borrow().current_logical_size();
                    let (x, y, w, h) = compute_panel_window_rect(work, logical, new_dpi);
                    unsafe {
                        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    if let Some(wv) = runtime.main_webview.borrow().as_ref() {
                        let _ = wv.resize(w, h);
                    }
                }
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some(wv) = runtime.main_webview.borrow().as_ref() {
                let _ = wv.focus();
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            if let Some(wv) = runtime.main_webview.borrow().as_ref() {
                let _ = wv.resize(rect.right.max(1), rect.bottom.max(1));
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE => {
            let event = wparam.0 as u32;
            if matches!(
                event,
                DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVNODES_CHANGED
            ) {
                unsafe {
                    let _ = KillTimer(Some(hwnd), DEVICE_CHANGE_TIMER_ID);
                    let _ = SetTimer(
                        Some(hwnd),
                        DEVICE_CHANGE_TIMER_ID,
                        DEVICE_CHANGE_DEBOUNCE_MS,
                        None,
                    );
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            if wparam.0 == DEVICE_CHANGE_TIMER_ID {
                unsafe {
                    let _ = KillTimer(Some(hwnd), DEVICE_CHANGE_TIMER_ID);
                }
                runtime.spawn_refresh_external_volumes();
                return LRESULT(0);
            }
            if wparam.0 == CLIPBOARD_DEBOUNCE_TIMER_ID {
                unsafe {
                    let _ = KillTimer(Some(hwnd), CLIPBOARD_DEBOUNCE_TIMER_ID);
                }
                runtime.handle_clipboard_update();
                return LRESULT(0);
            }
            if wparam.0 == IDLE_SUSPEND_TIMER_ID {
                unsafe {
                    let _ = KillTimer(Some(hwnd), IDLE_SUSPEND_TIMER_ID);
                }
                if !unsafe { IsWindowVisible(hwnd).as_bool() }
                    && let Some(wv) = runtime.main_webview.borrow().as_ref()
                {
                    let _ = wv.try_suspend();
                }
                let _ = runtime.agent_window.suspend_if_hidden();
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_POWERBROADCAST => {
            if wparam.0 == PBT_APMPOWERSTATUSCHANGE
                && let Ok(core) = runtime.core.try_borrow()
            {
                let engine = core.engine().clone();
                drop(core);
                engine.handle_power_status_changed();
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETTINGCHANGE => {
            let sys_dark = is_dark_mode_enabled();
            let effective_dark = runtime.core.try_borrow_mut().ok().map(|mut core| {
                core.set_dark_mode(sys_dark);
                core.effective_dark_mode()
            });
            if let Some(effective_dark) = effective_dark {
                let main_backdrop = apply_window_theme_and_corners(hwnd, effective_dark);
                runtime.main_backdrop_active.set(main_backdrop);
                if let Some(wv) = runtime.main_webview.borrow().as_ref() {
                    wv.set_transparent_background(main_backdrop);
                }
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                if let Some(fh) = runtime.floating_hwnd() {
                    apply_window_corners_and_dark_mode(fh, effective_dark);
                }
                runtime.settings_window.set_dark_mode(effective_dark);
                let settings_backdrop = runtime.settings_window.is_backdrop_active();
                let msg = if let Ok(mut core) = runtime.core.try_borrow_mut() {
                    core.set_backdrop_active(main_backdrop);
                    core.set_settings_backdrop_active(settings_backdrop);
                    Some(core.state_update_message())
                } else {
                    None
                };
                if let Some(msg) = msg {
                    runtime.send_to_ui(msg);
                }
                runtime.push_settings_snapshot();
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                runtime.quitting.set(true);
                runtime.shutdown();
                unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let is_visible = unsafe { IsWindowVisible(hwnd).as_bool() };
            let is_fg = unsafe { GetForegroundWindow() } == hwnd;
            if runtime.quitting.get() || !is_visible || !is_fg {
                runtime.quitting.set(true);
                runtime.shutdown();
                unsafe { PostQuitMessage(0) };
            } else {
                runtime.hide_panel();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
            runtime.tray.borrow_mut().remove();
            runtime.quicklook_hook.borrow_mut().uninstall();
            if let Some(mut rec) = runtime.hotkey_recorder.borrow_mut().take() {
                rec.uninstall();
            }
            if let Some(mut hk) = runtime.hotkey.borrow_mut().take() {
                hk.unregister();
            }
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn floating_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ShellRuntime;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    unsafe { Rc::increment_strong_count(ptr) };
    let runtime = unsafe { Rc::from_raw(ptr) };

    match msg {
        WM_ACTIVATE => {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                let other = HWND(lparam.0 as *mut core::ffi::c_void);
                let ime_composing = runtime
                    .core
                    .try_borrow()
                    .map(|c| c.ime_composing())
                    .unwrap_or(false);
                let fg = unsafe { GetForegroundWindow() };
                let stays_internal = runtime.is_main_or_floating_family(other)
                    || runtime.is_main_or_floating_family(fg);
                if !ime_composing && !stays_internal && !runtime.floating_showing.get() {
                    let from_explorer = runtime
                        .core
                        .try_borrow()
                        .map(|c| c.floating_preview_from_explorer())
                        .unwrap_or(false);
                    let main_visible = runtime
                        .main_hwnd()
                        .is_some_and(|mh| unsafe { IsWindowVisible(mh).as_bool() });
                    if from_explorer && !main_visible {
                        runtime.hide_floating_preview(false);
                    } else {
                        runtime.hide_panel();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let from_explorer = runtime
                .core
                .try_borrow()
                .map(|c| c.floating_preview_from_explorer())
                .unwrap_or(false);
            if !from_explorer && (wparam.0 == VK_UP.0 as usize || wparam.0 == VK_DOWN.0 as usize) {
                let delta = if wparam.0 == VK_UP.0 as usize { -1 } else { 1 };
                runtime
                    .core
                    .borrow_mut()
                    .set_settings_window_visible(runtime.settings_window.is_visible());
                let effects = runtime
                    .core
                    .borrow_mut()
                    .handle_ui_message(UiToHost::MoveSelection { delta });
                runtime.execute_effects(effects);
                return LRESULT(0);
            }
            if wparam.0 == VK_ESCAPE.0 as usize
                || (from_explorer && wparam.0 == VK_SPACE.0 as usize)
            {
                runtime.hide_floating_preview(true);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => {
            if lparam.0 != 0 {
                let suggested = unsafe { &*(lparam.0 as *const RECT) };
                let w = (suggested.right - suggested.left).max(320);
                let h = (suggested.bottom - suggested.top).max(240);
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let mut client = RECT::default();
                unsafe {
                    let _ = GetClientRect(hwnd, &mut client);
                }
                if let Some(wv) = runtime.floating_webview.borrow().as_ref() {
                    let _ = wv.resize(client.right.max(1), client.bottom.max(1));
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            if let Some(wv) = runtime.floating_webview.borrow().as_ref() {
                let _ = wv.resize(rect.right.max(1), rect.bottom.max(1));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            runtime.hide_floating_preview(true);
            LRESULT(0)
        }
        WM_APP_WEB_MESSAGE => {
            runtime.drain_inbound_messages();
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            runtime.floating_hwnd.set(0);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
