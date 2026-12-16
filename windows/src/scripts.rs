//! Non-recursive local custom script catalog (`.ps1`/`.cmd`/`.bat`) and bounded runner.

use crate::bookmarks::is_resident_local_file;
use crate::preview::is_verified_local_directory;
use crate::protocol::{ScriptEntryView, ScriptOutputView};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HEADER_LIMIT: usize = 8 * 1024;
/// Hard execution timeout cap (`30s`).
pub const HARD_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum captured stdout/stderr byte cap (`256 KiB` per stream).
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const TRUNCATION_MARKER: &str = "\n[output truncated]";

/// Execution presentation mode parsed from `@lumen.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScriptMode {
    #[default]
    Compact,
    FullOutput,
    Silent,
    Inline,
    Background(u64),
}

impl ScriptMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::FullOutput => "fullOutput",
            Self::Silent => "silent",
            Self::Inline => "inline",
            Self::Background(_) => "no-view",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "fullOutput" | "full_output" => Self::FullOutput,
            "silent" => Self::Silent,
            "inline" => Self::Inline,
            _ => Self::Compact,
        }
    }
}

/// Discovered user script entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptEntry {
    rule: Option<ContextRule>,
    pub id: String,
    pub title: String,
    pub alias: String,
    pub description: String,
    pub path: PathBuf,
    pub mode: ScriptMode,
    pub argument: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
struct ContextRule {
    types: Vec<String>,
    #[serde(default)]
    apps: Vec<String>,
    #[serde(default)]
    extensions: Vec<String>,
}
impl ScriptEntry {
    pub fn suggested(&self, ctx: &crate::protocol::CapturedContextView) -> bool {
        let Some(rule) = &self.rule else {
            return false;
        };
        if !rule.apps.is_empty()
            && !rule.apps.iter().any(|app| {
                ctx.app_name
                    .as_ref()
                    .is_some_and(|n| app.eq_ignore_ascii_case(n))
            })
        {
            return false;
        }
        rule.types.iter().any(|kind| match kind.as_str() {
            "text" => ctx.text.is_some(),
            "url" => ctx.text.as_deref().map(str::trim).is_some_and(|s| {
                ["https://", "http://"].iter().any(|p| {
                    s.strip_prefix(p)
                        .is_some_and(|tail| !tail.is_empty() && !tail.contains(char::is_whitespace))
                })
            }),
            "files" => {
                !ctx.paths.is_empty()
                    && (rule.extensions.is_empty()
                        || ctx.paths.iter().all(|path| {
                            Path::new(path)
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|ext| {
                                    rule.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
                                })
                        }))
            }
            _ => false,
        })
    }
}

impl ScriptEntry {
    /// Converts this entry into its WebView2 protocol DTO.
    pub fn to_view(&self) -> ScriptEntryView {
        ScriptEntryView {
            id: self.id.clone(),
            title: self.title.clone(),
            alias: self.alias.clone(),
            description: self.description.clone(),
            path: self.path.display().to_string(),
            mode: self.mode.as_str().to_string(),
            argument: self.argument.clone(),
        }
    }
}

