//! Private snapshot library. Never open a source file while browsing or searching.
mod folders;
use crate::{
    norm,
    rag::{self, DirectReadOutcome},
};
use anyhow::{Context, Result, bail, ensure};
pub use folders::{FolderRequest, manage};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Scoped {
        spaces: Vec<i64>,
        request: Box<Request>,
    },
    Search {
        query: String,
    },
    Save {
        text: String,
        url: Option<String>,
    },
    Import {
        files: Vec<PathBuf>,
    },
    Remove {
        id: i64,
    },
    Read {
        id: i64,
    },
}
#[derive(Debug, Serialize, Clone)]
pub struct Entry {
    sources: Vec<String>,
    entities: Vec<String>,
    id: i64,
    title: String,
    kind: String,
    source: String,
    text: String,
    related: bool,
    page: Option<u32>,
}

fn open(index: &Path) -> Result<Connection> {
    let root = index
        .parent()
        .context("Missing database directory")?
        .join("Knowledge");
    crate::secure_dir(&root)?;
    let path = root.join("sources.sqlite");
    crate::open_private_file(&path)?;
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(4))?;
    db.execute_batch("PRAGMA secure_delete=ON;
    CREATE TABLE IF NOT EXISTS item(id INTEGER PRIMARY KEY AUTOINCREMENT,path TEXT UNIQUE,display TEXT,searchable_path TEXT,mtime INTEGER,availability TEXT,kind TEXT,source TEXT);
    CREATE TABLE IF NOT EXISTS document(id INTEGER PRIMARY KEY,body TEXT);
    CREATE VIRTUAL TABLE IF NOT EXISTS content_fts USING fts5(body,tokenize='trigram');
    CREATE TABLE IF NOT EXISTS content_cjk_bigram(gram TEXT,doc_id INTEGER,PRIMARY KEY(gram,doc_id)) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS source_gram ON content_cjk_bigram(doc_id);
    CREATE TABLE IF NOT EXISTS pdf_page(document_id INTEGER,page INTEGER,start_byte INTEGER,end_byte INTEGER,PRIMARY KEY(document_id,page));
    CREATE TRIGGER IF NOT EXISTS forget_source AFTER DELETE ON item BEGIN
      DELETE FROM document WHERE id=old.id;
      DELETE FROM content_fts WHERE rowid=old.id;
      DELETE FROM content_cjk_bigram WHERE doc_id=old.id;
      DELETE FROM pdf_page WHERE document_id=old.id;
    END;")?;
    db.execute_batch(folders::SCHEMA)?;
    Ok(db)
}

pub fn run(index: &Path, request: Request) -> Result<Vec<Entry>> {
    let mut db = open(index)?;
    let (spaces, request) = match request {
        Request::Scoped { spaces, request } => (spaces, *request),
        other => (vec![], other),
    };
    let space = spaces.first().copied().unwrap_or(1);
    let space_json = serde_json::to_string(&spaces)?;
    ensure!(
        db.query_row(
            "SELECT count(*) FROM space WHERE id IN (SELECT value FROM json_each(?1))",
            [&space_json],
            |r| r.get::<_, i64>(0)
        )? == spaces.len() as i64,
        "Unknown or duplicate space"
    );
    let writing = matches!(request, Request::Import { .. } | Request::Save { .. });
    ensure!(
        !writing || spaces.len() <= 1,
        "Select a single space to save"
    );

    let mut query = String::new();
    let mut read = None;
    match request {
        Request::Scoped { .. } => bail!("Nested selection"),
        Request::Search { query: q } => query = q.trim().to_owned(),
        Request::Read { id } => read = Some(id),
        Request::Remove { id } => {
            db.execute("DELETE FROM item WHERE id=?1 AND kind!='sync' AND (?2='[]' OR coalesce((SELECT space FROM manual WHERE doc=?1),1) IN (SELECT value FROM json_each(?2)))",params![id,space_json])?;
        }
        Request::Save { text, url } => {
            let text = text.trim();
            ensure!(
                !text.is_empty() && text.len() <= 1024 * 1024,
                "Expected 1 byte to 1 MiB of text"
            );
            let url = url.as_deref().unwrap_or_default().trim();
            if !url.is_empty() {
                ensure!(
                    url.len() < 4096
                        && !url.contains(char::is_whitespace)
                        && ["https://", "http://"].iter().any(|s| url
                            .strip_prefix(s)
                            .is_some_and(|host| !host.is_empty() && !host.starts_with('/'))),
                    "Expected an HTTP(S) source URL"
                );
            }
            let tx = db.transaction()?;
            let doc = insert(
                &tx,
                if url.is_empty() { "note" } else { "web" },
                url,
                &text
                    .lines()
                    .next()
                    .unwrap()
                    .chars()
                    .take(72)
                    .collect::<String>(),
                text,
                &[],
            )?;
            tx.execute("INSERT INTO manual VALUES(?1,?2)", params![doc, space])?;
            tx.commit()?;
        }
        Request::Import { files } => {
            ensure!((1..=32).contains(&files.len()), "Select 1–32 documents");
            let tx = db.transaction()?;
            for file in files {
                ensure!(file.is_absolute(), "Expected absolute file path");
                let Some(DirectReadOutcome::Text { body, pages }) =
                    rag::read_local_file_text_safe(&file, true)?
                else {
                    bail!("Unavailable local document: {}", file.display())
                };
                ensure!(
                    !body.trim().is_empty(),
                    "No readable text in {}",
                    file.display()
                );
                let source = file.to_string_lossy();
                tx.execute(
                    "DELETE FROM item WHERE kind='file' AND source=?1 AND coalesce((SELECT space FROM manual WHERE doc=item.id),1)=?2",
                    params![source,space],
                )?;
                let doc = insert(
                    &tx,
                    "file",
                    &source,
                    &file.file_name().unwrap_or_default().to_string_lossy(),
                    &body,
                    &pages,
                )?;
                tx.execute("INSERT INTO manual VALUES(?1,?2)", params![doc, space])?;
            }
            tx.commit()?;
        }
    }
    let tx = db.transaction()?;
    // Scope is connection-local, including every lexical and structural SQL join.
    folders::select(&tx, &space_json)?;
    let mut stmt = tx.prepare(
        "SELECT id,display,kind,source,CASE WHEN ?2 THEN body ELSE substr(body,1,320) END,sources,
          (SELECT json_group_array(entity) FROM
            (SELECT entity FROM event WHERE doc=item.id AND entity!='' GROUP BY entity ORDER BY sum(weight) DESC,entity LIMIT 8))
         FROM item JOIN document USING(id) WHERE (?1 IS NULL OR id=?1)
         ORDER BY item.id DESC LIMIT 200",
    )?;
    let decode = |r: &rusqlite::Row<'_>| {
        Ok(Entry {
            entities: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
            sources: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            id: r.get(0)?,
            title: r.get(1)?,
            kind: r.get(2)?,
            source: r.get(3)?,
            text: r.get(4)?,
            related: false,
            page: None,
        })
    };
    if query.is_empty() {
        return Ok(stmt
            .query_map(params![read, read.is_some()], decode)?
            .collect::<rusqlite::Result<_>>()?);
    }
    let ctx = rag::search_snapshots(
        &tx,
        &rag::RagRequest {
            query,
            scope_dir: Some(PathBuf::from("knowledge")),
            max_excerpts: Some(12),
            ..Default::default()
        },
    )?;
    let mut items = vec![];
    for hit in ctx.citations {
        let id: i64 = tx.query_row("SELECT id FROM item WHERE path=?1", [hit.path], |r| {
            r.get(0)
        })?;
        let mut item = stmt.query_row(params![id, false], decode)?;
        item.text = hit.excerpt;
        item.related = hit.matched_by == "sag_entity";
        item.page = hit.pdf_page;
        items.push(item);
    }
    Ok(items)
}

