//! Local-first, zero-cloud-hydration Retrieval-Augmented Context builder for `qa`.
//!
//! Operates strictly on local indexed documents (SQLite `document` / `content_fts`)
//! or explicitly selected local resident files (`open_local_checked`), honoring
//! `SF_DATALESS` / OneDrive placeholder boundaries and low-RAM byte caps.

pub(crate) mod sag;
use crate::{
    Result, content, docx,
    index::DocumentKind,
    legacy_office, norm, pdf_text, platform,
    semantic::{self, DEFAULT_RRF_K, Paragraph, fuse_rrf_keys},
    vector::{
        DeltaOutcome, DeltaWatermark, QuantizedMatrix, QuantizedMatrixCache, dot_blob_f32,
        sidecar_path_for,
    },
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};
use unicode_normalization::UnicodeNormalization;

const DEFAULT_MAX_EXCERPTS: usize = 6;
const MAX_EXCERPTS_PER_FILE: usize = 2;
const MAX_EXCERPT_CHARS: usize = 1400;
const LOW_RAM_CONTEXT_BYTES: usize = 8 * 1024;
const STANDARD_CONTEXT_BYTES: usize = 12 * 1024;
const MAX_SELECTED_FILES: usize = 8;
const MAX_DIRECT_READ_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DIRECT_OFFICE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIRECT_PDF_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SCOPE_LOCAL_FILES: usize = 16;
const MAX_SCOPE_WALK_DEPTH: usize = 2;
const MAX_SCOPE_WALK_VISITED: usize = 160;
const MAX_INVENTORY_ROWS: usize = 200;
const MAX_INVENTORY_LISTED: usize = 40;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RagRequest {
    pub query: String,
    pub scope_dir: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    pub max_excerpts: Option<usize>,
    pub max_total_bytes: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RagCitation {
    pub index: usize,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page: Option<u32>,
    pub excerpt: String,
    pub matched_by: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RagContext {
    pub citations: Vec<RagCitation>,
    pub prompt_context: String,
    pub skipped_cloud: usize,
    pub truncated: bool,
}

pub const GROUNDED_QA_SYSTEM_PROMPT: &str = "Answer the user's question in the same language as the question using ONLY the numbered local document excerpts or directory inventory provided below. Cite every factual claim inline with [1], [2], etc. matching the excerpt numbers. If only a directory inventory is provided (no extractable document text), summarize the folder structure, file names, counts, and file types while clearly noting that document body text was unavailable—never invent file contents.";

fn is_overview_query(query: &str) -> bool {
    let q = norm(query);
    const PATTERNS: &[&str] = &[
        "总结",
        "概括",
        "概述",
        "梳理",
        "介绍一下",
        "目录内容",
        "文件夹内容",
        "有什么",
        "有哪些",
        "包含什么",
        "都有啥",
        "summarize",
        "summary",
        "overview",
        "what is in",
        "what's in",
        "list files",
        "folder contents",
        "directory contents",
    ];
    PATTERNS.iter().any(|p| q.contains(p))
}

fn format_human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else {
        format!("{bytes} B")
    }
}

struct InventoryEntry {
    rel_path: String,
    is_dir: bool,
    availability: String,
    ext: String,
    size: Option<u64>,
    mtime: i64,
}

fn normalize_scope_prefix(scope_dir: &Path) -> String {
    let raw = scope_dir.to_string_lossy();
    let scope_norm = if cfg!(windows) {
        norm(&raw.replace('/', "\\"))
    } else {
        norm(&raw)
    };
    if scope_norm.ends_with('/') || scope_norm.ends_with('\\') {
        scope_norm
    } else if cfg!(windows) {
        format!("{scope_norm}\\")
    } else {
        format!("{scope_norm}/")
    }
}

fn trim_trailing_sep(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s == "/" || s == "\\" {
        return s.into_owned();
    }
    let trimmed = s.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        s.into_owned()
    } else if cfg!(windows) && trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

fn relative_display_path(scope_dir: &Path, full_path: &Path) -> String {
    if let Ok(rel) = full_path.strip_prefix(scope_dir) {
        let s = rel.to_string_lossy().replace('\\', "/");
        if !s.is_empty() {
            return s;
        }
    }
    let base = trim_trailing_sep(scope_dir);
    let full = full_path.to_string_lossy();
    if let Some(rest) = full.strip_prefix(&base) {
        let trimmed = rest.trim_start_matches(['/', '\\']).replace('\\', "/");
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    full_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&full)
        .to_string()
}

fn is_hidden_or_noise_rel(rel: &str) -> bool {
    rel.split('/').any(|seg| {
        !seg.is_empty()
            && (seg.starts_with('.')
                || seg.eq_ignore_ascii_case("thumbs.db")
                || seg.eq_ignore_ascii_case("desktop.ini"))
    })
}

/// Bounded, non-materializing directory metadata inventory used when no extractable document text
/// exists in `scope_dir` (e.g. scanned PDFs, photo folders, media/archives, or cloud placeholders).
fn build_scope_inventory_candidate(
    conn: Option<&Connection>,
    scope_dir: &Path,
    scope_prefix: &str,
    skipped_cloud: &mut usize,
) -> Option<CandidateExcerpt> {
    let mut entries: Vec<InventoryEntry> = Vec::new();
    let mut total_dirs = 0usize;
    let mut total_files = 0usize;
    let mut pdf_no_text = 0usize;
    let mut image_files = 0usize;
    let mut cloud_only_files = 0usize;
    let mut other_ext_counts: HashMap<String, usize> = HashMap::new();
    let mut truncated_scan = false;

    if let Some(conn) = conn
        && let Ok(mut stmt) = conn.prepare_cached(
            "SELECT i.path, i.kind, i.availability, coalesce(i.mtime, 0)
             FROM item i
             WHERE instr(i.searchable_path, ?1)=1
             ORDER BY i.kind ASC, i.mtime DESC, i.path ASC
             LIMIT ?2",
        )
        && let Ok(mapped) = stmt.query_map(
            params![scope_prefix, (MAX_INVENTORY_ROWS + 1) as i64],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
    {
        for (idx, row) in mapped.flatten().enumerate() {
            if idx >= MAX_INVENTORY_ROWS {
                truncated_scan = true;
                break;
            }
            let (raw_path, kind, availability, mtime) = row;
            let path = PathBuf::from(&raw_path);
            if is_blocked_direct_path(&path) {
                continue;
            }
            let rel_path = relative_display_path(scope_dir, &path);
            if rel_path.is_empty() || is_hidden_or_noise_rel(&rel_path) {
                continue;
            }
            let is_dir = kind == "directory";
            let ext = if is_dir {
                String::new()
            } else {
                path.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default()
            };
            let size = if !is_dir
                && availability != "placeholder"
                && entries.len() < MAX_INVENTORY_LISTED
            {
                std::fs::symlink_metadata(&path)
                    .ok()
                    .filter(|m| m.is_file() && platform::availability(&path, m) != "placeholder")
                    .map(|m| m.len())
            } else {
                None
            };
            entries.push(InventoryEntry {
                rel_path,
                is_dir,
                availability,
                ext,
                size,
                mtime,
            });
        }
    }

    if entries.is_empty() {
        let mut visited = 0usize;
        let mut stack: Vec<(PathBuf, usize)> = vec![(scope_dir.to_path_buf(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(read_entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_entries.flatten() {
                visited += 1;
                if visited > MAX_SCOPE_WALK_VISITED {
                    truncated_scan = true;
                    break;
                }
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || is_blocked_direct_path(&path) {
                    continue;
                }
                let rel_path = relative_display_path(scope_dir, &path);
                if rel_path.is_empty() || is_hidden_or_noise_rel(&rel_path) {
                    continue;
                }
                let avail = platform::availability(&path, &meta).to_string();
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                if meta.is_dir() {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str())
                        && is_skipped_scope_dir_name(name)
                    {
                        continue;
                    }
                    entries.push(InventoryEntry {
                        rel_path,
                        is_dir: true,
                        availability: avail.clone(),
                        ext: String::new(),
                        size: None,
                        mtime,
                    });
                    if avail != "placeholder" && depth < MAX_SCOPE_WALK_DEPTH {
                        stack.push((path, depth + 1));
                    }
                } else if meta.is_file() {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .unwrap_or_default();
                    let size = (avail != "placeholder").then_some(meta.len());
                    entries.push(InventoryEntry {
                        rel_path,
                        is_dir: false,
                        availability: avail,
                        ext,
                        size,
                        mtime,
                    });
                }
            }
            if visited > MAX_SCOPE_WALK_VISITED {
                break;
            }
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| b.mtime.cmp(&a.mtime))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
    }

    if entries.is_empty() {
        return None;
    }

    for entry in &entries {
        if entry.is_dir {
            total_dirs += 1;
            continue;
        }
        total_files += 1;
        if entry.availability == "placeholder" {
            cloud_only_files += 1;
        } else if entry.ext == "pdf" {
            pdf_no_text += 1;
        } else if DocumentKind::for_path(Path::new(&entry.rel_path)) == Some(DocumentKind::Image) {
            image_files += 1;
        } else if !entry.ext.is_empty() {
            *other_ext_counts.entry(entry.ext.clone()).or_insert(0) += 1;
        }
    }
    *skipped_cloud = (*skipped_cloud).max(cloud_only_files);

    let mut type_parts: Vec<String> = Vec::new();
    if pdf_no_text > 0 {
        type_parts.push(format!(
            "{pdf_no_text} PDF (no extractable text / possibly scanned)"
        ));
    }
    if image_files > 0 {
        type_parts.push(format!("{image_files} image(s)"));
    }
    if cloud_only_files > 0 {
        type_parts.push(format!("{cloud_only_files} cloud-only placeholder(s)"));
    }
    let mut other_sorted: Vec<(String, usize)> = other_ext_counts.into_iter().collect();
    other_sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (ext, count) in other_sorted.into_iter().take(4) {
        type_parts.push(format!("{count} .{ext}"));
    }

    let clean_dir = trim_trailing_sep(scope_dir);
    let folder_name = Path::new(&clean_dir)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(&clean_dir)
        .to_string();

    let mut excerpt = String::new();
    excerpt.push_str(
        "Directory Inventory (no extractable document text found; metadata only, zero cloud downloads):\n",
    );
    excerpt.push_str(&format!("Directory: {clean_dir}\n"));
    let suffix = if truncated_scan { "+" } else { "" };
    if type_parts.is_empty() {
        excerpt.push_str(&format!(
            "Summary: {total_dirs}{suffix} subfolder(s), {total_files}{suffix} file(s)\n"
        ));
    } else {
        excerpt.push_str(&format!(
            "Summary: {total_dirs}{suffix} subfolder(s), {total_files}{suffix} file(s) — {}\n",
            type_parts.join(", ")
        ));
    }
    excerpt.push_str("Entries:\n");
    for entry in entries.iter().take(MAX_INVENTORY_LISTED) {
        if entry.is_dir {
            excerpt.push_str(&format!("- [dir] {}/\n", entry.rel_path));
        } else {
            let mut tags: Vec<String> = Vec::new();
            if let Some(sz) = entry.size {
                tags.push(format_human_bytes(sz));
            }
            if entry.availability == "placeholder" {
                tags.push("cloud-only, not downloaded".to_string());
            } else if entry.ext == "pdf" {
                tags.push("PDF, no text layer extracted".to_string());
            } else if DocumentKind::for_path(Path::new(&entry.rel_path))
                == Some(DocumentKind::Image)
            {
                tags.push("image".to_string());
            } else if !entry.ext.is_empty() {
                tags.push(format!(".{}", entry.ext));
            }
            if tags.is_empty() {
                excerpt.push_str(&format!("- [file] {}\n", entry.rel_path));
            } else {
                excerpt.push_str(&format!(
                    "- [file] {} ({})\n",
                    entry.rel_path,
                    tags.join(", ")
                ));
            }
        }
    }
    if entries.len() > MAX_INVENTORY_LISTED || truncated_scan {
        excerpt.push_str(&format!(
            "... ({}{} entries total)\n",
            entries.len(),
            if truncated_scan { "+" } else { "" }
        ));
    }

    Some(CandidateExcerpt {
        path: clean_dir,
        name: folder_name,
        pdf_page: None,
        excerpt: excerpt.trim().to_string(),
        matched_by: "scope_inventory",
        score: 1,
        mtime: entries.iter().map(|e| e.mtime).max().unwrap_or(0),
    })
}

fn default_context_budget_bytes() -> usize {
    match platform::memory_tier() {
        platform::MemoryTier::Low => LOW_RAM_CONTEXT_BYTES,
        platform::MemoryTier::Balanced | platform::MemoryTier::High => STANDARD_CONTEXT_BYTES,
    }
}

/// Extracts meaningful query terms for local lexical ranking (supports English & CJK).
fn extract_query_terms(query: &str) -> Vec<String> {
    let normalized = norm(query);
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |tok: String| {
        if !tok.is_empty() && seen.insert(tok.clone()) {
            terms.push(tok);
        }
    };

    for raw in normalized.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | '.'
                    | '?'
                    | '!'
                    | ';'
                    | ':'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '，'
                    | '。'
                    | '？'
                    | '！'
                    | '、'
                    | '；'
                    | '：'
                    | '（'
                    | '）'
                    | '「'
                    | '」'
            )
    }) {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        let has_cjk = tok.chars().any(is_cjk);
        if has_cjk {
            let chars: Vec<char> = tok.chars().collect();
            if chars.len() <= 4 {
                push(tok.to_string());
            } else {
                // Sliding bigrams give high recall on Chinese sentences without a heavy tokenizer.
                for w in chars.windows(2).take(12) {
                    let s: String = w.iter().collect();
                    push(s);
                }
            }
        } else if tok.len() >= 2 && !is_en_stopword(tok) {
            push(tok.to_string());
        }
    }
    terms.truncate(12);
    terms
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

fn is_en_stopword(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "and"
            | "for"
            | "are"
            | "was"
            | "were"
            | "what"
            | "how"
            | "why"
            | "when"
            | "where"
            | "which"
            | "who"
            | "this"
            | "that"
            | "with"
            | "from"
            | "into"
            | "about"
            | "does"
            | "can"
            | "could"
            | "would"
            | "should"
            | "please"
            | "tell"
            | "show"
            | "me"
            | "in"
            | "of"
            | "to"
            | "is"
            | "on"
            | "at"
            | "by"
            | "an"
            | "as"
            | "be"
            | "it"
    )
}

fn is_norm_starter(ch: char) -> bool {
    ch.is_ascii()
        || (!unicode_normalization::char::is_combining_mark(ch)
            && !matches!(
                ch,
                '\u{1100}'..='\u{11FF}' | '\u{D7B0}'..='\u{D7FF}' | '\u{FF9E}' | '\u{FF9F}'
            ))
}

/// Normalize `text` (NFKC + lowercase, identical to `crate::norm`) while recording exact
/// `(norm_byte, orig_byte)` mappings at every UTF-8 starter boundary so offsets map cleanly
/// back onto `text` even when NFKC expands or shrinks byte lengths (fullwidth, ligatures, CJK).
fn normalize_with_offsets(text: &str) -> (String, Vec<(usize, usize)>) {
    if text.is_ascii() {
        return (text.to_ascii_lowercase(), Vec::new());
    }
    let mut norm_buf = String::with_capacity(text.len());
    let mut map: Vec<(usize, usize)> = Vec::new();
    let mut cluster_start = 0usize;
    for (idx, ch) in text.char_indices() {
        if idx > cluster_start && is_norm_starter(ch) {
            map.push((norm_buf.len(), cluster_start));
            norm_buf.extend(text[cluster_start..idx].nfkc().flat_map(char::to_lowercase));
            cluster_start = idx;
        }
    }
    if cluster_start < text.len() {
        map.push((norm_buf.len(), cluster_start));
        norm_buf.extend(text[cluster_start..].nfkc().flat_map(char::to_lowercase));
    }
    map.push((norm_buf.len(), text.len()));
    (norm_buf, map)
}

fn map_norm_byte_to_orig(text: &str, map: &[(usize, usize)], norm_byte: usize) -> usize {
    if text.is_ascii() {
        return norm_byte.min(text.len());
    }
    if map.is_empty() || norm_byte == 0 {
        return 0;
    }
    let idx = map.partition_point(|&(nb, _)| nb <= norm_byte);
    let orig = if idx == 0 { 0 } else { map[idx - 1].1 };
    debug_assert!(text.is_char_boundary(orig));
    orig
}

fn advance_chars_byte(s: &str, start_byte: usize, count: usize) -> usize {
    debug_assert!(s.is_char_boundary(start_byte));
    s[start_byte..]
        .char_indices()
        .nth(count)
        .map_or(s.len(), |(rel, _)| start_byte + rel)
}

/// Scores and extracts the highest-density excerpt window from `body` for `terms`,
/// returning `(excerpt, hit_count, start_byte, end_byte)` where `start_byte..end_byte`
/// are exact valid UTF-8 char-boundary offsets on `body` (`&body[start_byte..end_byte] == excerpt`).
pub(crate) fn best_excerpt_window_with_offsets(
    body: &str,
    terms: &[String],
    max_chars: usize,
) -> (String, usize, usize, usize) {
    let lead_trimmed = body.len() - body.trim_start().len();
    let body_trimmed = body.trim();
    if body_trimmed.is_empty() || max_chars == 0 {
        return (String::new(), 0, 0, 0);
    }
    let (lowered, offset_map) = normalize_with_offsets(body_trimmed);
    let mut best_orig_pos = 0usize;
    let mut best_hits = 0usize;

    let mut positions: Vec<usize> = Vec::new();
    for term in terms {
        if term.is_empty() {
            continue;
        }
        let mut offset = 0usize;
        let mut found_for_term = 0usize;
        while let Some(rel) = lowered[offset..].find(term.as_str()) {
            let abs = offset + rel;
            let orig = map_norm_byte_to_orig(body_trimmed, &offset_map, abs);
            positions.push(orig);
            offset = abs + term.len().max(1);
            found_for_term += 1;
            if found_for_term >= 8 {
                break;
            }
        }
    }
    positions.sort_unstable();

    // Pick the anchor position maximizing term hits within a `max_chars` character window on `body_trimmed`.
    for (idx, &start_pos) in positions.iter().enumerate() {
        let window_end = advance_chars_byte(body_trimmed, start_pos, max_chars);
        let mut count = 1usize;
        for &next_pos in &positions[idx + 1..] {
            if next_pos <= window_end {
                count += 1;
            } else {
                break;
            }
        }
        if count > best_hits {
            best_hits = count;
            best_orig_pos = start_pos;
        }
    }

    // Center window around `best_orig_pos` using exact character counts on `body_trimmed`.
    let lead_chars = max_chars / 3;
    let mut start = if best_orig_pos == 0 || lead_chars == 0 {
        0
    } else {
        body_trimmed[..best_orig_pos]
            .char_indices()
            .rev()
            .nth(lead_chars.saturating_sub(1))
            .map_or(0, |(idx, _)| idx)
    };
    if start > 0 {
        // Snap forward to next whitespace/newline if close and strictly before the match anchor.
        let snap_limit = advance_chars_byte(body_trimmed, start, 48).min(best_orig_pos);
        if let Some(rel) = body_trimmed[start..snap_limit].find(|c: char| c.is_whitespace()) {
            let ws_len = body_trimmed[start + rel..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
            let snapped = start + rel + ws_len;
            if snapped <= best_orig_pos && body_trimmed.is_char_boundary(snapped) {
                start = snapped;
            }
        }
    }
    let end = advance_chars_byte(body_trimmed, start, max_chars);
    let raw_slice = &body_trimmed[start..end];
    let trim_head = raw_slice.len() - raw_slice.trim_start().len();
    let trimmed = raw_slice.trim();
    let abs_start = lead_trimmed + start + trim_head;
    let abs_end = abs_start + trimmed.len();
    debug_assert!(body.is_char_boundary(abs_start));
    debug_assert!(body.is_char_boundary(abs_end));
    debug_assert_eq!(&body[abs_start..abs_end], trimmed);
    (trimmed.to_string(), best_hits, abs_start, abs_end)
}

/// Scores and extracts the highest-density excerpt window from `body` for `terms`.
fn best_excerpt_window(body: &str, terms: &[String], max_chars: usize) -> (String, usize) {
    let (excerpt, hits, _, _) = best_excerpt_window_with_offsets(body, terms, max_chars);
    (excerpt, hits)
}

/// Picks the highest-density PDF page for natural-language query terms (supports partial multi-term matches).
fn best_pdf_page<'a>(
    conn: &Connection,
    doc_id: i64,
    body: &'a str,
    terms: &[String],
) -> Option<(u32, &'a str)> {
    let spans = content::pages(conn, doc_id).ok()?;
    best_pdf_page_from_spans(&spans, body, terms)
}

fn best_pdf_page_from_spans<'a>(
    spans: &[content::PageSpan],
    body: &'a str,
    terms: &[String],
) -> Option<(u32, &'a str)> {
    if spans.is_empty() {
        return None;
    }
    if !terms.is_empty() {
        let mut best: Option<(usize, usize, u32, &'a str)> = None;
        for span in spans {
            let Some(page) = body.get(span.start..span.end) else {
                continue;
            };
            let lowered = norm(page);
            let mut distinct = 0usize;
            let mut total = 0usize;
            for term in terms {
                let count = lowered.matches(term.as_str()).count();
                if count > 0 {
                    distinct += 1;
                    total = total.saturating_add(count.min(6));
                }
            }
            if distinct == 0 {
                continue;
            }
            let better = match best {
                None => true,
                Some((bd, bt, _, _)) => (distinct, total) > (bd, bt),
            };
            if better {
                best = Some((distinct, total, span.number, page));
            }
        }
        if let Some((_, _, num, page)) = best {
            return Some((num, page));
        }
    }
    let first = spans.first()?;
    body.get(first.start..first.end)
        .map(|page| (first.number, page))
}

pub(crate) enum DirectReadOutcome {
    CloudPlaceholder,
    Text {
        body: String,
        pages: Vec<content::PageSpan>,
    },
}

pub(crate) fn is_blocked_direct_path(path: &Path) -> bool {
    if crate::is_sensitive_credential_file(path) {
        return true;
    }
    for comp in path.components() {
        let Some(seg) = comp.as_os_str().to_str() else {
            continue;
        };
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".ssh" | ".aws" | ".gnupg" | "keychains" | "db_storage"
        ) {
            return true;
        }
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".env"
            | "auth.json"
            | "auth.json.lock"
            | "auth.lock"
            | "oauth_creds.json"
            | "google_accounts.json"
            | "credentials.json"
            | "credentials.yaml"
            | "credentials.yml"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
    ) || lower.starts_with(".env.")
        || lower.starts_with("mcp-oauth-tokens")
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "pem" | "key" | "p12" | "pfx" | "kdbx"
                )
            })
}