/// Parses `@lumen.*` header metadata from the first `8 KiB` of a `.ps1`/`.cmd`/`.bat` script.
pub fn parse_script_header(
    bytes: &[u8],
    eof: bool,
    path: PathBuf,
    fallback_title: &str,
) -> ScriptEntry {
    let slice = &bytes[..bytes.len().min(HEADER_LIMIT)];
    let mut start = if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };

    let mut title = fallback_title.to_string();
    let mut alias = String::new();
    let mut description = String::new();
    let mut mode = ScriptMode::Compact;
    let mut argument = None;
    let mut seen = HashSet::new();

    while start < slice.len() {
        let mut end = start;
        while end < slice.len() && slice[end] != b'\n' && slice[end] != b'\r' {
            end += 1;
        }
        let line_bytes = &slice[start..end];
        if end < slice.len() && slice[end] == b'\r' && slice.get(end + 1) == Some(&b'\n') {
            start = end + 2;
        } else {
            start = end + 1;
        }

        if end == slice.len() && (!eof || bytes.len() > HEADER_LIMIT) {
            break;
        }
        if line_bytes.len() > 1024 || line_bytes.contains(&0) {
            continue;
        }
        let Ok(line) = std::str::from_utf8(line_bytes) else {
            continue;
        };
        let Some(comment) = strip_script_comment(line) else {
            continue;
        };
        let header = comment.trim_start();
        if !header.starts_with("@lumen.") {
            continue;
        }
        let Some(split_idx) = header.find(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let key = &header[..split_idx];
        let mut val = header[split_idx..].trim_start();
        if let Some(after_eq) = val.strip_prefix('=') {
            val = after_eq.trim_start();
        }
        let val = val.trim_end();
        if val.is_empty() || val.chars().any(char::is_control) {
            continue;
        }
        if !seen.insert(key.to_string()) {
            continue;
        }
        match key {
            "@lumen.title" => title = val.to_string(),
            "@lumen.alias" => alias = val.to_string(),
            "@lumen.description" => description = val.to_string(),
            "@lumen.mode" => mode = ScriptMode::parse(val),
            "@lumen.argument1" => argument = Some(val.to_string()),
            _ => {}
        }
    }

    let id = format!("script:{}", path.display());
    ScriptEntry {
        rule: None,
        id,
        title,
        alias,
        description,
        path,
        mode,
        argument,
    }
}

fn strip_script_comment(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('#') {
        return Some(rest);
    }
    if let Some(rest) = trimmed.strip_prefix("::") {
        return Some(rest);
    }
    if let Some(rest) = trimmed.strip_prefix("//") {
        return Some(rest);
    }
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("REM") {
        let after = &trimmed[3..];
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            return Some(after);
        }
    }
    None
}

fn is_supported_script_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ext.eq_ignore_ascii_case("ps1")
        || ext.eq_ignore_ascii_case("cmd")
        || ext.eq_ignore_ascii_case("bat")
}

#[derive(serde::Deserialize)]
struct Manifest {
    name: String,
    title: String,
    commands: Vec<PluginCommand>,
}
#[derive(serde::Deserialize)]
struct PluginCommand {
    context: Option<ContextRule>,
    name: String,
    title: String,
    description: Option<String>,
    mode: String,
    arguments: Option<Vec<PluginArgument>>,
}
#[derive(serde::Deserialize)]
struct PluginArgument {
    placeholder: String,
}

fn extension_entries(folder: &Path) -> Option<Vec<ScriptEntry>> {
    if !is_verified_local_directory(folder) {
        return None;
    }
    let manifest = folder.join("package.json");
    if !is_resident_local_file(&manifest) {
        return None;
    }
    let (data, true) = read_header_non_hydrating(&manifest)? else {
        return None;
    };
    let pkg: Manifest = serde_json::from_slice(&data).ok()?;
    let mut seen = HashSet::new();
    Some(
        pkg.commands
            .into_iter()
            .filter_map(|cmd| {
                let mode = match cmd.mode.as_str() {
                    "no-view" => ScriptMode::Background(0),
                    "view" => ScriptMode::FullOutput,
                    _ => return None,
                };
                let args = cmd.arguments.unwrap_or_default();
                if args.len() > 1
                    || cmd.name.is_empty()
                    || !cmd.name.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                    })
                    || !seen.insert(cmd.name.clone())
                {
                    return None;
                }
                let path = folder.join(format!("{}.ps1", cmd.name));
                if !is_resident_local_file(&path) {
                    return None;
                }
                Some(ScriptEntry {
                    rule: cmd.context,
                    id: format!("script:{}", path.display()),
                    title: format!("{} · {}", pkg.title, cmd.title),
                    alias: cmd.name,
                    description: cmd.description.unwrap_or_else(|| pkg.name.clone()),
                    path,
                    mode,
                    argument: args.into_iter().next().map(|a| a.placeholder),
                })
            })
            .collect(),
    )
}

use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicU64, Ordering},
};
static ACTIVE: LazyLock<Mutex<std::collections::HashMap<u64, bool>>> =
    LazyLock::new(Default::default);
