//! Read-only C transport for the same search sessions and utility RPCs used by the CLI.
use crate::{
    ContentFilter, GemmaModel, GemmaSearchSession, Hit, ImageSearchSession, LocalOpenAiConfig,
    Mode, SearchSession, verify_cached_access,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_void},
    mem::{ManuallyDrop, size_of},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct LumenSessionHandle {
    db_path: PathBuf,
    interrupt: Arc<rusqlite::InterruptHandle>,
    search: Mutex<SearchSession>,
    aux: Mutex<Option<SearchSession>>,
}

impl LumenSessionHandle {
    fn with_search_session<T>(&self, f: impl FnOnce(&mut SearchSession) -> Result<T>) -> Result<T> {
        let mut guard = self
            .search
            .lock()
            .map_err(|_| anyhow::anyhow!("session search lock poisoned"))?;
        f(&mut guard)
    }

    fn with_aux_session<T>(&self, f: impl FnOnce(&SearchSession) -> Result<T>) -> Result<T> {
        let mut aux_guard = self
            .aux
            .lock()
            .map_err(|_| anyhow::anyhow!("session aux lock poisoned"))?;
        if aux_guard.is_none()
            && let Ok(session) = SearchSession::open_with_names(&self.db_path, false)
        {
            *aux_guard = Some(session);
        }
        if let Some(aux) = aux_guard.as_ref() {
            return f(aux);
        }
        drop(aux_guard);
        let search_guard = self
            .search
            .lock()
            .map_err(|_| anyhow::anyhow!("session search lock poisoned"))?;
        f(&search_guard)
    }
}

pub struct LumenSemanticHandle {
    config: SemanticConfig,
    session: Mutex<Option<OpenedSemantic>>,
}

#[derive(Clone)]
struct SemanticConfig {
    db: PathBuf,
    gemma_home: Option<PathBuf>,
    openai: Option<LocalOpenAiConfig>,
    projector: Option<PathBuf>,
}

struct OwnedImageSession {
    session: ManuallyDrop<ImageSearchSession<'static>>,
    model: *mut GemmaModel,
}

// SAFETY: `OwnedImageSession` exclusively owns both `session` and the heap-allocated `model`
// pointer (freed only in `Drop` after `session` drops), and both underlying types are `Send`.
unsafe impl Send for OwnedImageSession {}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Send + Sync>() {}
    assert_send::<GemmaModel>();
    assert_send::<ImageSearchSession<'static>>();
    assert_send::<GemmaSearchSession>();
    assert_sync::<LumenSessionHandle>();
    assert_sync::<LumenSemanticHandle>();
    assert_sync::<crate::agent::AgentRuntime>();
    assert_sync::<LumenAgentHandle>();
};

impl OwnedImageSession {
    fn open(db: &Path, model: GemmaModel, projector: PathBuf) -> Result<Self> {
        struct ModelGuard(*mut GemmaModel);
        impl Drop for ModelGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated via `Box::into_raw` and ownership was not moved out.
                    unsafe { drop(Box::from_raw(self.0)) };
                }
            }
        }

        let mut guard = ModelGuard(Box::into_raw(Box::new(model)));
        // SAFETY: `guard.0` stays heap-pinned until `OwnedImageSession::drop` runs after `session` drops.
        let model_ref: &'static GemmaModel = unsafe { &*guard.0 };
        let session = ImageSearchSession::open(db, model_ref, projector)?;
        let model_ptr = std::mem::replace(&mut guard.0, ptr::null_mut());
        Ok(Self {
            session: ManuallyDrop::new(session),
            model: model_ptr,
        })
    }
}

impl Drop for OwnedImageSession {
    fn drop(&mut self) {
        // SAFETY: Drop the borrowing session before freeing `model` so `&GemmaModel` never dangles.
        unsafe {
            ManuallyDrop::drop(&mut self.session);
            drop(Box::from_raw(self.model));
        }
    }
}

enum OpenedSemantic {
    Gemma(Box<GemmaSearchSession>),
    Image(Box<OwnedImageSession>),
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Search,
    Validate,
    Status,
    Excerpt,
    Recent,
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    op: Option<Operation>,
    query: Option<String>,
    #[serde(default)]
    mode: Mode,
    limit: Option<usize>,
    check_access: Option<bool>,
    hits: Option<Vec<ValidationHit>>,
    include_scope: Option<bool>,
    openai_url: Option<String>,
    openai_model: Option<String>,
    path: Option<String>,
    snippet: Option<String>,
    max_chars: Option<usize>,
}

#[derive(Deserialize)]
struct RpcRequest {
    id: u64,
    op: String,
    roots: Option<Vec<PathBuf>>,
    filter: Option<ContentFilter>,
    path: Option<PathBuf>,
    openai_url: Option<String>,
    openai_model: Option<String>,
    url: Option<String>,
    query: Option<String>,
    scope_dir: Option<PathBuf>,
    files: Option<Vec<PathBuf>>,
    max_excerpts: Option<usize>,
    max_total_bytes: Option<usize>,
}

#[derive(Deserialize)]
struct SemanticConfigRequest {
    gemma_home: Option<String>,
    openai_url: Option<String>,
    openai_model: Option<String>,
    projector: Option<String>,
}

#[derive(Deserialize)]
struct SemanticSearchRequest {
    id: u64,
    query: Option<String>,
    mode: Option<String>,
    limit: Option<usize>,
    check_access: Option<bool>,
}

#[derive(Clone, Copy)]
enum SemanticMode {
    Semantic,
    Image,
}

#[derive(Deserialize)]
struct ValidationHit {
    path: String,
    kind: String,
    availability: String,
    document_stamp: Option<String>,
    matched_by: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Search { id: u64, hits: Vec<Hit> },
    Validate { id: u64, valid: Vec<bool> },
    Status { id: u64, status: serde_json::Value },
    Excerpt { id: u64, context: Option<String> },
    Rpc { id: u64, result: serde_json::Value },
}

// The caller vouches that each non-null pointer is live for the duration of the call.
unsafe fn input<'a>(ptr: *const c_char) -> Result<&'a str> {
    ensure!(!ptr.is_null(), "null string pointer");
    Ok(unsafe { CStr::from_ptr(ptr) }.to_str()?)
}

fn require_nonempty_path<'a>(ptr: *const c_char, label: &str) -> Result<&'a Path> {
    let raw = unsafe { input(ptr)? };
    ensure!(!raw.is_empty(), "{label}");
    Ok(Path::new(raw))
}