pub(crate) fn read_local_file_text_safe(
    path: &Path,
    require_doc_kind: bool,
) -> Result<Option<DirectReadOutcome>> {
    if is_blocked_direct_path(path) {
        return Ok(None);
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    if platform::availability(path, &meta) == "placeholder" {
        return Ok(Some(DirectReadOutcome::CloudPlaceholder));
    }

    let doc_kind = DocumentKind::for_path(path);
    if require_doc_kind && !matches!(doc_kind, Some(k) if k != DocumentKind::Image) {
        return Ok(None);
    }

    match doc_kind {
        Some(DocumentKind::Docx | DocumentKind::Xlsx | DocumentKind::Pptx) => {
            if meta.len() > MAX_DIRECT_OFFICE_BYTES {
                return Ok(None);
            }
            let mut checked =
                match platform::open_local_checked(path, MAX_DIRECT_OFFICE_BYTES, None) {
                    Ok(f) => f,
                    Err(_) => return Ok(None),
                };
            let extracted = match doc_kind {
                Some(DocumentKind::Docx) => docx::text_from_reader(&mut checked),
                Some(DocumentKind::Xlsx) => docx::xlsx_text_from_reader(&mut checked),
                Some(DocumentKind::Pptx) => docx::pptx_text_from_reader(&mut checked),
                _ => unreachable!(),
            };
            if checked.verify_unchanged().is_err() {
                return Ok(None);
            }
            return match extracted {
                Ok(body) if !body.trim().is_empty() => Ok(Some(DirectReadOutcome::Text {
                    body,
                    pages: Vec::new(),
                })),
                _ => Ok(None),
            };
        }
        Some(DocumentKind::LegacyDoc | DocumentKind::LegacyXls | DocumentKind::LegacyPpt) => {
            if meta.len() > legacy_office::MAX_LEGACY_OFFICE {
                return Ok(None);
            }
            let mut checked =
                match platform::open_local_checked(path, legacy_office::MAX_LEGACY_OFFICE, None) {
                    Ok(f) => f,
                    Err(_) => return Ok(None),
                };
            let extracted = match doc_kind {
                Some(DocumentKind::LegacyDoc) => legacy_office::doc_text(&mut checked),
                Some(DocumentKind::LegacyXls) => legacy_office::xls_text(&mut checked),
                Some(DocumentKind::LegacyPpt) => legacy_office::ppt_text(&mut checked),
                _ => unreachable!(),
            };
            if checked.verify_unchanged().is_err() {
                return Ok(None);
            }
            return match extracted {
                Ok(body) if !body.trim().is_empty() => Ok(Some(DirectReadOutcome::Text {
                    body,
                    pages: Vec::new(),
                })),
                _ => Ok(None),
            };
        }
        Some(DocumentKind::Rtf) => {
            if meta.len() > legacy_office::MAX_RTF {
                return Ok(None);
            }
            let bytes = match platform::read_local_checked(path, legacy_office::MAX_RTF, None) {
                Ok(b) => b,
                Err(_) => return Ok(None),
            };
            return match legacy_office::rtf_text(&bytes) {
                Ok(body) if !body.trim().is_empty() => Ok(Some(DirectReadOutcome::Text {
                    body,
                    pages: Vec::new(),
                })),
                _ => Ok(None),
            };
        }
        Some(DocumentKind::Subtitle) => {
            if meta.len() > legacy_office::MAX_SUBTITLE {
                return Ok(None);
            }
            let bytes = match platform::read_local_checked(path, legacy_office::MAX_SUBTITLE, None)
            {
                Ok(b) => b,
                Err(_) => return Ok(None),
            };
            return match legacy_office::subtitle_text(&bytes) {
                Ok(body) if !body.trim().is_empty() => Ok(Some(DirectReadOutcome::Text {
                    body,
                    pages: Vec::new(),
                })),
                _ => Ok(None),
            };
        }
        Some(DocumentKind::Pdf) => {
            if meta.len() > MAX_DIRECT_PDF_BYTES {
                return Ok(None);
            }
            let bytes = match platform::read_local_checked(path, MAX_DIRECT_PDF_BYTES, None) {
                Ok(b) => b,
                Err(_) => return Ok(None),
            };
            return match pdf_text::extract(&bytes) {
                Ok(ext) if !ext.body.trim().is_empty() => Ok(Some(DirectReadOutcome::Text {
                    body: ext.body,
                    pages: ext.pages,
                })),
                _ => Ok(None),
            };
        }
        Some(DocumentKind::Image) => return Ok(None),
        Some(DocumentKind::Text) | None => {}
    }

    if meta.len() > MAX_DIRECT_READ_BYTES {
        return Ok(None);
    }

    // Safe local text/markdown/code read through `read_local_checked` (O_NOFOLLOW_ANY + NoMaterialization).
    let bytes = match platform::read_local_checked(path, MAX_DIRECT_READ_BYTES, None) {
        Ok(b) => b,
        Err(_) => return Ok(None),
    };
    if bytes.contains(&0) {
        return Ok(None);
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    if body.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(DirectReadOutcome::Text {
            body,
            pages: Vec::new(),
        }))
    }
}