fn insert(
    tx: &Connection,
    kind: &str,
    source: &str,
    title: &str,
    body: &str,
    pages: &[crate::content::PageSpan],
) -> Result<i64> {
    tx.execute(
        "INSERT INTO item(display,kind,source,mtime,availability) VALUES(?1,?2,?3,unixepoch(),'local')",
        params![title,kind,source],
    )?;
    let id = tx.last_insert_rowid();
    let path = PathBuf::from("knowledge").join(id.to_string());
    let text = norm(body);
    tx.execute(
        "UPDATE item SET path=?1,searchable_path=?2 WHERE id=?3",
        params![path.to_string_lossy(), norm(&path.to_string_lossy()), id],
    )?;
    tx.execute("INSERT INTO document VALUES(?1,?2)", params![id, body])?;
    tx.execute(
        "INSERT INTO content_fts(rowid,body) VALUES(?1,?2)",
        params![id, text],
    )?;
    let mut gram = tx.prepare_cached("INSERT INTO content_cjk_bigram VALUES(?1,?2)")?;
    for g in crate::index::extract_cjk_bigrams(&text) {
        gram.execute(params![g, id])?;
    }
    for p in pages {
        tx.execute(
            "INSERT INTO pdf_page VALUES(?1,?2,?3,?4)",
            params![id, p.number, p.start as i64, p.end as i64],
        )?;
    }
    folders::events(tx, id, body, pages)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_link_across_sources_and_forget_deleted_events() -> Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join(format!(
            "lumen-space-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let db = root.join("test.sqlite");
        let save = |text: &str, url: Option<&str>| {
            run(
                &db,
                Request::Save {
                    text: text.into(),
                    url: url.map(String::from),
                },
            )
        };
        save("deadline Orion77", None)?;
        save("Orion77 costs 42", Some("https://example.org/plan"))?;
        let file = root.join("budget.txt");
        std::fs::write(&file, "Orion77 星河")?;
        run(
            &db,
            Request::Import {
                files: vec![file.clone()],
            },
        )?;
        std::fs::remove_file(file)?;
        let search = |q: &str| run(&db, Request::Search { query: q.into() });
        let results = search("deadline")?;
        assert_eq!(results.len(), 3);
        assert_eq!(search("星")?[0].kind, "file");
        assert!(results.iter().any(|e| e.kind == "web" && e.related));
        assert_eq!(search("星河")?[0].kind, "file");
        run(&db, Request::Remove { id: results[0].id })?;
        assert!(search("deadline")?.is_empty());
        assert_eq!(search("")?.len(), 2);
        assert!(save("test", Some("file:///tmp")).is_err());
        {
            let mut conn = Connection::open(root.join("Knowledge/sources.sqlite"))?;
            let tx = conn.transaction()?;
            for _ in 0..130 {
                insert(&tx, "note", "", "new", "newer note", &[])?;
            }
            tx.execute("UPDATE item SET mtime=0 WHERE kind='file'", [])?;
            tx.commit()?;
        }
        assert_eq!(search("星河")?[0].kind, "file");
        std::fs::remove_dir_all(root)?;
        Ok(())
    }
}