pub fn start_job() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    ACTIVE.lock().unwrap().insert(id, false);
    id
}
pub fn cancel_job(id: u64) {
    if let Some(flag) = ACTIVE.lock().unwrap().get_mut(&id) {
        *flag = true;
    }
}
pub fn finish_job(id: u64) -> bool {
    ACTIVE.lock().unwrap().remove(&id).unwrap_or(false)
}

/// Discovered local script catalog.
#[derive(Clone, Debug, Default)]
pub struct ScriptCatalog {
    entries: Vec<ScriptEntry>,
}

impl ScriptCatalog {
    /// Returns the default scripts folder (portable or per-user).
    pub fn default_folder() -> PathBuf {
        #[cfg(windows)]
        {
            crate::paths::lumen_data_dir().join("Scripts")
        }
        #[cfg(not(windows))]
        {
            crate::paths::lumen_data_dir().join("scripts")
        }
    }

    /// Non-recursively scans `folder` (or default folder if `None`), rejecting symlinks & cloud placeholders.
    pub fn scan(folder: Option<&Path>) -> Self {
        let default_dir = Self::default_folder();
        let target = folder.unwrap_or(&default_dir);
        if !is_verified_local_directory(target) {
            return Self::default();
        }
        let Ok(read_dir) = fs::read_dir(target) else {
            return Self::default();
        };

        let mut entries = Vec::new();
        let mut paths: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        paths.sort();

        for path in paths {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !file_name.starts_with('.')
                && let Some(commands) = extension_entries(&path)
            {
                entries.extend(commands);
                continue;
            }
            if file_name.starts_with('.') || !is_supported_script_extension(&path) {
                continue;
            }
            if !is_resident_local_file(&path) {
                continue;
            }
            let Some((bytes, eof)) = read_header_non_hydrating(&path) else {
                continue;
            };
            let fallback_title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(file_name)
                .to_string();
            entries.push(parse_script_header(&bytes, eof, path, &fallback_title));
        }

        Self { entries }
    }

    pub fn entries(&self) -> &[ScriptEntry] {
        &self.entries
    }

    pub fn views(&self) -> Vec<ScriptEntryView> {
        self.entries.iter().map(ScriptEntry::to_view).collect()
    }

    /// Searches catalog entries by title, alias, description, or filename.
    pub fn search(&self, query: &str, limit: usize) -> Vec<ScriptEntryView> {
        if limit == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let trimmed = query.trim().to_lowercase();
        if trimmed.is_empty() {
            return self
                .entries
                .iter()
                .take(limit)
                .map(ScriptEntry::to_view)
                .collect();
        }

        let mut scored: Vec<(&ScriptEntry, i32)> = Vec::new();
        for entry in &self.entries {
            let title_l = entry.title.to_lowercase();
            let alias_l = entry.alias.to_lowercase();
            let desc_l = entry.description.to_lowercase();
            let file_l = entry
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();

            let score = if alias_l == trimmed {
                100
            } else if title_l == trimmed {
                95
            } else if alias_l.starts_with(&trimmed) && !alias_l.is_empty() {
                90
            } else if title_l.starts_with(&trimmed) {
                85
            } else if file_l.starts_with(&trimmed) {
                80
            } else if title_l.contains(&trimmed) || alias_l.contains(&trimmed) {
                72
            } else if desc_l.contains(&trimmed) || file_l.contains(&trimmed) {
                60
            } else {
                continue;
            };
            scored.push((entry, score));
        }
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.title.cmp(&b.0.title)));
        scored
            .into_iter()
            .take(limit)
            .map(|(e, _)| e.to_view())
            .collect()
    }
}

fn read_header_non_hydrating(path: &Path) -> Option<(Vec<u8>, bool)> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_NO_RECALL;
        opts.custom_flags(FILE_FLAG_OPEN_NO_RECALL.0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc_o_nofollow());
    }
    let mut file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity(HEADER_LIMIT + 1);
    (&mut file)
        .take(HEADER_LIMIT as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    let eof = buf.len() <= HEADER_LIMIT;
    buf.truncate(HEADER_LIMIT);
    Some((buf, eof))
}