pub(crate) fn is_skipped_scope_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "node_modules"
                | "target"
                | "dist"
                | "build"
                | "__pycache__"
                | ".git"
                | "venv"
                | ".venv"
        )
}

/// Bounded, non-materializing shallow local scan for unindexed scope directories.
fn collect_scope_local_files(scope_dir: &Path) -> (Vec<(PathBuf, i64)>, usize) {
    let mut files = Vec::new();
    let mut skipped_cloud = 0usize;
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(scope_dir.to_path_buf(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_SCOPE_WALK_VISITED {
                break;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let is_placeholder = platform::availability(&path, &meta) == "placeholder";
            if meta.is_dir() {
                if is_placeholder || depth >= MAX_SCOPE_WALK_DEPTH {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && is_skipped_scope_dir_name(name)
                {
                    continue;
                }
                if !is_blocked_direct_path(&path) {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if is_placeholder {
                skipped_cloud += 1;
                continue;
            }
            if is_blocked_direct_path(&path) {
                continue;
            }
            if !matches!(DocumentKind::for_path(&path), Some(k) if k != DocumentKind::Image) {
                continue;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            files.push((path, mtime));
        }
        if visited > MAX_SCOPE_WALK_VISITED {
            break;
        }
    }

    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    files.truncate(MAX_SCOPE_LOCAL_FILES);
    (files, skipped_cloud)
}

struct CandidateExcerpt {
    path: String,
    name: String,
    pdf_page: Option<u32>,
    excerpt: String,
    matched_by: &'static str,
    score: usize,
    mtime: i64,
}

struct SemanticDocMatch {
    doc_id: i64,
    path: String,
    name: String,
    body: String,
    mtime: i64,
    chunk_start: usize,
    chunk_end: usize,
}

const MAX_RAG_VECTOR_SCAN_CHUNKS: usize = 20_000;
const RAG_EXPLICIT_VEC_MIN_COSINE: f32 = 0.25;
const RAG_PRF_VEC_MIN_COSINE: f32 = 0.72;
const RAG_RRF_LEX_WEIGHT: f64 = 1.15;
const RAG_RRF_VEC_WEIGHT: f64 = 1.0;

fn has_semantic_vector_tables(conn: &Connection) -> bool {
    content::has_table(conn, "semantic_vector").unwrap_or(false)
        && content::has_table(conn, "semantic_chunk").unwrap_or(false)
}

fn infer_model_dims(model_id: &str) -> Option<usize> {
    if model_id == crate::gemma::ID {
        return Some(crate::gemma::DIMENSIONS);
    }
    let suffix = model_id.rsplit_once('@')?.1;
    let dims: usize = suffix.parse().ok()?;
    (8..=4096).contains(&dims).then_some(dims)
}

fn decode_stored_vector(model_id: &str, bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    if let Some(dims) = infer_model_dims(model_id) {
        if bytes.len() == dims * 2 {
            return Some(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| decode_half(u16::from_le_bytes(*b)))
                    .collect(),
            );
        }
        if bytes.len() == dims * 4 {
            return Some(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect(),
            );
        }
        return None;
    }
    // Default canonical storage format is packed IEEE-754 binary16 (2 bytes/dim).
    Some(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| decode_half(u16::from_le_bytes(*b)))
            .collect(),
    )
}

fn decode_half(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let fraction = u32::from(bits & 0x03ff);
    let magnitude = match (bits >> 10) & 0x1f {
        0 if fraction == 0 => 0,
        0 => {
            let shift = fraction.leading_zeros() - 21;
            ((113 - shift) << 23) | (((fraction << shift) & 0x03ff) << 13)
        }
        31 => 0x7f800000 | (fraction << 13),
        exponent => ((u32::from(exponent) + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(sign | magnitude)
}

fn resolve_scope_vector_model(
    conn: &Connection,
    scope_prefix: &str,
    dims: usize,
    preferred: Option<&str>,
) -> Option<String> {
    if !has_semantic_vector_tables(conn) || dims == 0 {
        return None;
    }
    let vec_bytes_f32 = (dims * 4) as i64;
    if let Some(model) = preferred {
        let exists: bool = conn
            .prepare_cached(
                "SELECT EXISTS(
                    SELECT 1 FROM semantic_vector v
                    JOIN semantic_chunk c ON c.id=v.chunk_id
                    JOIN item i ON i.id=c.document_id
                    WHERE v.model=?1
                      AND i.availability IN ('local','provider_metadata_only')
                      AND instr(i.searchable_path, ?2)=1
                      AND typeof(v.vector)='blob'
                      AND length(v.vector) IN (?3/2, ?3)
                 )",
            )
            .and_then(|mut s| {
                s.query_row(params![model, scope_prefix, vec_bytes_f32], |r| r.get(0))
            })
            .unwrap_or(false);
        return exists.then(|| model.to_owned());
    }
    if dims == crate::gemma::DIMENSIONS {
        let has_gemma: bool = conn
            .prepare_cached(
                "SELECT EXISTS(
                    SELECT 1 FROM semantic_vector v
                    JOIN semantic_chunk c ON c.id=v.chunk_id
                    JOIN item i ON i.id=c.document_id
                    WHERE v.model=?1
                      AND i.availability IN ('local','provider_metadata_only')
                      AND instr(i.searchable_path, ?2)=1
                      AND typeof(v.vector)='blob'
                      AND length(v.vector) IN (?3/2, ?3)
                 )",
            )
            .and_then(|mut s| {
                s.query_row(
                    params![crate::gemma::ID, scope_prefix, vec_bytes_f32],
                    |r| r.get(0),
                )
            })
            .unwrap_or(false);
        if has_gemma {
            return Some(crate::gemma::ID.to_owned());
        }
    }
    conn.prepare_cached(
        "SELECT v.model FROM semantic_vector v
         JOIN semantic_chunk c ON c.id=v.chunk_id
         JOIN item i ON i.id=c.document_id
         WHERE i.availability IN ('local','provider_metadata_only')
           AND instr(i.searchable_path, ?1)=1
           AND typeof(v.vector)='blob'
           AND length(v.vector) IN (?2/2, ?2)
         LIMIT 1",
    )
    .and_then(|mut s| {
        s.query_row(params![scope_prefix, vec_bytes_f32], |r| {
            r.get::<_, String>(0)
        })
        .optional()
    })
    .ok()
    .flatten()
}

/// Build an in-process Pseudo-Relevance Feedback (PRF) query vector from the top lexical
/// hits when local `semantic_vector` entries exist and no explicit query vector was provided.
fn build_prf_query_vector(conn: &Connection, seed_doc_ids: &[i64]) -> Option<(String, Vec<f32>)> {
    if seed_doc_ids.is_empty() || !has_semantic_vector_tables(conn) {
        return None;
    }
    let mut model_id: Option<String> = None;
    let mut accum: Vec<f32> = Vec::new();
    let mut count = 0usize;
    let mut stmt = conn
        .prepare_cached(
            "SELECT v.model, v.vector
             FROM semantic_chunk c
             JOIN semantic_vector v ON v.chunk_id=c.id
             WHERE c.document_id=?1 AND typeof(v.vector)='blob'
             ORDER BY c.id ASC
             LIMIT 2",
        )
        .ok()?;
    for &doc_id in seed_doc_ids.iter().take(1) {
        let Ok(rows) = stmt.query_map([doc_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        }) else {
            continue;
        };
        for (m, blob) in rows.flatten() {
            if let Some(ref active) = model_id
                && active != &m
            {
                continue;
            }
            let Some(vec) = decode_stored_vector(&m, &blob) else {
                continue;
            };
            if accum.is_empty() {
                model_id = Some(m);
                accum = vec;
                count = 1;
            } else if accum.len() == vec.len() {
                for (a, b) in accum.iter_mut().zip(&vec) {
                    *a += *b;
                }
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let norm = accum.iter().map(|&v| v * v).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= 1e-6 {
        return None;
    }
    for v in &mut accum {
        *v /= norm;
    }
    Some((model_id?, accum))
}

const MAX_RAG_SEMANTIC_CACHES: usize = 2;

struct RagSemanticCacheEntry {
    db_path: PathBuf,
    model_id: String,
    cache: QuantizedMatrixCache<Paragraph>,
}

static RAG_SEMANTIC_CACHE: OnceLock<Mutex<Vec<RagSemanticCacheEntry>>> = OnceLock::new();
static RAG_SIDECAR_REUSE_HITS: AtomicU64 = AtomicU64::new(0);

fn rag_semantic_cache() -> &'static Mutex<Vec<RagSemanticCacheEntry>> {
    RAG_SEMANTIC_CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

#[inline]
fn path_matches_scope_prefix(path: &str, scope_prefix: &str) -> bool {
    if scope_prefix.is_empty() {
        return true;
    }
    if path.is_ascii() && scope_prefix.is_ascii() {
        let p = path.as_bytes();
        let s = scope_prefix.as_bytes();
        return p.len() >= s.len() && p[..s.len()].eq_ignore_ascii_case(s);
    }
    norm(path).starts_with(scope_prefix)
}

fn try_retrieve_semantic_via_sidecar(
    conn: &Connection,
    scope_prefix: &str,
    model_id: &str,
    query_vec: &[f32],
    min_cosine: f32,
    max_docs: usize,
) -> Option<Vec<SemanticDocMatch>> {
    let dims = query_vec.len();
    let sidecar = sidecar_path_for(conn, model_id)?;
    let db_path = PathBuf::from(conn.path()?);

    crate::diagnose::read_snapshot(conn, |snapshot| {
        if !semantic::has_gemma_store(snapshot)? {
            return Ok(None);
        }
        let (scope_raw, docs_enabled) = semantic::scope_state(snapshot)?;
        if !docs_enabled {
            return Ok(None);
        }
        let has_sidecar = sidecar.is_file();
        let has_doc_state: bool = if has_sidecar {
            true
        } else {
            snapshot
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM document_state LIMIT 1)")?
                .query_row([], |r| r.get(0))?
        };
        if !has_doc_state {
            return Ok(None);
        }
        let scope_hash = semantic::scope_fingerprint(model_id, scope_raw.as_deref());
        let idle_ttl = platform::idle_matrix_ttl();

        let mut caches = rag_semantic_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for entry in caches.iter_mut() {
            entry.cache.evict_if_idle(idle_ttl);
        }
        caches.retain(|entry| {
            entry.cache.is_loaded() || (entry.db_path == db_path && entry.model_id == model_id)
        });

        let pos = if let Some(idx) = caches
            .iter()
            .position(|e| e.db_path == db_path && e.model_id == model_id)
        {
            idx
        } else {
            if caches.len() >= MAX_RAG_SEMANTIC_CACHES {
                caches.remove(0);
            }
            caches.push(RagSemanticCacheEntry {
                db_path: db_path.clone(),
                model_id: model_id.to_owned(),
                cache: QuantizedMatrixCache::default(),
            });
            caches.len() - 1
        };

        let entry = &mut caches[pos];
        let prev_full_loads = entry.cache.full_load_count();
        let matrix = entry.cache.get_or_update(
            snapshot,
            "vec_generation",
            model_id,
            dims,
            scope_hash,
            Some(sidecar.as_path()),
            |snap, matrix, watermark| {
                let Some(scope) = crate::saved_index_scope(snap)?.filter(|s| s.documents) else {
                    return Ok(DeltaOutcome::NeedFullReload);
                };
                semantic::try_append_quantized_paragraphs(
                    snap, model_id, dims, &scope, matrix, watermark,
                )
            },
            |snap| {
                let Some(scope) = crate::saved_index_scope(snap)?.filter(|s| s.documents) else {
                    return Ok((QuantizedMatrix::new(dims), DeltaWatermark::default()));
                };
                semantic::load_quantized_paragraphs(snap, dims, model_id, |path| {
                    semantic::paragraph_path_allowed(&scope, path)
                })
            },
        )?;

        if matrix.is_empty() {
            return Ok(None);
        }

        let mut matching_indices = Vec::new();
        for (idx, row) in matrix.rows.iter().enumerate() {
            if path_matches_scope_prefix(&row.path, scope_prefix) {
                matching_indices.push(idx);
            }
        }
        if matching_indices.is_empty() {
            if entry.cache.full_load_count() == prev_full_loads {
                RAG_SIDECAR_REUSE_HITS.fetch_add(1, Ordering::Relaxed);
            }
            return Ok(Some(Vec::new()));
        }

        let shortlist_k = (max_docs * 8).clamp(32, 128).min(matching_indices.len());
        let mut stage1: Vec<(usize, f32)> = if matrix.has_ivf()
            && matching_indices.len().saturating_mul(4) >= matrix.len().saturating_mul(3)
        {
            matrix
                .shortlist(query_vec, (shortlist_k * 2).min(matrix.len()))
                .into_iter()
                .filter(|&(idx, _)| path_matches_scope_prefix(&matrix.rows[idx].path, scope_prefix))
                .take(shortlist_k)
                .collect()
        } else {
            let mut scores = vec![0.0_f32; matching_indices.len()];
            matrix.scores_subset_into(query_vec, &matching_indices, &mut scores);
            let mut pairs: Vec<(usize, f32)> = matching_indices.into_iter().zip(scores).collect();
            if pairs.len() > shortlist_k {
                pairs.select_nth_unstable_by(shortlist_k - 1, |a, b| {
                    b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
                });
                pairs.truncate(shortlist_k);
            }
            pairs
        };

        let mut exact_stmt = snapshot
            .prepare_cached("SELECT vector FROM semantic_vector WHERE model=?1 AND chunk_id=?2")
            .ok();
        for (idx, score) in &mut stage1 {
            let chunk_id = matrix.rows[*idx].chunk;
            if let Some(stmt) = exact_stmt.as_mut()
                && let Ok(Some(blob)) = stmt
                    .query_row(params![model_id, chunk_id], |r| r.get::<_, Vec<u8>>(0))
                    .optional()
                && let Some(exact) = dot_blob_f32(&blob, query_vec)
            {
                *score = exact;
            }
        }

        let mut best_by_doc: HashMap<i64, (f32, i64)> = HashMap::new();
        for (idx, score) in stage1 {
            if !score.is_finite() || score < min_cosine {
                continue;
            }
            let row = &matrix.rows[idx];
            best_by_doc
                .entry(row.document)
                .and_modify(|prior| {
                    if score > prior.0 || (score == prior.0 && row.chunk < prior.1) {
                        *prior = (score, row.chunk);
                    }
                })
                .or_insert((score, row.chunk));
        }
        if entry.cache.full_load_count() == prev_full_loads {
            RAG_SIDECAR_REUSE_HITS.fetch_add(1, Ordering::Relaxed);
        }
        drop(caches);

        let mut ranked_docs: Vec<(i64, f32, i64)> = best_by_doc
            .into_iter()
            .map(|(doc_id, (score, chunk_id))| (doc_id, score, chunk_id))
            .collect();
        ranked_docs.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked_docs.truncate(max_docs);

        let Ok(mut chunk_stmt) =
            snapshot.prepare_cached("SELECT start_byte, end_byte FROM semantic_chunk WHERE id=?1")
        else {
            return Ok(Some(Vec::new()));
        };
        let Ok(mut doc_stmt) = snapshot.prepare_cached(
            "SELECT i.path, i.display, d.body, coalesce(i.mtime, 0)
             FROM item i JOIN document d ON d.id=i.id
             WHERE i.id=?1 AND i.availability IN ('local','provider_metadata_only')",
        ) else {
            return Ok(Some(Vec::new()));
        };

        let mut out = Vec::with_capacity(ranked_docs.len());
        for (doc_id, _, chunk_id) in ranked_docs {
            let (chunk_start, chunk_end) = chunk_stmt
                .query_row([chunk_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?.max(0) as usize,
                        r.get::<_, i64>(1)?.max(0) as usize,
                    ))
                })
                .optional()?
                .unwrap_or((0, 0));
            if let Ok(Some((path, name, body, mtime))) = doc_stmt
                .query_row([doc_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .optional()
            {
                out.push(SemanticDocMatch {
                    doc_id,
                    path,
                    name,
                    body,
                    mtime,
                    chunk_start,
                    chunk_end,
                });
            }
        }
        Ok(Some(out))
    })
    .ok()
    .flatten()
}

fn retrieve_semantic_scope_matches(
    conn: &Connection,
    scope_prefix: &str,
    model_id: &str,
    query_vec: &[f32],
    min_cosine: f32,
    max_docs: usize,
) -> Vec<SemanticDocMatch> {
    let dims = query_vec.len();
    if dims == 0 || max_docs == 0 || !has_semantic_vector_tables(conn) {
        return Vec::new();
    }
    if let Some(matches) = try_retrieve_semantic_via_sidecar(
        conn,
        scope_prefix,
        model_id,
        query_vec,
        min_cosine,
        max_docs,
    ) {
        return matches;
    }

    // Fallback when no persisted quantized sidecar or `document_state` exists (e.g. in-memory
    // DBs or lightweight test fixtures): single-pass Int8 SIMD scan without throwaway k-means.
    let vec_bytes_f32 = (dims * 4) as i64;
    struct ChunkRow {
        doc_id: i64,
        chunk_id: i64,
        start_byte: usize,
        end_byte: usize,
    }
    let mut matrix = QuantizedMatrix::<ChunkRow>::new(dims);
    let Ok(mut stmt) = conn.prepare_cached(
        "SELECT c.document_id, c.id, c.start_byte, c.end_byte, v.vector
         FROM semantic_vector v
         JOIN semantic_chunk c ON c.id=v.chunk_id
         JOIN item i ON i.id=c.document_id
         WHERE v.model=?1
           AND i.availability IN ('local','provider_metadata_only')
           AND i.kind='file'
           AND instr(i.searchable_path, ?2)=1
           AND typeof(v.vector)='blob'
           AND length(v.vector) IN (?3/2, ?3)
         ORDER BY v.chunk_id ASC
         LIMIT ?4",
    ) else {
        return Vec::new();
    };
    let Ok(mut rows) = stmt.query(params![
        model_id,
        scope_prefix,
        vec_bytes_f32,
        MAX_RAG_VECTOR_SCAN_CHUNKS as i64
    ]) else {
        return Vec::new();
    };
    while let Ok(Some(row)) = rows.next() {
        let Ok(doc_id) = row.get::<_, i64>(0) else {
            continue;
        };
        let Ok(chunk_id) = row.get::<_, i64>(1) else {
            continue;
        };
        let Ok(start_byte) = row.get::<_, i64>(2) else {
            continue;
        };
        let Ok(end_byte) = row.get::<_, i64>(3) else {
            continue;
        };
        let Ok(blob_ref) = row.get_ref(4) else {
            continue;
        };
        let Ok(blob) = blob_ref.as_blob() else {
            continue;
        };
        matrix.push_with_id(
            chunk_id,
            ChunkRow {
                doc_id,
                chunk_id,
                start_byte: start_byte.max(0) as usize,
                end_byte: end_byte.max(0) as usize,
            },
            blob,
        );
    }
    if matrix.is_empty() {
        return Vec::new();
    }
    let shortlist_k = (max_docs * 8).clamp(32, 128).min(matrix.len());
    let mut stage1: Vec<(usize, f32)> = matrix.scores(query_vec).enumerate().collect();
    if stage1.len() > shortlist_k {
        stage1.select_nth_unstable_by(shortlist_k - 1, |a, b| {
            b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
        });
        stage1.truncate(shortlist_k);
    }
    let mut exact_stmt = conn
        .prepare_cached("SELECT vector FROM semantic_vector WHERE model=?1 AND chunk_id=?2")
        .ok();
    for (idx, score) in &mut stage1 {
        let chunk_id = matrix.rows[*idx].chunk_id;
        if let Some(stmt) = exact_stmt.as_mut()
            && let Ok(Some(blob)) = stmt
                .query_row(params![model_id, chunk_id], |r| r.get::<_, Vec<u8>>(0))
                .optional()
            && let Some(exact) = dot_blob_f32(&blob, query_vec)
        {
            *score = exact;
        }
    }

    let mut best_by_doc: HashMap<i64, (f32, usize, usize)> = HashMap::new();
    for (idx, score) in stage1 {
        if !score.is_finite() || score < min_cosine {
            continue;
        }
        let meta = &matrix.rows[idx];
        best_by_doc
            .entry(meta.doc_id)
            .and_modify(|prior| {
                if score > prior.0 {
                    *prior = (score, meta.start_byte, meta.end_byte);
                }
            })
            .or_insert((score, meta.start_byte, meta.end_byte));
    }
    let mut ranked_docs: Vec<(i64, f32, usize, usize)> = best_by_doc
        .into_iter()
        .map(|(doc_id, (score, s, e))| (doc_id, score, s, e))
        .collect();
    ranked_docs.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked_docs.truncate(max_docs);

    let Ok(mut doc_stmt) = conn.prepare_cached(
        "SELECT i.path, i.display, d.body, coalesce(i.mtime, 0)
         FROM item i JOIN document d ON d.id=i.id
         WHERE i.id=?1 AND i.availability IN ('local','provider_metadata_only')",
    ) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(ranked_docs.len());
    for (doc_id, _, chunk_start, chunk_end) in ranked_docs {
        if let Ok(Some((path, name, body, mtime))) = doc_stmt
            .query_row([doc_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .optional()
        {
            out.push(SemanticDocMatch {
                doc_id,
                path,
                name,
                body,
                mtime,
                chunk_start,
                chunk_end,
            });
        }
    }
    out
}

fn excerpt_around_byte_span(
    body: &str,
    chunk_start: usize,
    chunk_end: usize,
    max_chars: usize,
) -> String {
    if body.trim().is_empty() || max_chars == 0 {
        return String::new();
    }
    let mut anchor = chunk_start.min(body.len());
    while anchor > 0 && !body.is_char_boundary(anchor) {
        anchor -= 1;
    }
    let mut end_hint = chunk_end.min(body.len()).max(anchor);
    while end_hint < body.len() && !body.is_char_boundary(end_hint) {
        end_hint += 1;
    }
    let chunk_chars = body[anchor..end_hint].chars().count();
    let pad_before = max_chars.saturating_sub(chunk_chars) / 3;
    let start = if pad_before == 0 || anchor == 0 {
        anchor
    } else {
        body[..anchor]
            .char_indices()
            .rev()
            .nth(pad_before.saturating_sub(1))
            .map_or(0, |(idx, _)| idx)
    };
    let end = advance_chars_byte(body, start, max_chars);
    body[start..end].trim().to_string()
}

fn pdf_page_for_byte_span(
    conn: &Connection,
    doc_id: i64,
    start_byte: usize,
    end_byte: usize,
) -> Option<u32> {
    let spans = content::pages(conn, doc_id).ok()?;
    spans
        .iter()
        .find(|p| p.start <= start_byte && end_byte <= p.end)
        .or_else(|| {
            spans
                .iter()
                .find(|p| p.start <= start_byte && start_byte < p.end)
        })
        .map(|p| p.number)
}

/// Retrieves grounded local excerpts for `qa` strictly respecting `SF_DATALESS` / cloud boundaries
/// and hardware-adaptive low-RAM byte caps. Fuses FTS5 lexical candidates with local dense
/// `semantic_vector` matches via Reciprocal Rank Fusion (`RRF`) whenever local vectors exist.
pub fn retrieve(conn: Option<&Connection>, req: &RagRequest) -> Result<RagContext> {
    retrieve_with_query_vector(conn, req, None, None)
}

/// Hybrid BM25 + dense vector RRF retrieval accepting an optional pre-encoded query vector
/// (and optional `semantic_vector.model` identifier). Falls back cleanly to lexical-only
/// retrieval when unindexed, offline, or when no local vectors exist.
pub fn retrieve_with_query_vector(
    conn: Option<&Connection>,
    req: &RagRequest,
    query_vector: Option<&[f32]>,
    model_id: Option<&str>,
) -> Result<RagContext> {
    retrieve_scoped(conn, req, query_vector, model_id, false)
}

pub(crate) fn search_snapshots(db: &Connection, req: &RagRequest) -> Result<RagContext> {
    retrieve_scoped(Some(db), req, None, None, true)
}

fn retrieve_scoped(
    conn: Option<&Connection>,
    req: &RagRequest,
    query_vector: Option<&[f32]>,
    model_id: Option<&str>,
    snapshots: bool,
) -> Result<RagContext> {
    let max_excerpts = req
        .max_excerpts
        .unwrap_or(DEFAULT_MAX_EXCERPTS)
        .clamp(1, 12);
    let max_total_bytes = req
        .max_total_bytes
        .unwrap_or_else(default_context_budget_bytes)
        .clamp(1024, 32 * 1024);
    let terms = extract_query_terms(&req.query);

    let mut candidates: Vec<CandidateExcerpt> = Vec::new();
    let mut skipped_cloud = 0usize;

    // 1. Explicit selected files take priority when provided.
    if !req.files.is_empty() {
        for raw_path in req.files.iter().take(MAX_SELECTED_FILES) {
            let path_str = raw_path.to_string_lossy().into_owned();
            let name = raw_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path_str)
                .to_string();

            // Check indexed catalog first (instantaneous, zero disk read).
            let mut from_db = false;
            if let Some(conn) = conn
                && let Ok(Some((doc_id, avail, body, mtime))) = conn
                    .prepare_cached(
                        "SELECT i.id, i.availability, d.body, coalesce(i.mtime, 0)
                         FROM item i LEFT JOIN document d ON d.id=i.id
                         WHERE i.path=?1",
                    )
                    .and_then(|mut s| {
                        s.query_row([&path_str], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, i64>(3)?,
                            ))
                        })
                        .optional()
                    })
            {
                if avail == "placeholder" {
                    skipped_cloud += 1;
                    continue;
                }
                if let Some(body) = body.filter(|b| !b.trim().is_empty()) {
                    from_db = true;
                    let page = if DocumentKind::for_path(raw_path) == Some(DocumentKind::Pdf) {
                        best_pdf_page(conn, doc_id, &body, &terms)
                    } else {
                        None
                    };
                    let source_text = page.map_or(body.as_str(), |(_, p)| p);
                    let (excerpt, hits) =
                        best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                    if !excerpt.is_empty() {
                        candidates.push(CandidateExcerpt {
                            path: path_str.clone(),
                            name: name.clone(),
                            pdf_page: page.map(|(n, _)| n),
                            excerpt,
                            matched_by: "selected_index",
                            score: hits.saturating_add(10),
                            mtime,
                        });
                    }
                }
            }

            // Fallback to safe direct local read if not yet in `document` table.
            if !from_db && let Ok(Some(outcome)) = read_local_file_text_safe(raw_path, false) {
                match outcome {
                    DirectReadOutcome::CloudPlaceholder => {
                        skipped_cloud += 1;
                    }
                    DirectReadOutcome::Text { body, pages } => {
                        let page = best_pdf_page_from_spans(&pages, &body, &terms);
                        let source_text = page.map_or(body.as_str(), |(_, p)| p);
                        let (excerpt, hits) =
                            best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                        if !excerpt.is_empty() {
                            candidates.push(CandidateExcerpt {
                                path: path_str,
                                name,
                                pdf_page: page.map(|(n, _)| n),
                                excerpt,
                                matched_by: "selected_local",
                                score: hits.saturating_add(10),
                                mtime: 0,
                            });
                        }
                    }
                }
            }
        }
    } else if let Some(scope_dir) = req.scope_dir.as_ref() {
        // 2. Directory-scoped retrieval over indexed local documents, with safe overview & unindexed fallbacks.
        let scope_prefix = normalize_scope_prefix(scope_dir);
        let overview_query = is_overview_query(&req.query);

        let mut seen_ids = HashSet::new();
        let mut rows_found: Vec<(i64, String, String, String, i64, &'static str)> = Vec::new();

        if let Some(conn) = conn {
            // Count skipped cloud-only files inside scope for transparent UX feedback.
            skipped_cloud = conn
                .prepare_cached(
                    "SELECT count(*) FROM item
                     WHERE availability='placeholder' AND kind='file'
                       AND instr(searchable_path, ?1)=1",
                )
                .and_then(|mut s| s.query_row([&scope_prefix], |r| r.get::<_, i64>(0)))
                .unwrap_or(0)
                .max(0) as usize;

            // Pass 2a: FTS5 trigram terms (>= 3 chars) for millisecond index-backed recall.
            let fts_terms: Vec<String> = terms
                .iter()
                .filter(|t| t.chars().count() >= 3 && !t.contains('\0'))
                .map(|t| crate::fts_phrase(t))
                .collect();

            if !fts_terms.is_empty() {
                let fts_query = fts_terms.join(" OR ");
                if let Ok(mut stmt) = conn.prepare_cached(
                    "SELECT i.id, i.path, i.display, d.body, coalesce(i.mtime, 0)
                     FROM content_fts
                     JOIN document d ON d.id=content_fts.rowid
                     JOIN item i ON i.id=d.id
                     WHERE content_fts MATCH ?1
                       AND i.availability IN ('local','provider_metadata_only')
                       AND instr(i.searchable_path, ?2)=1
                     ORDER BY rank
                     LIMIT 24",
                ) && let Ok(mapped) = stmt.query_map(params![fts_query, &scope_prefix], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                }) {
                    for row in mapped.flatten() {
                        if seen_ids.insert(row.0) {
                            rows_found.push((row.0, row.1, row.2, row.3, row.4, "fts5"));
                        }
                    }
                }
            }

            // Snapshot searches cannot fall back to the original files. Use the
            // bigram posting list even for documents outside the recent window.
            if snapshots {
                let grams: Vec<_> = terms
                    .iter()
                    .filter(|t| t.chars().count() == 2 && t.chars().all(is_cjk))
                    .collect();
                if !grams.is_empty() {
                    let mut stmt = conn.prepare_cached(
                        "SELECT i.id,i.path,i.display,d.body,i.mtime
                         FROM content_cjk_bigram b JOIN item i ON i.id=b.doc_id
                         JOIN document d ON d.id=i.id
                         WHERE b.gram IN (SELECT value FROM json_each(?1))
                         AND instr(i.searchable_path,?2)=1 AND i.availability='local'
                         GROUP BY i.id ORDER BY count(*) DESC,i.id DESC LIMIT 24",
                    )?;
                    let mapped = stmt.query_map(
                        params![serde_json::to_string(&grams)?, scope_prefix],
                        |r| {
                            Ok((
                                r.get(0)?,
                                r.get(1)?,
                                r.get(2)?,
                                r.get(3)?,
                                r.get(4)?,
                                "scope_scan",
                            ))
                        },
                    )?;
                    for row in mapped {
                        let row = row?;
                        if seen_ids.insert(row.0) {
                            rows_found.push(row);
                        }
                    }
                }
            }

            // Pass 2b: Short CJK / exact substring scan inside the scope directory if needed.
            if rows_found.len() < max_excerpts
                && (!snapshots
                    || terms.iter().any(|s| {
                        s.chars().count() == 1 || (s.chars().count() == 2 && !s.chars().all(is_cjk))
                    }))
                && !terms.is_empty()
                && let Ok(mut stmt) = conn.prepare_cached(
                    "SELECT i.id, i.path, i.display, d.body, coalesce(i.mtime, 0)
                     FROM document d
                     JOIN item i ON i.id=d.id
                     WHERE i.availability IN ('local','provider_metadata_only')
                       AND instr(i.searchable_path, ?1)=1
                     ORDER BY i.mtime DESC
                     LIMIT 120",
                )
                && let Ok(mapped) = stmt.query_map([&scope_prefix], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })
            {
                for row in mapped.flatten() {
                    if seen_ids.contains(&row.0) {
                        continue;
                    }
                    let lowered = norm(&row.3);
                    if terms.iter().any(|t| lowered.contains(t.as_str())) {
                        seen_ids.insert(row.0);
                        rows_found.push((row.0, row.1, row.2, row.3, row.4, "scope_scan"));
                    }
                }
            }

            // Pass 2v: Local dense vector retrieval (`semantic_vector`) fused with lexical hits via RRF.
            let semantic_matches: Vec<SemanticDocMatch> = if let Some(qv) = query_vector {
                if let Some(active_model) =
                    resolve_scope_vector_model(conn, &scope_prefix, qv.len(), model_id)
                {
                    retrieve_semantic_scope_matches(
                        conn,
                        &scope_prefix,
                        &active_model,
                        qv,
                        RAG_EXPLICIT_VEC_MIN_COSINE,
                        max_excerpts * 3,
                    )
                } else {
                    Vec::new()
                }
            } else if !rows_found.is_empty() {
                let seed_ids: Vec<i64> = rows_found.iter().map(|r| r.0).collect();
                if let Some((prf_model, prf_vec)) = build_prf_query_vector(conn, &seed_ids) {
                    retrieve_semantic_scope_matches(
                        conn,
                        &scope_prefix,
                        &prf_model,
                        &prf_vec,
                        RAG_PRF_VEC_MIN_COSINE,
                        max_excerpts * 2,
                    )
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            if !semantic_matches.is_empty() {
                let lexical_ids: Vec<i64> = rows_found.iter().map(|r| r.0).collect();
                let semantic_ids: Vec<i64> = semantic_matches.iter().map(|m| m.doc_id).collect();
                let fused = fuse_rrf_keys(
                    &lexical_ids,
                    &semantic_ids,
                    DEFAULT_RRF_K,
                    RAG_RRF_LEX_WEIGHT,
                    RAG_RRF_VEC_WEIGHT,
                );
                let mut lex_map: HashMap<i64, (String, String, String, i64, &'static str)> =
                    rows_found
                        .into_iter()
                        .map(|(id, p, n, b, m, by)| (id, (p, n, b, m, by)))
                        .collect();
                let mut sem_map: HashMap<i64, SemanticDocMatch> = semantic_matches
                    .into_iter()
                    .map(|m| (m.doc_id, m))
                    .collect();

                for (doc_id, rrf_score) in fused {
                    let score_int = (rrf_score * 1_000_000.0).round().max(1.0) as usize;
                    let lex = lex_map.remove(&doc_id);
                    let sem = sem_map.remove(&doc_id);
                    match (lex, sem) {
                        (Some((path, name, body, mtime, lex_by)), Some(_)) => {
                            let page = if DocumentKind::for_path(Path::new(&path))
                                == Some(DocumentKind::Pdf)
                            {
                                best_pdf_page(conn, doc_id, &body, &terms)
                            } else {
                                None
                            };
                            let source_text = page.map_or(body.as_str(), |(_, p)| p);
                            let (excerpt, _) =
                                best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                            if !excerpt.is_empty() {
                                candidates.push(CandidateExcerpt {
                                    path,
                                    name,
                                    pdf_page: page.map(|(n, _)| n),
                                    excerpt,
                                    matched_by: if lex_by == "fts5" || lex_by == "scope_scan" {
                                        "hybrid_rrf"
                                    } else {
                                        lex_by
                                    },
                                    score: score_int,
                                    mtime,
                                });
                            }
                        }
                        (Some((path, name, body, mtime, matched_by)), None) => {
                            let page = if DocumentKind::for_path(Path::new(&path))
                                == Some(DocumentKind::Pdf)
                            {
                                best_pdf_page(conn, doc_id, &body, &terms)
                            } else {
                                None
                            };
                            let source_text = page.map_or(body.as_str(), |(_, p)| p);
                            let (excerpt, _) =
                                best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                            if !excerpt.is_empty() {
                                candidates.push(CandidateExcerpt {
                                    path,
                                    name,
                                    pdf_page: page.map(|(n, _)| n),
                                    excerpt,
                                    matched_by,
                                    score: score_int,
                                    mtime,
                                });
                            }
                        }
                        (None, Some(sem)) => {
                            let pdf_page = if DocumentKind::for_path(Path::new(&sem.path))
                                == Some(DocumentKind::Pdf)
                            {
                                pdf_page_for_byte_span(
                                    conn,
                                    sem.doc_id,
                                    sem.chunk_start,
                                    sem.chunk_end,
                                )
                            } else {
                                None
                            };
                            let excerpt = excerpt_around_byte_span(
                                &sem.body,
                                sem.chunk_start,
                                sem.chunk_end,
                                MAX_EXCERPT_CHARS,
                            );
                            if !excerpt.is_empty() {
                                seen_ids.insert(sem.doc_id);
                                candidates.push(CandidateExcerpt {
                                    path: sem.path,
                                    name: sem.name,
                                    pdf_page,
                                    excerpt,
                                    matched_by: "semantic_vector",
                                    score: score_int,
                                    mtime: sem.mtime,
                                });
                            }
                        }
                        (None, None) => {}
                    }
                }
                if overview_query
                    && candidates.len() < max_excerpts
                    && let Ok(mut stmt) = conn.prepare_cached(
                        "SELECT i.id, i.path, i.display, d.body, coalesce(i.mtime, 0)
                         FROM document d
                         JOIN item i ON i.id=d.id
                         WHERE i.availability IN ('local','provider_metadata_only')
                           AND instr(i.searchable_path, ?1)=1
                         ORDER BY i.mtime DESC
                         LIMIT ?2",
                    )
                    && let Ok(mapped) =
                        stmt.query_map(params![&scope_prefix, (max_excerpts * 2) as i64], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, i64>(4)?,
                            ))
                        })
                {
                    for (doc_id, path, name, body, mtime) in mapped.flatten() {
                        if candidates.len() >= max_excerpts {
                            break;
                        }
                        if !seen_ids.insert(doc_id) {
                            continue;
                        }
                        let (excerpt, _) = best_excerpt_window(&body, &terms, MAX_EXCERPT_CHARS);
                        if !excerpt.is_empty() {
                            candidates.push(CandidateExcerpt {
                                path,
                                name,
                                pdf_page: None,
                                excerpt,
                                matched_by: "scope_recent",
                                score: 1,
                                mtime,
                            });
                        }
                    }
                }
            } else {
                // Pass 2c: Overview/summary questions (0 literal keyword hits, or explicit overview intent
                // that only matched 1-2 docs casually containing words like "目录"/"内容") top up with
                // the most recently modified indexed documents in this folder so `qa 总结一下目录内容` works.
                if !snapshots
                    && (rows_found.is_empty()
                        || (overview_query && rows_found.len() < max_excerpts))
                    && let Ok(mut stmt) = conn.prepare_cached(
                        "SELECT i.id, i.path, i.display, d.body, coalesce(i.mtime, 0)
                         FROM document d
                         JOIN item i ON i.id=d.id
                         WHERE i.availability IN ('local','provider_metadata_only')
                           AND instr(i.searchable_path, ?1)=1
                         ORDER BY i.mtime DESC
                         LIMIT ?2",
                    )
                    && let Ok(mapped) =
                        stmt.query_map(params![&scope_prefix, (max_excerpts * 2) as i64], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, i64>(4)?,
                            ))
                        })
                {
                    for row in mapped.flatten() {
                        if rows_found.len() >= max_excerpts {
                            break;
                        }
                        if seen_ids.insert(row.0) {
                            rows_found.push((row.0, row.1, row.2, row.3, row.4, "scope_recent"));
                        }
                    }
                }

                for (doc_id, path, name, body, mtime, matched_by) in rows_found {
                    let page =
                        if DocumentKind::for_path(Path::new(&path)) == Some(DocumentKind::Pdf) {
                            best_pdf_page(conn, doc_id, &body, &terms)
                        } else {
                            None
                        };
                    let source_text = page.map_or(body.as_str(), |(_, p)| p);
                    let (excerpt, hits) =
                        best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                    if !excerpt.is_empty() {
                        candidates.push(CandidateExcerpt {
                            path,
                            name,
                            pdf_page: page.map(|(n, _)| n),
                            excerpt,
                            matched_by,
                            score: hits,
                            mtime,
                        });
                    }
                }
            }
        }

        // Pass 2d: Safe direct local fallback when this folder has zero full-text indexed docs yet
        // (e.g. user tabbed into any local folder without adding it to Content Indexing).
        // Strictly skips SF_DATALESS / cloud placeholders, symlinks, and sensitive credentials.
        if !snapshots && candidates.is_empty() {
            let mut local_files: Vec<(PathBuf, i64)> = Vec::new();
            if let Some(conn) = conn
                && let Ok(mut stmt) = conn.prepare_cached(
                    "SELECT i.path, coalesce(i.mtime, 0)
                     FROM item i
                     WHERE i.kind='file'
                       AND i.availability IN ('local','provider_metadata_only')
                       AND instr(i.searchable_path, ?1)=1
                     ORDER BY i.mtime DESC
                     LIMIT 48",
                )
                && let Ok(mapped) = stmt.query_map([&scope_prefix], |r| {
                    Ok((PathBuf::from(r.get::<_, String>(0)?), r.get::<_, i64>(1)?))
                })
            {
                for (path, mtime) in mapped.flatten() {
                    if !is_blocked_direct_path(&path)
                        && matches!(DocumentKind::for_path(&path), Some(k) if k != DocumentKind::Image)
                    {
                        local_files.push((path, mtime));
                        if local_files.len() >= MAX_SCOPE_LOCAL_FILES {
                            break;
                        }
                    }
                }
            }
            if local_files.is_empty() {
                let (walked, walked_cloud) = collect_scope_local_files(scope_dir);
                local_files = walked;
                skipped_cloud = skipped_cloud.max(walked_cloud);
            }

            let mut matched_local = Vec::new();
            let mut fallback_local = Vec::new();
            for (path, mtime) in local_files {
                let Ok(Some(outcome)) = read_local_file_text_safe(&path, true) else {
                    continue;
                };
                match outcome {
                    DirectReadOutcome::CloudPlaceholder => {
                        skipped_cloud += 1;
                    }
                    DirectReadOutcome::Text { body, pages } => {
                        let page = best_pdf_page_from_spans(&pages, &body, &terms);
                        let source_text = page.map_or(body.as_str(), |(_, p)| p);
                        let (excerpt, hits) =
                            best_excerpt_window(source_text, &terms, MAX_EXCERPT_CHARS);
                        if excerpt.is_empty() {
                            continue;
                        }
                        let path_str = path.to_string_lossy().into_owned();
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&path_str)
                            .to_string();
                        let cand = CandidateExcerpt {
                            path: path_str,
                            name,
                            pdf_page: page.map(|(n, _)| n),
                            excerpt,
                            matched_by: if hits > 0 {
                                "scope_local"
                            } else {
                                "scope_local_recent"
                            },
                            score: hits,
                            mtime,
                        };
                        if hits > 0 {
                            matched_local.push(cand);
                        } else {
                            fallback_local.push(cand);
                        }
                    }
                }
            }
            if !matched_local.is_empty() {
                candidates.extend(matched_local);
                if overview_query && candidates.len() < max_excerpts {
                    let needed = max_excerpts.saturating_sub(candidates.len());
                    candidates.extend(fallback_local.into_iter().take(needed));
                }
            } else {
                candidates.extend(fallback_local);
            }
        }

        // Pass 2e: Safe zero-hydration directory inventory fallback when a non-empty folder has no
        // extractable text documents (e.g. scanned image PDFs, photo albums, media, or cloud files).
        if !snapshots
            && candidates.is_empty()
            && let Some(inventory) =
                build_scope_inventory_candidate(conn, scope_dir, &scope_prefix, &mut skipped_cloud)
        {
            candidates.push(inventory);
        }
    }

    // Rank by match hit density DESC, then recency DESC, then deterministic path.
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.mtime.cmp(&a.mtime))
            .then_with(|| a.path.cmp(&b.path))
    });

    // Keep the strongest direct evidence first, interleave structural matches
    // before budget enforcement. Never widen an explicit selection.
    if req.files.is_empty()
        && !terms.is_empty()
        && !is_overview_query(&req.query)
        && let (Some(db), Some(scope)) = (conn, req.scope_dir.as_ref())
        && let Ok(related) = sag::expand(db, &normalize_scope_prefix(scope), &terms, &candidates)
    {
        for (n, event) in related.into_iter().take(max_excerpts / 2).enumerate() {
            candidates.retain(|c| c.path != event.path);
            candidates.insert((2 * n + 1).min(candidates.len()), event);
        }
    }

    // Enforce per-file cap and total low-RAM byte budget.
    let mut citations = Vec::new();
    let mut per_file_count: HashMap<String, usize> = HashMap::new();
    let mut used_bytes = 0usize;
    let mut truncated = false;
    let mut prompt_context = String::new();

    for cand in candidates {
        if citations.len() >= max_excerpts {
            truncated = true;
            break;
        }
        let count = per_file_count.entry(cand.path.clone()).or_insert(0);
        if *count >= MAX_EXCERPTS_PER_FILE {
            continue;
        }
        let next_idx = citations.len() + 1;
        let header = match cand.pdf_page {
            Some(page) => format!("[{next_idx}] {} (P.{page})\n", cand.name),
            None => format!("[{next_idx}] {}\n", cand.name),
        };
        let block_len = header.len() + cand.excerpt.len() + 2;
        let mut excerpt = cand.excerpt;
        if used_bytes + block_len > max_total_bytes {
            let avail = max_total_bytes.saturating_sub(used_bytes + header.len() + 2);
            if avail < 120 {
                truncated = true;
                break;
            }
            let mut cut = avail.min(excerpt.len());
            while cut > 0 && !excerpt.is_char_boundary(cut) {
                cut -= 1;
            }
            excerpt.truncate(cut);
            truncated = true;
        }
        *count += 1;
        prompt_context.push_str(&header);
        prompt_context.push_str(&excerpt);
        prompt_context.push_str("\n\n");
        used_bytes = prompt_context.len();
        citations.push(RagCitation {
            index: next_idx,
            path: cand.path,
            name: cand.name,
            pdf_page: cand.pdf_page,
            excerpt,
            matched_by: cand.matched_by.to_string(),
        });
    }

    Ok(RagContext {
        citations,
        prompt_context: prompt_context.trim().to_string(),
        skipped_cloud,
        truncated,
    })
}

