//! One background reconciler per library. A failed directory walk is never a deletion signal.
use super::*;
use crate::{
    index::{self, DocumentKind},
    platform,
};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

pub(super) const SCHEMA:&str="
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS space(id INTEGER PRIMARY KEY AUTOINCREMENT,name TEXT UNIQUE COLLATE NOCASE);
INSERT OR IGNORE INTO space(id,name) VALUES(1,'默认');
CREATE TABLE IF NOT EXISTS manual(doc INTEGER PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,space INTEGER REFERENCES space(id));
CREATE TABLE IF NOT EXISTS folder(id INTEGER PRIMARY KEY AUTOINCREMENT,space INTEGER REFERENCES space(id),path TEXT,ocr INTEGER,state TEXT DEFAULT 'pending',failed INTEGER DEFAULT 0,updated INTEGER,detail TEXT DEFAULT '',UNIQUE(space,path));
CREATE TABLE IF NOT EXISTS binding(folder INTEGER REFERENCES folder(id) ON DELETE CASCADE,path TEXT,title TEXT,stamp TEXT,doc INTEGER REFERENCES item(id) ON DELETE CASCADE,PRIMARY KEY(folder,path));
CREATE TABLE IF NOT EXISTS sync_log(id INTEGER PRIMARY KEY,folder INTEGER REFERENCES folder(id) ON DELETE CASCADE,ts INTEGER,state TEXT,total INTEGER,failed INTEGER,detail TEXT);
CREATE INDEX IF NOT EXISTS by_doc ON binding(doc);
CREATE INDEX IF NOT EXISTS by_path ON binding(path,stamp);
CREATE UNIQUE INDEX IF NOT EXISTS by_digest ON item(source) WHERE kind='sync';
CREATE TABLE IF NOT EXISTS event(doc INTEGER REFERENCES item(id) ON DELETE CASCADE,start INTEGER,end INTEGER,entity TEXT,weight REAL,PRIMARY KEY(doc,start,entity)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS by_entity ON event(entity,doc);
CREATE TABLE IF NOT EXISTS sync_options(id INTEGER PRIMARY KEY,paused INTEGER);
INSERT OR IGNORE INTO sync_options VALUES(1,0);";

pub(super) fn select(db: &Connection, spaces: &str) -> Result<()> {
    db.execute("CREATE TEMP TABLE chosen AS SELECT id FROM space WHERE ?1='[]' OR id IN (SELECT value FROM json_each(?1))",[spaces])?;
    db.execute_batch("CREATE TEMP VIEW item AS
      SELECT i.*, '[]' AS sources FROM main.item i LEFT JOIN manual m ON m.doc=i.id
      WHERE i.kind!='sync' AND coalesce(m.space,1) IN chosen
      UNION ALL
      SELECT i.id,i.path,b.title,i.searchable_path,i.mtime,i.availability,i.kind,min(b.path),json_group_array(DISTINCT b.path)
      FROM main.item i JOIN binding b ON b.doc=i.id JOIN folder f ON f.id=b.folder
      WHERE f.space IN chosen GROUP BY i.id;")?;
    Ok(())
}

// Store a sparse, normalized entity frequency vector per original semantic chunk.
pub(super) fn events(
    db: &Connection,
    doc: i64,
    body: &str,
    pages: &[crate::content::PageSpan],
) -> Result<()> {
    let mut stmt = db.prepare_cached("INSERT OR IGNORE INTO event VALUES(?1,?2,?3,?4,?5)")?;
    for span in crate::semantic::compute_chunk_ranges(body, pages) {
        let text = &body[span.clone()];
        let normalized = norm(text);
        let mut features = rag::sag::entities(text, &[])
            .into_iter()
            .map(|key| {
                let tf = normalized.matches(key.as_str()).count() as f64;
                (key, tf)
            })
            .collect::<Vec<_>>();
        let length = features
            .iter()
            .map(|(_, n)| n * n)
            .sum::<f64>()
            .sqrt()
            .max(1.);
        if features.is_empty() {
            features.push((String::new(), 0.));
        }
        for (key, tf) in features {
            stmt.execute(params![
                doc,
                span.start as i64,
                span.end as i64,
                key,
                tf / length
            ])?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FolderRequest {
    Status,
    Create {
        name: String,
    },
    Bind {
        space: i64,
        path: PathBuf,
        #[serde(default)]
        ocr: bool,
    },
    Unbind {
        id: i64,
    },
    Sync,
    Pause {
        paused: bool,
    },
}
#[derive(Default)]
struct State {
    running: bool,
    paused: bool,
    again: bool,
    last: Option<Instant>,
    done: usize,
    total: usize,
    current: String,
    error: String,
    revision: u64,
}
type Worker = Arc<Mutex<State>>;
static WORKERS: LazyLock<Mutex<HashMap<PathBuf, Worker>>> = LazyLock::new(Default::default);
fn collect(
    db: &Connection,
    sql: &str,
    decode: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<Value>,
) -> Result<Vec<Value>> {
    Ok(db
        .prepare(sql)?
        .query_map([], decode)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
fn cleanup(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM item WHERE kind='sync' AND NOT EXISTS(SELECT 1 FROM binding b WHERE b.doc=item.id)",[])?;
    Ok(())
}
fn check_root(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.parent().is_some() && !rag::is_blocked_direct_path(path),
        "Select a local folder"
    );
    for p in path.ancestors().filter(|p| p.parent().is_some()) {
        let meta = fs::symlink_metadata(p)?;
        ensure!(
            meta.is_dir()
                && !platform::is_disallowed_reparse_entry(p, &meta)
                && platform::availability(p, &meta) != "placeholder",
            "Folder unavailable or linked"
        );
    }
    Ok(())
}
pub fn manage(index: &Path, request: FolderRequest) -> Result<Value> {
    #[cfg(target_os = "macos")]
    let _io = platform::NoMaterialization::enter()?;
    let mut db = open(index)?;
    let worker = WORKERS
        .lock()
        .unwrap()
        .entry(index.into())
        .or_default()
        .clone();
    let force = matches!(
        request,
        FolderRequest::Sync | FolderRequest::Bind { .. } | FolderRequest::Pause { paused: false }
    );
    match request {
        FolderRequest::Create { name } => {
            let name = name.trim();
            ensure!(
                !name.is_empty()
                    && name.chars().count() <= 48
                    && !name.contains(['@', '/', '\\'])
                    && !name.contains(char::is_whitespace),
                "Use 1–48 characters without spaces, @ or slashes"
            );
            db.execute("INSERT INTO space(name) VALUES(?)", [name])?;
        }
        FolderRequest::Bind { space, path, ocr } => {
            check_root(&path)?;
            ensure!(
                !path.starts_with(index.parent().unwrap().join("Knowledge")),
                "Cannot bind library storage"
            );
            db.execute("INSERT INTO folder(space,path,ocr) VALUES(?1,?2,?3) ON CONFLICT(space,path) DO UPDATE SET ocr=excluded.ocr",params![space,path.to_str().context("Invalid folder name")?,ocr])?;
        }
        FolderRequest::Unbind { id } => {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute("DELETE FROM folder WHERE id=?1", [id])?;
            cleanup(&tx)?;
            tx.commit()?;
        }
        FolderRequest::Pause { paused } => {
            db.execute("UPDATE sync_options SET paused=?1", [paused])?;
        }
        _ => {}
    }
    let mut s = worker.lock().unwrap();
    let paused = db.query_row("SELECT paused FROM sync_options", [], |r| {
        r.get::<_, bool>(0)
    })?;
    let folders = collect(
        &db,
        "SELECT f.id,space,f.path,ocr,state,failed,updated,detail,count(b.doc) FROM folder f LEFT JOIN binding b ON b.folder=f.id GROUP BY f.id ORDER BY f.id",
        |r| {
            Ok(json!({
                "id":r.get::<_,i64>(0)?,"space":r.get::<_,i64>(1)?,"path":r.get::<_,String>(2)?,"ocr":r.get::<_,bool>(3)?,"state":r.get::<_,String>(4)?,"failed":r.get::<_,i64>(5)?,"updated":r.get::<_,Option<i64>>(6)?,"detail":r.get::<_,String>(7)?,"count":r.get::<_,i64>(8)?
            }))
        },
    )?;
    let spaces = collect(&db, "SELECT id,name FROM space ORDER BY id", |r| {
        Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?}))
    })?;
    let history = collect(
        &db,
        "SELECT folder,ts,state,total,failed,detail FROM sync_log ORDER BY id DESC LIMIT 100",
        |r| {
            Ok(
                json!({"folder":r.get::<_,i64>(0)?,"ts":r.get::<_,i64>(1)?,"state":r.get::<_,String>(2)?,"total":r.get::<_,i64>(3)?,"failed":r.get::<_,i64>(4)?,"detail":r.get::<_,String>(5)?}),
            )
        },
    )?;
    s.paused = paused;
    if s.running && force {
        s.again = true;
    }
    if !s.running
        && !paused
        && !folders.is_empty()
        && (force
            || s.again
            || s.last
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(60)))
    {
        s.running = true;
        s.again = false;
        s.done = 0;
        s.total = 0;
        s.current.clear();
        s.error.clear();
        let state = worker.clone();
        let file = index.to_owned();
        if let Err(e) = std::thread::Builder::new()
            .name("knowledge-sync".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| reconcile(&file, &state));
                let mut s = state.lock().unwrap();
                s.error = match result {
                    Ok(Ok(())) => String::new(),
                    Ok(Err(e)) => e.to_string(),
                    Err(_) => "Sync interrupted".into(),
                };
                s.running = false;
                s.last = Some(Instant::now());
                s.revision += 1;
                s.current.clear();
            })
        {
            s.running = false;
            return Err(e.into());
        }
    }
    Ok(
        json!({"history":history,"spaces":spaces,"folders":folders,"running":s.running,"paused":s.paused,"done":s.done,"total":s.total,"current":s.current,"error":s.error,"revision":s.revision}),
    )
}