#[cfg(unix)]
fn libc_o_nofollow() -> i32 {
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(not(target_os = "macos"))]
    {
        0x20000
    }
}

/// Executes `entry` in a windowless child process with hard 30s timeout and 256 KiB output cap.
pub fn execute_script(
    entry: &ScriptEntry,
    argument: Option<&str>,
    timeout: Duration,
) -> ScriptOutputView {
    execute_script_with_selected_paths(entry, argument, &[], timeout)
}

/// Executes `entry` in a windowless child process, passing `\n`-separated Explorer
/// selected paths via `LUMEN_SELECTED_PATHS` when non-empty.
pub fn execute_script_with_selected_paths(
    entry: &ScriptEntry,
    argument: Option<&str>,
    selected_paths: &[String],
    timeout: Duration,
) -> ScriptOutputView {
    if let Some(arg) = argument
        && arg.as_bytes().contains(&0)
    {
        return ScriptOutputView {
            script_id: entry.id.clone(),
            title: entry.title.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: "Invalid NUL byte in script argument".to_string(),
            truncated: false,
        };
    }

    if selected_paths.iter().any(|p| p.as_bytes().contains(&0)) {
        return ScriptOutputView {
            script_id: entry.id.clone(),
            title: entry.title.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: "Invalid NUL byte in selected path".to_string(),
            truncated: false,
        };
    }

    if !is_resident_local_file(&entry.path) {
        return ScriptOutputView {
            script_id: entry.id.clone(),
            title: entry.title.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: "Script path is missing, symlinked, or cloud-only".to_string(),
            truncated: false,
        };
    }

    let Some(mut cmd) = build_script_command(&entry.path, argument) else {
        return ScriptOutputView {
            script_id: entry.id.clone(),
            title: entry.title.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: "Unsupported script extension".to_string(),
            truncated: false,
        };
    };

    let clean_paths: Vec<&str> = selected_paths
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if clean_paths.is_empty() {
        cmd.env_remove("LUMEN_SELECTED_PATHS");
    } else {
        cmd.env("LUMEN_SELECTED_PATHS", clean_paths.join("\n"));
    }

    let effective_timeout = if matches!(entry.mode, ScriptMode::Background(_)) {
        Duration::from_secs(1800)
    } else if timeout.is_zero() {
        HARD_TIMEOUT
    } else {
        timeout.min(HARD_TIMEOUT)
    };
    run_command_with_timeout(&entry.id, &entry.title, cmd, effective_timeout, entry.mode)
}

#[cfg(windows)]
fn build_script_command(path: &Path, argument: Option<&str>) -> Option<Command> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut cmd = match ext.as_str() {
        "ps1" => {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            c.arg(&abs_path);
            c
        }
        "cmd" | "bat" => {
            let mut c = Command::new("cmd.exe");
            c.arg("/C");
            c.arg(&abs_path);
            c
        }
        _ => return None,
    };
    if let Some(arg) = argument {
        cmd.arg(arg);
    }
    if let Some(parent) = abs_path.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.current_dir(parent);
    }
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    Some(cmd)
}

#[cfg(not(windows))]
fn build_script_command(path: &Path, argument: Option<&str>) -> Option<Command> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "sh" | "ps1" | "cmd" | "bat") {
        return None;
    }
    let abs_path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut cmd = Command::new("sh");
    cmd.arg(&abs_path);
    if let Some(arg) = argument {
        cmd.arg(arg);
    }
    if let Some(parent) = abs_path.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.current_dir(parent);
    }
    Some(cmd)
}

fn read_stream_capped<R: Read>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = limit.saturating_sub(out.len());
                if remaining > 0 {
                    let take = n.min(remaining);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (out, truncated)
}