#[doc(hidden)]
pub mod perf_support {
    use crate::{
        Hit, Result,
        content::{BatchWorkerReply, PersistentExtractorWorker},
        pdf_text,
        semantic::{self, DEFAULT_RRF_K},
        vector::{
            DeltaOutcome, DeltaWatermark, Matrix, QuantizedMatrix, QuantizedMatrixCache,
            dot_blob_f32, dot_i8_i8, dot_i8_i8_scalar, fnv1a_64, pack, quantized_row_bytes,
            sidecar_path_for,
        },
    };
    use rusqlite::{Connection, params};
    use std::{
        ops::Range,
        path::{Path, PathBuf},
        time::Duration,
    };

    pub struct QuantizedBenchResult {
        pub total_top10_overlap: usize,
        pub queries_run: usize,
        pub ivf_clusters: usize,
        pub quantized_payload_bytes: usize,
        pub f16_payload_bytes: usize,
        pub quantized_row_bytes_768: usize,
    }

    pub fn bench_quantized_two_stage_vs_f16(
        vectors: &[Vec<f32>],
        queries: &[Vec<f32>],
        shortlist_k: usize,
    ) -> QuantizedBenchResult {
        let dims = queries[0].len();
        let mut exact = Matrix::<usize>::new(dims);
        let mut quant = QuantizedMatrix::<usize>::new(dims);
        let mut packed_blobs = Vec::with_capacity(vectors.len());
        for (i, v) in vectors.iter().enumerate() {
            let blob = pack(v);
            assert!(exact.push(i, &blob));
            assert!(quant.push(i, &blob));
            packed_blobs.push(blob);
        }
        assert_eq!(quant.dims(), dims);
        quant.ensure_ivf();

        let mut total_top10_overlap = 0usize;
        for query in queries {
            let mut exact_scores: Vec<(usize, f32)> = exact.scores(query).enumerate().collect();
            exact_scores.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let exact_top10: std::collections::HashSet<usize> =
                exact_scores.iter().take(10).map(|&(i, _)| i).collect();

            let two_stage = quant.two_stage_top_k(query, 10, shortlist_k, |idx| {
                dot_blob_f32(&packed_blobs[idx], query)
            });
            total_top10_overlap += two_stage
                .iter()
                .filter(|&&(idx, _)| exact_top10.contains(&idx))
                .count();
        }

        QuantizedBenchResult {
            total_top10_overlap,
            queries_run: queries.len(),
            ivf_clusters: quant.ivf_cluster_count(),
            quantized_payload_bytes: quant.vector_payload_bytes(),
            f16_payload_bytes: vectors.len() * dims * 2,
            quantized_row_bytes_768: quantized_row_bytes(768),
        }
    }