fn record(
    db: &Connection,
    id: i64,
    state: &str,
    total: usize,
    failed: usize,
    detail: &str,
) -> Result<()> {
    db.execute("INSERT INTO sync_log(folder,ts,state,total,failed,detail) SELECT id,unixepoch(),?2,?3,?4,?5 FROM folder WHERE id=?1",params![id,state,total as i64,failed as i64,detail])?;
    db.execute(
        "DELETE FROM sync_log WHERE id <= (SELECT max(id)-100 FROM sync_log)",
        [],
    )?;
    Ok(())
}

fn reconcile(index: &Path, state: &Worker) -> Result<()> {
    #[cfg(target_os = "macos")]
    let _io = platform::NoMaterialization::enter()?;
    let mut db = open(index)?;
    let roots = db
        .prepare("SELECT id,path,ocr FROM folder ORDER BY id")?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                PathBuf::from(r.get::<_, String>(1)?),
                r.get::<_, bool>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, root, ocr) in roots {
        if state.lock().unwrap().paused {
            break;
        }
        state.lock().unwrap().current = root.to_string_lossy().into_owned();
        if let Err(error) = scan(&mut db, id, &root, ocr, state, index) {
            record(&db, id, "offline", 0, 0, &error.to_string())?;
            db.execute(
                "UPDATE folder SET state='offline',detail=?2 WHERE id=?1",
                params![id, error.to_string()],
            )?;
        }
    }
    Ok(())
}
fn scan(
    db: &mut Connection,
    id: i64,
    root: &Path,
    ocr: bool,
    state: &Worker,
    index: &Path,
) -> Result<()> {
    check_root(root)?;
    let storage = index.parent().unwrap().join("Knowledge");
    let mut stack = vec![root.to_owned()];
    let mut seen = HashSet::new();
    let mut files = vec![];
    while let Some(dir) = stack.pop() {
        if state.lock().unwrap().paused {
            return Ok(());
        }
        for e in fs::read_dir(dir)? {
            let path = e?.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') || path == storage || rag::is_blocked_direct_path(&path) {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_symlink()
                || platform::is_disallowed_reparse_entry(&path, &meta)
                || platform::availability(&path, &meta) == "placeholder"
            {
                continue;
            }
            if meta.is_dir() {
                if !rag::is_skipped_scope_dir_name(name)
                    && !crate::content_noise_dir(name)
                    && !name.ends_with(".app")
                {
                    stack.push(path);
                }
            } else if meta.is_file()
                && let Some(kind) = DocumentKind::for_path(&path)
                && (kind != DocumentKind::Image || ocr)
            {
                seen.insert(path.to_str().context("Invalid filename")?.to_owned());
                files.push((path, meta, kind));
            }
        }
    }
    state.lock().unwrap().total += files.len();
    let mut failed = 0;
    let mut detail = String::new();
    let ocr_engine = ocr
        .then(index::ImageOcrExtractor::bundled)
        .transpose()
        .ok()
        .flatten();
    let total = files.len();
    for (path, meta, kind) in files {
        if state.lock().unwrap().paused {
            return Ok(());
        }
        if let Err(e) = sync_file(db, id, &path, &meta, kind, ocr_engine.as_ref()) {
            // A changed, unreadable document must not serve its obsolete contents.
            if let Some(raw) = path.to_str() {
                seen.remove(raw);
            }
            failed += 1;
            if failed == 1 {
                detail = format!("{} · {e}", path.display());
            }
        }
        state.lock().unwrap().done += 1;
    }
    check_root(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old = tx
        .prepare("SELECT path FROM binding WHERE folder=?1")?
        .query_map([id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for path in old {
        if !seen.contains(&path) {
            tx.execute(
                "DELETE FROM binding WHERE folder=?1 AND path=?2",
                params![id, path],
            )?;
        }
    }
    cleanup(&tx)?;
    tx.execute(
        "UPDATE folder SET state='ready',failed=?2,detail=?3,updated=unixepoch() WHERE id=?1",
        params![id, failed as i64, detail],
    )?;
    record(&tx, id, "ready", total, failed, &detail)?;
    tx.commit()?;
    Ok(())
}
fn sync_file(
    db: &mut Connection,
    folder: i64,
    path: &Path,
    meta: &fs::Metadata,
    kind: DocumentKind,
    ocr: Option<&index::ImageOcrExtractor>,
) -> Result<()> {
    let raw = path.to_str().context("Invalid filename")?;
    let stamp = index::stamp(meta);
    let known=db.prepare_cached("SELECT doc,folder FROM binding WHERE path=?1 AND stamp=?2 ORDER BY folder=?3 DESC LIMIT 1")?
        .query_row(params![raw,stamp,folder],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?))).optional()?;
    if known.is_some_and(|(_, f)| f == folder) {
        return Ok(());
    }
    let mut digest = String::new();
    let cached = if let Some((doc, _)) = known {
        Some(doc)
    } else {
        let bytes = platform::read_local_checked(path, 16 * 1024 * 1024, Some(&stamp))?;
        digest = format!(
            "{}:{}",
            path.extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
            lumen_domain::crypto::sha256_hex(&bytes)
        );
        db.query_row(
            "SELECT id FROM item WHERE kind='sync' AND source=?1",
            [&digest],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    };
    let extracted = if cached.is_some() {
        None
    } else if kind == DocumentKind::Image {
        let doc = ocr.context("OCR unavailable")?.extract(path, meta)?;
        Some((doc.body, doc.pages))
    } else {
        let Some(DirectReadOutcome::Text { body, pages }) =
            rag::read_local_file_text_safe(path, true)?
        else {
            bail!("No readable text")
        };
        Some((body, pages))
    };
    ensure!(
        index::stamp(&fs::symlink_metadata(path)?) == stamp,
        "Changed during read"
    );
    let title = path.file_name().unwrap().to_string_lossy();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM folder WHERE id=?1)",
            [folder],
            |r| r.get::<_, bool>(0)
        )?,
        "Unbound"
    );
    let doc = if let Some((body, pages)) = extracted {
        ensure!(!body.trim().is_empty(), "Empty document");
        insert(&tx, "sync", &digest, &title, &body, &pages)?
    } else {
        cached.context("Missing document")?
    };
    tx.execute("INSERT INTO binding VALUES(?1,?2,?3,?4,?5) ON CONFLICT(folder,path) DO UPDATE SET title=excluded.title,stamp=excluded.stamp,doc=excluded.doc",params![folder,raw,title,stamp,doc])?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_pause_resume_and_retry() -> Result<()> {
        let base = std::env::temp_dir().canonicalize()?.join(format!(
            "lumen-jobs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let root = base.join("files");
        let index = base.join("index.sqlite");
        fs::create_dir_all(&root)?;
        let file = root.join("book.md");
        fs::write(&file, "Orion77")?;
        let control = |req| manage(&index, req);
        control(FolderRequest::Pause { paused: true })?;
        let status = control(FolderRequest::Bind {
            space: 1,
            path: root,
            ocr: false,
        })?;
        assert_eq!(status["running"], false);
        assert_eq!(status["folders"][0]["count"], 0);
        let wait = |request| -> Result<Value> {
            let mut status = control(request)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while status["running"] == true {
                ensure!(Instant::now() < deadline, "worker timeout");
                std::thread::yield_now();
                status = control(FolderRequest::Status)?;
            }
            ensure!(status["error"] == "", "{status}");
            Ok(status)
        };
        let ready = wait(FolderRequest::Pause { paused: false })?;
        assert_eq!(ready["folders"][0]["count"], 1, "{ready}");
        assert_eq!(ready["history"][0]["total"], 1, "{ready}");
        fs::write(&file, "")?;
        let failed = wait(FolderRequest::Sync)?;
        assert_eq!(failed["folders"][0]["failed"], 1);
        assert!(
            run(
                &index,
                Request::Search {
                    query: "Orion77".into()
                }
            )?
            .is_empty()
        );
        fs::write(file, "Orion77 restored")?;
        let recovered = wait(FolderRequest::Sync)?;
        assert_eq!(recovered["folders"][0]["failed"], 0);
        assert_eq!(recovered["folders"][0]["count"], 1);
        assert_eq!(recovered["history"][1]["failed"], 1);
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    fn nested_dedup_update_move_delete_offline_and_unbind() -> Result<()> {
        let base = std::env::temp_dir().canonicalize()?.join(format!(
            "spaces-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let index = base.join("index.sqlite");
        let a = base.join("a");
        let b = base.join("b");
        fs::create_dir_all(a.join("nested"))?;
        fs::create_dir_all(&b)?;
        let first = a.join("nested/orion.txt");
        let second = b.join("copy.txt");
        fs::write(&first, "Orion77 星河")?;
        fs::copy(&first, &second)?;
        fs::write(a.join(".env"), "hidden")?;
        fs::create_dir(a.join("node_modules"))?;
        fs::write(a.join("node_modules/dep.txt"), "hidden")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&b, a.join("link"))?;
        let db = open(&index)?;
        db.execute_batch("INSERT INTO space(name) VALUES('B');")?;
        for (id, path) in [(1, &a), (2, &b)] {
            db.execute(
                "INSERT INTO folder(space,path,ocr) VALUES(?1,?2,0)",
                params![id, path.to_string_lossy()],
            )?;
        }
        let state = Worker::default();
        let sync = || reconcile(&index, &state);
        let search = |spaces: Vec<i64>, q: &str| {
            run(
                &index,
                Request::Scoped {
                    spaces,
                    request: Box::new(Request::Search { query: q.into() }),
                },
            )
        };
        state.lock().unwrap().paused = true;
        sync()?;
        assert!(search(vec![], "")?.is_empty());
        state.lock().unwrap().paused = false;
        sync()?;
        let all = search(vec![], "")?;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].sources.len(), 2);
        assert_eq!(
            search(vec![1], "星河")?[0].sources,
            vec![first.to_string_lossy()]
        );
        let old = all[0].id;
        sync()?;
        assert_eq!(search(vec![1, 2], "")?[0].id, old);
        fs::write(&first, "new milestone Apollo99")?;
        sync()?;
        assert!(search(vec![1], "Orion77")?.is_empty());
        assert_eq!(search(vec![2], "Orion77")?[0].id, old);
        assert_eq!(search(vec![1, 2], "")?.len(), 2);
        let moved = b.join("moved.txt");
        fs::rename(&second, &moved)?;
        sync()?;
        assert_eq!(search(vec![2], "")?[0].id, old);
        fs::rename(&b, base.join("offline"))?;
        sync()?;
        assert_eq!(search(vec![2], "")?[0].id, old);
        assert_eq!(
            db.query_row("SELECT state FROM folder WHERE id=2", [], |r| r
                .get::<_, String>(0))?,
            "offline"
        );
        fs::remove_file(first)?;
        sync()?;
        assert!(search(vec![1], "")?.is_empty());
        manage(&index, FolderRequest::Pause { paused: true })?;
        manage(&index, FolderRequest::Unbind { id: 2 })?;
        assert!(search(vec![], "")?.is_empty());
        assert_eq!(
            db.query_row("SELECT count(*) FROM event", [], |r| r.get::<_, i64>(0))?,
            0
        );
        assert!(base.join("offline/moved.txt").is_file());
        drop(db);
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