fn search_checked(
    limit: usize,
    check_access: bool,
    maximum: usize,
    search: impl FnOnce(usize) -> Result<Vec<Hit>>,
) -> Result<Vec<Hit>> {
    let requested = limit.clamp(1, maximum);
    let fetch = if check_access {
        requested.saturating_mul(4).min(100)
    } else {
        requested
    };
    let mut hits = search(fetch)?;
    if check_access {
        verify_cached_access(&mut hits);
    }
    hits.truncate(requested);
    Ok(hits)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_open(
    db: *const c_char,
    root: *const c_char,
) -> *mut LumenSessionHandle {
    unsafe { lumen_session_open_lane(db, root, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_open_lane(
    db: *const c_char,
    root: *const c_char,
    with_name_index: bool,
) -> *mut LumenSessionHandle {
    catch_unwind(|| -> Result<_> {
        let db = unsafe { input(db)? };
        ensure!(
            !db.is_empty() && (root.is_null() || !unsafe { input(root)? }.is_empty()),
            "empty path"
        );
        let session = SearchSession::open_with_names(Path::new(db), with_name_index)?;
        let interrupt = session.interrupt_handle();
        Ok(Box::into_raw(Box::new(LumenSessionHandle {
            db_path: PathBuf::from(db),
            interrupt,
            search: Mutex::new(session),
            aux: Mutex::new(None),
        })))
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(ptr::null_mut())
}

fn json_response(work: impl FnOnce(&mut Option<u64>) -> Result<Reply>) -> *mut c_char {
    let mut id = None;
    catch_unwind(AssertUnwindSafe(|| {
        let result = work(&mut id).and_then(|reply| Ok(CString::new(serde_json::to_vec(&reply)?)?));
        result.unwrap_or_else(|error| error_reply(id, &error.to_string()))
    }))
    .unwrap_or_else(|_| error_reply(id, "lumen core request panicked"))
    .into_raw()
}

fn error_reply(id: Option<u64>, error: &str) -> CString {
    let reply = match id {
        Some(id) => serde_json::json!({"id":id,"error":error}),
        None => serde_json::json!({"error":error}),
    };
    // Serialized JSON escapes NULs, including those in error messages.
    CString::new(reply.to_string()).unwrap()
}

fn parse_local_openai(
    url: Option<String>,
    model: Option<String>,
) -> Result<Option<LocalOpenAiConfig>> {
    match (url, model) {
        (Some(url), Some(model)) => Ok(Some(LocalOpenAiConfig { url, model })),
        (None, None) => Ok(None),
        _ => bail!("openai_url and openai_model must be specified together"),
    }
}

unsafe fn request(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
    op: Operation,
) -> *mut c_char {
    json_response(|id| {
        let q: Request = serde_json::from_str(unsafe { input(json)? })?;
        *id = Some(q.id);
        let handle = unsafe { handle.as_ref() }.context("null session handle")?;
        ensure!(
            q.op.is_none_or(|value| value == op),
            "request op does not match entry point"
        );
        match op {
            Operation::Search => {
                let query = q.query.context("search requires query")?;
                ensure!(
                    matches!(q.mode, Mode::Name | Mode::Text),
                    "in-process search supports name and text only"
                );
                let hits = handle.with_search_session(|session| {
                    search_checked(
                        q.limit.unwrap_or(20).clamp(1, 100),
                        q.check_access.unwrap_or(false),
                        100,
                        |fetch| session.search(&query, q.mode, fetch),
                    )
                })?;
                Ok(Reply::Search { id: q.id, hits })
            }
            Operation::Validate => {
                let hits = q.hits.context("validate requires hits")?;
                let inputs: Vec<_> = hits
                    .iter()
                    .map(|hit| {
                        (
                            hit.path.as_str(),
                            hit.kind.as_str(),
                            hit.availability.as_str(),
                            hit.document_stamp.as_deref(),
                            hit.matched_by.as_deref(),
                        )
                    })
                    .collect();
                let valid = handle.with_aux_session(|session| Ok(session.validate(&inputs)))?;
                Ok(Reply::Validate { id: q.id, valid })
            }
            Operation::Status => {
                let include_scope = q.include_scope.unwrap_or(false);
                let openai = parse_local_openai(q.openai_url, q.openai_model)?;
                let status = handle.with_aux_session(|session| match openai.as_ref() {
                    Some(cfg) => crate::diagnose::read_snapshot(&session.conn, |snapshot| {
                        let report = crate::status_with_local_openai(snapshot, cfg)?;
                        crate::attach_scope(snapshot, report, include_scope)
                    }),
                    None => session.status(include_scope),
                })?;
                Ok(Reply::Status { id: q.id, status })
            }
            Operation::Excerpt => {
                let path = q.path.context("excerpt requires path")?;
                let context = handle.with_aux_session(|session| {
                    session.excerpt(
                        &path,
                        q.query.as_deref(),
                        q.snippet.as_deref(),
                        q.max_chars.unwrap_or(1600),
                    )
                })?;
                Ok(Reply::Excerpt { id: q.id, context })
            }
            Operation::Recent => {
                let hits = handle.with_search_session(|session| {
                    search_checked(
                        q.limit.unwrap_or(5).clamp(1, 50),
                        q.check_access.unwrap_or(false),
                        50,
                        |fetch| session.recent_files(fetch),
                    )
                })?;
                Ok(Reply::Search { id: q.id, hits })
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_search_json(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
) -> *mut c_char {
    unsafe { request(handle, json, Operation::Search) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_validate_json(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
) -> *mut c_char {
    unsafe { request(handle, json, Operation::Validate) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_status_json(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
) -> *mut c_char {
    unsafe { request(handle, json, Operation::Status) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_excerpt_json(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
) -> *mut c_char {
    unsafe { request(handle, json, Operation::Excerpt) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_recent_json(
    handle: *mut LumenSessionHandle,
    json: *const c_char,
) -> *mut c_char {
    unsafe { request(handle, json, Operation::Recent) }
}

// ---------------------------------------------------------------------------
// Zero-Copy Binary Search Hot Path (No JSON, No CString per keystroke)
// ---------------------------------------------------------------------------

pub const LUMEN_BIN_MAGIC: u32 = 0x4E4D_554C; // "LUMN"
pub const LUMEN_BIN_VERSION: u16 = 1;

pub const LUMEN_BIN_OK: i32 = 0;
pub const LUMEN_BIN_ERR_BUFFER_SMALL: i32 = 1;
pub const LUMEN_BIN_ERR_INVALID_ARG: i32 = -1;
pub const LUMEN_BIN_ERR_INTERNAL: i32 = -2;
pub const LUMEN_BIN_ERR_PANIC: i32 = -3;

pub const LUMEN_MODE_NAME: u32 = 0;
pub const LUMEN_MODE_TEXT: u32 = 1;

pub const LUMEN_HIT_FLAG_HAS_SNIPPET: u32 = 1 << 0;
pub const LUMEN_HIT_FLAG_HAS_DOCUMENT_STAMP: u32 = 1 << 1;
pub const LUMEN_HIT_FLAG_HAS_PDF_PAGE: u32 = 1 << 2;
pub const LUMEN_HIT_FLAG_HAS_SCORE: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumenBinHitsHeader {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub hit_count: u32,
    pub total_bytes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LumenBinHitRecord {
    pub path_off: u32,
    pub path_len: u32,
    pub name_off: u32,
    pub name_len: u32,
    pub kind_off: u32,
    pub kind_len: u32,
    pub availability_off: u32,
    pub availability_len: u32,
    pub matched_by_off: u32,
    pub matched_by_len: u32,
    pub snippet_off: u32,
    pub snippet_len: u32,
    pub document_stamp_off: u32,
    pub document_stamp_len: u32,
    pub pdf_page: u32,
    pub flags: u32,
    pub score: f64,
}

const _: () = assert!(size_of::<LumenBinHitsHeader>() == 16);
const _: () = assert!(size_of::<LumenBinHitRecord>() == 72);

unsafe fn write_required_bytes(out_required: *mut usize, value: usize) {
    if !out_required.is_null() {
        unsafe { ptr::write_unaligned(out_required, value) };
    }
}

fn compute_bin_payload_size(hits: &[Hit]) -> Option<(usize, usize)> {
    let header_bytes = size_of::<LumenBinHitsHeader>();
    let records_bytes = hits.len().checked_mul(size_of::<LumenBinHitRecord>())?;
    let arena_start = header_bytes.checked_add(records_bytes)?;
    let mut total = arena_start;
    for hit in hits {
        total = total.checked_add(hit.path.len())?;
        total = total.checked_add(hit.name.len())?;
        total = total.checked_add(hit.kind.len())?;
        total = total.checked_add(hit.availability.len())?;
        total = total.checked_add(hit.matched_by.len())?;
        if let Some(snippet) = hit.snippet.as_deref() {
            total = total.checked_add(snippet.len())?;
        }
        if let Some(stamp) = hit.document_stamp.as_deref() {
            total = total.checked_add(stamp.len())?;
        }
    }
    if u32::try_from(hits.len()).is_err() || u32::try_from(total).is_err() {
        return None;
    }
    Some((arena_start, total))
}

unsafe fn pack_hits_into_buffer(
    hits: &[Hit],
    out_buf: *mut u8,
    out_cap: usize,
    out_required: *mut usize,
) -> i32 {
    let Some((arena_start, total_bytes)) = compute_bin_payload_size(hits) else {
        unsafe { write_required_bytes(out_required, 0) };
        return LUMEN_BIN_ERR_INTERNAL;
    };
    unsafe { write_required_bytes(out_required, total_bytes) };
    if out_buf.is_null() || out_cap < total_bytes {
        return LUMEN_BIN_ERR_BUFFER_SMALL;
    }

    let header = LumenBinHitsHeader {
        magic: LUMEN_BIN_MAGIC,
        version: LUMEN_BIN_VERSION,
        flags: 0,
        hit_count: hits.len() as u32,
        total_bytes: total_bytes as u32,
    };
    unsafe {
        ptr::write_unaligned(out_buf.cast::<LumenBinHitsHeader>(), header);
    }

    let mut str_cursor = arena_start;
    let write_str = |cursor: &mut usize, text: &str| -> (u32, u32) {
        let off = *cursor as u32;
        let len = text.len();
        if len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(text.as_ptr(), out_buf.add(*cursor), len);
            }
            *cursor += len;
        }
        (off, len as u32)
    };

    for (idx, hit) in hits.iter().enumerate() {
        let (path_off, path_len) = write_str(&mut str_cursor, &hit.path);
        let (name_off, name_len) = write_str(&mut str_cursor, &hit.name);
        let (kind_off, kind_len) = write_str(&mut str_cursor, &hit.kind);
        let (availability_off, availability_len) = write_str(&mut str_cursor, &hit.availability);
        let (matched_by_off, matched_by_len) = write_str(&mut str_cursor, &hit.matched_by);

        let mut flags = 0u32;
        let (snippet_off, snippet_len) = match hit.snippet.as_deref() {
            Some(snippet) => {
                flags |= LUMEN_HIT_FLAG_HAS_SNIPPET;
                write_str(&mut str_cursor, snippet)
            }
            None => (0, 0),
        };
        let (document_stamp_off, document_stamp_len) = match hit.document_stamp.as_deref() {
            Some(stamp) => {
                flags |= LUMEN_HIT_FLAG_HAS_DOCUMENT_STAMP;
                write_str(&mut str_cursor, stamp)
            }
            None => (0, 0),
        };
        let pdf_page = match hit.pdf_page {
            Some(page) => {
                flags |= LUMEN_HIT_FLAG_HAS_PDF_PAGE;
                page
            }
            None => 0,
        };
        let score = match hit.score {
            Some(value) => {
                flags |= LUMEN_HIT_FLAG_HAS_SCORE;
                value
            }
            None => 0.0,
        };

        let record = LumenBinHitRecord {
            path_off,
            path_len,
            name_off,
            name_len,
            kind_off,
            kind_len,
            availability_off,
            availability_len,
            matched_by_off,
            matched_by_len,
            snippet_off,
            snippet_len,
            document_stamp_off,
            document_stamp_len,
            pdf_page,
            flags,
            score,
        };
        let rec_off = size_of::<LumenBinHitsHeader>() + idx * size_of::<LumenBinHitRecord>();
        unsafe {
            ptr::write_unaligned(out_buf.add(rec_off).cast::<LumenBinHitRecord>(), record);
        }
    }
    debug_assert_eq!(str_cursor, total_bytes);
    LUMEN_BIN_OK
}

fn bin_response(out_required: *mut usize, work: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| {
        unsafe { write_required_bytes(out_required, 0) };
        LUMEN_BIN_ERR_PANIC
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_search_bin(
    handle: *mut LumenSessionHandle,
    query_ptr: *const u8,
    query_len: usize,
    mode: u32,
    limit: u32,
    check_access: bool,
    out_buf: *mut u8,
    out_cap: usize,
    out_required_bytes: *mut usize,
) -> i32 {
    bin_response(out_required_bytes, || {
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INVALID_ARG;
        };
        if query_len > isize::MAX as usize || (query_len > 0 && query_ptr.is_null()) {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INVALID_ARG;
        }
        let query_bytes = if query_len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(query_ptr, query_len) }
        };
        if query_bytes.contains(&0) {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INVALID_ARG;
        }
        let Ok(query) = std::str::from_utf8(query_bytes) else {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INVALID_ARG;
        };
        let mode = match mode {
            LUMEN_MODE_NAME => Mode::Name,
            LUMEN_MODE_TEXT => Mode::Text,
            _ => {
                unsafe { write_required_bytes(out_required_bytes, 0) };
                return LUMEN_BIN_ERR_INVALID_ARG;
            }
        };
        let requested_limit = if limit == 0 {
            20
        } else {
            (limit as usize).clamp(1, 100)
        };
        let Ok(hits) = handle.with_search_session(|session| {
            search_checked(requested_limit, check_access, 100, |fetch| {
                session.search(query, mode, fetch)
            })
        }) else {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INTERNAL;
        };
        unsafe { pack_hits_into_buffer(&hits, out_buf, out_cap, out_required_bytes) }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_recent_bin(
    handle: *mut LumenSessionHandle,
    limit: u32,
    check_access: bool,
    out_buf: *mut u8,
    out_cap: usize,
    out_required_bytes: *mut usize,
) -> i32 {
    bin_response(out_required_bytes, || {
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INVALID_ARG;
        };
        let requested_limit = if limit == 0 {
            5
        } else {
            (limit as usize).clamp(1, 50)
        };
        let Ok(hits) = handle.with_search_session(|session| {
            search_checked(requested_limit, check_access, 50, |fetch| {
                session.recent_files(fetch)
            })
        }) else {
            unsafe { write_required_bytes(out_required_bytes, 0) };
            return LUMEN_BIN_ERR_INTERNAL;
        };
        unsafe { pack_hits_into_buffer(&hits, out_buf, out_cap, out_required_bytes) }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_preview_xlsx_json(bytes: *const u8, len: usize) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| -> Option<*mut c_char> {
        if bytes.is_null() || len == 0 || (len as u64) > crate::docx::MAX_ARCHIVE {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
        let json = crate::docx::xlsx_preview_json(slice).ok()?;
        CString::new(json).ok().map(CString::into_raw)
    }))
    .ok()
    .flatten()
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_rpc_json(
    db: *const c_char,
    request_json: *const c_char,
) -> *mut c_char {
    json_response(|id| {
        let q: RpcRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        *id = Some(q.id);
        let result = match q.op.as_str() {
            "content_preview" => {
                let db = require_nonempty_path(db, "empty database path")?;
                let roots = q.roots.context("content_preview requires roots")?;
                serde_json::to_value(crate::preview_content_scope(db, roots, q.filter)?)?
            }
            "diagnose" => {
                let db = require_nonempty_path(db, "empty database path")?;
                let path = q.path.context("diagnose requires path")?;
                let diagnosis = match parse_local_openai(q.openai_url, q.openai_model)? {
                    Some(config) => crate::diagnose_local_openai(db, &path, &config)?,
                    None => crate::diagnose(db, &path),
                };
                serde_json::to_value(diagnosis)?
            }
            "openai_models" => {
                let url = q.url.context("openai_models requires url")?;
                let models = crate::local_openai::list_models_for_url(&url)?;
                serde_json::json!({ "url": url, "models": models })
            }
            "volumes" => {
                let db = require_nonempty_path(db, "empty database path")?;
                serde_json::to_value(crate::volumes(db))?
            }
            "image_status" => {
                let db = require_nonempty_path(db, "empty database path")?;
                serde_json::to_value(crate::image_status(db)?)?
            }
            "migrate_import" => {
                let path = q.path.context("migrate_import requires path")?;
                serde_json::to_value(crate::migrate::import_auto(&path)?)?
            }
            "knowledge_folders" => {
                let db = require_nonempty_path(db, "missing library path")?;
                let request = serde_json::from_str(q.query.as_deref().context("missing action")?)?;
                crate::knowledge::manage(db, request)?
            }
            "knowledge" => {
                let db = require_nonempty_path(db, "missing library path")?;
                let request = serde_json::from_str(q.query.as_deref().context("missing action")?)?;
                serde_json::to_value(crate::knowledge::run(db, request)?)?
            }
            "rag_retrieve" => {
                let conn = if db.is_null() {
                    None
                } else {
                    let db_str = unsafe { input(db)? };
                    if db_str.is_empty() {
                        None
                    } else {
                        crate::open_read(Path::new(db_str)).ok()
                    }
                };
                let rag_req = crate::rag::RagRequest {
                    query: q.query.unwrap_or_default(),
                    scope_dir: q.scope_dir,
                    files: q.files.unwrap_or_default(),
                    max_excerpts: q.max_excerpts,
                    max_total_bytes: q.max_total_bytes,
                };
                serde_json::to_value(crate::rag::retrieve(conn.as_ref(), &rag_req)?)?
            }
            other => bail!("unsupported rpc operation: {other}"),
        };
        Ok(Reply::Rpc { id: q.id, result })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_semantic_open_json(
    db: *const c_char,
    config_json: *const c_char,
) -> *mut LumenSemanticHandle {
    catch_unwind(AssertUnwindSafe(|| -> Result<_> {
        let db = require_nonempty_path(db, "empty database path")?.to_path_buf();
        let cfg: SemanticConfigRequest = serde_json::from_str(unsafe { input(config_json)? })?;
        let gemma_home = match cfg.gemma_home {
            Some(path) => {
                ensure!(!path.is_empty(), "empty gemma_home");
                Some(PathBuf::from(path))
            }
            None => None,
        };
        let projector = match cfg.projector {
            Some(path) => {
                ensure!(!path.is_empty(), "empty projector");
                Some(PathBuf::from(path))
            }
            None => None,
        };
        let openai = parse_local_openai(cfg.openai_url, cfg.openai_model)?;
        if let Some(ref openai) = openai {
            ensure!(
                !openai.url.trim().is_empty() && !openai.model.trim().is_empty(),
                "openai_url and openai_model must not be empty"
            );
            ensure!(
                projector.is_none(),
                "projector cannot be combined with local OpenAI"
            );
        }
        Ok(Box::into_raw(Box::new(LumenSemanticHandle {
            config: SemanticConfig {
                db,
                gemma_home,
                openai,
                projector,
            },
            session: Mutex::new(None),
        })))
    }))
    .ok()
    .and_then(Result::ok)
    .unwrap_or(ptr::null_mut())
}

fn open_semantic_session(config: &SemanticConfig) -> Result<OpenedSemantic> {
    if let Some(projector) = &config.projector {
        let model = GemmaModel::installed(config.gemma_home.as_deref())?;
        return Ok(OpenedSemantic::Image(Box::new(OwnedImageSession::open(
            &config.db,
            model,
            projector.clone(),
        )?)));
    }
    let session = match &config.openai {
        Some(openai) => GemmaSearchSession::open_local_openai_with_gemma_home(
            &config.db,
            openai,
            config.gemma_home.as_deref(),
        )?,
        None => {
            let model = GemmaModel::installed(config.gemma_home.as_deref())?;
            GemmaSearchSession::open(&config.db, &model)?
        }
    };
    Ok(OpenedSemantic::Gemma(Box::new(session)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_semantic_search_json(
    handle: *mut LumenSemanticHandle,
    request_json: *const c_char,
) -> *mut c_char {
    json_response(|id| {
        let q: SemanticSearchRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        *id = Some(q.id);
        let handle = unsafe { handle.as_ref() }.context("null semantic handle")?;
        let query = q.query.context("semantic search requires query")?;
        let mode = match q.mode.as_deref() {
            None | Some("semantic") => SemanticMode::Semantic,
            Some("image") => SemanticMode::Image,
            Some(other) => bail!("unsupported semantic search mode: {other}"),
        };
        let limit = q.limit.unwrap_or(20);
        let check_access = q.check_access.unwrap_or(false);
        let mut session_guard = handle
            .session
            .lock()
            .map_err(|_| anyhow::anyhow!("semantic session lock poisoned"))?;
        if session_guard.is_none() {
            *session_guard = Some(open_semantic_session(&handle.config)?);
        }
        let session = session_guard
            .as_mut()
            .expect("semantic session initialized");
        let search_result = match session {
            OpenedSemantic::Image(img) => search_checked(limit, check_access, 20, |fetch| {
                if check_access {
                    img.session.search_candidates(&query, fetch)
                } else {
                    img.session.search(&query, fetch)
                }
            }),
            OpenedSemantic::Gemma(gemma) => {
                let maximum = match mode {
                    SemanticMode::Image => 20,
                    SemanticMode::Semantic => 100,
                };
                search_checked(limit, check_access, maximum, |fetch| match mode {
                    SemanticMode::Image => gemma.search_images(&query, fetch),
                    SemanticMode::Semantic => gemma.search(&query, fetch),
                })
            }
        };
        match search_result {
            Ok(hits) => Ok(Reply::Search { id: q.id, hits }),
            Err(error) => {
                // Only tear down the warm semantic handle when a persistent local child
                // worker process has fatally terminated. Transient HTTP/network/SQLite/query
                // errors preserve the warm QuantizedMatrixCache and session state.
                if should_reset_semantic_session(&handle.config, &error) {
                    *session_guard = None;
                }
                Err(error)
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_semantic_trim_idle(
    handle: *mut LumenSemanticHandle,
    max_idle_secs: u64,
) -> i32 {
    if handle.is_null() {
        return 0;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            return 0;
        };
        let Ok(mut session_guard) = handle.session.lock() else {
            return -1;
        };
        let Some(session) = session_guard.as_mut() else {
            return 0;
        };
        let ttl = if max_idle_secs == 0 {
            crate::platform::idle_matrix_ttl()
        } else {
            std::time::Duration::from_secs(max_idle_secs)
        };
        let evicted = match session {
            OpenedSemantic::Gemma(gemma) => gemma.evict_idle(ttl),
            OpenedSemantic::Image(img) => img.session.evict_idle(ttl),
        };
        i32::from(evicted)
    }));
    result.unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_interrupt(handle: *mut LumenSessionHandle) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(handle) = unsafe { handle.as_ref() } {
                handle.interrupt.interrupt();
            }
        }));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_session_close(handle: *mut LumenSessionHandle) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(handle) })));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_semantic_close(handle: *mut LumenSemanticHandle) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(handle) })));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_string_free(string: *mut c_char) {
    if !string.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { CString::from_raw(string) })
        }));
    }
}

fn should_reset_semantic_session(config: &SemanticConfig, error: &anyhow::Error) -> bool {
    // Local OpenAI sessions reconnect cleanly via LoopbackHttpPool on every request,
    // so transient HTTP/5xx/socket/timeout errors must preserve the warm QuantizedMatrixCache.
    if config.openai.is_some() {
        return false;
    }
    for cause in error.chain() {
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io_err.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof
            )
        {
            return true;
        }
        let msg = cause.to_string().to_ascii_lowercase();
        if msg.contains("broken pipe")
            || msg.contains("unexpected eof")
            || msg.contains("worker exited")
            || msg.contains("runtime exited")
            || msg.contains("process exited")
            || msg.contains("helper exited")
            || msg.contains("child exited")
            || msg.contains("closed stdout")
            || msg.contains("closed stdin")
        {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Shared Domain & Preview Crate C FFI Bridges (macOS Thin-Shell Consumption)
// ---------------------------------------------------------------------------

fn stateless_json_response(work: impl FnOnce() -> Result<serde_json::Value>) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let result = work().and_then(|value| {
            Ok(CString::new(serde_json::to_vec(
                &serde_json::json!({ "result": value }),
            )?)?)
        });
        result.unwrap_or_else(|err| error_reply(None, &err.to_string()))
    }))
    .unwrap_or_else(|_| error_reply(None, "lumen core request panicked"))
    .into_raw()
}

fn utc_local_date_time_now() -> lumen_domain::snippets::LocalDateTime {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (mp + if mp < 10 { 3 } else { -9 }) as u32;
    let year = (y + if month <= 2 { 1 } else { 0 }) as i32;
    lumen_domain::snippets::LocalDateTime {
        year,
        month,
        day,
        hour,
        minute,
    }
}

#[derive(Deserialize)]
struct DomainCalcRequest {
    query: String,
    rates: Option<lumen_domain::calc::CurrencyRateSnapshot>,
    options: Option<lumen_domain::calc::CalcOptions>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_calc_json(request_json: *const c_char) -> *mut c_char {
    stateless_json_response(|| {
        let req: DomainCalcRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        let rates = req
            .rates
            .unwrap_or_else(lumen_domain::calc::CurrencyRateSnapshot::fallback);
        let options = req.options.unwrap_or_default();
        let evaluated = lumen_domain::calc::evaluate_with_options(&req.query, &rates, &options);
        Ok(serde_json::to_value(evaluated)?)
    })
}

#[derive(Deserialize)]
struct DomainSnippetExpandRequest {
    template: String,
    clipboard: Option<String>,
    now: Option<lumen_domain::snippets::LocalDateTime>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_snippet_expand_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let req: DomainSnippetExpandRequest =
            serde_json::from_str(unsafe { input(request_json)? })?;
        let now = req.now.unwrap_or_else(utc_local_date_time_now);
        let has_variables = lumen_domain::snippets::contains_template_variables(&req.template);
        let expanded =
            lumen_domain::snippets::expand_template(&req.template, req.clipboard.as_deref(), now);
        Ok(serde_json::json!({
            "expanded": expanded,
            "has_variables": has_variables,
        }))
    })
}

#[derive(Deserialize)]
struct DomainWindowLayoutRequest {
    op: Option<String>,
    query: Option<String>,
    displays: Option<Vec<lumen_domain::window_layout::DisplayInfo>>,
    command: Option<lumen_domain::window_layout::WindowCommand>,
    current: Option<lumen_domain::window_layout::Rect>,
    previous: Option<lumen_domain::window_layout::Rect>,
    window_count: Option<usize>,
    display_index: Option<usize>,
    ratio: Option<String>,
    weights: Option<Vec<u32>>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_window_layout_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let req: DomainWindowLayoutRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        let op = req.op.as_deref().unwrap_or_else(|| {
            if req.window_count.is_some() {
                "auto_tile"
            } else if req.current.is_some() {
                "placement"
            } else {
                "parse_command"
            }
        });
        match op {
            "parse_command" => {
                let query = req.query.context("parse_command requires query")?;
                let command = lumen_domain::window_layout::parse_window_command(&query);
                Ok(serde_json::json!({ "command": command }))
            }
            "placement" => {
                let displays = req.displays.context("placement requires displays")?;
                let current = req.current.context("placement requires current rect")?;
                let command = match (req.command, req.query.as_deref()) {
                    (Some(cmd), _) => cmd,
                    (None, Some(query)) => lumen_domain::window_layout::parse_window_command(query)
                        .context("unrecognized window command query")?,
                    (None, None) => bail!("placement requires command or query"),
                };
                let planner = lumen_domain::window_layout::WindowLayoutPlanner::new(displays);
                let rect = planner.placement(&command, current, req.previous);
                Ok(serde_json::json!({ "rect": rect }))
            }
            "auto_tile" => {
                let displays = req.displays.context("auto_tile requires displays")?;
                let window_count = req
                    .window_count
                    .context("auto_tile requires window_count")?;
                let display_index = req.display_index.unwrap_or(0);
                let parsed_ratio = match (req.ratio.as_deref(), req.weights) {
                    (Some(raw), _) => Some(
                        lumen_domain::window_layout::WindowSplitRatio::parse(raw)
                            .context("invalid split ratio string")?,
                    ),
                    (None, Some(weights)) => Some(
                        lumen_domain::window_layout::WindowSplitRatio::new(weights)
                            .context("invalid split ratio weights")?,
                    ),
                    (None, None) => None,
                };
                let planner = lumen_domain::window_layout::WindowLayoutPlanner::new(displays);
                let layout =
                    planner.auto_tile_layout(window_count, display_index, parsed_ratio.as_ref());
                let cells = layout
                    .as_ref()
                    .map(lumen_domain::window_layout::AutoTileLayout::cells)
                    .unwrap_or_default();
                Ok(serde_json::json!({
                    "layout": layout,
                    "cells": cells,
                }))
            }
            other => bail!("unsupported window layout op: {other}"),
        }
    })
}

#[derive(Deserialize)]
struct DomainKeybindingsRequest {
    op: String,
    platform: lumen_domain::keybindings::Platform,
    #[serde(default)]
    overrides: lumen_domain::keybindings::KeybindingOverrides,
    global_hotkey: Option<String>,
    action_id: Option<String>,
    chord: Option<String>,
    #[serde(default)]
    conflict_mode: lumen_domain::keybindings::ConflictMode,
    candidate_global: Option<String>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_keybindings_json(request_json: *const c_char) -> *mut c_char {
    stateless_json_response(|| {
        let req: DomainKeybindingsRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        let global_chord = lumen_domain::keybindings::parse_global_hotkey_for_conflict(
            req.global_hotkey.as_deref(),
        );
        match req.op.as_str() {
            "resolve" => {
                let cleaned = lumen_domain::keybindings::normalize_overrides(
                    req.platform,
                    &req.overrides,
                    global_chord,
                );
                let resolved =
                    lumen_domain::keybindings::resolve_all(req.platform, &cleaned, global_chord);
                Ok(serde_json::json!({
                    "overrides": cleaned,
                    "resolved": resolved,
                }))
            }
            "set" => {
                let action_id = req.action_id.as_deref().context("set requires action_id")?;
                match lumen_domain::keybindings::apply_keybinding_change(
                    req.platform,
                    &req.overrides,
                    action_id,
                    req.chord.as_deref(),
                    global_chord,
                    req.conflict_mode,
                ) {
                    Ok(applied) => Ok(serde_json::json!({
                        "ok": true,
                        "overrides": applied.overrides,
                        "resolved": applied.resolved,
                    })),
                    Err(issue) => Ok(serde_json::json!({
                        "ok": false,
                        "issue": issue,
                    })),
                }
            }
            "reset_one" => {
                let action_id = req
                    .action_id
                    .as_deref()
                    .context("reset_one requires action_id")?;
                match lumen_domain::keybindings::reset_single_keybinding(
                    req.platform,
                    &req.overrides,
                    action_id,
                    global_chord,
                    req.conflict_mode,
                ) {
                    Ok(applied) => Ok(serde_json::json!({
                        "ok": true,
                        "overrides": applied.overrides,
                        "resolved": applied.resolved,
                    })),
                    Err(issue) => Ok(serde_json::json!({
                        "ok": false,
                        "issue": issue,
                    })),
                }
            }
            "check_global_conflict" => {
                let candidate = req
                    .candidate_global
                    .as_deref()
                    .and_then(lumen_domain::keybindings::KeyChord::parse);
                let conflict_action = candidate.and_then(|chord| {
                    lumen_domain::keybindings::find_panel_conflict_for_global(
                        req.platform,
                        &req.overrides,
                        chord,
                    )
                });
                Ok(serde_json::json!({
                    "conflict_action_id": conflict_action.map(|a| a.as_str()),
                }))
            }
            other => bail!("unsupported keybindings op: {other}"),
        }
    })
}

#[derive(Deserialize)]
struct DomainSettingsCatalogRequest {
    op: String,
    platform: lumen_domain::keybindings::Platform,
    #[serde(default)]
    query: String,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_settings_catalog_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let req: DomainSettingsCatalogRequest =
            serde_json::from_str(unsafe { input(request_json)? })?;
        match req.op.as_str() {
            "snapshot" => Ok(serde_json::to_value(
                lumen_domain::settings_catalog::snapshot_for_platform(req.platform),
            )?),
            "search" => Ok(serde_json::json!({
                "items": lumen_domain::settings_catalog::search_entries(req.platform, &req.query),
            })),
            other => bail!("unsupported settings catalog op: {other}"),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_format_diagnostics_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let mut report: lumen_domain::diagnostics::DiagnosticsReport =
            serde_json::from_str(unsafe { input(request_json)? })?;
        if report
            .gemma_stderr_tail
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            report.gemma_stderr_tail = crate::gemma::last_runtime_stderr_excerpt();
        }
        let rendered = lumen_domain::diagnostics::render_diagnostics_report(&report);
        let bytes = rendered.len();
        Ok(serde_json::json!({
            "report": rendered,
            "bytes": bytes,
        }))
    })
}

pub type LumenP256VerifyCallback =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut c_void) -> bool;

#[derive(Deserialize)]
struct DomainUpdateVerifyRequest {
    envelope: serde_json::Value,
    state: lumen_domain::update_envelope::AntiRollbackState,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_domain_update_verify_json(
    request_json: *const c_char,
    verify_cb: Option<LumenP256VerifyCallback>,
    verify_ctx: *mut c_void,
) -> *mut c_char {
    stateless_json_response(|| {
        let cb = verify_cb.context("p256 signature verifier callback is required")?;
        let req: DomainUpdateVerifyRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        let envelope_bytes = match &req.envelope {
            serde_json::Value::String(raw) => raw.as_bytes().to_vec(),
            other => serde_json::to_vec(other)?,
        };
        let decision = lumen_domain::update_envelope::verify_and_evaluate_envelope(
            &envelope_bytes,
            &req.state,
            |payload, sig| {
                let valid = unsafe {
                    cb(
                        payload.as_ptr(),
                        payload.len(),
                        sig.as_ptr(),
                        sig.len(),
                        verify_ctx,
                    )
                };
                ensure!(valid, "host P-256 signature verification rejected envelope");
                Ok(())
            },
        )?;
        Ok(serde_json::to_value(decision)?)
    })
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct FuseLexicalLanesRequest {
    #[serde(default)]
    name_hits: Vec<lumen_domain::search_fusion::LexicalKeyInput>,
    #[serde(default)]
    text_hits: Vec<lumen_domain::search_fusion::LexicalKeyInput>,
    #[serde(default = "default_true")]
    include_weak_paths: bool,
    limit: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_fuse_lexical_lanes_json(request_json: *const c_char) -> *mut c_char {
    stateless_json_response(|| {
        let req: FuseLexicalLanesRequest = serde_json::from_str(unsafe { input(request_json)? })?;
        let options = lumen_domain::search_fusion::LexicalFusionOptions::new(
            req.include_weak_paths,
            req.limit,
        );
        let fused = lumen_domain::search_fusion::fuse_lexical_order(
            &req.name_hits,
            &req.text_hits,
            options,
        );
        Ok(serde_json::to_value(fused)?)
    })
}

#[derive(Deserialize)]
struct PreviewMarkdownHtmlRequest {
    markdown: String,
    #[serde(default)]
    image_map: HashMap<String, String>,
    #[serde(default)]
    include_ast: bool,
}

fn is_safe_inline_data_image_uri(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("data:image/png;base64,")
        || lower.starts_with("data:image/jpeg;base64,")
        || lower.starts_with("data:image/jpg;base64,")
        || lower.starts_with("data:image/gif;base64,")
        || lower.starts_with("data:image/webp;base64,")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_preview_markdown_html_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let req: PreviewMarkdownHtmlRequest =
            serde_json::from_str(unsafe { input(request_json)? })?;
        let mut parser = lumen_preview::MarkdownParser::new();
        let doc = parser.parse(&req.markdown);
        let html = lumen_preview::MarkdownParser::render_document_html(&doc, |raw_url, _alt| {
            let trimmed = raw_url.trim();
            if let Some(mapped) = req.image_map.get(trimmed) {
                return match mapped.as_str() {
                    "blocked_cloud" => lumen_preview::ResolvedImageSource::BlockedCloud,
                    "invalid" | "" => lumen_preview::ResolvedImageSource::Invalid,
                    local => lumen_preview::ResolvedImageSource::Local(local.to_owned()),
                };
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                lumen_preview::ResolvedImageSource::Remote(trimmed.to_owned())
            } else if is_safe_inline_data_image_uri(trimmed) || lower.starts_with("lumen-local://")
            {
                lumen_preview::ResolvedImageSource::Local(trimmed.to_owned())
            } else {
                lumen_preview::ResolvedImageSource::Invalid
            }
        });
        let mut out = serde_json::json!({
            "html": html,
            "truncated": doc.truncated,
        });
        if req.include_ast {
            out["blocks"] = serde_json::to_value(&doc.blocks)?;
        }
        Ok(out)
    })
}

#[derive(Deserialize)]
struct PreviewSanitizeHtmlRequest {
    html: String,
    mode: Option<String>,
    #[serde(default)]
    allow_classes: bool,
    csp: Option<String>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_preview_sanitize_html_json(
    request_json: *const c_char,
) -> *mut c_char {
    stateless_json_response(|| {
        let req: PreviewSanitizeHtmlRequest =
            serde_json::from_str(unsafe { input(request_json)? })?;
        ensure!(
            req.html.len() <= lumen_preview::MAX_HTML_BYTES,
            "HTML input exceeded {} byte limit",
            lumen_preview::MAX_HTML_BYTES
        );
        let sanitized = match req.mode.as_deref().unwrap_or("fragment") {
            "fragment" => lumen_preview::HTMLSanitizer::sanitize(
                &req.html,
                req.allow_classes,
                |_src, _alt| None,
            ),
            "standalone_csp" => lumen_preview::inject_strict_offline_csp(
                &req.html,
                req.csp
                    .as_deref()
                    .unwrap_or(lumen_preview::DEFAULT_OFFLINE_CSP),
            ),
            other => bail!("unsupported sanitize mode: {other}"),
        };
        Ok(serde_json::json!({ "html": sanitized }))
    })
}

// ---------------------------------------------------------------------------
// Embedded Rust Pi-style Personal Agent C FFI
// ---------------------------------------------------------------------------

// `AgentRuntime` is internally synchronized (`Send + Sync`, all methods take `&self`),
// so no outer `Mutex` is needed and slow sync RPCs never block concurrent cancel/approve calls.
pub struct LumenAgentHandle(crate::agent::AgentRuntime);

pub type LumenAgentEventCallback = unsafe extern "C" fn(*const c_char, *mut c_void);
pub type LumenHttpChunkSink = unsafe extern "C" fn(*const u8, usize, *mut c_void) -> bool;
pub type LumenCancelCheck = unsafe extern "C" fn(*mut c_void) -> bool;
pub type LumenHttpPostStreamCallback = unsafe extern "C" fn(
    *const c_char,
    LumenHttpChunkSink,
    *mut c_void,
    LumenCancelCheck,
    *mut c_void,
    *mut c_char,
    usize,
    *mut c_void,
) -> i32;

#[derive(Clone, Copy)]
struct SendVoidPtr(*mut c_void);
unsafe impl Send for SendVoidPtr {}
unsafe impl Sync for SendVoidPtr {}

struct FfiHttpTransport {
    cb: LumenHttpPostStreamCallback,
    ctx: SendVoidPtr,
}

struct ChunkSinkState<'a> {
    on_chunk: &'a mut dyn FnMut(&[u8]) -> Result<bool>,
    err: Option<anyhow::Error>,
}

unsafe extern "C" fn ffi_chunk_sink_trampoline(
    bytes: *const u8,
    len: usize,
    sink_ctx: *mut c_void,
) -> bool {
    if sink_ctx.is_null() {
        return false;
    }
    let state = unsafe { &mut *sink_ctx.cast::<ChunkSinkState<'_>>() };
    if bytes.is_null() || len == 0 {
        return true;
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
    match (state.on_chunk)(slice) {
        Ok(keep_going) => keep_going,
        Err(err) => {
            state.err = Some(err);
            false
        }
    }
}

unsafe extern "C" fn ffi_cancel_check_trampoline(cancel_ctx: *mut c_void) -> bool {
    if cancel_ctx.is_null() {
        return false;
    }
    let flag = unsafe { &*cancel_ctx.cast::<AtomicBool>() };
    flag.load(Ordering::Acquire)
}

impl crate::agent::provider::HttpTransport for FfiHttpTransport {
    fn post_stream(
        &self,
        req: &crate::agent::provider::HttpStreamRequest,
        cancel: &AtomicBool,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<bool>,
    ) -> Result<crate::agent::provider::HttpStreamOutcome> {
        let body_utf8 = String::from_utf8_lossy(&req.body);
        let req_json = serde_json::json!({
            "url": req.url,
            "headers": req.headers,
            "body": body_utf8,
            "timeout_secs": req.timeout_secs,
        })
        .to_string();
        let c_req = CString::new(req_json).context("FFI HTTP request JSON contains NUL")?;
        let mut sink_state = ChunkSinkState {
            on_chunk,
            err: None,
        };
        let mut err_buf = [0u8; 512];
        let status = unsafe {
            (self.cb)(
                c_req.as_ptr(),
                ffi_chunk_sink_trampoline,
                (&mut sink_state as *mut ChunkSinkState<'_>).cast(),
                ffi_cancel_check_trampoline,
                (cancel as *const AtomicBool).cast_mut().cast(),
                err_buf.as_mut_ptr().cast(),
                err_buf.len(),
                self.ctx.0,
            )
        };
        if let Some(err) = sink_state.err {
            return Err(err);
        }
        if status < 0 {
            let nul_pos = err_buf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(err_buf.len());
            let msg = String::from_utf8_lossy(&err_buf[..nul_pos])
                .trim()
                .to_owned();
            bail!(
                "{}",
                if msg.is_empty() {
                    format!("host HTTPS transport failed (code {status})")
                } else {
                    msg
                }
            );
        }
        Ok(crate::agent::provider::HttpStreamOutcome {
            status: status as u16,
            content_type: None,
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_open(
    agent_db_path: *const c_char,
    index_db_path: *const c_char,
    agent_home_dir: *const c_char,
    scripts_dir: *const c_char,
    http_cb: Option<LumenHttpPostStreamCallback>,
    http_ctx: *mut c_void,
) -> *mut LumenAgentHandle {
    catch_unwind(AssertUnwindSafe(|| -> Result<_> {
        let db = if agent_db_path.is_null() {
            crate::agent::default_agent_db()
        } else {
            let s = unsafe { input(agent_db_path)? };
            if s.is_empty() {
                crate::agent::default_agent_db()
            } else {
                PathBuf::from(s)
            }
        };
        let home = if agent_home_dir.is_null() {
            crate::agent::default_agent_home()
        } else {
            let s = unsafe { input(agent_home_dir)? };
            if s.is_empty() {
                crate::agent::default_agent_home()
            } else {
                PathBuf::from(s)
            }
        };
        let index_db = if index_db_path.is_null() {
            None
        } else {
            let s = unsafe { input(index_db_path)? };
            (!s.is_empty()).then(|| PathBuf::from(s))
        };
        let scripts = if scripts_dir.is_null() {
            None
        } else {
            let s = unsafe { input(scripts_dir)? };
            (!s.is_empty()).then(|| PathBuf::from(s))
        };
        let remote_transport: Option<Arc<dyn crate::agent::provider::HttpTransport>> =
            http_cb.map(|cb| {
                Arc::new(FfiHttpTransport {
                    cb,
                    ctx: SendVoidPtr(http_ctx),
                }) as Arc<dyn crate::agent::provider::HttpTransport>
            });
        let runtime = crate::agent::AgentRuntime::open(crate::agent::AgentRuntimeConfig {
            agent_db_path: db,
            index_db_path: index_db,
            agent_home_dir: home,
            scripts_dir: scripts,
            remote_transport,
        })?;
        Ok(Box::into_raw(Box::new(LumenAgentHandle(runtime))))
    }))
    .ok()
    .and_then(Result::ok)
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_rpc_json(
    handle: *mut LumenAgentHandle,
    request_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let result = (|| -> Result<CString> {
            let agent = &unsafe { handle.as_ref() }.context("null agent handle")?.0;
            let raw = unsafe { input(request_json)? };
            let val = agent.handle_rpc_json(raw)?;
            Ok(CString::new(serde_json::to_vec(
                &serde_json::json!({ "result": val }),
            )?)?)
        })();
        result.unwrap_or_else(|err| error_reply(None, &err.to_string()))
    }))
    .unwrap_or_else(|_| error_reply(None, "lumen agent RPC panicked"))
    .into_raw()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_start_run_json(
    handle: *mut LumenAgentHandle,
    request_json: *const c_char,
    event_cb: Option<LumenAgentEventCallback>,
    event_ctx: *mut c_void,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let result = (|| -> Result<CString> {
            let agent = &unsafe { handle.as_ref() }.context("null agent handle")?.0;
            let raw = unsafe { input(request_json)? };
            let req: crate::agent::types::RunRequest =
                serde_json::from_str(raw).context("invalid agent RunRequest JSON")?;
            let cb_ctx = SendVoidPtr(event_ctx);
            let run_id = agent.start_run(req, move |event| {
                let ctx = cb_ctx;
                if let Some(cb) = event_cb
                    && let Ok(serialized) = serde_json::to_string(&event)
                    && let Ok(c_str) = CString::new(serialized)
                {
                    unsafe { cb(c_str.as_ptr(), ctx.0) };
                }
            })?;
            Ok(CString::new(
                serde_json::json!({ "run_id": run_id }).to_string(),
            )?)
        })();
        result.unwrap_or_else(|err| error_reply(None, &err.to_string()))
    }))
    .unwrap_or_else(|_| error_reply(None, "lumen agent start_run panicked"))
    .into_raw()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_approve_json(
    handle: *mut LumenAgentHandle,
    request_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let result = (|| -> Result<CString> {
            let agent = &unsafe { handle.as_ref() }.context("null agent handle")?.0;
            let raw = unsafe { input(request_json)? };
            let sub: crate::agent::types::ApprovalSubmission =
                serde_json::from_str(raw).context("invalid ApprovalSubmission JSON")?;
            let accepted = agent.submit_approval(&sub);
            Ok(CString::new(
                serde_json::json!({ "accepted": accepted }).to_string(),
            )?)
        })();
        result.unwrap_or_else(|err| error_reply(None, &err.to_string()))
    }))
    .unwrap_or_else(|_| error_reply(None, "lumen agent approve panicked"))
    .into_raw()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_cancel_run(
    handle: *mut LumenAgentHandle,
    run_id: *const c_char,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(agent) = (unsafe { handle.as_ref() }).map(|h| &h.0) else {
            return false;
        };
        let Ok(rid) = (unsafe { input(run_id) }) else {
            return false;
        };
        agent.cancel_run(rid)
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lumen_agent_close(handle: *mut LumenAgentHandle) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(handle) });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(name: &str) -> Self {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let base =
                fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
            for _ in 0..64 {
                let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let candidate = base.join(format!("lumen-ffi-{name}-{}-{seq}", std::process::id()));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Self(candidate),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => {
                        panic!(
                            "failed to create temp fixture {}: {err}",
                            candidate.display()
                        )
                    }
                }
            }
            panic!("failed to allocate unique temp fixture directory");
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct MockOpenAiServer {
        url: String,
        stop: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl MockOpenAiServer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = stop.clone();
            let thread = thread::spawn(move || {
                while !stop_flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).unwrap();
                            let mut reader = BufReader::new(&mut stream);
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                                continue;
                            }
                            let mut content_len = 0usize;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                let trimmed = line.trim_end_matches(['\r', '\n']);
                                if trimmed.is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = trimmed.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("content-length")
                                {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                            let mut body = vec![0_u8; content_len];
                            if content_len > 0 {
                                let _ = reader.read_exact(&mut body);
                            }
                            let _ = reader;
                            let payload = if req_line.starts_with("GET ")
                                && req_line.contains("/models")
                            {
                                json!({"data":[{"id":"qwen3"},{"id":"bge-m3"}]}).to_string()
                            } else {
                                let req: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
                                let inputs = req["input"]
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_else(|| vec![req["input"].clone()]);
                                let data: Vec<_> = inputs
                                    .iter()
                                    .enumerate()
                                    .map(|(i, value)| {
                                        let text = value.as_str().unwrap_or("");
                                        let mut v = vec![0.0_f32; 16];
                                        if text.contains("primary") {
                                            v[0] = 1.0;
                                        } else if text.contains("secondary")
                                            || text.contains("solar")
                                        {
                                            v[0] = 0.8;
                                            v[1] = 0.6;
                                        } else {
                                            v[2] = 1.0;
                                        }
                                        json!({"index": i, "embedding": v})
                                    })
                                    .collect();
                                json!({"data": data}).to_string()
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                                payload.len(),
                                payload
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                url: format!("http://127.0.0.1:{port}/v1"),
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for MockOpenAiServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn reply(ptr: *mut c_char) -> Value {
        assert!(!ptr.is_null());
        let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes().to_vec();
        unsafe { lumen_string_free(ptr) };
        serde_json::from_slice(&bytes).unwrap()
    }

    fn cstr(value: &str) -> CString {
        CString::new(value).unwrap()
    }

    fn cjson(value: &Value) -> CString {
        CString::new(value.to_string()).unwrap()
    }

    #[test]
    fn null_and_invalid_inputs_are_rejected() {
        unsafe {
            let null = ptr::null();
            let no_handle = ptr::null_mut();
            let invalid = [0xffu8, 0];
            let invalid = invalid.as_ptr().cast();
            assert!(lumen_session_open(null, null).is_null());
            assert!(lumen_session_open(invalid, null).is_null());
            assert!(lumen_session_open(c"index.sqlite".as_ptr(), invalid).is_null());
            assert!(lumen_session_open(c"".as_ptr(), null).is_null());
            for request in [
                lumen_session_search_json,
                lumen_session_validate_json,
                lumen_session_status_json,
                lumen_session_excerpt_json,
            ] {
                for json in [null, invalid, c"{broken".as_ptr()] {
                    let response = reply(request(no_handle, json));
                    assert!(response["error"].is_string());
                    assert!(response.get("id").is_none());
                }
                assert_eq!(
                    reply(request(no_handle, c"{\"id\":7}".as_ptr())),
                    json!({"id":7,"error":"null session handle"})
                );
            }
            lumen_session_close(no_handle);
            lumen_string_free(ptr::null_mut());
        }
    }

    #[test]
    fn request_panics_become_owned_error_replies() {
        assert_eq!(
            reply(json_response(|id| {
                *id = Some(9);
                panic!("failure in search core");
            })),
            json!({"id":9,"error":"lumen core request panicked"})
        );
    }

    #[test]
    fn bin_response_panics_return_err_panic() {
        let mut required = 42usize;
        let code = bin_response(&mut required, || {
            panic!("binary hot-path panic");
        });
        assert_eq!(code, LUMEN_BIN_ERR_PANIC);
        assert_eq!(required, 0);
    }

    #[test]
    fn serve_json_contract_across_repeated_sessions() {
        let fixture = Fixture::new("session");
        let root = fixture.0.join("corpus");
        let db = fixture.0.join("index.sqlite");
        let c_db = CString::new(db.to_str().unwrap()).unwrap();
        let c_root = CString::new(root.to_str().unwrap()).unwrap();
        assert!(unsafe { lumen_session_open(c_db.as_ptr(), c_root.as_ptr()) }.is_null());
        fs::create_dir(&root).unwrap();
        let long_prefix: String = (0..18).map(|i| format!("Intro line {i}.\n")).collect();
        let long_suffix: String = (0..18).map(|i| format!("Tail line {i}.\n")).collect();
        fs::write(
            root.join("match-a.txt"),
            format!("{long_prefix}Middle target line with the fixture needle here.\n{long_suffix}"),
        )
        .unwrap();
        fs::write(root.join("match-b.txt"), "the fixture needle").unwrap();
        let missing_doc = root.join("outside.txt");
        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root],
                documents: true,
                ..crate::Scope::default()
            },
        )
        .unwrap();
        let mut serve = SearchSession::open(&db).unwrap();
        let names = serve.search("match", Mode::Name, 20).unwrap();
        let text = serve.search("needle", Mode::Text, 20).unwrap();
        assert_eq!(names.len(), 2);
        assert_eq!(text.len(), 2);
        let match_a = &text.iter().find(|h| h.name == "match-a.txt").unwrap().path;
        let match_b = &text.iter().find(|h| h.name == "match-b.txt").unwrap().path;
        let excerpt_hit = CString::new(
            json!({"id":13,"op":"excerpt","path":match_b,"query":"needle","max_chars":400})
                .to_string(),
        )
        .unwrap();
        let excerpt_window_hit = CString::new(
            json!({"id":17,"op":"excerpt","path":match_a,"query":"needle","max_chars":400})
                .to_string(),
        )
        .unwrap();
        let excerpt_miss = CString::new(
            json!({"id":14,"op":"excerpt","path":missing_doc,"query":"needle"}).to_string(),
        )
        .unwrap();
        let excerpt_bad = cr#"{"id":15,"op":"search"}"#;
        let excerpt_empty = cr#"{"id":16}"#;
        fs::remove_file(&names[0].path).unwrap();
        let validation =
            CString::new(json!({"id":4,"op":"validate","hits":names}).to_string()).unwrap();
        let name_query = cr#"{"id":1,"query":"match"}"#;
        let text_query = cr#"{"id":2,"query":"needle","mode":"text"}"#;
        let checked = cr#"{"id":3,"query":"match","limit":1,"check_access":true}"#;
        let semantic = cr#"{"id":5,"query":"match","mode":"semantic"}"#;
        let searches = [
            (name_query, json!({"id":1,"hits":names})),
            (text_query, json!({"id":2,"hits":text})),
            (checked, json!({"id":3,"hits":[names[1]]})),
            (
                cr#"{"id":6}"#,
                json!({"id":6,"error":"search requires query"}),
            ),
        ];
        let validations = [
            (validation.as_c_str(), json!({"id":4,"valid":[false,true]})),
            (
                cr#"{"id":7}"#,
                json!({"id":7,"error":"validate requires hits"}),
            ),
        ];
        let reader = crate::open_read(&db).unwrap();
        let expected_status = crate::status(&reader).unwrap();
        let expected_status_with_scope = crate::status_with_scope(&reader, true).unwrap();
        assert!(expected_status.get("scope").is_none());
        assert!(expected_status_with_scope.get("scope").is_some());
        drop(reader);
        let status_checks = [
            (cr#"{"id":8}"#, json!({"id":8,"status":expected_status})),
            (
                cr#"{"id":9,"op":"status","include_scope":false}"#,
                json!({"id":9,"status":expected_status}),
            ),
            (
                cr#"{"id":10,"include_scope":true}"#,
                json!({"id":10,"status":expected_status_with_scope}),
            ),
            (
                cr#"{"id":11,"op":"status","include_scope":true}"#,
                json!({"id":11,"status":expected_status_with_scope}),
            ),
            (
                cr#"{"id":12,"op":"search"}"#,
                json!({"id":12,"error":"request op does not match entry point"}),
            ),
        ];
        for root in [ptr::null(), c_root.as_ptr()].into_iter().cycle().take(32) {
            unsafe {
                let handle = lumen_session_open(c_db.as_ptr(), root);
                assert!(!handle.is_null());
                for (request, expected) in &searches {
                    assert_eq!(
                        &reply(lumen_session_search_json(handle, request.as_ptr())),
                        expected
                    );
                }
                for (request, expected) in &validations {
                    assert_eq!(
                        &reply(lumen_session_validate_json(handle, request.as_ptr())),
                        expected
                    );
                }
                for (request, expected) in &status_checks {
                    assert_eq!(
                        &reply(lumen_session_status_json(handle, request.as_ptr())),
                        expected
                    );
                }
                assert_eq!(
                    reply(lumen_session_excerpt_json(handle, excerpt_hit.as_ptr())),
                    json!({"id":13,"context":"the fixture needle"})
                );
                let windowed = reply(lumen_session_excerpt_json(
                    handle,
                    excerpt_window_hit.as_ptr(),
                ));
                assert_eq!(windowed["id"], json!(17));
                let context = windowed["context"].as_str().unwrap();
                assert!(context.contains("Middle target line with the fixture needle here."));
                assert!(context.contains("Intro line") && context.contains("Tail line"));
                assert_eq!(
                    reply(lumen_session_excerpt_json(handle, excerpt_miss.as_ptr())),
                    json!({"id":14,"context":null})
                );
                assert_eq!(
                    reply(lumen_session_excerpt_json(handle, excerpt_bad.as_ptr())),
                    json!({"id":15,"error":"request op does not match entry point"})
                );
                assert_eq!(
                    reply(lumen_session_excerpt_json(handle, excerpt_empty.as_ptr())),
                    json!({"id":16,"error":"excerpt requires path"})
                );
                assert!(
                    reply(lumen_session_search_json(handle, semantic.as_ptr()))["error"]
                        .is_string()
                );
                lumen_session_close(handle);
            }
        }
        unsafe {
            let text_handle = lumen_session_open_lane(c_db.as_ptr(), c_root.as_ptr(), false);
            assert!(!text_handle.is_null());
            assert_eq!(
                reply(lumen_session_search_json(text_handle, text_query.as_ptr())),
                json!({"id":2,"hits":text})
            );
            assert_eq!(
                reply(lumen_session_validate_json(
                    text_handle,
                    validation.as_ptr()
                )),
                json!({"id":4,"valid":[false,true]})
            );
            assert_eq!(
                reply(lumen_session_status_json(
                    text_handle,
                    cr#"{"id":20}"#.as_ptr()
                )),
                json!({"id":20,"status":expected_status})
            );
            assert_eq!(
                reply(lumen_session_excerpt_json(
                    text_handle,
                    excerpt_hit.as_ptr()
                )),
                json!({"id":13,"context":"the fixture needle"})
            );
            lumen_session_close(text_handle);
        }
    }

    #[test]
    fn preview_xlsx_ffi_null_bounds_and_roundtrip() {
        use std::io::{Cursor, Write};
        use zip::{CompressionMethod, write::SimpleFileOptions};

        unsafe {
            assert!(lumen_preview_xlsx_json(ptr::null(), 0).is_null());
            assert!(lumen_preview_xlsx_json(ptr::null(), 32).is_null());
            let dummy = [1u8, 2, 3, 4];
            assert!(lumen_preview_xlsx_json(dummy.as_ptr(), 0).is_null());
            assert!(
                lumen_preview_xlsx_json(dummy.as_ptr(), (crate::docx::MAX_ARCHIVE as usize) + 1)
                    .is_null()
            );
            assert!(lumen_preview_xlsx_json(dummy.as_ptr(), dummy.len()).is_null());
        }

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, content) in [
                (
                    "xl/workbook.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?>
                       <workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
                                 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
                         <sheets>
                           <sheet name="概览" sheetId="1" r:id="rId1"/>
                           <sheet name="季度预算" sheetId="2" r:id="rId2"/>
                         </sheets>
                       </workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    r#"<?xml version="1.0" encoding="UTF-8"?>
                       <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                         <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
                         <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet2.xml"/>
                       </Relationships>"#,
                ),
                (
                    "xl/worksheets/sheet1.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?>
                       <worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                         <sheetData>
                           <row r="1">
                             <c r="A1" t="inlineStr"><is><t>项目</t></is></c>
                             <c r="C1"><v>42</v></c>
                           </row>
                         </sheetData>
                       </worksheet>"#,
                ),
                (
                    "xl/worksheets/sheet2.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?>
                       <worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                         <sheetData>
                           <row r="1">
                             <c r="A1" t="b"><v>1</v></c>
                           </row>
                         </sheetData>
                       </worksheet>"#,
                ),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let xlsx_bytes = cursor.into_inner();
        let decoded =
            reply(unsafe { lumen_preview_xlsx_json(xlsx_bytes.as_ptr(), xlsx_bytes.len()) });
        assert_eq!(
            decoded,
            json!({
                "sheets": [
                    {
                        "name": "概览",
                        "rows": [["项目", "", "42"]],
                        "truncated": false
                    },
                    {
                        "name": "季度预算",
                        "rows": [["TRUE"]],
                        "truncated": false
                    }
                ]
            })
        );
    }

    #[test]
    fn rpc_and_semantic_null_and_invalid_inputs_are_rejected() {
        let fixture = Fixture::new("invalid-rpc-semantic");
        let db = fixture.0.join("index.sqlite");
        let c_db = cstr(db.to_str().unwrap());
        let invalid = [0xffu8, 0];
        let invalid_ptr = invalid.as_ptr().cast();
        let null = ptr::null();

        unsafe {
            for json in [null, invalid_ptr, c"{broken".as_ptr()] {
                let response = reply(lumen_rpc_json(c_db.as_ptr(), json));
                assert!(response["error"].is_string());
                assert!(response.get("id").is_none());
            }
            assert_eq!(
                reply(lumen_rpc_json(
                    null,
                    cjson(&json!({"id":1,"op":"volumes"})).as_ptr()
                )),
                json!({"id":1,"error":"null string pointer"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    c"".as_ptr(),
                    cjson(&json!({"id":2,"op":"image_status"})).as_ptr()
                )),
                json!({"id":2,"error":"empty database path"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    c_db.as_ptr(),
                    cjson(&json!({"id":3,"op":"bogus"})).as_ptr()
                )),
                json!({"id":3,"error":"unsupported rpc operation: bogus"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    c_db.as_ptr(),
                    cjson(&json!({"id":4,"op":"content_preview"})).as_ptr()
                )),
                json!({"id":4,"error":"content_preview requires roots"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    c_db.as_ptr(),
                    cjson(&json!({"id":5,"op":"diagnose"})).as_ptr()
                )),
                json!({"id":5,"error":"diagnose requires path"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    c_db.as_ptr(),
                    cjson(&json!({
                        "id":6,
                        "op":"diagnose",
                        "path":"/tmp/x",
                        "openai_url":"http://127.0.0.1:1/v1"
                    }))
                    .as_ptr()
                )),
                json!({"id":6,"error":"openai_url and openai_model must be specified together"})
            );
            assert_eq!(
                reply(lumen_rpc_json(
                    null,
                    cjson(&json!({"id":7,"op":"openai_models"})).as_ptr()
                )),
                json!({"id":7,"error":"openai_models requires url"})
            );
            let non_loopback = reply(lumen_rpc_json(
                null,
                cjson(&json!({"id":8,"op":"openai_models","url":"https://api.example.com/v1"}))
                    .as_ptr(),
            ));
            assert_eq!(non_loopback["id"], json!(8));
            assert!(non_loopback["error"].is_string());

            for bad_cfg in [
                null,
                invalid_ptr,
                c"{broken".as_ptr(),
                cjson(&json!({"gemma_home":""})).as_ptr(),
                cjson(&json!({"projector":""})).as_ptr(),
                cjson(&json!({"openai_url":"http://127.0.0.1:8000/v1"})).as_ptr(),
                cjson(&json!({"openai_model":"qwen3"})).as_ptr(),
                cjson(&json!({"openai_url":" ","openai_model":"qwen3"})).as_ptr(),
                cjson(&json!({
                    "openai_url":"http://127.0.0.1:8000/v1",
                    "openai_model":"qwen3",
                    "projector":"/tmp/mmproj.gguf"
                }))
                .as_ptr(),
            ] {
                assert!(lumen_semantic_open_json(c_db.as_ptr(), bad_cfg).is_null());
            }
            assert!(lumen_semantic_open_json(null, cr"{}".as_ptr()).is_null());
            assert!(lumen_semantic_open_json(c"".as_ptr(), cr"{}".as_ptr()).is_null());
            assert!(lumen_semantic_open_json(invalid_ptr, cr"{}".as_ptr()).is_null());

            for bad_req in [null, invalid_ptr, c"{broken".as_ptr()] {
                let response = reply(lumen_semantic_search_json(ptr::null_mut(), bad_req));
                assert!(response["error"].is_string());
                assert!(response.get("id").is_none());
            }
            assert_eq!(
                reply(lumen_semantic_search_json(
                    ptr::null_mut(),
                    cjson(&json!({"id":9,"query":"solar"})).as_ptr()
                )),
                json!({"id":9,"error":"null semantic handle"})
            );

            let handle = lumen_semantic_open_json(c_db.as_ptr(), cr"{}".as_ptr());
            assert!(!handle.is_null());
            assert_eq!(
                reply(lumen_semantic_search_json(
                    handle,
                    cjson(&json!({"id":10})).as_ptr()
                )),
                json!({"id":10,"error":"semantic search requires query"})
            );
            assert_eq!(
                reply(lumen_semantic_search_json(
                    handle,
                    cjson(&json!({"id":11,"query":"solar","mode":"name"})).as_ptr()
                )),
                json!({"id":11,"error":"unsupported semantic search mode: name"})
            );
            lumen_semantic_close(handle);
            lumen_semantic_close(ptr::null_mut());
        }
    }

    #[test]
    fn rpc_ops_and_local_openai_status_match_core_contracts() {
        let fixture = Fixture::new("rpc-contracts");
        let root = fixture.0.join("corpus");
        let docs = root.join("docs");
        let src = root.join("src");
        let notes = root.join("notes");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&notes).unwrap();
        fs::write(docs.join("a.pdf"), b"%PDF-1.4\n").unwrap();
        fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
        let note_path = notes.join("solar.txt");
        fs::write(&note_path, "primary solar energy briefing").unwrap();

        let db = fixture.0.join("index.sqlite");
        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root.clone()],
                documents: true,
                content_roots: Some(vec![root.clone()]),
                ..crate::Scope::default()
            },
        )
        .unwrap();
        crate::index_content(&db, 16).unwrap();

        let server = MockOpenAiServer::start();
        let cfg = LocalOpenAiConfig {
            url: server.url.clone(),
            model: "bge-m3".into(),
        };
        let batch = crate::embed_local_openai_batch(&db, &cfg, 16).unwrap();
        assert_eq!(batch.new_embeddings, 1);

        let c_db = cstr(db.to_str().unwrap());
        unsafe {
            let session = lumen_session_open(c_db.as_ptr(), ptr::null());
            assert!(!session.is_null());

            let conn = crate::open_read(&db).unwrap();
            let mut expected_no_scope = crate::status_with_local_openai(&conn, &cfg).unwrap();
            let scope = crate::saved_index_scope(&conn).unwrap().unwrap();
            let mut expected_with_scope = expected_no_scope.clone();
            expected_with_scope["scope"] = json!({
                "roots": scope.roots,
                "allow": scope.allow,
                "deny": scope.deny,
                "documents": scope.documents,
                "content_roots": scope.content_roots,
                "content_filter": scope.content_filter,
            });
            drop(conn);

            assert_eq!(
                reply(lumen_session_status_json(
                    session,
                    cjson(&json!({
                        "id": 1,
                        "include_scope": false,
                        "openai_url": server.url,
                        "openai_model": "bge-m3"
                    }))
                    .as_ptr()
                )),
                json!({"id": 1, "status": expected_no_scope})
            );
            assert_eq!(
                reply(lumen_session_status_json(
                    session,
                    cjson(&json!({
                        "id": 2,
                        "include_scope": true,
                        "openai_url": server.url,
                        "openai_model": "bge-m3"
                    }))
                    .as_ptr()
                )),
                json!({"id": 2, "status": expected_with_scope})
            );
            // Ignore empty keys unused by local status test to avoid lint warnings.
            let _ = expected_no_scope.take();
            assert_eq!(
                reply(lumen_session_status_json(
                    session,
                    cjson(&json!({"id": 3, "openai_url": server.url})).as_ptr()
                )),
                json!({"id": 3, "error": "openai_url and openai_model must be specified together"})
            );
            lumen_session_close(session);

            // 1. content_preview (default + enable_code + deny_folders)
            let preview_default = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({"id": 10, "op": "content_preview", "roots": [root]})).as_ptr(),
            ));
            assert_eq!(
                preview_default,
                json!({
                    "id": 10,
                    "result": crate::preview_content_scope(&db, vec![root.clone()], None).unwrap()
                })
            );
            let code_filter = ContentFilter {
                enable_code: true,
                ..Default::default()
            };
            let preview_code = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({
                    "id": 11,
                    "op": "content_preview",
                    "roots": [root],
                    "filter": code_filter
                }))
                .as_ptr(),
            ));
            assert_eq!(preview_code["id"], json!(11));
            assert_eq!(preview_code["result"]["by_category"]["code"], json!(1));

            // 2. diagnose (default Gemma + Local OpenAI + non-loopback rejection)
            let diag_gemma = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({"id": 12, "op": "diagnose", "path": note_path})).as_ptr(),
            ));
            assert_eq!(
                diag_gemma,
                json!({"id": 12, "result": crate::diagnose(&db, &note_path)})
            );
            let diag_openai = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({
                    "id": 13,
                    "op": "diagnose",
                    "path": note_path,
                    "openai_url": server.url,
                    "openai_model": "bge-m3"
                }))
                .as_ptr(),
            ));
            assert_eq!(
                diag_openai,
                json!({
                    "id": 13,
                    "result": crate::diagnose_local_openai(&db, &note_path, &cfg).unwrap()
                })
            );
            let diag_bad_url = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({
                    "id": 14,
                    "op": "diagnose",
                    "path": note_path,
                    "openai_url": "https://api.example.com/v1",
                    "openai_model": "bge-m3"
                }))
                .as_ptr(),
            ));
            assert_eq!(diag_bad_url["id"], json!(14));
            assert!(diag_bad_url["error"].is_string());

            // 3. openai_models (NULL db + non-NULL db)
            for (req_id, db_ptr) in [(15, ptr::null()), (16, c_db.as_ptr())] {
                let models_reply = reply(lumen_rpc_json(
                    db_ptr,
                    cjson(&json!({"id": req_id, "op": "openai_models", "url": server.url}))
                        .as_ptr(),
                ));
                assert_eq!(
                    models_reply,
                    json!({
                        "id": req_id,
                        "result": {
                            "url": server.url,
                            "models": ["bge-m3", "qwen3"]
                        }
                    })
                );
            }

            // 4. volumes
            let volumes_reply = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({"id": 17, "op": "volumes"})).as_ptr(),
            ));
            assert_eq!(
                volumes_reply,
                json!({"id": 17, "result": crate::volumes(&db)})
            );

            // 5. image_status
            let image_reply = reply(lumen_rpc_json(
                c_db.as_ptr(),
                cjson(&json!({"id": 18, "op": "image_status"})).as_ptr(),
            ));
            assert_eq!(
                image_reply,
                json!({"id": 18, "result": crate::image_status(&db).unwrap()})
            );

            // 6. rag_retrieve (selected local file over NULL db)
            let rag_file = root.join("rag-ffi-note.txt");
            fs::write(&rag_file, "Release checklist: verify 8GB low-RAM profile.").unwrap();
            let rag_reply = reply(lumen_rpc_json(
                ptr::null(),
                cjson(&json!({
                    "id": 19,
                    "op": "rag_retrieve",
                    "query": "8GB low-RAM profile",
                    "files": [rag_file]
                }))
                .as_ptr(),
            ));
            assert_eq!(rag_reply["id"], 19);
            assert_eq!(
                rag_reply["result"]["citations"].as_array().unwrap().len(),
                1
            );
            assert_eq!(
                rag_reply["result"]["citations"][0]["name"],
                "rag-ffi-note.txt"
            );
            assert!(
                rag_reply["result"]["prompt_context"]
                    .as_str()
                    .unwrap()
                    .contains("[1] rag-ffi-note.txt")
            );
        }
    }

    #[test]
    fn semantic_handle_lazy_open_search_checked_and_error_lifecycle() {
        let fixture = Fixture::new("semantic-handle");
        let missing_db = fixture.0.join("missing.sqlite");
        let c_missing_db = cstr(missing_db.to_str().unwrap());

        unsafe {
            // Lazy Unopened handle succeeds at open time even for missing DB / unreachable endpoint,
            // then returns structured JSON diagnostics on first search.
            let missing_handle = lumen_semantic_open_json(
                c_missing_db.as_ptr(),
                cjson(&json!({
                    "openai_url": "http://127.0.0.1:1/v1",
                    "openai_model": "bge-m3"
                }))
                .as_ptr(),
            );
            assert!(!missing_handle.is_null());
            let missing_err = reply(lumen_semantic_search_json(
                missing_handle,
                cjson(&json!({"id": 1, "query": "primary solar", "mode": "semantic"})).as_ptr(),
            ));
            assert_eq!(missing_err["id"], json!(1));
            assert!(missing_err["error"].is_string());
            lumen_semantic_close(missing_handle);

            let missing_img_handle = lumen_semantic_open_json(
                c_missing_db.as_ptr(),
                cjson(&json!({
                    "gemma_home": fixture.0.join("gemma-home"),
                    "projector": fixture.0.join("mmproj.gguf")
                }))
                .as_ptr(),
            );
            assert!(!missing_img_handle.is_null());
            let img_open_err = reply(lumen_semantic_search_json(
                missing_img_handle,
                cjson(&json!({"id": 2, "query": "ocean sunset", "mode": "image"})).as_ptr(),
            ));
            assert_eq!(img_open_err["id"], json!(2));
            assert!(img_open_err["error"].is_string());
            lumen_semantic_close(missing_img_handle);
        }

        // Real corpus + mock OpenAI server exercising ranking and search_checked over-fetch + truncation.
        let root = fixture.0.join("corpus");
        fs::create_dir(&root).unwrap();
        let top_file = root.join("solar-primary.txt");
        let second_file = root.join("solar-secondary.txt");
        let third_file = root.join("lunar-other.txt");
        fs::write(&top_file, "primary renewable forecast").unwrap();
        fs::write(&second_file, "secondary renewable forecast").unwrap();
        fs::write(&third_file, "lunar mission log").unwrap();

        let db = fixture.0.join("index.sqlite");
        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root.clone()],
                documents: true,
                content_roots: Some(vec![root]),
                ..crate::Scope::default()
            },
        )
        .unwrap();
        crate::index_content(&db, 16).unwrap();

        let server = MockOpenAiServer::start();
        let cfg = LocalOpenAiConfig {
            url: server.url.clone(),
            model: "bge-m3".into(),
        };
        assert_eq!(
            crate::embed_local_openai_batch(&db, &cfg, 16)
                .unwrap()
                .new_embeddings,
            3
        );

        let c_db = cstr(db.to_str().unwrap());
        unsafe {
            let handle = lumen_semantic_open_json(
                c_db.as_ptr(),
                cjson(&json!({
                    "gemma_home": fixture.0.join("absent-gemma"),
                    "openai_url": server.url,
                    "openai_model": "bge-m3"
                }))
                .as_ptr(),
            );
            assert!(!handle.is_null());

            // Unchecked search ranks solar-primary.txt #1.
            let unchecked = reply(lumen_semantic_search_json(
                handle,
                cjson(&json!({
                    "id": 20,
                    "query": "primary report",
                    "mode": "semantic",
                    "limit": 1,
                    "check_access": false
                }))
                .as_ptr(),
            ));
            assert_eq!(unchecked["id"], json!(20));
            let unchecked_hits = unchecked["hits"].as_array().unwrap();
            assert_eq!(unchecked_hits.len(), 1);
            assert_eq!(unchecked_hits[0]["name"], json!("solar-primary.txt"));

            // Delete #1 from disk; check_access=true must over-fetch (4 * limit = 4),
            // drop the deleted #1 hit, and surface solar-secondary.txt within limit=1.
            fs::remove_file(&top_file).unwrap();
            let checked = reply(lumen_semantic_search_json(
                handle,
                cjson(&json!({
                    "id": 21,
                    "query": "primary report",
                    "mode": "semantic",
                    "limit": 1,
                    "check_access": true
                }))
                .as_ptr(),
            ));
            assert_eq!(checked["id"], json!(21));
            let checked_hits = checked["hits"].as_array().unwrap();
            assert_eq!(checked_hits.len(), 1);
            assert_eq!(checked_hits[0]["name"], json!("solar-secondary.txt"));

            // Image mode on Local OpenAI session without projector degrades to empty hits cleanly.
            let no_img = reply(lumen_semantic_search_json(
                handle,
                cjson(&json!({
                    "id": 22,
                    "query": "primary report",
                    "mode": "image",
                    "limit": 5,
                    "check_access": true
                }))
                .as_ptr(),
            ));
            assert_eq!(no_img, json!({"id": 22, "hits": []}));
            lumen_semantic_close(handle);

            // ImageSearchSession handle opens lazily and returns [] when DB has 0 image vectors.
            let img_handle = lumen_semantic_open_json(
                c_db.as_ptr(),
                cjson(&json!({
                    "gemma_home": fixture.0.join("absent-gemma"),
                    "projector": fixture.0.join("absent-mmproj.gguf")
                }))
                .as_ptr(),
            );
            assert!(!img_handle.is_null());
            let img_empty = reply(lumen_semantic_search_json(
                img_handle,
                cjson(&json!({
                    "id": 23,
                    "query": "ocean sunset",
                    "mode": "image",
                    "limit": 50,
                    "check_access": true
                }))
                .as_ptr(),
            ));
            assert_eq!(img_empty, json!({"id": 23, "hits": []}));
            lumen_semantic_close(img_handle);
        }
    }

    #[test]
    fn agent_ffi_lifecycle_and_http_callback() {
        use std::sync::mpsc;

        unsafe extern "C" fn mock_https_cb(
            req_json: *const c_char,
            sink: LumenHttpChunkSink,
            sink_ctx: *mut c_void,
            is_cancelled: LumenCancelCheck,
            cancel_ctx: *mut c_void,
            _err_buf: *mut c_char,
            _err_buf_len: usize,
            _ctx: *mut c_void,
        ) -> i32 {
            let raw = unsafe { CStr::from_ptr(req_json) }.to_str().unwrap();
            let req: Value = serde_json::from_str(raw).unwrap();
            assert!(
                req["url"]
                    .as_str()
                    .unwrap()
                    .starts_with("https://mock.test/")
            );
            assert!(!unsafe { is_cancelled(cancel_ctx) });
            let sse = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hello via HTTPS FFI\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            // Single chunk includes `data: [DONE]`, so sink returns false to signal clean stream end.
            let keep_going = unsafe { sink(sse.as_ptr(), sse.len(), sink_ctx) };
            assert!(!keep_going);
            200
        }

        unsafe extern "C" fn event_cb(event_json: *const c_char, ctx: *mut c_void) {
            let tx = unsafe { &*ctx.cast::<mpsc::Sender<Value>>() };
            let raw = unsafe { CStr::from_ptr(event_json) }.to_str().unwrap();
            let val: Value = serde_json::from_str(raw).unwrap();
            let _ = tx.send(val);
        }

        let fixture = Fixture::new("agent-ffi");
        let agent_db = cstr(&fixture.0.join("agent/agent.db").to_string_lossy());
        let agent_home = cstr(&fixture.0.join("agent").to_string_lossy());
        unsafe {
            let handle = lumen_agent_open(
                agent_db.as_ptr(),
                ptr::null(),
                agent_home.as_ptr(),
                ptr::null(),
                Some(mock_https_cb),
                ptr::null_mut(),
            );
            assert!(!handle.is_null());

            let listed = reply(lumen_agent_rpc_json(
                handle,
                cjson(&json!({"op": "list_sessions"})).as_ptr(),
            ));
            assert_eq!(listed["result"]["sessions"], json!([]));

            let (tx, rx) = mpsc::channel::<Value>();
            let tx_box = Box::into_raw(Box::new(tx));
            let started = reply(lumen_agent_start_run_json(
                handle,
                cjson(&json!({
                    "prompt": "Hi HTTPS",
                    "mode": "workspace_agent",
                    "provider": {
                        "id": "https-test",
                        "name": "HTTPS",
                        "base_url": "https://mock.test/v1",
                        "model": "gpt-test",
                        "api_key": "sk-test"
                    }
                }))
                .as_ptr(),
                Some(event_cb),
                tx_box.cast(),
            ));
            let run_id = started["run_id"].as_str().unwrap().to_owned();
            assert!(!run_id.is_empty());

            let final_answer = loop {
                let ev = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                if ev["type"] == "turn_done" {
                    break ev["answer"].as_str().unwrap().to_owned();
                }
            };
            assert_eq!(final_answer, "Hello via HTTPS FFI");

            let after = reply(lumen_agent_rpc_json(
                handle,
                cjson(&json!({"op": "list_sessions"})).as_ptr(),
            ));
            assert_eq!(after["result"]["sessions"].as_array().unwrap().len(), 1);

            lumen_agent_close(handle);
            drop(Box::from_raw(tx_box));
        }
    }

    #[test]
    fn search_checked_clamps_limit_even_when_check_access_is_false() {
        let mut seen_fetch = Vec::new();
        let mk_hit = |i: usize| Hit {
            path: format!("/tmp/file-{i}.txt"),
            name: format!("file-{i}.txt"),
            kind: "file".into(),
            availability: "local".into(),
            matched_by: "semantic_candidate".into(),
            snippet: None,
            document_stamp: None,
            pdf_page: None,
            score: Some(0.9),
        };

        // limit = 0 with check_access = false must clamp up to 1.
        let low = search_checked(0, false, 20, |fetch| {
            seen_fetch.push(fetch);
            Ok((0..fetch + 5).map(mk_hit).collect())
        })
        .unwrap();
        assert_eq!(seen_fetch[0], 1);
        assert_eq!(low.len(), 1);

        // limit = 9999 with check_access = false must clamp down to `maximum` (20).
        let high = search_checked(9999, false, 20, |fetch| {
            seen_fetch.push(fetch);
            Ok((0..fetch + 5).map(mk_hit).collect())
        })
        .unwrap();
        assert_eq!(seen_fetch[1], 20);
        assert_eq!(high.len(), 20);
    }

    #[test]
    fn semantic_and_agent_handles_serialize_concurrent_ffi_calls_safely() {
        let fixture = Fixture::new("concurrent-handles");
        let root = fixture.0.join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("primary.txt"), "primary solar energy document").unwrap();
        let db = fixture.0.join("index.sqlite");
        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root.clone()],
                documents: true,
                content_roots: Some(vec![root]),
                ..crate::Scope::default()
            },
        )
        .unwrap();
        crate::index_content(&db, 16).unwrap();

        let server = MockOpenAiServer::start();
        let openai = LocalOpenAiConfig {
            url: server.url.clone(),
            model: "bge-m3".into(),
        };
        crate::embed_local_openai_batch(&db, &openai, 16).unwrap();

        let c_db = cstr(&db.to_string_lossy());
        let sem_cfg = cjson(&json!({
            "openai_url": server.url,
            "openai_model": "bge-m3"
        }));
        let sem_handle = unsafe { lumen_semantic_open_json(c_db.as_ptr(), sem_cfg.as_ptr()) };
        assert!(!sem_handle.is_null());

        let sem_ptr = sem_handle as usize;
        let mut sem_threads = Vec::new();
        for t in 0..4usize {
            sem_threads.push(thread::spawn(move || {
                let h = sem_ptr as *mut LumenSemanticHandle;
                for i in 0..4usize {
                    let req = cjson(&json!({
                        "id": (t * 10 + i) as u64,
                        "query": "primary",
                        "mode": "semantic",
                        "limit": 999,
                        "check_access": false
                    }));
                    let res = unsafe { reply(lumen_semantic_search_json(h, req.as_ptr())) };
                    assert!(res["hits"].is_array(), "unexpected semantic reply: {res}");
                    let trim = unsafe { lumen_semantic_trim_idle(h, 3600) };
                    assert!(trim == 0 || trim == 1);
                }
            }));
        }
        for th in sem_threads {
            th.join().unwrap();
        }
        unsafe { lumen_semantic_close(sem_handle) };

        let agent_db = cstr(&fixture.0.join("agent/agent.db").to_string_lossy());
        let agent_home = cstr(&fixture.0.join("agent").to_string_lossy());
        let agent_handle = unsafe {
            lumen_agent_open(
                agent_db.as_ptr(),
                ptr::null(),
                agent_home.as_ptr(),
                ptr::null(),
                None,
                ptr::null_mut(),
            )
        };
        assert!(!agent_handle.is_null());
        let agent_ptr = agent_handle as usize;
        let mut agent_threads = Vec::new();
        for t in 0..4usize {
            agent_threads.push(thread::spawn(move || {
                let h = agent_ptr as *mut LumenAgentHandle;
                for i in 0..5usize {
                    let req = cjson(&json!({
                        "op": "create_session",
                        "title": format!("thread-{t}-{i}")
                    }));
                    let res = unsafe { reply(lumen_agent_rpc_json(h, req.as_ptr())) };
                    assert!(res["result"]["session"]["id"].is_string(), "{res}");
                    let cancel_id = cstr("nonexistent-run");
                    assert!(!unsafe { lumen_agent_cancel_run(h, cancel_id.as_ptr()) });
                }
            }));
        }
        for th in agent_threads {
            th.join().unwrap();
        }
        let listed = unsafe {
            reply(lumen_agent_rpc_json(
                agent_handle,
                cjson(&json!({"op": "list_sessions", "limit": 50})).as_ptr(),
            ))
        };
        assert_eq!(listed["result"]["sessions"].as_array().unwrap().len(), 20);
        unsafe { lumen_agent_close(agent_handle) };
    }

    #[test]
    fn fuse_lexical_lanes_ffi_orders_strong_body_weak_and_merges_evidence() {
        let mut name_hits = vec![json!({"key": "/root/青松月报清单.txt", "is_weak_path": false})];
        for i in 0..70 {
            name_hits.push(json!({
                "key": format!("/root/青松月报/file_{i:02}.txt"),
                "is_weak_path": true
            }));
        }
        let text_hits = vec![
            json!({"key": "/root/青松月报清单.txt", "is_weak_path": false}),
            json!({"key": "/root/会议纪要.md", "is_weak_path": false}),
        ];

        let req = cjson(&json!({
            "name_hits": name_hits,
            "text_hits": text_hits,
            "include_weak_paths": true,
            "limit": 24
        }));
        let res = unsafe { reply(lumen_fuse_lexical_lanes_json(req.as_ptr())) };
        let items = res["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 24);
        assert_eq!(res["result"]["strong_count"], json!(2));
        // Strong name stays #0 and records merged_text_index = 0.
        assert_eq!(
            items[0],
            json!({"source": "name", "index": 0, "merged_text_index": 0})
        );
        // Body hit ranks #1 ahead of weak path filler (#2..#23).
        assert_eq!(items[1], json!({"source": "text", "index": 1}));
        assert_eq!(items[2], json!({"source": "name", "index": 1}));

        // Provisional mode hides weak path filler.
        let provisional = cjson(&json!({
            "name_hits": name_hits,
            "text_hits": [],
            "include_weak_paths": false,
            "limit": 24
        }));
        let prov_res = unsafe { reply(lumen_fuse_lexical_lanes_json(provisional.as_ptr())) };
        assert_eq!(
            prov_res["result"]["items"],
            json!([{"source": "name", "index": 0}])
        );
        assert_eq!(prov_res["result"]["strong_count"], json!(1));

        // Null pointer returns structured error JSON safely.
        let null_err = unsafe { reply(lumen_fuse_lexical_lanes_json(ptr::null())) };
        assert!(null_err["error"].is_string());
    }

    #[test]
    fn lumen_session_interrupt_is_null_safe_and_lock_free() {
        // NULL handle is a no-op.
        unsafe { lumen_session_interrupt(ptr::null_mut()) };

        let fixture = Fixture::new("ffi-interrupt");
        let root = fixture.0.join("files");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.txt"), "alpha beta gamma needle").unwrap();
        let db = fixture.0.join("index.db");
        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root.clone()],
                documents: true,
                content_roots: Some(vec![root]),
                ..crate::Scope::default()
            },
        )
        .unwrap();
        crate::index_content(&db, 16).unwrap();

        let db_c = CString::new(db.to_str().unwrap()).unwrap();
        let handle = unsafe { lumen_session_open_lane(db_c.as_ptr(), ptr::null(), false) };
        assert!(!handle.is_null());

        // Calling interrupt outside an active query is a harmless no-op and does not
        // poison subsequent searches.
        unsafe { lumen_session_interrupt(handle) };
        let req = cjson(&json!({"id": 1, "op": "search", "query": "needle", "mode": "text"}));
        let res = unsafe { reply(lumen_session_search_json(handle, req.as_ptr())) };
        assert_eq!(res["hits"].as_array().unwrap().len(), 1);

        unsafe { lumen_session_close(handle) };
    }

    #[test]
    fn lumen_domain_keybindings_json_resolves_swaps_and_checks_global_conflicts() {
        let req_resolve = cjson(&json!({
            "op": "resolve",
            "platform": "macos",
            "overrides": {}
        }));
        let res = unsafe { reply(lumen_domain_keybindings_json(req_resolve.as_ptr())) };
        let resolved = res["result"]["resolved"].as_array().unwrap();
        assert!(
            resolved
                .iter()
                .any(|r| r["action_id"] == "panel.toggle_inline_preview"
                    && r["current_label"] == "⌘Y")
        );
        assert!(
            !resolved
                .iter()
                .any(|r| r["action_id"] == "panel.run_as_admin")
        );

        // Conflict rejects first, then swap exchanges copy_path and copy_name.
        let req_conflict = cjson(&json!({
            "op": "set",
            "platform": "macos",
            "overrides": {},
            "action_id": "panel.copy_path",
            "chord": "Cmd+Shift+C",
            "conflict_mode": "reject"
        }));
        let conflict_res = unsafe { reply(lumen_domain_keybindings_json(req_conflict.as_ptr())) };
        assert_eq!(conflict_res["result"]["ok"], json!(false));
        assert_eq!(
            conflict_res["result"]["issue"]["code"],
            json!("conflicts_with_action")
        );
        assert_eq!(
            conflict_res["result"]["issue"]["existing_action_id"],
            json!("panel.copy_name")
        );

        let req_swap = cjson(&json!({
            "op": "set",
            "platform": "macos",
            "overrides": {},
            "action_id": "panel.copy_path",
            "chord": "Cmd+Shift+C",
            "conflict_mode": "swap"
        }));
        let swap_res = unsafe { reply(lumen_domain_keybindings_json(req_swap.as_ptr())) };
        assert_eq!(swap_res["result"]["ok"], json!(true));
        assert_eq!(
            swap_res["result"]["overrides"]["panel.copy_path"],
            json!("Shift+Cmd+C")
        );
        assert_eq!(
            swap_res["result"]["overrides"]["panel.copy_name"],
            json!("Alt+Cmd+C")
        );

        // Global conflict check catches Cmd+, by default.
        let req_global = cjson(&json!({
            "op": "check_global_conflict",
            "platform": "macos",
            "overrides": {},
            "candidate_global": "⌘,"
        }));
        let global_res = unsafe { reply(lumen_domain_keybindings_json(req_global.as_ptr())) };
        assert_eq!(
            global_res["result"]["conflict_action_id"],
            json!("panel.open_settings")
        );
    }

    #[test]
    fn lumen_domain_settings_catalog_json_returns_snapshot_and_searches() {
        let req_snap = cjson(&json!({
            "op": "snapshot",
            "platform": "macos"
        }));
        let snap_res = unsafe { reply(lumen_domain_settings_catalog_json(req_snap.as_ptr())) };
        let items = snap_res["result"]["items"].as_array().unwrap();
        let help = snap_res["result"]["help"].as_array().unwrap();
        assert!(items.len() >= 15);
        assert!(help.len() >= 12);
        assert!(
            items
                .iter()
                .any(|i| i["id"] == json!("general.permissions"))
        );
        assert!(
            !items
                .iter()
                .any(|i| i["id"] == json!("index.mft_acceleration"))
        );

        let req_search = cjson(&json!({
            "op": "search",
            "platform": "windows",
            "query": "mft"
        }));
        let search_res = unsafe { reply(lumen_domain_settings_catalog_json(req_search.as_ptr())) };
        let hits = search_res["result"]["items"].as_array().unwrap();
        assert_eq!(
            hits.first().and_then(|v| v["id"].as_str()),
            Some("index.mft_acceleration")
        );
    }

    #[test]
    fn lumen_domain_format_diagnostics_json_renders_and_redacts() {
        let req = cjson(&json!({
            "generated_at": "2026-12-15T03:00:00Z",
            "app_version": "0.12.1-rc.3",
            "app_build": "81",
            "platform": "macos",
            "arch": "x86_64",
            "rosetta_translated": false,
            "os_version": "macOS 14.7",
            "cpu_model": "Intel Core i7",
            "cpu_cores": 12,
            "cpu_features": ["AVX2", "F16C"],
            "ram_mb": 16384,
            "memory_tier": "Balanced",
            "home_hint": "/Users/testuser",
            "events": [
                {
                    "ts_unix": 1797300000,
                    "level": "ERROR",
                    "component": "gemma",
                    "message": "failed at /Users/testuser/Library/Lumen with Bearer secret_tok_12345"
                }
            ]
        }));
        let res = unsafe { reply(lumen_domain_format_diagnostics_json(req.as_ptr())) };
        let text = res["result"]["report"].as_str().unwrap();
        assert!(text.contains("Platform: macos (x86_64)"));
        assert!(text.contains("Rosetta 2 Translated: no"));
        assert!(!text.contains("testuser"));
        assert!(!text.contains("secret_tok_12345"));
        assert!(text.contains("<HOME>/Library/Lumen"));
        assert!(text.contains("Bearer <REDACTED>"));
    }
}