    pub struct IncrementalCacheStats {
        pub initial_rows: usize,
        pub after_append_rows: usize,
        pub full_loads: usize,
        pub delta_appends: usize,
        pub warm_sidecar_hits: usize,
        pub warm_full_loads: usize,
        pub sidecar_path: Option<PathBuf>,
        pub top_row_id_after_append: i64,
    }

    pub fn verify_incremental_append_and_sidecar(
        db_path: &Path,
        dims: usize,
        initial_vectors: &[Vec<f32>],
        appended_vectors: &[Vec<f32>],
        query: &[f32],
    ) -> Result<IncrementalCacheStats> {
        let model_id = "test-quant-model@v1";
        let (writer, _lease) = crate::open_write(db_path, false)?;
        let insert_vec = |conn: &Connection, id: i64, vec: &[f32]| -> Result<()> {
            let path = format!("/tmp/inc-{id}.txt");
            conn.execute(
                "INSERT INTO item(id,path,display,kind,availability,name,full,initials,searchable_path,mtime)
                 VALUES(?1,?2,?3,'file','local',?3,'','',?2,?1)",
                params![id, path, format!("inc-{id}.txt")],
            )?;
            conn.execute(
                "INSERT INTO document(id,body,normalized) VALUES(?1,'body text','body text')",
                [id],
            )?;
            conn.execute(
                "INSERT INTO document_state(id,stamp) VALUES(?1,'0:0:9:1:0:text-v1')",
                [id],
            )?;
            conn.execute(
                "INSERT INTO semantic_chunk(id,document_id,start_byte,end_byte) VALUES(?1,?1,0,9)",
                [id],
            )?;
            conn.execute(
                "INSERT INTO semantic_vector(model,chunk_id,vector) VALUES(?1,?2,?3)",
                params![model_id, id, pack(vec)],
            )?;
            Ok(())
        };

        for (i, v) in initial_vectors.iter().enumerate() {
            insert_vec(&writer, (i + 1) as i64, v)?;
        }

        let reader = crate::open_read(db_path)?;
        let scope_hash = fnv1a_64(model_id.as_bytes());
        let sidecar = sidecar_path_for(&reader, model_id);
        let mut cache = QuantizedMatrixCache::<i64>::default();

        let load_fn = |snapshot: &Connection| -> Result<(QuantizedMatrix<i64>, DeltaWatermark)> {
            let mut m = QuantizedMatrix::new(dims);
            let mut wm = DeltaWatermark::default();
            let mut stmt = snapshot.prepare_cached(
                "SELECT chunk_id, vector FROM semantic_vector WHERE model=?1 ORDER BY chunk_id ASC",
            )?;
            let mut rows = stmt.query([model_id])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                wm.sql_count_le += 1;
                wm.sql_sum_le = wm.sql_sum_le.wrapping_add(id);
                let blob = row.get_ref(1)?.as_blob()?;
                m.push_with_id(id, id, blob);
            }
            Ok((m, wm))
        };
        let delta_fn = |snapshot: &Connection,
                        matrix: &mut QuantizedMatrix<i64>,
                        wm: &mut DeltaWatermark|
         -> Result<DeltaOutcome> {
            let max_id = matrix.max_row_id();
            let (c_le, s_le, c_gt): (i64, i64, i64) = snapshot.query_row(
                "SELECT count(*) FILTER (WHERE chunk_id<=?2),
                        coalesce(sum(chunk_id) FILTER (WHERE chunk_id<=?2), 0),
                        count(*) FILTER (WHERE chunk_id>?2)
                 FROM semantic_vector WHERE model=?1",
                params![model_id, max_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if c_le != wm.sql_count_le || s_le != wm.sql_sum_le || c_gt <= 0 {
                return Ok(DeltaOutcome::NeedFullReload);
            }
            let mut stmt = snapshot.prepare_cached(
                "SELECT chunk_id, vector FROM semantic_vector WHERE model=?1 AND chunk_id>?2 ORDER BY chunk_id ASC",
            )?;
            let mut rows = stmt.query(params![model_id, max_id])?;
            let mut batch = Vec::new();
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let blob: Vec<u8> = row.get(1)?;
                wm.sql_count_le += 1;
                wm.sql_sum_le = wm.sql_sum_le.wrapping_add(id);
                batch.push((id, id, blob));
            }
            let added = matrix.append_rows(batch);
            Ok(DeltaOutcome::Applied(added))
        };

        let initial_rows = {
            let tx = reader.unchecked_transaction()?;
            let m = cache.get_or_update(
                &tx,
                "vec_generation",
                model_id,
                dims,
                scope_hash,
                sidecar.as_deref(),
                delta_fn,
                load_fn,
            )?;
            let n = m.len();
            tx.commit()?;
            n
        };

        // Insert delta vectors into SQLite (advancing vec_generation).
        let base_id = initial_vectors.len() as i64;
        for (i, v) in appended_vectors.iter().enumerate() {
            insert_vec(&writer, base_id + (i + 1) as i64, v)?;
        }

        let (after_append_rows, top_row_id_after_append) = {
            let tx = reader.unchecked_transaction()?;
            let m = cache.get_or_update(
                &tx,
                "vec_generation",
                model_id,
                dims,
                scope_hash,
                sidecar.as_deref(),
                delta_fn,
                load_fn,
            )?;
            let top = m.shortlist(query, 1);
            let top_id = top.first().map_or(0, |&(idx, _)| m.rows[idx]);
            let n = m.len();
            tx.commit()?;
            (n, top_id)
        };

        // Cold cache warm-start from private 0o600 binary sidecar (zero SQLite full load!).
        let mut warm_cache = QuantizedMatrixCache::<i64>::default();
        {
            let tx = reader.unchecked_transaction()?;
            let m = warm_cache.get_or_update(
                &tx,
                "vec_generation",
                model_id,
                dims,
                scope_hash,
                sidecar.as_deref(),
                delta_fn,
                load_fn,
            )?;
            assert_eq!(m.len(), after_append_rows);
            tx.commit()?;
        }

        drop((reader, writer, _lease));
        Ok(IncrementalCacheStats {
            initial_rows,
            after_append_rows,
            full_loads: cache.full_load_count(),
            delta_appends: cache.delta_append_count(),
            warm_sidecar_hits: warm_cache.sidecar_hit_count(),
            warm_full_loads: warm_cache.full_load_count(),
            sidecar_path: sidecar,
            top_row_id_after_append,
        })
    }