fn run_command_with_timeout(
    script_id: &str,
    title: &str,
    mut cmd: Command,
    timeout: Duration,
    mode: ScriptMode,
) -> ScriptOutputView {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ScriptOutputView {
                script_id: script_id.to_string(),
                title: title.to_string(),
                exit_code: -1,
                stdout: String::new(),
                stderr: format!("Failed to launch script: {err}"),
                truncated: false,
            };
        }
    };

    let stdout_reader = child
        .stdout
        .take()
        .map(|out| std::thread::spawn(move || read_stream_capped(out, MAX_OUTPUT_BYTES)));
    let stderr_reader = child
        .stderr
        .take()
        .map(|err| std::thread::spawn(move || read_stream_capped(err, MAX_OUTPUT_BYTES)));

    let start = Instant::now();
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if let ScriptMode::Background(id) = mode
                    && ACTIVE.lock().unwrap().get(&id) == Some(&true)
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
        }
    };

    let (stdout_bytes, out_trunc) = stdout_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (stderr_bytes, err_trunc) = stderr_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let mut stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    if out_trunc {
        stdout.push_str(TRUNCATION_MARKER);
    }
    let mut stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    if err_trunc {
        stderr.push_str(TRUNCATION_MARKER);
    }
    if timed_out {
        if !stderr.is_empty() {
            stderr.push('\n');
        }
        stderr.push_str("Script timed out");
    }

    ScriptOutputView {
        script_id: script_id.to_string(),
        title: title.to_string(),
        exit_code,
        stdout,
        stderr,
        truncated: out_trunc || err_trunc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "lumen-win-scripts-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn parses_ps1_and_bat_lumen_metadata_headers() {
        let ps1 = "\u{FEFF}# @lumen.title Flush DNS\r\n\
                   # @lumen.alias = dns\r\n\
                   # @lumen.description Clear local DNS cache\r\n\
                   # @lumen.mode fullOutput\r\n\
                   # @lumen.argument1 domain\r\n\
                   Write-Output 'ok'\r\n";
        let parsed_ps1 =
            parse_script_header(ps1.as_bytes(), true, PathBuf::from("flush.ps1"), "flush");
        assert_eq!(parsed_ps1.title, "Flush DNS");
        assert_eq!(parsed_ps1.alias, "dns");
        assert_eq!(parsed_ps1.description, "Clear local DNS cache");
        assert_eq!(parsed_ps1.mode, ScriptMode::FullOutput);
        assert_eq!(parsed_ps1.argument.as_deref(), Some("domain"));

        let bat = "@echo off\r\n\
                   REM @lumen.title Ping Gateway\r\n\
                   :: @lumen.alias pg\r\n\
                   :: @lumen.mode silent\r\n";
        let parsed_bat =
            parse_script_header(bat.as_bytes(), true, PathBuf::from("ping.bat"), "ping");
        assert_eq!(parsed_bat.title, "Ping Gateway");
        assert_eq!(parsed_bat.alias, "pg");
        assert_eq!(parsed_bat.mode, ScriptMode::Silent);
    }

    #[test]
    fn package_catalog_and_independent_job_cancellation() {
        let dir = unique_temp_dir("plugins");
        let package = dir.join("tools");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("package.json"),
            r#"{"name":"tools","title":"Tools","commands":[
            {"name":"sync","title":"Sync","mode":"no-view","context":{"types":["files"],"extensions":["pdf"],"apps":["Explorer"]}},
            {"name":"sync","title":"Duplicate","mode":"view"},
            {"name":"../escape","title":"Escape","mode":"no-view"},
            {"name":"missing","title":"Missing","mode":"view"}]}"#,
        )
        .unwrap();
        fs::write(package.join("sync.ps1"), "Write-Output OK").unwrap();
        let catalog = ScriptCatalog::scan(Some(&dir));
        assert_eq!(catalog.entries().len(), 1);
        assert_eq!(catalog.entries()[0].mode, ScriptMode::Background(0));
        let mut ctx = crate::selection::CapturedContext::SelectedFiles {
            paths: vec!["demo.PDF".into()],
            app_name: Some("Explorer".into()),
        }
        .to_view(false);
        assert!(catalog.entries()[0].suggested(&ctx));
        ctx.paths.push("other.txt".into());
        assert!(!catalog.entries()[0].suggested(&ctx));
        let a = start_job();
        let b = start_job();
        cancel_job(a);
        assert!(finish_job(a));
        assert!(!finish_job(b));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scan_discovers_ps1_bat_non_recursively_and_rejects_symlinks() {
        let dir = unique_temp_dir("scan");
        fs::create_dir_all(dir.join("nested")).unwrap();
        let ps1 = dir.join("hello.ps1");
        let bat = dir.join("clean.cmd");
        let ignored_txt = dir.join("notes.txt");
        let nested_ps1 = dir.join("nested").join("sub.ps1");
        fs::write(&ps1, b"# @lumen.title Hello PS1\n# @lumen.alias hi\n").unwrap();
        fs::write(&bat, b":: @lumen.title Clean Temp\n").unwrap();
        fs::write(&ignored_txt, b"# @lumen.title Not A Script\n").unwrap();
        fs::write(&nested_ps1, b"# @lumen.title Nested\n").unwrap();

        #[cfg(unix)]
        {
            let link_path = dir.join("linked.ps1");
            std::os::unix::fs::symlink(&ps1, &link_path).unwrap();
        }

        let catalog = ScriptCatalog::scan(Some(&dir));
        assert_eq!(catalog.entries().len(), 2);
        assert!(catalog.entries().iter().any(|e| e.title == "Hello PS1"));
        assert!(catalog.entries().iter().any(|e| e.title == "Clean Temp"));
        assert!(!catalog.entries().iter().any(|e| e.title == "Nested"));

        let hits = catalog.search("hi", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Hello PS1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn execute_script_enforces_256kib_truncation_and_timeout() {
        let dir = unique_temp_dir("exec");
        fs::create_dir_all(&dir).unwrap();

        let big = dir.join("big.sh");
        fs::write(
            &big,
            "#!/bin/sh\nawk 'BEGIN { for (i = 0; i < 300000; i++) printf \"A\" }'\n",
        )
        .unwrap();
        let big_entry = ScriptEntry {
            rule: None,
            id: "script:big".to_string(),
            title: "Big Output".to_string(),
            alias: String::new(),
            description: String::new(),
            path: big,
            mode: ScriptMode::FullOutput,
            argument: None,
        };
        let big_out = execute_script(&big_entry, None, Duration::from_secs(5));
        assert_eq!(big_out.exit_code, 0);
        assert!(big_out.truncated);
        assert!(big_out.stdout.ends_with(TRUNCATION_MARKER));
        assert!(big_out.stdout.len() <= MAX_OUTPUT_BYTES + TRUNCATION_MARKER.len());

        let slow = dir.join("slow.sh");
        fs::write(&slow, "#!/bin/sh\nsleep 5\necho done\n").unwrap();
        let slow_entry = ScriptEntry {
            rule: None,
            id: "script:slow".to_string(),
            title: "Slow".to_string(),
            alias: String::new(),
            description: String::new(),
            path: slow,
            mode: ScriptMode::Compact,
            argument: None,
        };
        let slow_out = execute_script(&slow_entry, None, Duration::from_millis(150));
        assert_ne!(slow_out.exit_code, 0);
        assert!(slow_out.stderr.contains("timed out"));

        let env_script = dir.join("selected.sh");
        fs::write(
            &env_script,
            "#!/bin/sh\nprintf '%s' \"$LUMEN_SELECTED_PATHS\"\n",
        )
        .unwrap();
        let env_entry = ScriptEntry {
            rule: None,
            id: "script:selected".to_string(),
            title: "Selected Paths".to_string(),
            alias: String::new(),
            description: String::new(),
            path: env_script,
            mode: ScriptMode::Compact,
            argument: None,
        };
        let sel_out = execute_script_with_selected_paths(
            &env_entry,
            None,
            &[r"C:\Docs\a.txt".to_string(), r"C:\Docs\b.pdf".to_string()],
            Duration::from_secs(5),
        );
        assert_eq!(sel_out.exit_code, 0);
        assert_eq!(sel_out.stdout, "C:\\Docs\\a.txt\nC:\\Docs\\b.pdf");

        let empty_out =
            execute_script_with_selected_paths(&env_entry, None, &[], Duration::from_secs(5));
        assert_eq!(empty_out.exit_code, 0);
        assert!(empty_out.stdout.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