    pub fn pack_vector(values: &[f32]) -> Vec<u8> {
        pack(values)
    }

    pub fn dot_i8_pair(a: &[i8], b: &[i8]) -> (i32, i32) {
        (dot_i8_i8(a, b), dot_i8_i8_scalar(a, b))
    }

    pub fn vector_limit_for_memory(dims: i64, ram_bytes: u64) -> i64 {
        semantic::vector_limit_for_memory(dims, ram_bytes)
    }

    pub fn chunk_ranges(body: &str) -> Vec<Range<usize>> {
        semantic::chunk_ranges(body)
    }

    pub fn fuse_hybrid_rrf(lexical: Vec<Hit>, semantic: Vec<Hit>, limit: usize) -> Vec<Hit> {
        semantic::fuse_hybrid_rrf(lexical, semantic, limit, DEFAULT_RRF_K)
    }

    pub fn best_excerpt_with_offsets(
        body: &str,
        terms: &[String],
        max_chars: usize,
    ) -> (String, usize, usize, usize) {
        super::best_excerpt_window_with_offsets(body, terms, max_chars)
    }

    pub type PdfPagesOut = (String, Vec<(u32, usize, usize)>);
    pub type WorkerBatchOut = (Vec<Result<Option<Vec<u8>>>>, usize);

    pub fn extract_pdf_pages(bytes: &[u8]) -> Result<PdfPagesOut> {
        let ext = pdf_text::extract(bytes)?;
        let pages = ext
            .pages
            .into_iter()
            .map(|p| (p.number, p.start, p.end))
            .collect();
        Ok((ext.body, pages))
    }

    pub fn run_persistent_worker_requests(
        executable: &Path,
        args: &[&str],
        payloads: &[&[u8]],
        timeout: Duration,
    ) -> Result<WorkerBatchOut> {
        let mut worker = PersistentExtractorWorker::new(
            executable.to_path_buf(),
            args.iter().map(|s| (*s).to_owned()).collect(),
            None,
            4 * 1024 * 1024,
            timeout,
        );
        let mut results = Vec::with_capacity(payloads.len());
        for p in payloads {
            match worker.extract_bytes(p, Some(timeout)) {
                Ok(BatchWorkerReply::Ok(data)) => results.push(Ok(Some(data))),
                Ok(BatchWorkerReply::Rejected(_) | BatchWorkerReply::UnsupportedBatch) => {
                    results.push(Ok(None))
                }
                Err(err) => results.push(Err(err)),
            }
        }
        let restarts = worker.restart_count();
        drop(worker);
        Ok((results, restarts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_retrieval_returns_citations_respects_budget_and_skips_cloud_placeholders() -> Result<()>
    {
        let dir = std::fs::canonicalize(std::env::temp_dir())?
            .join(format!("lumen-rag-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = dir.join("project");
        std::fs::create_dir_all(&project)?;
        let db = dir.join("index.sqlite");
        let (writer, _lease) = crate::open_write(&db, false)?;
        let p_contract = project.join("contract.md");
        let p_notes = project.join("notes.md");
        let p_cloud = project.join("cloud-only.pdf");
        std::fs::write(
            &p_contract,
            "Section 4. Penalty clause: Late delivery incurs a 2% weekly liquidated damages fee.",
        )?;
        std::fs::write(&p_notes, "违约金条款：逾期交付按每周 2% 计算违约金。")?;

        let s_contract = p_contract.to_string_lossy().into_owned();
        let s_notes = p_notes.to_string_lossy().into_owned();
        let s_cloud = p_cloud.to_string_lossy().into_owned();
        writer.execute(
            "INSERT INTO item(id,path,display,kind,availability,name,full,initials,searchable_path,mtime)
             VALUES(1,?1,'contract.md','file','local','contract.md','','',?2,100),
                   (2,?3,'notes.md','file','local','notes.md','','',?4,200),
                   (3,?5,'cloud-only.pdf','file','placeholder','cloud-only.pdf','','',?6,300)",
            params![
                s_contract,
                norm(&s_contract),
                s_notes,
                norm(&s_notes),
                s_cloud,
                norm(&s_cloud)
            ],
        )?;
        writer.execute_batch(
            "INSERT INTO document(id,body,normalized)
             VALUES(1,'Section 4. Penalty clause: Late delivery incurs a 2% weekly liquidated damages fee.',
                      'section 4. penalty clause: late delivery incurs a 2% weekly liquidated damages fee.'),
                   (2,'违约金条款：逾期交付按每周 2% 计算违约金。',
                      '违约金条款：逾期交付按每周 2% 计算违约金。');
             INSERT INTO content_fts(rowid,body)
             VALUES(1,'section 4. penalty clause: late delivery incurs a 2% weekly liquidated damages fee.'),
                   (2,'违约金条款：逾期交付按每周 2% 计算违约金。');",
        )?;
        drop(writer);

        let reader = crate::open_read(&db)?;

        // 1. English directory-scoped FTS5 recall + cloud skip accounting
        let ctx_en = retrieve(
            Some(&reader),
            &RagRequest {
                query: "What is the penalty clause for late delivery?".to_string(),
                scope_dir: Some(project.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_en.skipped_cloud, 1);
        assert_eq!(ctx_en.citations.len(), 1);
        assert_eq!(ctx_en.citations[0].index, 1);
        assert_eq!(ctx_en.citations[0].name, "contract.md");
        assert!(ctx_en.prompt_context.contains("[1] contract.md"));

        // 2. Chinese directory-scoped recall
        let ctx_zh = retrieve(
            Some(&reader),
            &RagRequest {
                query: "违约金怎么算？".to_string(),
                scope_dir: Some(project.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_zh.citations.len(), 1);
        assert_eq!(ctx_zh.citations[0].name, "notes.md");

        // 3. Direct selected local file read (even unindexed)
        let unindexed = project.join("fresh.txt");
        std::fs::write(
            &unindexed,
            "Launch checklist: verify low-RAM budgets on 8GB laptops.",
        )?;
        let ctx_sel = retrieve(
            Some(&reader),
            &RagRequest {
                query: "What is on the launch checklist?".to_string(),
                files: vec![unindexed],
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_sel.citations.len(), 1);
        assert_eq!(ctx_sel.citations[0].matched_by, "selected_local");
        assert!(ctx_sel.citations[0].excerpt.contains("8GB laptops"));

        // 4. Multi-page PDF citation resolves exact page number for preview jump
        let p_pdf = project.join("manual.pdf");
        let s_pdf = p_pdf.to_string_lossy().into_owned();
        let page1 = "Page one overview and installation guide.\n";
        let page2 = "Page two warranty terms: battery replacement is covered for 24 months.\n";
        let full_pdf = format!("{page1}{page2}");
        drop(reader);
        let (writer2, _lease2) = crate::open_write(&db, false)?;
        writer2.execute(
            "INSERT INTO item(id,path,display,kind,availability,name,full,initials,searchable_path,mtime)
             VALUES(4,?1,'manual.pdf','file','local','manual.pdf','','',?2,400)",
            params![s_pdf, norm(&s_pdf)],
        )?;
        writer2.execute(
            "INSERT INTO document(id,body,normalized) VALUES(4,?1,?2)",
            params![full_pdf, norm(&full_pdf)],
        )?;
        writer2.execute(
            "INSERT INTO content_fts(rowid,body) VALUES(4,?1)",
            params![norm(&full_pdf)],
        )?;
        writer2.execute(
            "CREATE TABLE IF NOT EXISTS pdf_page(document_id INTEGER NOT NULL, page INTEGER NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, PRIMARY KEY(document_id, page))",
            [],
        )?;
        writer2.execute(
            "INSERT INTO pdf_page VALUES(4,1,0,?1),(4,2,?1,?2)",
            params![page1.len() as u32, full_pdf.len() as u32],
        )?;
        drop(writer2);
        let reader2 = crate::open_read(&db)?;
        let ctx_pdf = retrieve(
            Some(&reader2),
            &RagRequest {
                query: "How long is battery replacement warranty?".to_string(),
                scope_dir: Some(project.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_pdf.citations.len(), 1);
        assert_eq!(ctx_pdf.citations[0].name, "manual.pdf");
        assert_eq!(ctx_pdf.citations[0].pdf_page, Some(2));
        assert!(ctx_pdf.prompt_context.contains("[1] manual.pdf (P.2)"));

        // 5. General summary question with 0 literal keyword matches falls back to recent indexed docs
        let ctx_summary = retrieve(
            Some(&reader2),
            &RagRequest {
                query: "总结一下这个文件夹的核心要点".to_string(),
                scope_dir: Some(project.clone()),
                ..Default::default()
            },
        )?;
        assert!(
            !ctx_summary.citations.is_empty(),
            "summary question should return recent indexed docs in folder"
        );
        assert_eq!(ctx_summary.citations[0].matched_by, "scope_recent");

        // 6. Unindexed folder (conn = None) safely reads local resident Markdown/RTF & skips secrets
        let unindexed_dir = dir.join("unindexed-folder");
        std::fs::create_dir_all(&unindexed_dir)?;
        std::fs::write(
            unindexed_dir.join("roadmap.md"),
            "# Q3 Roadmap\nShip cross-platform RAG Q&A with clickable citations.",
        )?;
        std::fs::write(unindexed_dir.join("auth.json"), r#"{"token":"secret"}"#)?;
        let ctx_unindexed_kw = retrieve(
            None,
            &RagRequest {
                query: "What is on the Q3 roadmap?".to_string(),
                scope_dir: Some(unindexed_dir.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_unindexed_kw.citations.len(), 1);
        assert_eq!(ctx_unindexed_kw.citations[0].name, "roadmap.md");
        assert_eq!(ctx_unindexed_kw.citations[0].matched_by, "scope_local");
        assert!(!ctx_unindexed_kw.prompt_context.contains("secret"));

        let ctx_unindexed_sum = retrieve(
            None,
            &RagRequest {
                query: "总结一下这里的内容".to_string(),
                scope_dir: Some(unindexed_dir),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_unindexed_sum.citations.len(), 1);
        assert_eq!(
            ctx_unindexed_sum.citations[0].matched_by,
            "scope_local_recent"
        );

        // 7. Folder with only scanned PDFs (no extractable text) + images falls back to metadata inventory
        //    and strictly excludes sensitive credential files.
        let scanned_dir = dir.join("补充材料");
        let photo_sub = scanned_dir.join("证件照");
        std::fs::create_dir_all(&photo_sub)?;
        std::fs::write(scanned_dir.join("毕业证 扫描.pdf"), b"%PDF-1.4\n%%EOF\n")?;
        std::fs::write(photo_sub.join("证件照.jpg"), b"\xff\xd8\xff\xd9")?;
        std::fs::write(scanned_dir.join(".env"), b"SECRET=123")?;
        std::fs::write(scanned_dir.join("secrets.json"), b"{\"k\":\"v\"}")?;
        let ctx_inventory = retrieve(
            None,
            &RagRequest {
                query: "总结一下目录内容".to_string(),
                scope_dir: Some(scanned_dir.clone()),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_inventory.citations.len(), 1);
        assert_eq!(ctx_inventory.citations[0].matched_by, "scope_inventory");
        assert_eq!(ctx_inventory.citations[0].name, "补充材料");
        assert!(ctx_inventory.prompt_context.contains("毕业证 扫描.pdf"));
        assert!(ctx_inventory.prompt_context.contains("证件照.jpg"));
        assert!(ctx_inventory.prompt_context.contains("no text layer"));
        assert!(!ctx_inventory.prompt_context.contains("secrets.json"));
        assert!(!ctx_inventory.prompt_context.contains(".env"));

        // 8. Overview query tops up multiple docs even when one doc casually matches "内容".
        let overview_dir = dir.join("overview-multi");
        std::fs::create_dir_all(&overview_dir)?;
        std::fs::write(overview_dir.join("alpha.md"), "目录内容清单：第一部分。")?;
        std::fs::write(overview_dir.join("beta.md"), "Architecture design notes.")?;
        let ctx_overview = retrieve(
            None,
            &RagRequest {
                query: "总结一下目录内容".to_string(),
                scope_dir: Some(overview_dir),
                ..Default::default()
            },
        )?;
        assert_eq!(ctx_overview.citations.len(), 2);

        // 9. Truly empty folder still yields 0 citations so the empty notice is displayed.
        let empty_dir = dir.join("truly-empty");
        std::fs::create_dir_all(&empty_dir)?;
        let ctx_empty = retrieve(
            None,
            &RagRequest {
                query: "总结一下目录内容".to_string(),
                scope_dir: Some(empty_dir),
                ..Default::default()
            },
        )?;
        assert!(ctx_empty.citations.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn rag_retrieve_reuses_persisted_vector_sidecar_and_scopes_accurately() -> Result<()> {
        let dir = std::fs::canonicalize(std::env::temp_dir())?
            .join(format!("lumen-rag-sidecar-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("workspace");
        let scope_a = root.join("alpha");
        let scope_b = root.join("beta");
        std::fs::create_dir_all(&scope_a)?;
        std::fs::create_dir_all(&scope_b)?;
        let db = dir.join("index.sqlite");

        let p_a_hit = scope_a.join("resilience.md");
        let p_a_miss = scope_a.join("unrelated.md");
        let p_b_hit = scope_b.join("outside-scope.md");
        let body_a_hit = "系统架构指南：跨机房双活容灾自动故障切换与零停机恢复设计。";
        let body_a_miss = "办公室采购清单：打印纸、订书机与中性笔。";
        let body_b_hit = "同主题但位于 beta 目录之外的高可用架构文档。";
        std::fs::write(&p_a_hit, body_a_hit)?;
        std::fs::write(&p_a_miss, body_a_miss)?;
        std::fs::write(&p_b_hit, body_b_hit)?;

        crate::scan(
            &db,
            &crate::Scope {
                roots: vec![root.clone()],
                documents: true,
                content_roots: Some(vec![root.clone()]),
                ..Default::default()
            },
        )?;
        let (writer, _lease) = crate::open_write(&db, false)?;
        let model = "rag-sidecar-test@16";
        let mut qvec = vec![0.0_f32; 16];
        qvec[0] = 1.0;
        let mut v_hit = vec![0.0_f32; 16];
        v_hit[0] = 0.96;
        v_hit[1] = (1.0 - 0.96_f32 * 0.96).sqrt();
        let mut v_miss = vec![0.0_f32; 16];
        v_miss[2] = 1.0;

        for (path, body, vec) in [
            (&p_a_hit, body_a_hit, &v_hit),
            (&p_a_miss, body_a_miss, &v_miss),
            (&p_b_hit, body_b_hit, &v_hit),
        ] {
            let id: i64 = writer.query_row(
                "SELECT id FROM item WHERE path=?1",
                [path.to_str().unwrap()],
                |r| r.get(0),
            )?;
            writer.execute(
                "INSERT OR REPLACE INTO document(id,body,normalized) VALUES(?1,?2,?3)",
                params![id, body, norm(body)],
            )?;
            writer.execute(
                "INSERT OR REPLACE INTO document_state(id,stamp) VALUES(?1,'0:0:80:1:0:text-v1')",
                [id],
            )?;
            writer.execute(
                "INSERT OR REPLACE INTO semantic_chunk(id,document_id,start_byte,end_byte) VALUES(?1,?1,0,?2)",
                params![id, body.len() as i64],
            )?;
            writer.execute(
                "INSERT OR REPLACE INTO semantic_vector(model,chunk_id,vector) VALUES(?1,?2,?3)",
                params![model, id, crate::vector::pack(vec)],
            )?;
        }
        drop((writer, _lease));

        let reader = crate::open_read(&db)?;
        let sidecar = sidecar_path_for(&reader, model).expect("disk db sidecar path");

        // 1. First query populates the private 0o600 sidecar on disk.
        {
            let mut caches = rag_semantic_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            caches.clear();
        }
        let ctx1 = retrieve_with_query_vector(
            Some(&reader),
            &RagRequest {
                query: "disaster recovery failover".into(),
                scope_dir: Some(scope_a.clone()),
                ..Default::default()
            },
            Some(&qvec),
            Some(model),
        )?;
        assert!(
            sidecar.is_file(),
            "expected persisted sidecar at {sidecar:?}"
        );
        assert_eq!(ctx1.citations.len(), 1);
        assert_eq!(ctx1.citations[0].name, "resilience.md");
        assert_eq!(ctx1.citations[0].matched_by, "semantic_vector");

        // 2. Evict in-memory cache so the next call MUST warm-start from the persisted sidecar
        //    file on disk (zero full SQLite BLOB scan, zero k-means!).
        {
            let mut caches = rag_semantic_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            caches.clear();
        }
        let reuse_before = RAG_SIDECAR_REUSE_HITS.load(Ordering::Relaxed);
        let ctx2 = retrieve_with_query_vector(
            Some(&reader),
            &RagRequest {
                query: "disaster recovery failover".into(),
                scope_dir: Some(scope_a.clone()),
                ..Default::default()
            },
            Some(&qvec),
            Some(model),
        )?;
        let reuse_after = RAG_SIDECAR_REUSE_HITS.load(Ordering::Relaxed);
        assert!(
            reuse_after > reuse_before,
            "cold RAG query must reuse persisted vector sidecar instead of full SQLite scan"
        );
        assert_eq!(ctx2.citations.len(), 1);
        assert_eq!(ctx2.citations[0].name, "resilience.md");
        // Strictly scoped to `alpha/`: `outside-scope.md` in `beta/` must NOT leak in.
        assert!(
            !ctx2.citations.iter().any(|c| c.name == "outside-scope.md"),
            "out-of-scope document leaked into scoped RAG results"
        );

        // 3. Corrupt sidecar must cleanly fall back and recover accurate results.
        {
            let mut caches = rag_semantic_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            caches.clear();
        }
        let mut raw = std::fs::read(&sidecar)?;
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        std::fs::write(&sidecar, &raw)?;
        let ctx3 = retrieve_with_query_vector(
            Some(&reader),
            &RagRequest {
                query: "disaster recovery failover".into(),
                scope_dir: Some(scope_a),
                ..Default::default()
            },
            Some(&qvec),
            Some(model),
        )?;
        assert_eq!(ctx3.citations.len(), 1);
        assert_eq!(ctx3.citations[0].name, "resilience.md");

        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
