use crate::{
    Hit, Model, ModelBackend, PdfHelperPolicy, Scope, absolute,
    diagnose::read_snapshot,
    document_stamp_sql, gemma,
    index::{DocumentKind, in_explicit_content_root},
    local_openai::{LocalOpenAiConfig, LocalOpenAiWorker, canonical_model_prefix},
    model::{Role, Unencodable},
    open_write, read_document_stamp, row_hit, saved_index_scope,
    vector::{
        DeltaOutcome, DeltaWatermark, Matrix, QuantizedMatrix, QuantizedMatrixCache, SidecarRow,
        adaptive_floor, dot_blob_f32, fnv1a_64, pack, quantized_row_bytes, read_i64_le,
        read_sidecar_str, read_u64_le, sidecar_path_for, write_sidecar_str,
    },
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const CHUNK_CHARS: usize = 512;
const OVERLAP_CHARS: usize = 96;
const EARLIEST_BREAK: usize = 320;
const MAX_DOCUMENT_CHUNKS: usize = 512;
const LOW_RAM_MIN_TEXT_VECTOR_BYTES: u64 = 32 * 1024 * 1024;
const LOW_RAM_MAX_TEXT_VECTOR_BYTES: u64 = 64 * 1024 * 1024;
const BALANCED_MAX_TEXT_VECTOR_BYTES: u64 = 512 * 1024 * 1024;
const MIN_TEXT_VECTOR_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TEXT_VECTOR_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_BATCH: usize = 1000;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS semantic_state(
        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
        model TEXT, dimensions INTEGER CHECK(dimensions BETWEEN 8 AND 4096),
        vectors INTEGER NOT NULL DEFAULT 0 CHECK(vectors>=0)
    );
    INSERT OR IGNORE INTO semantic_state(singleton) VALUES(1);
    CREATE TABLE IF NOT EXISTS semantic_document(
        document_id INTEGER PRIMARY KEY,
        prepared INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO semantic_document(document_id) SELECT id FROM document;
    CREATE INDEX IF NOT EXISTS semantic_document_pending ON semantic_document(document_id) WHERE prepared=0;
    CREATE TABLE IF NOT EXISTS semantic_chunk(
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        document_id INTEGER NOT NULL,
        start_byte INTEGER NOT NULL CHECK(start_byte>=0),
        end_byte INTEGER NOT NULL CHECK(end_byte>start_byte),
        vector BLOB,
        UNIQUE(document_id,start_byte)
    );
    CREATE INDEX IF NOT EXISTS semantic_pending ON semantic_chunk(id) WHERE vector IS NULL;
    CREATE TRIGGER IF NOT EXISTS semantic_vector_updated AFTER UPDATE OF vector ON semantic_chunk
        WHEN (old.vector IS NULL) != (new.vector IS NULL)
    BEGIN
        UPDATE semantic_state SET vectors = vectors + CASE WHEN new.vector IS NULL THEN -1 ELSE 1 END;
    END;
    CREATE TRIGGER IF NOT EXISTS semantic_vector_deleted AFTER DELETE ON semantic_chunk
        WHEN old.vector IS NOT NULL
    BEGIN
        UPDATE semantic_state SET vectors = vectors - 1;
    END;
    CREATE TRIGGER IF NOT EXISTS semantic_document_inserted AFTER INSERT ON document
    BEGIN
        INSERT INTO semantic_document(document_id) VALUES(new.id);
    END;
    CREATE TRIGGER IF NOT EXISTS semantic_document_deleted AFTER DELETE ON document
    BEGIN
        DELETE FROM semantic_document WHERE document_id=old.id;
        DELETE FROM semantic_chunk WHERE document_id=old.id;
    END;
    DELETE FROM embedding WHERE EXISTS(SELECT 1 FROM info WHERE key='model');
    DELETE FROM info WHERE key='model';
";

pub(super) const SKIP_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS semantic_skip(chunk_id INTEGER PRIMARY KEY, model TEXT NOT NULL);
    CREATE TRIGGER IF NOT EXISTS semantic_skip_deleted AFTER DELETE ON semantic_chunk
    BEGIN
        DELETE FROM semantic_skip WHERE chunk_id=old.id;
    END;
";

// Additive to the legacy helper slot. The versioned store allows upgrades
// without changing the legacy vectors or stranding them on rollback.
pub(super) const VERSIONED_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS semantic_vector(
        model TEXT NOT NULL, chunk_id INTEGER NOT NULL,
        vector BLOB, PRIMARY KEY(model,chunk_id)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS semantic_vector_chunk ON semantic_vector(chunk_id);
    CREATE TABLE IF NOT EXISTS semantic_vector_count(
        model TEXT PRIMARY KEY, vectors INTEGER NOT NULL CHECK(vectors>=0)
    ) WITHOUT ROWID;
    CREATE TRIGGER IF NOT EXISTS semantic_versioned_chunk_deleted AFTER DELETE ON semantic_chunk
    BEGIN
        DELETE FROM semantic_vector WHERE chunk_id=old.id;
    END;
    CREATE TRIGGER IF NOT EXISTS semantic_versioned_vector_inserted AFTER INSERT ON semantic_vector
        WHEN new.vector IS NOT NULL
    BEGIN
        INSERT INTO semantic_vector_count VALUES(new.model,1)
            ON CONFLICT(model) DO UPDATE SET vectors=vectors+1;
    END;
    CREATE TRIGGER IF NOT EXISTS semantic_versioned_vector_deleted AFTER DELETE ON semantic_vector
        WHEN old.vector IS NOT NULL
    BEGIN
        UPDATE semantic_vector_count SET vectors=vectors-1 WHERE model=old.model;
    END;
";

#[derive(serde::Serialize)]
pub struct GemmaCoverage {
    pub documents_enabled: bool,
    pub embedded_chunks: i64,
    pub skipped_chunks: i64,
    pub pending: bool,
    pub limited: bool,
    pub chunk_limit: i64,
}

impl GemmaCoverage {
    pub fn searchable(&self) -> bool {
        self.documents_enabled && self.embedded_chunks > 0
    }
}

pub fn gemma_coverage(conn: &Connection) -> Result<GemmaCoverage> {
    local_openai_coverage(conn, gemma::ID, gemma::DIMENSIONS)
}

pub fn local_openai_coverage(
    conn: &Connection,
    model_id: &str,
    dims: usize,
) -> Result<GemmaCoverage> {
    let tx = conn
        .is_autocommit()
        .then(|| conn.unchecked_transaction())
        .transpose()?;
    let coverage = read_model_coverage(tx.as_deref().unwrap_or(conn), model_id, dims)?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(coverage)
}

fn read_model_coverage(conn: &Connection, model_id: &str, dims: usize) -> Result<GemmaCoverage> {
    let mut coverage = GemmaCoverage {
        documents_enabled: documents_enabled(conn)?,
        embedded_chunks: 0,
        skipped_chunks: 0,
        pending: false,
        limited: false,
        chunk_limit: vector_limit(dims as i64),
    };
    if !coverage.documents_enabled {
        return Ok(coverage);
    }
    // Provider documents are created only within explicit content roots and
    // pruned on scope changes, just like the rest of the document store.
    if !has_gemma_store(conn)? {
        coverage.pending = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM document JOIN item USING(id) WHERE availability IN ('local','provider_metadata_only'))",
            [],
            |row| row.get(0),
        )?;
        return Ok(coverage);
    }
    (coverage.embedded_chunks, coverage.skipped_chunks) = conn
        .prepare_cached(&format!(
            "SELECT count(*) FILTER (WHERE {GEMMA_VECTOR}), count(*) FILTER (WHERE v.vector IS NULL) {GEMMA_LIVE}"
        ))?
        .query_row(params![model_id, vector_bytes(dims)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    coverage.pending = model_pending(conn, model_id)?;
    coverage.limited = coverage.pending
        && coverage.chunk_limit > 0
        && model_count(conn, model_id)? >= coverage.chunk_limit;
    Ok(coverage)
}

fn parse_prefixed_model_dims(model_id: &str, prefix: &str) -> Option<usize> {
    let suffix = model_id.strip_prefix(prefix)?;
    let dims: usize = suffix.parse().ok()?;
    (8..=4096).contains(&dims).then_some(dims)
}

const LOCAL_OPENAI_STATUS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

pub(crate) fn resolve_stored_local_openai_model(
    conn: &Connection,
    model_name: &str,
) -> Result<Option<(String, usize)>> {
    if crate::local_openai::sanitize_model_name(model_name).is_empty() {
        return Ok(None);
    }
    let prefix = canonical_model_prefix(model_name);
    let pending: Option<String> = conn
        .prepare_cached("SELECT value FROM info WHERE key='gemma_pending_model'")?
        .query_row([], |row| row.get(0))
        .optional()?;
    if let Some(model_id) = pending
        && let Some(dims) = parse_prefixed_model_dims(&model_id, &prefix)
    {
        return Ok(Some((model_id, dims)));
    }
    if !has_gemma_store(conn)? {
        return Ok(None);
    }
    // prefix always ends with '@' (0x40); upper bound swaps '@' -> 'A' (0x41)
    // for an exact B-tree range lookup on PRIMARY KEY(model, ...).
    let mut upper = prefix.clone();
    upper.pop();
    upper.push('A');
    let from_counts: Option<String> = conn
        .prepare_cached(
            "SELECT model FROM semantic_vector_count
             WHERE model >= ?1 AND model < ?2
             ORDER BY vectors DESC, model ASC LIMIT 1",
        )?
        .query_row(params![&prefix, &upper], |row| row.get(0))
        .optional()?;
    if let Some(model_id) = from_counts
        && let Some(dims) = parse_prefixed_model_dims(&model_id, &prefix)
    {
        return Ok(Some((model_id, dims)));
    }
    let from_vectors: Option<String> = conn
        .prepare_cached(
            "SELECT model FROM semantic_vector
             WHERE model >= ?1 AND model < ?2
             LIMIT 1",
        )?
        .query_row(params![&prefix, &upper], |row| row.get(0))
        .optional()?;
    if let Some(model_id) = from_vectors
        && let Some(dims) = parse_prefixed_model_dims(&model_id, &prefix)
    {
        return Ok(Some((model_id, dims)));
    }
    Ok(None)
}

pub(crate) fn resolve_local_openai_target(
    conn: &Connection,
    config: &LocalOpenAiConfig,
) -> Result<Option<(String, usize)>> {
    let model = config.model.trim();
    if model.is_empty() {
        return Ok(None);
    }
    if let Ok(worker) = LocalOpenAiWorker::new(config)
        && let Ok(live) = worker.probe_with_timeout(LOCAL_OPENAI_STATUS_PROBE_TIMEOUT)
    {
        return Ok(Some(live));
    }
    resolve_stored_local_openai_model(conn, model)
}

fn coverage_for_optional_target(
    conn: &Connection,
    target: Option<(String, usize)>,
) -> Result<(Option<String>, Option<usize>, GemmaCoverage)> {
    if let Some((model_id, dims)) = target {
        let coverage = local_openai_coverage(conn, &model_id, dims)?;
        return Ok((Some(model_id), Some(dims), coverage));
    }
    let docs_enabled = documents_enabled(conn)?;
    let pending = if !docs_enabled {
        false
    } else if !has_gemma_store(conn)? {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM document JOIN item USING(id) WHERE availability IN ('local','provider_metadata_only'))",
            [],
            |row| row.get(0),
        )?
    } else {
        conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM semantic_chunk c JOIN item i ON i.id=c.document_id
                JOIN document_state ds ON ds.id=c.document_id
                WHERE i.availability IN ('local','provider_metadata_only')
             ) OR EXISTS(
                SELECT 1 FROM semantic_document p JOIN item i ON i.id=p.document_id
                JOIN document_state ds ON ds.id=p.document_id
                WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only')
             )",
            [],
            |row| row.get(0),
        )?
    };
    Ok((
        None,
        None,
        GemmaCoverage {
            documents_enabled: docs_enabled,
            embedded_chunks: 0,
            skipped_chunks: 0,
            pending,
            limited: false,
            chunk_limit: 0,
        },
    ))
}

/// Read-only stored coverage check for a local OpenAI embedding model without network probes.
pub fn local_openai_stored_coverage(conn: &Connection, model_name: &str) -> Result<GemmaCoverage> {
    let target = resolve_stored_local_openai_model(conn, model_name.trim())?;
    Ok(coverage_for_optional_target(conn, target)?.2)
}

pub(crate) fn local_openai_status_coverage(
    conn: &Connection,
    config: &LocalOpenAiConfig,
) -> Result<(Option<String>, Option<usize>, GemmaCoverage)> {
    let target = resolve_local_openai_target(conn, config)?;
    coverage_for_optional_target(conn, target)
}

pub(crate) fn has_gemma_store(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT count(*)=2 FROM sqlite_schema
         WHERE type='table' AND name IN ('semantic_vector','semantic_chunk')",
        )?
        .query_row([], |row| row.get(0))?)
}

fn model_searchable(conn: &Connection, model_id: &str, dims: usize) -> Result<bool> {
    read_snapshot(conn, |snapshot| {
        read_model_searchable(snapshot, model_id, dims)
    })
}

fn gemma_searchable(conn: &Connection) -> Result<bool> {
    model_searchable(conn, gemma::ID, gemma::DIMENSIONS)
}

fn read_model_searchable(conn: &Connection, model_id: &str, dims: usize) -> Result<bool> {
    Ok(documents_enabled(conn)?
        && has_gemma_store(conn)?
        && conn
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 {GEMMA_LIVE} AND {GEMMA_VECTOR})"
            ))?
            .query_row(params![model_id, vector_bytes(dims)], |row| {
                row.get::<_, bool>(0)
            })?)
}

fn read_gemma_searchable(conn: &Connection) -> Result<bool> {
    read_model_searchable(conn, gemma::ID, gemma::DIMENSIONS)
}

fn vector_bytes(dims: usize) -> i64 {
    (dims * size_of::<f32>()) as i64
}

#[cfg(test)]
const GEMMA_VECTOR_BYTES: i64 = (gemma::DIMENSIONS * size_of::<f32>()) as i64;

const GEMMA_LIVE: &str = "FROM semantic_vector v JOIN semantic_chunk c ON c.id=v.chunk_id
    JOIN item i ON i.id=c.document_id JOIN document_state ds ON ds.id=c.document_id
    WHERE v.model=?1 AND i.availability IN ('local','provider_metadata_only')";
const GEMMA_VECTOR: &str = "typeof(v.vector)='blob' AND length(v.vector) IN (?2/2,?2)";
const GEMMA_MIN_COSINE: f32 = f32::MIN_POSITIVE;
const GEMMA_CORPUS_MIN_COSINE: f32 = 0.78;
const GEMMA_Z_THRESHOLD: f64 = 2.2;
const LOCAL_OPENAI_CORPUS_MIN_COSINE: f32 = 0.25;
const LOCAL_OPENAI_Z_THRESHOLD: f64 = 1.5;
const GEMMA_MIN_CHUNK_BYTES: usize = 24;

pub(crate) fn scope_state(conn: &Connection) -> Result<(Option<String>, bool)> {
    let saved: Option<String> = conn
        .query_row("SELECT value FROM info WHERE key='scope'", [], |row| {
            row.get(0)
        })
        .optional()?;
    let enabled = saved
        .as_deref()
        .map(serde_json::from_str::<crate::Scope>)
        .transpose()?
        .is_some_and(|scope| scope.documents);
    Ok((saved, enabled))
}

fn documents_enabled(conn: &Connection) -> Result<bool> {
    Ok(scope_state(conn)?.1)
}

const GEMMA_QUEUE: &str = "FROM semantic_chunk c JOIN item i ON i.id=c.document_id
    JOIN document_state ds ON ds.id=c.document_id WHERE i.availability IN ('local','provider_metadata_only') AND NOT EXISTS
       (SELECT 1 FROM semantic_vector v INDEXED BY semantic_vector_chunk WHERE v.model=?1 AND v.chunk_id=c.id)";

const GEMMA_QUEUE_FAST: &str = "FROM gemma_pending_chunk CROSS JOIN semantic_chunk c ON c.id=gemma_pending_chunk.chunk_id CROSS JOIN item i ON i.id=c.document_id CROSS JOIN document_state ds ON ds.id=c.document_id WHERE i.availability IN ('local','provider_metadata_only')";

fn has_model_pending_queue(conn: &Connection, model_id: &str) -> Result<bool> {
    let tables: bool = conn
        .prepare_cached(
            "SELECT count(*)=2 FROM sqlite_schema
             WHERE type='table' AND name IN ('gemma_pending_chunk','semantic_vector')",
        )?
        .query_row([], |row| row.get(0))?;
    if !tables {
        return Ok(false);
    }
    let model: Option<String> = conn
        .prepare_cached("SELECT value FROM info WHERE key='gemma_pending_model'")?
        .query_row([], |row| row.get(0))
        .optional()?;
    Ok(model.as_deref() == Some(model_id))
}

#[cfg(test)]
fn has_gemma_pending_queue(conn: &Connection) -> Result<bool> {
    has_model_pending_queue(conn, gemma::ID)
}

/// Preserve an already-active `openai-local:` or built-in Gemma pending queue on
/// generic writer opens (`watch`/`content`), initializing Gemma when absent or stale.
pub(crate) fn ensure_active_pending_queue(conn: &Connection) -> Result<()> {
    if !has_gemma_store(conn)? {
        return Ok(());
    }
    let tables: bool = conn
        .prepare_cached(
            "SELECT count(*)=2 FROM sqlite_schema
             WHERE type='table' AND name IN ('gemma_pending_chunk','semantic_vector')",
        )?
        .query_row([], |row| row.get(0))?;
    if tables {
        let model: Option<String> = conn
            .prepare_cached("SELECT value FROM info WHERE key='gemma_pending_model'")?
            .query_row([], |row| row.get(0))
            .optional()?;
        if model
            .as_deref()
            .is_some_and(|m| m == gemma::ID || m.starts_with("openai-local:"))
        {
            return Ok(());
        }
    }
    ensure_model_queue(conn, gemma::ID)
}

pub(crate) fn ensure_model_queue(conn: &Connection, model_id: &str) -> Result<()> {
    if has_model_pending_queue(conn, model_id)? || !has_gemma_store(conn)? {
        return Ok(());
    }
    let model_sql = model_id.replace('\'', "''");
    let ddl = format!(
        "CREATE TABLE IF NOT EXISTS gemma_pending_chunk(chunk_id INTEGER PRIMARY KEY);
         DROP TRIGGER IF EXISTS gemma_pending_chunk_inserted;
         CREATE TRIGGER gemma_pending_chunk_inserted AFTER INSERT ON semantic_chunk
         BEGIN
             INSERT OR IGNORE INTO gemma_pending_chunk(chunk_id)
             SELECT new.id WHERE NOT EXISTS(
                 SELECT 1 FROM semantic_vector WHERE model='{model_sql}' AND chunk_id=new.id
             );
         END;
         DROP TRIGGER IF EXISTS gemma_pending_chunk_deleted;
         CREATE TRIGGER gemma_pending_chunk_deleted AFTER DELETE ON semantic_chunk
         BEGIN
             DELETE FROM gemma_pending_chunk WHERE chunk_id=old.id;
         END;
         DROP TRIGGER IF EXISTS gemma_pending_vector_inserted;
         CREATE TRIGGER gemma_pending_vector_inserted AFTER INSERT ON semantic_vector
             WHEN new.model='{model_sql}'
         BEGIN
             DELETE FROM gemma_pending_chunk WHERE chunk_id=new.chunk_id;
         END;
         DROP TRIGGER IF EXISTS gemma_pending_vector_deleted;
         CREATE TRIGGER gemma_pending_vector_deleted AFTER DELETE ON semantic_vector
             WHEN old.model='{model_sql}'
         BEGIN
             INSERT OR IGNORE INTO gemma_pending_chunk(chunk_id)
             SELECT old.chunk_id WHERE EXISTS(
                 SELECT 1 FROM semantic_chunk WHERE id=old.chunk_id
             );
         END;"
    );
    let tx = conn
        .is_autocommit()
        .then(|| conn.unchecked_transaction())
        .transpose()?;
    let db = tx.as_deref().unwrap_or(conn);
    db.execute_batch(&ddl)?;
    db.execute("DELETE FROM gemma_pending_chunk", [])?;
    db.execute(
        "INSERT OR IGNORE INTO gemma_pending_chunk(chunk_id)
         SELECT c.id FROM semantic_chunk c
         WHERE NOT EXISTS (
             SELECT 1 FROM semantic_vector v INDEXED BY semantic_vector_chunk
             WHERE v.model=?1 AND v.chunk_id=c.id
         )",
        [model_id],
    )?;
    db.execute(
        "INSERT OR REPLACE INTO info(key,value) VALUES('gemma_pending_model',?1)",
        [model_id],
    )?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

pub(crate) fn ensure_gemma_queue(conn: &Connection) -> Result<()> {
    ensure_model_queue(conn, gemma::ID)
}

fn gemma_queue_fetch_sql(fast: bool) -> String {
    if fast {
        format!(
            "WITH next AS (SELECT c.id,c.document_id,c.start_byte,c.end_byte,i.mtime {GEMMA_QUEUE_FAST} AND gemma_pending_chunk.chunk_id>?1 ORDER BY i.mtime DESC,c.id LIMIT ?2)
             SELECT n.id, CAST(substr(CAST(d.body AS BLOB),n.start_byte+1,n.end_byte-n.start_byte) AS TEXT)
             FROM next n JOIN document d ON d.id=n.document_id ORDER BY n.mtime DESC,n.id"
        )
    } else {
        format!(
            "WITH next AS (SELECT c.id,c.document_id,c.start_byte,c.end_byte,i.mtime {GEMMA_QUEUE} AND c.id>?2 ORDER BY i.mtime DESC,c.id LIMIT ?3)
             SELECT n.id, CAST(substr(CAST(d.body AS BLOB),n.start_byte+1,n.end_byte-n.start_byte) AS TEXT)
             FROM next n JOIN document d ON d.id=n.document_id ORDER BY n.mtime DESC,n.id"
        )
    }
}

fn model_pending(conn: &Connection, model_id: &str) -> Result<bool> {
    if has_model_pending_queue(conn, model_id)? {
        return Ok(conn
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 {GEMMA_QUEUE_FAST}) OR EXISTS(
                SELECT 1 FROM semantic_document p JOIN item i ON i.id=p.document_id
                JOIN document_state ds ON ds.id=p.document_id
                WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only'))"
            ))?
            .query_row([], |row| row.get(0))?);
    }
    Ok(conn
        .prepare_cached(&format!(
            "SELECT EXISTS(SELECT 1 {GEMMA_QUEUE}) OR EXISTS(
            SELECT 1 FROM semantic_document p JOIN item i ON i.id=p.document_id
            JOIN document_state ds ON ds.id=p.document_id
            WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only'))"
        ))?
        .query_row([model_id], |row| row.get(0))?)
}

#[cfg(test)]
fn gemma_pending(conn: &Connection) -> Result<bool> {
    model_pending(conn, gemma::ID)
}

fn model_count(conn: &Connection, model_id: &str) -> Result<i64> {
    Ok(conn
        .prepare_cached(
            "SELECT coalesce((SELECT vectors FROM semantic_vector_count WHERE model=?1),0)",
        )?
        .query_row([model_id], |row| row.get(0))?)
}

pub(super) fn diagnose_model(
    conn: &Connection,
    document: i64,
    model_id: &str,
    dims: usize,
) -> Result<crate::diagnose::Reason> {
    use crate::diagnose::Reason;
    if !has_gemma_store(conn)? {
        return Ok(Reason::PendingGemma);
    }
    let (total, indexed, skipped, marked): (i64, i64, i64, i64) = conn
        .prepare_cached(&format!(
            "SELECT count(c.id),count(*) FILTER (WHERE {GEMMA_VECTOR}),
            count(v.chunk_id) FILTER (WHERE v.vector IS NULL),count(v.chunk_id)
         FROM semantic_chunk c LEFT JOIN semantic_vector v ON v.chunk_id=c.id AND v.model=?1
         WHERE c.document_id=?3"
        ))?
        .query_row(params![model_id, vector_bytes(dims), document], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    if indexed > 0 {
        return Ok(Reason::Indexed);
    }
    if marked > skipped {
        return Ok(Reason::Unknown);
    }
    let prepared: Option<bool> = conn
        .prepare_cached("SELECT prepared FROM semantic_document WHERE document_id=?1")?
        .query_row([document], |r| r.get(0))
        .optional()?;
    if prepared == Some(true) && total == skipped {
        return Ok(Reason::GemmaSkipped);
    }
    let limit = vector_limit(dims as i64);
    if limit > 0 && model_count(conn, model_id)? >= limit {
        return Ok(Reason::GemmaLimited);
    }
    Ok(Reason::PendingGemma)
}

pub(super) fn diagnose_gemma(conn: &Connection, document: i64) -> Result<crate::diagnose::Reason> {
    diagnose_model(conn, document, gemma::ID, gemma::DIMENSIONS)
}

fn gemma_limit() -> i64 {
    vector_limit(gemma::DIMENSIONS as i64)
}

pub(crate) mod http_pool {
    use crate::model::Unencodable;
    use anyhow::{Context, Result, ensure};
    use std::{
        io,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    pub(crate) trait HttpStream: Sized {
        fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
        fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
        fn read_raw(&mut self, buf: &mut [u8]) -> io::Result<usize>;
        fn write_raw(&mut self, buf: &[u8]) -> io::Result<usize>;
    }

    pub(crate) struct HttpPool<S> {
        idle: Mutex<Vec<S>>,
        max_idle: usize,
    }

    impl<S> HttpPool<S> {
        pub(crate) const fn new(max_idle: usize) -> Self {
            Self {
                idle: Mutex::new(Vec::new()),
                max_idle,
            }
        }

        pub(crate) fn pop(&self) -> Option<S> {
            self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop()
        }

        pub(crate) fn put(&self, stream: S) {
            let mut guard = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() < self.max_idle {
                guard.push(stream);
            }
        }

        pub(crate) fn clear(&self) {
            self.idle.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }

        #[cfg(test)]
        pub(crate) fn idle_len(&self) -> usize {
            self.idle.lock().unwrap_or_else(|e| e.into_inner()).len()
        }
    }

    pub(crate) struct ResponseLimits {
        pub(crate) label: &'static str,
        pub(crate) max_headers: usize,
        pub(crate) max_body: usize,
        pub(crate) max_chunk_line: usize,
        pub(crate) max_trailers: usize,
        pub(crate) reject_redirects: bool,
    }

    enum AttemptError {
        RetryableStale(anyhow::Error),
        Fatal(anyhow::Error),
    }

    impl From<anyhow::Error> for AttemptError {
        fn from(err: anyhow::Error) -> Self {
            Self::Fatal(err)
        }
    }

    fn is_stale_io_error(err: &io::Error) -> bool {
        matches!(
            err.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
        )
    }

    fn remaining(deadline: Instant, label: &str) -> io::Result<Duration> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{label} request deadline elapsed"),
            ))
        } else {
            Ok(left)
        }
    }

    fn read_chunk<S: HttpStream>(
        stream: &mut S,
        buf: &mut [u8],
        deadline: Instant,
        label: &str,
    ) -> io::Result<usize> {
        loop {
            // macOS rejects socket options with EINVAL once the peer has hung up;
            // buffered reply bytes and EOF remain readable without blocking.
            match stream.set_read_timeout(Some(remaining(deadline, label)?)) {
                Err(err) if err.kind() == io::ErrorKind::InvalidInput => {}
                result => result?,
            }
            match stream.read_raw(buf) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }

    fn write_all_deadline<S: HttpStream>(
        stream: &mut S,
        mut data: &[u8],
        deadline: Instant,
        label: &str,
    ) -> io::Result<()> {
        while !data.is_empty() {
            match stream.set_write_timeout(Some(remaining(deadline, label)?)) {
                Err(err) if err.kind() == io::ErrorKind::InvalidInput => {}
                result => result?,
            }
            match stream.write_raw(data) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        format!("failed to write request to {label} endpoint"),
                    ));
                }
                Ok(n) => data = &data[n..],
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    pub(crate) fn send_request<S: HttpStream>(
        pool: &HttpPool<S>,
        connect: impl Fn(Instant) -> Result<S>,
        request_bytes: &[u8],
        deadline: Instant,
        limits: &ResponseLimits,
    ) -> Result<(u16, Vec<u8>)> {
        if let Some(mut pooled) = pool.pop() {
            match send_once(&mut pooled, request_bytes, deadline, limits, true) {
                Ok((status, body, keep_alive)) => {
                    if keep_alive {
                        pool.put(pooled);
                    }
                    return Ok((status, body));
                }
                Err(AttemptError::RetryableStale(_)) => {
                    drop(pooled);
                }
                Err(AttemptError::Fatal(err)) => return Err(err),
            }
        }
        let mut fresh = connect(deadline)?;
        match send_once(&mut fresh, request_bytes, deadline, limits, false) {
            Ok((status, body, keep_alive)) => {
                if keep_alive {
                    pool.put(fresh);
                }
                Ok((status, body))
            }
            Err(AttemptError::RetryableStale(err) | AttemptError::Fatal(err)) => Err(err),
        }
    }

    fn send_once<S: HttpStream>(
        stream: &mut S,
        request_bytes: &[u8],
        deadline: Instant,
        limits: &ResponseLimits,
        from_pool: bool,
    ) -> std::result::Result<(u16, Vec<u8>, bool), AttemptError> {
        if let Err(err) = write_all_deadline(stream, request_bytes, deadline, limits.label) {
            if from_pool && is_stale_io_error(&err) {
                return Err(AttemptError::RetryableStale(err.into()));
            }
            return Err(AttemptError::Fatal(err.into()));
        }
        read_http_response(stream, deadline, limits, from_pool)
    }

    fn read_http_response<S: HttpStream>(
        stream: &mut S,
        deadline: Instant,
        limits: &ResponseLimits,
        from_pool: bool,
    ) -> std::result::Result<(u16, Vec<u8>, bool), AttemptError> {
        let label = limits.label;
        let mut raw = Vec::new();
        let mut scratch = [0_u8; 8192];
        let mut allow_stale_retry = from_pool;
        for interim_count in 0..=4 {
            let header_end = loop {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                if raw.len() >= limits.max_headers {
                    return Err(AttemptError::Fatal(anyhow::anyhow!(
                        "{label} response headers exceeded limit"
                    )));
                }
                let n = match read_chunk(stream, &mut scratch, deadline, label) {
                    Ok(n) => n,
                    Err(err) => {
                        if allow_stale_retry && raw.is_empty() && is_stale_io_error(&err) {
                            return Err(AttemptError::RetryableStale(err.into()));
                        }
                        return Err(AttemptError::Fatal(err.into()));
                    }
                };
                if n == 0 {
                    let err = io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("unexpected EOF while reading {label} headers"),
                    );
                    if allow_stale_retry && raw.is_empty() {
                        return Err(AttemptError::RetryableStale(err.into()));
                    }
                    return Err(AttemptError::Fatal(err.into()));
                }
                raw.extend_from_slice(&scratch[..n]);
            };

            let header_str = std::str::from_utf8(&raw[..header_end])
                .with_context(|| format!("{label} response headers are not valid UTF-8"))?;
            let mut lines = header_str.split("\r\n");
            let status_line = lines
                .next()
                .with_context(|| format!("missing HTTP status line from {label} endpoint"))?;
            let mut status_parts = status_line.split_whitespace();
            let version = status_parts.next().unwrap_or_default();
            let is_http_11 = version == "HTTP/1.1";
            let is_http_10 = version == "HTTP/1.0";
            if !is_http_11 && !is_http_10 {
                return Err(AttemptError::Fatal(anyhow::anyhow!(
                    "unsupported HTTP version '{version}' from {label} endpoint"
                )));
            }
            let status: u16 = status_parts
                .next()
                .with_context(|| format!("missing HTTP status code from {label} endpoint"))?
                .parse()
                .with_context(|| format!("invalid HTTP status code from {label} endpoint"))?;
            if limits.reject_redirects && (300..=399).contains(&status) {
                return Err(AttemptError::Fatal(anyhow::anyhow!(
                    "{label} endpoint returned HTTP {status} redirect; redirects are rejected"
                )));
            }

            let mut is_chunked = false;
            let mut content_length: Option<usize> = None;
            let mut conn_close = false;
            let mut conn_keep_alive = false;
            for line in lines {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    for token in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                        if token.eq_ignore_ascii_case("chunked") {
                            is_chunked = true;
                        } else if !token.eq_ignore_ascii_case("identity") {
                            return Err(AttemptError::Fatal(anyhow::anyhow!(
                                "unsupported Transfer-Encoding '{token}' from {label} endpoint"
                            )));
                        }
                    }
                } else if name.eq_ignore_ascii_case("content-length") {
                    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(AttemptError::Fatal(anyhow::anyhow!(
                            "invalid Content-Length header '{value}'"
                        )));
                    }
                    let parsed: usize = value.parse().context("Content-Length overflow")?;
                    if let Some(prev) = content_length
                        && prev != parsed
                    {
                        return Err(AttemptError::Fatal(anyhow::anyhow!(
                            "conflicting Content-Length headers"
                        )));
                    }
                    content_length = Some(parsed);
                } else if name.eq_ignore_ascii_case("connection") {
                    for token in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                        if token.eq_ignore_ascii_case("close") {
                            conn_close = true;
                        } else if token.eq_ignore_ascii_case("keep-alive") {
                            conn_keep_alive = true;
                        }
                    }
                }
            }

            let rest = raw.split_off(header_end + 4);
            if status == 101 {
                return Ok((status, rest, false));
            }
            if (100..200).contains(&status) {
                if interim_count == 4 {
                    return Err(AttemptError::Fatal(anyhow::anyhow!(
                        "{label} sent too many interim 1xx responses"
                    )));
                }
                // After receiving an interim response block, the request was delivered
                // cleanly so never issue a duplicate stale retry on subsequent reads.
                allow_stale_retry = false;
                raw = rest;
                continue;
            }
            let (body, framing_reusable) = if is_chunked {
                let (body, clean_end) = read_chunked_body(stream, rest, deadline, limits)?;
                (body, clean_end && content_length.is_none())
            } else if let Some(expected) = content_length {
                let body = read_fixed_body(stream, rest, expected, deadline, limits)?;
                (body, true)
            } else if status == 204 || status == 304 {
                let clean = rest.is_empty();
                (rest, clean)
            } else {
                let body = read_eof_body(stream, rest, deadline, limits)?;
                (body, false)
            };

            let keep_alive =
                framing_reusable && !conn_close && (is_http_11 || (is_http_10 && conn_keep_alive));
            return Ok((status, body, keep_alive));
        }
        Err(AttemptError::Fatal(anyhow::anyhow!(
            "{label} sent too many interim 1xx responses"
        )))
    }

    fn read_fixed_body<S: HttpStream>(
        stream: &mut S,
        mut buf: Vec<u8>,
        expected: usize,
        deadline: Instant,
        limits: &ResponseLimits,
    ) -> Result<Vec<u8>> {
        let label = limits.label;
        ensure!(
            expected <= limits.max_body,
            "{label} response exceeded body cap"
        );
        ensure!(
            buf.len() <= expected,
            "{label} response body exceeded Content-Length"
        );
        let mut scratch = [0_u8; 8192];
        while buf.len() < expected {
            let want = (expected - buf.len()).min(scratch.len());
            let n = read_chunk(stream, &mut scratch[..want], deadline, label)?;
            ensure!(n > 0, "truncated {label} response body");
            buf.extend_from_slice(&scratch[..n]);
        }
        Ok(buf)
    }

    fn read_eof_body<S: HttpStream>(
        stream: &mut S,
        mut buf: Vec<u8>,
        deadline: Instant,
        limits: &ResponseLimits,
    ) -> Result<Vec<u8>> {
        let label = limits.label;
        ensure!(
            buf.len() <= limits.max_body,
            "{label} response exceeded body cap"
        );
        let mut scratch = [0_u8; 8192];
        loop {
            let n = read_chunk(stream, &mut scratch, deadline, label)?;
            if n == 0 {
                break;
            }
            ensure!(
                buf.len().saturating_add(n) <= limits.max_body,
                "{label} response exceeded body cap"
            );
            buf.extend_from_slice(&scratch[..n]);
        }
        Ok(buf)
    }

    fn read_chunked_body<S: HttpStream>(
        stream: &mut S,
        mut buf: Vec<u8>,
        deadline: Instant,
        limits: &ResponseLimits,
    ) -> Result<(Vec<u8>, bool)> {
        let label = limits.label;
        let mut cursor = 0usize;
        let mut decoded = Vec::new();
        let mut scratch = [0_u8; 8192];

        let read_more = |stream: &mut S, buf: &mut Vec<u8>, scratch: &mut [u8; 8192]| {
            let n = read_chunk(stream, scratch, deadline, label)?;
            if n > 0 {
                buf.extend_from_slice(&scratch[..n]);
            }
            Ok::<usize, anyhow::Error>(n)
        };

        loop {
            let line_end = loop {
                if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
                    break cursor + rel;
                }
                ensure!(
                    buf.len() - cursor <= limits.max_chunk_line,
                    "malformed chunked response size line"
                );
                let n = read_more(stream, &mut buf, &mut scratch)?;
                ensure!(n > 0, "unexpected EOF while reading chunk size");
            };
            let line = std::str::from_utf8(&buf[cursor..line_end])
                .context("chunk size line is not valid UTF-8")?;
            let hex = line.split(';').next().unwrap_or("").trim();
            ensure!(
                !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid chunked transfer size '{hex}'"
            );
            let size = usize::from_str_radix(hex, 16).context("chunk size overflow")?;
            cursor = line_end + 2;

            if size == 0 {
                let mut trailer_bytes = 0usize;
                loop {
                    let trailer_end = loop {
                        if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
                            break Some(cursor + rel);
                        }
                        ensure!(
                            trailer_bytes + (buf.len() - cursor) <= limits.max_trailers,
                            "chunked response trailers exceeded limit"
                        );
                        let n = read_more(stream, &mut buf, &mut scratch)?;
                        if n == 0 {
                            break None;
                        }
                    };
                    match trailer_end {
                        None => anyhow::bail!("truncated chunked response trailer"),
                        Some(end) if end == cursor => {
                            cursor = end + 2;
                            break;
                        }
                        Some(end) => {
                            trailer_bytes += (end - cursor) + 2;
                            ensure!(
                                trailer_bytes <= limits.max_trailers,
                                "chunked response trailers exceeded limit"
                            );
                            cursor = end + 2;
                        }
                    }
                }
                break;
            }

            ensure!(
                decoded.len().saturating_add(size) <= limits.max_body,
                "{label} chunked response exceeded body cap"
            );
            let need = size.checked_add(2).context("chunk size overflow")?;
            while buf.len() - cursor < need {
                let n = read_more(stream, &mut buf, &mut scratch)?;
                ensure!(n > 0, "truncated chunked response body");
            }
            decoded.extend_from_slice(&buf[cursor..cursor + size]);
            ensure!(
                &buf[cursor + size..cursor + size + 2] == b"\r\n",
                "missing CRLF after chunk payload"
            );
            cursor += need;

            if cursor >= 65_536 || cursor == buf.len() {
                buf.drain(..cursor);
                cursor = 0;
            }
        }

        Ok((decoded, cursor == buf.len()))
    }

    pub(crate) fn encode_passages_concurrent(
        texts: &[&str],
        max_batch: usize,
        max_batch_bytes: usize,
        max_concurrency: usize,
        encodable: impl Fn(&str) -> bool + Sync,
        embed_slice: impl Fn(&[&str]) -> Result<Vec<Vec<f32>>> + Sync,
    ) -> Result<Vec<Option<Vec<f32>>>> {
        let mut vectors = vec![None; texts.len()];
        let valid: Vec<usize> = (0..texts.len()).filter(|&i| encodable(texts[i])).collect();
        if valid.is_empty() {
            return Ok(vectors);
        }
        let mut groups: Vec<&[usize]> = Vec::new();
        let mut start = 0;
        while start < valid.len() {
            let mut end = start;
            let mut bytes = 0;
            while end < valid.len()
                && end - start < max_batch
                && (end == start || bytes + texts[valid[end]].len() <= max_batch_bytes)
            {
                bytes += texts[valid[end]].len();
                end += 1;
            }
            groups.push(&valid[start..end]);
            start = end;
        }
        let workers = groups.len().min(max_concurrency.max(1));
        if workers == 1 {
            for &group in &groups {
                let slice: Vec<&str> = group.iter().map(|&i| texts[i]).collect();
                for (&i, vector) in group.iter().zip(encode_bisect(&slice, &embed_slice)?) {
                    vectors[i] = vector;
                }
            }
            return Ok(vectors);
        }

        type GroupVectors = Vec<Option<Vec<f32>>>;
        let next = AtomicUsize::new(0);
        let first_error: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let group_results: Mutex<Vec<Option<GroupVectors>>> = Mutex::new(vec![None; groups.len()]);
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        if first_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .is_some()
                        {
                            break;
                        }
                        let idx = next.fetch_add(1, Ordering::AcqRel);
                        if idx >= groups.len() {
                            break;
                        }
                        let group = groups[idx];
                        let slice: Vec<&str> = group.iter().map(|&i| texts[i]).collect();
                        match encode_bisect(&slice, &embed_slice) {
                            Ok(encoded) => {
                                group_results.lock().unwrap_or_else(|e| e.into_inner())[idx] =
                                    Some(encoded);
                            }
                            Err(err) => {
                                let mut latch =
                                    first_error.lock().unwrap_or_else(|e| e.into_inner());
                                if latch.is_none() {
                                    *latch = Some(err);
                                }
                                break;
                            }
                        }
                    }
                });
            }
        });
        if let Some(err) = first_error.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }
        for (group, encoded) in groups.into_iter().zip(
            group_results
                .into_inner()
                .unwrap_or_else(|e| e.into_inner()),
        ) {
            if let Some(encoded) = encoded {
                for (&i, vector) in group.iter().zip(encoded) {
                    vectors[i] = vector;
                }
            }
        }
        Ok(vectors)
    }

    fn encode_bisect(
        texts: &[&str],
        embed_slice: &(impl Fn(&[&str]) -> Result<Vec<Vec<f32>>> + Sync),
    ) -> Result<Vec<Option<Vec<f32>>>> {
        match embed_slice(texts) {
            Err(error) if error.is::<Unencodable>() && texts.len() == 1 => Ok(vec![None]),
            Err(error) if error.is::<Unencodable>() => {
                let mid = texts.len() / 2;
                let mut vectors = encode_bisect(&texts[..mid], embed_slice)?;
                vectors.extend(encode_bisect(&texts[mid..], embed_slice)?);
                Ok(vectors)
            }
            Ok(vectors) => Ok(vectors.into_iter().map(Some).collect()),
            Err(error) => Err(error),
        }
    }
}

trait PassageEncoder {
    fn encode_passage(&mut self, text: &str) -> Result<Vec<f32>>;

    /// Passages handed to one `encode_passages` call between stop checks.
    fn batch_size(&self) -> usize {
        1
    }

    /// `None` marks an unencodable passage; `Err` is a hard runtime failure.
    fn encode_passages(&mut self, texts: &[&str]) -> Result<Vec<Option<Vec<f32>>>> {
        texts
            .iter()
            .map(|text| match self.encode_passage(text) {
                Ok(vector) => Ok(Some(vector)),
                Err(error) if error.is::<Unencodable>() => Ok(None),
                Err(error) => Err(error),
            })
            .collect()
    }
}

impl PassageEncoder for gemma::GemmaWorker {
    fn encode_passage(&mut self, text: &str) -> Result<Vec<f32>> {
        self.encode(Role::Passage, text)
    }

    fn batch_size(&self) -> usize {
        gemma::PASSAGE_BATCH * gemma::PARALLEL_SLOTS
    }

    fn encode_passages(&mut self, texts: &[&str]) -> Result<Vec<Option<Vec<f32>>>> {
        gemma::GemmaWorker::encode_passages(self, texts)
    }
}

impl PassageEncoder for LocalOpenAiWorker {
    fn encode_passage(&mut self, text: &str) -> Result<Vec<f32>> {
        LocalOpenAiWorker::encode_passage(self, text)
    }

    fn batch_size(&self) -> usize {
        crate::local_openai::PASSAGE_BATCH * crate::local_openai::PARALLEL_SLOTS
    }

    fn encode_passages(&mut self, texts: &[&str]) -> Result<Vec<Option<Vec<f32>>>> {
        LocalOpenAiWorker::encode_passages(self, texts)
    }
}

fn embed_model_batch(
    conn: &mut Connection,
    model_id: &str,
    dims: usize,
    encoder: &mut impl PassageEncoder,
    max: usize,
    initial_scope: Option<&str>,
    stop: Option<&AtomicBool>,
) -> Result<(EmbedBatch, bool)> {
    let (batch, yielded, _) =
        embed_model_batch_with_progress(conn, model_id, dims, encoder, max, initial_scope, stop)?;
    Ok((batch, yielded))
}

fn embed_model_batch_with_progress(
    conn: &mut Connection,
    model_id: &str,
    dims: usize,
    encoder: &mut impl PassageEncoder,
    max: usize,
    initial_scope: Option<&str>,
    stop: Option<&AtomicBool>,
) -> Result<(EmbedBatch, bool, bool)> {
    let (scope_now, enabled) = scope_state(conn)?;
    if !enabled || initial_scope.is_some_and(|expected| scope_now.as_deref() != Some(expected)) {
        return Ok((EmbedBatch::default(), true, false));
    }
    let limit = vector_limit(dims as i64);
    if model_count(conn, model_id)? >= limit || !model_pending(conn, model_id)? {
        return Ok((EmbedBatch::default(), false, false));
    }
    let max = max.clamp(1, MAX_BATCH);
    let mut items = Vec::with_capacity(max);
    let mut prepared = 0;
    let mut after = 0_i64;
    let extra_budget = max.max(32);
    let fast_queue = has_model_pending_queue(conn, model_id)?;
    let fetch_sql = gemma_queue_fetch_sql(fast_queue);
    while items.len() < max {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok((EmbedBatch::default(), true, prepared > 0));
        }
        let (scope_now, enabled) = scope_state(conn)?;
        if !enabled || initial_scope.is_some_and(|expected| scope_now.as_deref() != Some(expected))
        {
            return Ok((EmbedBatch::default(), true, prepared > 0));
        }
        let remaining = (max - items.len()) as i64;
        let mut stmt = conn.prepare_cached(&fetch_sql)?;
        let map_row = |r: &rusqlite::Row<'_>| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?));
        let rows = if fast_queue {
            stmt.query_map(params![after, remaining], map_row)?
        } else {
            stmt.query_map(params![model_id, after, remaining], map_row)?
        };
        // A short fetch drains the queue, so later chunks come from newly
        // prepared documents whose AUTOINCREMENT ids exceed every fetched id.
        let mut fetched = 0;
        for row in rows {
            let (id, text) = row?;
            after = after.max(id);
            items.push((id, text));
            fetched += 1;
        }
        drop(stmt);
        if fetched == 0 {
            if prepared >= extra_budget || !prepare_next_document(conn, true)? {
                break;
            }
            prepared += 1;
        }
    }
    if items.is_empty() {
        let (scope_now, enabled) = scope_state(conn)?;
        let scope_mismatch =
            initial_scope.is_some_and(|expected| scope_now.as_deref() != Some(expected));
        let has_more = enabled
            && !scope_mismatch
            && model_count(conn, model_id)? < limit
            && model_pending(conn, model_id)?;
        return Ok((
            EmbedBatch {
                has_more,
                ..EmbedBatch::default()
            },
            !enabled || scope_mismatch,
            prepared > 0,
        ));
    }

    let remaining_cap = (limit - model_count(conn, model_id)?).max(0) as usize;
    let mut encoded = Vec::with_capacity(items.len());
    let mut valid_encoded = 0usize;
    let mut stopped = false;
    for group in items.chunks(encoder.batch_size().max(1)) {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            stopped = true;
            break;
        }
        if valid_encoded >= remaining_cap {
            break;
        }
        let texts: Vec<&str> = group.iter().map(|(_, text)| text.as_str()).collect();
        let vectors = encoder
            .encode_passages(&texts)
            .context("compute next semantic document chunk")?;
        ensure!(
            vectors.len() == group.len(),
            "embedding encoder returned a mismatched passage batch"
        );
        for ((id, _), vector) in group.iter().zip(vectors) {
            if let Some(ref values) = vector {
                ensure!(
                    values.len() == dims,
                    "embedding encoder returned {} dimensions, expected {dims}",
                    values.len()
                );
            }
            valid_encoded += usize::from(vector.is_some());
            encoded.push((*id, vector.map(|vector| pack(&vector))));
        }
    }

    let mut report = EmbedBatch::default();
    let mut scope_changed = false;
    if !encoded.is_empty() {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (scope_now, enabled) = scope_state(&tx)?;
        if !enabled || initial_scope.is_some_and(|expected| scope_now.as_deref() != Some(expected))
        {
            scope_changed = true;
        } else {
            let mut count = model_count(&tx, model_id)?;
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO semantic_vector(model,chunk_id,vector)
                 SELECT ?1,c.id,?3 FROM semantic_chunk c JOIN item i ON i.id=c.document_id
                 JOIN document_state ds ON ds.id=c.document_id WHERE c.id=?2 AND i.availability IN ('local','provider_metadata_only')",
            )?;
            for (id, vector) in encoded {
                if vector.is_some() && count >= limit {
                    break;
                }
                let saved = insert.execute(params![model_id, id, vector])?;
                if vector.is_some() {
                    count += saved as i64;
                    report.new_embeddings += saved;
                } else {
                    report.skipped_chunks += saved;
                }
            }
            drop(insert);
            tx.commit()?;
        }
    }
    let (scope_now, enabled) = scope_state(conn)?;
    let scope_mismatch =
        initial_scope.is_some_and(|expected| scope_now.as_deref() != Some(expected));
    report.has_more = enabled
        && !scope_mismatch
        && model_count(conn, model_id)? < limit
        && model_pending(conn, model_id)?;
    let yielded = stopped || scope_changed || !enabled || scope_mismatch;
    Ok((report, yielded, prepared > 0))
}

fn embed_gemma_batch(
    conn: &mut Connection,
    encoder: &mut impl PassageEncoder,
    max: usize,
    initial_scope: Option<&str>,
    stop: Option<&AtomicBool>,
) -> Result<(EmbedBatch, bool)> {
    embed_model_batch(
        conn,
        gemma::ID,
        gemma::DIMENSIONS,
        encoder,
        max,
        initial_scope,
        stop,
    )
}

fn embed_gemma(conn: &mut Connection, model: &crate::GemmaModel, max: usize) -> Result<EmbedBatch> {
    ensure!(
        documents_enabled(conn)?,
        "Gemma requires explicit document indexing scope"
    );
    ensure_gemma_queue(conn)?;
    if model_count(conn, gemma::ID)? >= gemma_limit() || !model_pending(conn, gemma::ID)? {
        return Ok(EmbedBatch::default());
    }
    let mut encoder = model.start()?;
    Ok(embed_gemma_batch(conn, &mut encoder, max, None, None)?.0)
}

fn stream_model_with<E: PassageEncoder>(
    conn: &mut Connection,
    model_id: &str,
    dims: usize,
    max: usize,
    stop: &AtomicBool,
    connect: impl FnOnce() -> Result<E>,
    mut emit: impl FnMut(&EmbedBatch) -> Result<()>,
) -> Result<()> {
    let (initial_scope, enabled) = scope_state(conn)?;
    ensure!(
        enabled,
        "semantic indexing requires explicit document indexing scope"
    );
    ensure_model_queue(conn, model_id)?;
    let limit = vector_limit(dims as i64);
    if model_count(conn, model_id)? >= limit || !model_pending(conn, model_id)? {
        emit(&EmbedBatch::default())?;
        return Ok(());
    }
    let mut encoder = connect()?;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let started = Instant::now();
        let (batch, yielded, prepared_docs) = embed_model_batch_with_progress(
            conn,
            model_id,
            dims,
            &mut encoder,
            max,
            initial_scope.as_deref(),
            Some(stop),
        )?;
        if yielded && batch.new_embeddings == 0 && batch.skipped_chunks == 0 {
            break;
        }
        let progressed = batch.new_embeddings + batch.skipped_chunks > 0 || prepared_docs;
        let done = !batch.has_more || !progressed || yielded;
        emit(&batch)?;
        if done {
            break;
        }
        crate::platform::pace_stream_batch(started.elapsed(), stop);
    }
    Ok(())
}

fn stream_gemma_with<E: PassageEncoder>(
    conn: &mut Connection,
    max: usize,
    stop: &AtomicBool,
    connect: impl FnOnce() -> Result<E>,
    emit: impl FnMut(&EmbedBatch) -> Result<()>,
) -> Result<()> {
    stream_model_with(conn, gemma::ID, gemma::DIMENSIONS, max, stop, connect, emit)
}

pub fn embed_local_openai(
    database: &Path,
    config: &LocalOpenAiConfig,
    max: usize,
) -> Result<usize> {
    Ok(embed_local_openai_batch(database, config, max)?.new_embeddings)
}

pub fn embed_local_openai_batch(
    database: &Path,
    config: &LocalOpenAiConfig,
    max: usize,
) -> Result<EmbedBatch> {
    let database = absolute(database)?;
    ensure!(
        crate::open_read(&database).and_then(|conn| documents_enabled(&conn))?,
        "local OpenAI embedding requires explicit document indexing scope"
    );
    let mut worker = LocalOpenAiWorker::new(config)?;
    let (model_id, dims) = worker.probe()?;
    let (mut conn, _lease) = open_write(&database, false)?;
    ensure_model_queue(&conn, &model_id)?;
    if model_count(&conn, &model_id)? >= vector_limit(dims as i64)
        || !model_pending(&conn, &model_id)?
    {
        return Ok(EmbedBatch::default());
    }
    Ok(embed_model_batch(&mut conn, &model_id, dims, &mut worker, max, None, None)?.0)
}

pub fn stream_local_openai(
    database: &Path,
    config: &LocalOpenAiConfig,
    max: usize,
    stop: &AtomicBool,
    emit: impl FnMut(&EmbedBatch) -> Result<()>,
) -> Result<()> {
    let database = absolute(database)?;
    ensure!(
        crate::open_read(&database).and_then(|conn| documents_enabled(&conn))?,
        "local OpenAI embedding requires explicit document indexing scope"
    );
    let worker = LocalOpenAiWorker::new(config)?;
    let (model_id, dims) = worker.probe()?;
    let (mut conn, _lease) = open_write(&database, false)?;
    let mut worker = Some(worker);
    stream_model_with(
        &mut conn,
        &model_id,
        dims,
        max,
        stop,
        || worker.take().context("local OpenAI worker already started"),
        emit,
    )
}

pub(super) enum LocalOpenAiImageBackend {
    None,
    Ready(gemma::GemmaWorker),
    LazyHome(Option<PathBuf>),
    #[cfg(test)]
    Fixture(Box<dyn FnMut() -> Vec<f32> + Send>),
}

pub(super) enum GemmaQuery {
    Worker(gemma::GemmaWorker),
    LocalOpenAi {
        worker: LocalOpenAiWorker,
        model_id: String,
        dims: usize,
        image_backend: LocalOpenAiImageBackend,
    },
    #[cfg(test)]
    Fixture(Box<dyn FnMut() -> Vec<f32> + Send>),
}

impl GemmaQuery {
    pub fn encode(&mut self, text: &str) -> Result<Vec<f32>> {
        match self {
            Self::Worker(worker) => worker.encode(Role::Query, text),
            Self::LocalOpenAi { worker, .. } => worker.encode_query(text),
            #[cfg(test)]
            Self::Fixture(encode) => Ok(encode()),
        }
    }
}

pub type SemanticSearchSession = GemmaSearchSession;

pub struct GemmaSearchSession {
    conn: Connection,
    worker: GemmaQuery,
    matrix: QuantizedMatrixCache<Paragraph>,
    /// Present when the Gemma image projector is installed: stored image
    /// vectors are blended into unified semantic results for built-in Gemma,
    /// and queried independently via `search_images` for Local OpenAI sessions.
    images: Option<crate::image_search::ImageCache>,
}

/// At most this share of a semantic result list comes from image vectors.
const IMAGE_BLEND_DIVISOR: usize = 4;

/// Insert image hits among document hits by score, keeping the document
/// order intact. Reserve slots for cross-modal image hits (capped to at most
/// the image share) so higher-scoring text hits do not squeeze them out.
fn blend_image_hits(hits: &mut Vec<Hit>, images: Vec<Hit>, limit: usize) {
    let mut deduped = Vec::new();
    for image in images {
        if !hits.iter().any(|hit| hit.path == image.path)
            && !deduped.iter().any(|hit: &Hit| hit.path == image.path)
        {
            deduped.push(image);
        }
    }
    let existing_images = hits
        .iter()
        .filter(|hit| hit.matched_by == "image_embedding")
        .count();
    let max_images = if limit == 0 {
        0
    } else {
        (limit / IMAGE_BLEND_DIVISOR).max(1).min(limit)
    };
    let reserved = deduped
        .len()
        .min(max_images.saturating_sub(existing_images));
    hits.truncate(limit.saturating_sub(reserved));
    for image in deduped {
        let score = image.score.unwrap_or(f64::MIN);
        let at = hits
            .iter()
            .position(|hit| hit.score.unwrap_or(f64::MIN) < score)
            .unwrap_or(hits.len());
        hits.insert(at, image);
    }
    hits.truncate(limit);
}

impl GemmaSearchSession {
    pub fn open(database: &Path, model: &crate::GemmaModel) -> Result<Self> {
        let conn = crate::open_read(database)?;
        let has_projector = model.has_image_projector();
        let can_search = |conn: &Connection| -> Result<bool> {
            Ok(gemma_searchable(conn)?
                || (has_projector && crate::image_search::has_vectors(conn)?))
        };
        ensure!(
            can_search(&conn)?,
            "no current Gemma embeddings: run lumen embed --gemma or image-index first"
        );
        let mut worker = model.start()?;
        worker.probe()?;
        ensure!(
            can_search(&conn)?,
            "Gemma document or image coverage changed while starting the runtime"
        );
        Ok(Self {
            conn,
            worker: GemmaQuery::Worker(worker),
            matrix: QuantizedMatrixCache::default(),
            images: has_projector.then(Default::default),
        })
    }

    pub fn open_local_openai(
        database: &Path,
        config: &LocalOpenAiConfig,
        image_gemma: Option<&crate::GemmaModel>,
    ) -> Result<Self> {
        let conn = crate::open_read(database)?;
        let worker = LocalOpenAiWorker::new(config)?;
        let (model_id, dims) = worker.probe()?;
        let has_text = model_searchable(&conn, &model_id, dims)?;
        let has_projector = image_gemma.is_some_and(crate::GemmaModel::has_image_projector);
        let has_images = has_projector && crate::image_search::has_vectors(&conn)?;
        ensure!(
            has_text || has_images,
            "no current local OpenAI embeddings: run lumen embed --openai-url ... --openai-model ... first"
        );
        let image_backend = if has_images {
            let model = image_gemma.expect("image_gemma present when has_images");
            let started = model.start().and_then(|mut w| {
                w.probe()?;
                Ok(w)
            });
            match started {
                Ok(w) => LocalOpenAiImageBackend::Ready(w),
                Err(_) if has_text => LocalOpenAiImageBackend::None,
                Err(err) => return Err(err),
            }
        } else {
            LocalOpenAiImageBackend::None
        };
        let images =
            (!matches!(image_backend, LocalOpenAiImageBackend::None)).then(Default::default);
        Ok(Self {
            conn,
            worker: GemmaQuery::LocalOpenAi {
                worker,
                model_id,
                dims,
                image_backend,
            },
            matrix: QuantizedMatrixCache::default(),
            images,
        })
    }

    /// Open a Local OpenAI text session while deferring built-in Gemma startup
    /// until `search_images` is explicitly called, avoiding cold-start overhead
    /// on pure text queries.
    pub fn open_local_openai_with_gemma_home(
        database: &Path,
        config: &LocalOpenAiConfig,
        gemma_home: Option<&Path>,
    ) -> Result<Self> {
        let conn = crate::open_read(database)?;
        let worker = LocalOpenAiWorker::new(config)?;
        let (model_id, dims) = worker.probe()?;
        let has_text = model_searchable(&conn, &model_id, dims)?;
        let has_projector =
            crate::GemmaModel::installed(gemma_home).is_ok_and(|m| m.has_image_projector());
        let has_images = has_projector && crate::image_search::has_vectors(&conn)?;
        ensure!(
            has_text || has_images,
            "no current local OpenAI embeddings: run lumen embed --openai-url ... --openai-model ... first"
        );
        let image_backend = if has_projector {
            LocalOpenAiImageBackend::LazyHome(gemma_home.map(Path::to_path_buf))
        } else {
            LocalOpenAiImageBackend::None
        };
        Ok(Self {
            conn,
            worker: GemmaQuery::LocalOpenAi {
                worker,
                model_id,
                dims,
                image_backend,
            },
            matrix: QuantizedMatrixCache::default(),
            images: has_projector.then(Default::default),
        })
    }

    pub fn release_cached_matrices(&mut self) -> bool {
        let mut released = self.matrix.clear();
        if let Some(images) = self.images.as_mut() {
            released |= images.clear();
        }
        released
    }

    pub fn evict_idle(&mut self, max_idle: Duration) -> bool {
        let mut evicted = self.matrix.evict_if_idle(max_idle);
        if let Some(images) = self.images.as_mut() {
            evicted |= images.evict_if_idle(max_idle);
        }
        evicted
    }

    pub fn cached_matrix_bytes(&self) -> usize {
        self.matrix.approx_bytes()
            + self
                .images
                .as_ref()
                .map_or(0, QuantizedMatrixCache::approx_bytes)
    }

    pub fn search(&mut self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let query = query.trim();
        if query.is_empty() || query.len() > 512 || !crate::query_allows_semantic(query) {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 100);
        if let GemmaQuery::LocalOpenAi {
            worker,
            model_id,
            dims,
            ..
        } = &mut self.worker
        {
            // Local OpenAI text search is strictly decoupled from Gemma image vectors.
            let vector = match worker.encode_query(query) {
                Ok(vector) => vector,
                Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
                Err(error) => return Err(error),
            };
            ensure!(
                vector.len() == *dims,
                "local OpenAI query vector dimensions ({}) differ from expected ({dims})",
                vector.len()
            );
            let mut hits = read_snapshot(&self.conn, |snapshot| {
                rank_model(snapshot, model_id, *dims, &vector, limit, &mut self.matrix)
            })?;
            hits.retain(|hit| !crate::external::is_external(Path::new(&hit.path)));
            return Ok(hits);
        }
        let Some(images) = &mut self.images else {
            let mut hits =
                search_gemma(&self.conn, query, limit, &mut self.worker, &mut self.matrix)?;
            hits.retain(|hit| !crate::external::is_external(Path::new(&hit.path)));
            return Ok(hits);
        };
        // One query vector ranks both paragraphs and images.
        let vector = match self.worker.encode(query) {
            Ok(vector) => vector,
            Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let cap = (limit / IMAGE_BLEND_DIVISOR).max(1);
        let (mut hits, image_hits) = read_snapshot(&self.conn, |snapshot| {
            let hits = rank_gemma(snapshot, &vector, limit, &mut self.matrix)?;
            let image_hits =
                crate::image_search::rank_with_query_in_snapshot(snapshot, images, &vector, cap)?;
            Ok((hits, image_hits))
        })?;
        blend_image_hits(&mut hits, image_hits, limit);
        hits.retain(|hit| !crate::external::is_external(Path::new(&hit.path)));
        Ok(hits)
    }

    pub fn search_images(&mut self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let query = query.trim();
        if query.is_empty() || query.len() > 512 || !crate::query_allows_semantic(query) {
            return Ok(Vec::new());
        }
        let Some(images) = &mut self.images else {
            return Ok(Vec::new());
        };
        let vector = match &mut self.worker {
            GemmaQuery::LocalOpenAi { image_backend, .. } => {
                // Image search always uses built-in Gemma 2 + mmproj, never external OpenAI vectors.
                if let LocalOpenAiImageBackend::LazyHome(home) = image_backend {
                    let model = crate::GemmaModel::installed(home.as_deref())?;
                    if !model.has_image_projector() {
                        *image_backend = LocalOpenAiImageBackend::None;
                        return Ok(Vec::new());
                    }
                    let mut started = model.start()?;
                    started.probe()?;
                    *image_backend = LocalOpenAiImageBackend::Ready(started);
                }
                match image_backend {
                    LocalOpenAiImageBackend::None | LocalOpenAiImageBackend::LazyHome(_) => {
                        return Ok(Vec::new());
                    }
                    LocalOpenAiImageBackend::Ready(worker) => {
                        match worker.encode(Role::Query, query) {
                            Ok(vector) => vector,
                            Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
                            Err(error) => return Err(error),
                        }
                    }
                    #[cfg(test)]
                    LocalOpenAiImageBackend::Fixture(encode) => encode(),
                }
            }
            worker => match worker.encode(query) {
                Ok(vector) => vector,
                Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
                Err(error) => return Err(error),
            },
        };
        let mut hits =
            crate::image_search::rank_with_query(&self.conn, images, &vector, limit.clamp(1, 20))?;
        hits.retain(|hit| !crate::external::is_external(Path::new(&hit.path)));
        Ok(hits)
    }
}

pub(super) fn clear_model(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE semantic_chunk SET vector=NULL WHERE vector IS NOT NULL;
         UPDATE semantic_state SET model=NULL, dimensions=NULL;",
    )?;
    Ok(())
}

pub(super) fn installed(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='semantic_state')",
        [],
        |r| r.get(0),
    )
}

struct State {
    model: Option<String>,
    dimensions: Option<i64>,
    vectors: i64,
}

impl State {
    fn read(conn: &Connection) -> Result<Self> {
        Ok(conn.query_row(
            "SELECT model, dimensions, vectors FROM semantic_state WHERE singleton=1",
            [],
            |r| {
                Ok(Self {
                    model: r.get(0)?,
                    dimensions: r.get(1)?,
                    vectors: r.get(2)?,
                })
            },
        )?)
    }

    fn check_model(&self, desired: &str, expected: Option<&str>) -> Result<()> {
        ensure!(
            self.model.as_deref() == Some(desired) || self.model.as_deref() == expected,
            "semantic index changed while embedding; restart the batch"
        );
        Ok(())
    }

    fn full(&self) -> bool {
        self.dimensions
            .is_some_and(|dims| dims > 0 && self.vectors >= vector_limit(dims))
    }
}

pub(crate) fn vector_limit_for_memory(dimensions: i64, ram_bytes: u64) -> i64 {
    if dimensions <= 0 {
        return 0;
    }
    let budget = match crate::platform::memory_tier_for_bytes(ram_bytes) {
        crate::platform::MemoryTier::Low => {
            (ram_bytes / 128).clamp(LOW_RAM_MIN_TEXT_VECTOR_BYTES, LOW_RAM_MAX_TEXT_VECTOR_BYTES)
        }
        crate::platform::MemoryTier::Balanced => {
            (ram_bytes / 48).clamp(MIN_TEXT_VECTOR_BYTES, BALANCED_MAX_TEXT_VECTOR_BYTES)
        }
        crate::platform::MemoryTier::High => {
            (ram_bytes / 40).clamp(MIN_TEXT_VECTOR_BYTES, MAX_TEXT_VECTOR_BYTES)
        }
    };
    let bytes_per_vec = (quantized_row_bytes(dimensions as usize) as u64).max(16);
    (budget / bytes_per_vec) as i64
}

fn vector_limit(dimensions: i64) -> i64 {
    vector_limit_for_memory(dimensions, crate::platform::effective_memory_bytes())
}

pub(super) fn add_status(conn: &Connection, status: &mut serde_json::Value) -> Result<()> {
    let (documents, chunks, limit) = if installed(conn)? {
        let (dimensions, legacy_vectors) = conn
            .prepare_cached("SELECT dimensions, vectors FROM semantic_state WHERE singleton=1")?
            .query_row([], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.filter(|dims| *dims > 0),
                    r.get::<_, i64>(1)?,
                ))
            })
            .optional()?
            .unwrap_or((None, 0));
        if legacy_vectors == 0 {
            (0, 0, dimensions.map(vector_limit))
        } else {
            conn.query_row(
                "SELECT count(DISTINCT c.document_id), count(c.document_id)
                 FROM semantic_chunk c JOIN item i ON c.document_id=i.id
                 WHERE i.availability IN ('local','provider_metadata_only') AND c.vector IS NOT NULL",
                [],
                |r| {
                    let documents = r.get::<_, i64>(0)?;
                    let chunks = r.get::<_, i64>(1)?;
                    Ok((documents, chunks, dimensions.map(vector_limit)))
                },
            )?
        }
    } else {
        (0, 0, None)
    };
    status["embeddings"] = documents.into();
    status["embedded_chunks"] = chunks.into();
    status["embedding_chunk_limit"] = limit.into();
    status["memory_tier"] = crate::platform::memory_tier().as_str().into();
    status["gemma"] = serde_json::to_value(gemma_coverage(conn)?)?;
    Ok(())
}

pub fn embed(database: &Path, model: &Model, max: usize) -> Result<usize> {
    embed_with_backend(database, ModelBackend::Helper(model), max)
}

pub fn embed_with_backend(database: &Path, model: ModelBackend<'_>, max: usize) -> Result<usize> {
    Ok(embed_batch(database, model, max)?.new_embeddings)
}

#[derive(Default, serde::Serialize)]
pub struct EmbedBatch {
    pub new_embeddings: usize,
    pub skipped_chunks: usize,
    pub has_more: bool,
}

impl EmbedBatch {
    pub fn stream(
        database: &Path,
        model: ModelBackend<'_>,
        max: usize,
        stop: &AtomicBool,
        mut emit: impl FnMut(&Self) -> Result<()>,
    ) -> Result<()> {
        let database = absolute(database)?;
        match model {
            ModelBackend::Gemma(model) => {
                ensure!(
                    crate::open_read(&database).and_then(|conn| documents_enabled(&conn))?,
                    "Gemma requires explicit document indexing scope"
                );
                let (mut conn, _lease) = open_write(&database, false)?;
                stream_gemma_with(&mut conn, max, stop, || model.start(), &mut emit)
            }
            ModelBackend::LocalOpenAi(config) => {
                stream_local_openai(&database, config, max, stop, emit)
            }
            other => {
                let (mut conn, _lease) = open_write(&database, false)?;
                let mut encoder = other.connect()?;
                let signature = encoder.signature().to_owned();
                let initial_scope = scope_state(&conn)?.0;
                let mut expected = State::read(&conn)?.model;
                loop {
                    if stop.load(Ordering::Acquire) || scope_state(&conn)?.0 != initial_scope {
                        break;
                    }
                    let batch = embed_encoder_batch(
                        &mut conn,
                        &mut encoder,
                        &signature,
                        &mut expected,
                        max,
                    )?;
                    let done = !batch.has_more
                        || (batch.new_embeddings == 0 && batch.skipped_chunks == 0)
                        || stop.load(Ordering::Acquire)
                        || scope_state(&conn)?.0 != initial_scope;
                    emit(&batch)?;
                    if done {
                        break;
                    }
                }
                Ok(())
            }
        }
    }
}

pub fn embed_batch(database: &Path, model: ModelBackend<'_>, max: usize) -> Result<EmbedBatch> {
    if let ModelBackend::LocalOpenAi(config) = model {
        return embed_local_openai_batch(database, config, max);
    }
    if matches!(model, ModelBackend::Gemma(_)) {
        ensure!(
            crate::open_read(database).and_then(|conn| documents_enabled(&conn))?,
            "Gemma requires explicit document indexing scope"
        );
    }
    let (mut conn, _lease) = open_write(&absolute(database)?, false)?;
    if let ModelBackend::Gemma(model) = model {
        return embed_gemma(&mut conn, model, max);
    }
    let mut encoder = model.connect()?;
    let signature = encoder.signature().to_owned();
    let mut expected = State::read(&conn)?.model;
    embed_encoder_batch(&mut conn, &mut encoder, &signature, &mut expected, max)
}

fn embed_encoder_batch(
    conn: &mut Connection,
    encoder: &mut crate::model::Encoder<'_>,
    signature: &str,
    expected: &mut Option<String>,
    max: usize,
) -> Result<EmbedBatch> {
    let mut report = EmbedBatch::default();
    let mut prepared = 0;
    let mut attempted = 0;
    let mut unencodable = 0;
    let max = max.clamp(1, MAX_BATCH);
    let extra_budget = max.max(32);
    while attempted < max && unencodable < extra_budget {
        let state = State::read(conn)?;
        state.check_model(signature, expected.as_deref())?;
        let reuse = state.model.as_deref() == Some(signature);
        if reuse && state.full() {
            break;
        }
        let Some((id, text)) = next_chunk(conn, reuse, signature)? else {
            if prepared >= extra_budget || !prepare_next_document(conn, false)? {
                break;
            }
            prepared += 1;
            continue;
        };
        // Save each vector and unencodable input independently without
        // holding a SQLite writer lock while the model computes.
        let vector = match encoder.encode(Role::Passage, &text) {
            Ok(vector) => vector,
            Err(error) if error.is::<Unencodable>() => {
                report.skipped_chunks += save_skip(conn, id, signature, expected.as_deref())?;
                unencodable += 1;
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "compute next semantic chunk ({} saved in this batch)",
                        report.new_embeddings
                    )
                });
            }
        };
        attempted += 1;
        if save_vector(conn, id, &vector, signature, expected.as_deref())? {
            *expected = Some(signature.to_owned());
            report.new_embeddings += 1;
        }
    }
    let state = State::read(conn)?;
    state.check_model(signature, expected.as_deref())?;
    let reuse = state.model.as_deref() == Some(signature);
    if !(reuse && state.full()) {
        report.has_more = next_chunk(conn, reuse, signature)?.is_some()
            || conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_document p JOIN item i ON i.id=p.document_id
                   WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only'))",
                [],
                |row| row.get(0),
            )?;
    }
    Ok(report)
}

fn next_chunk(conn: &Connection, reuse: bool, signature: &str) -> Result<Option<(i64, String)>> {
    const SELECT: &str = "SELECT c.id,
               CAST(substr(CAST(d.body AS BLOB), c.start_byte+1, c.end_byte-c.start_byte) AS TEXT)
         FROM semantic_chunk c JOIN document d ON d.id=c.document_id JOIN item i ON i.id=d.id
         WHERE i.availability IN ('local','provider_metadata_only')
           AND NOT EXISTS(SELECT 1 FROM semantic_skip s WHERE s.chunk_id=c.id AND s.model=?1)";
    let vector = if reuse { " AND c.vector IS NULL" } else { "" };
    let sql = format!("{SELECT}{vector} ORDER BY c.id LIMIT 1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([signature], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

fn save_skip(
    conn: &mut Connection,
    id: i64,
    signature: &str,
    expected: Option<&str>,
) -> Result<usize> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let state = State::read(&tx)?;
    state.check_model(signature, expected)?;
    let new = tx.execute(
        "INSERT INTO semantic_skip (chunk_id, model)
         SELECT c.id,?2 FROM semantic_chunk c JOIN item i ON i.id=c.document_id
         WHERE c.id=?1 AND i.availability IN ('local','provider_metadata_only') AND (c.vector IS NULL OR NOT ?3)
         ON CONFLICT(chunk_id) DO UPDATE SET model=excluded.model
         WHERE model<>excluded.model",
        params![id, signature, state.model.as_deref() == Some(signature)],
    )?;
    tx.commit()?;
    Ok(new)
}

const PREPARE_DOCUMENTS: i64 = 64;
const DOCUMENT_HEAD_GUARD_BYTES: usize = 128;

struct PrecomputedDoc {
    id: i64,
    stamp: Option<String>,
    body_len: i64,
    body_head: Vec<u8>,
    ranges: Vec<Range<usize>>,
}

pub(crate) fn compute_chunk_ranges(
    body: &str,
    pages: &[crate::content::PageSpan],
) -> Vec<Range<usize>> {
    if pages.is_empty() {
        chunk_ranges(body)
    } else {
        let ranges = pages
            .iter()
            .filter_map(|p| body.get(p.start..p.end).map(|text| (p.start, text)))
            .flat_map(|(start, text)| {
                chunk_ranges(text)
                    .into_iter()
                    .map(move |r| (r.start + start)..(r.end + start))
            })
            .collect();
        sample_ranges(ranges)
    }
}

fn load_pages_if_present(
    conn: &Connection,
    has_pages: bool,
    id: i64,
) -> rusqlite::Result<Vec<crate::content::PageSpan>> {
    if !has_pages {
        return Ok(Vec::new());
    }
    conn.prepare_cached(
        "SELECT page,start_byte,end_byte FROM pdf_page WHERE document_id=?1 ORDER BY page",
    )?
    .query_map([id], |r| {
        Ok(crate::content::PageSpan {
            number: r.get(0)?,
            start: r.get::<_, u32>(1)? as usize,
            end: r.get::<_, u32>(2)? as usize,
        })
    })?
    .collect::<rusqlite::Result<_>>()
}

/// Chunks the newest pending documents; one ordered scan prepares several,
/// computing chunk spans before taking the SQLite `Immediate` write lock.
fn prepare_next_document(conn: &mut Connection, require_stamp: bool) -> Result<bool> {
    let (has_state, has_pages, staged) = {
        let read_tx = conn
            .is_autocommit()
            .then(|| conn.unchecked_transaction())
            .transpose()?;
        let db = read_tx.as_deref().unwrap_or(conn);
        let has_state = crate::content::has_table(db, "document_state")?;
        if require_stamp && !has_state {
            if let Some(tx) = read_tx {
                tx.commit()?;
            }
            return Ok(false);
        }
        let has_pages = crate::content::has_table(db, "pdf_page")?;
        let raw_docs: Vec<(i64, String, Option<String>)> = if has_state {
            db.prepare_cached(
                "SELECT p.document_id, d.body, ds.stamp
                 FROM semantic_document p
                 JOIN item i ON i.id=p.document_id
                 JOIN document d ON d.id=p.document_id
                 LEFT JOIN document_state ds ON ds.id=p.document_id
                 WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only')
                   AND (NOT ?1 OR ds.stamp IS NOT NULL)
                 ORDER BY i.mtime DESC,p.document_id LIMIT ?2",
            )?
            .query_map(params![require_stamp, PREPARE_DOCUMENTS], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        } else {
            db.prepare_cached(
                "SELECT p.document_id, d.body, NULL
                 FROM semantic_document p
                 JOIN item i ON i.id=p.document_id
                 JOIN document d ON d.id=p.document_id
                 WHERE p.prepared=0 AND i.availability IN ('local','provider_metadata_only')
                 ORDER BY i.mtime DESC,p.document_id LIMIT ?1",
            )?
            .query_map([PREPARE_DOCUMENTS], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        if raw_docs.is_empty() {
            if let Some(tx) = read_tx {
                tx.commit()?;
            }
            return Ok(false);
        }
        let mut staged = Vec::with_capacity(raw_docs.len());
        for (id, body, stamp) in raw_docs {
            let pages = load_pages_if_present(db, has_pages, id)?;
            staged.push((id, body, stamp, pages));
        }
        if let Some(tx) = read_tx {
            tx.commit()?;
        }
        (has_state, has_pages, staged)
    };

    // Perform UTF-8 scanning and paragraph chunking outside any SQLite transaction.
    let precomputed: Vec<PrecomputedDoc> = staged
        .into_iter()
        .map(|(id, body, stamp, pages)| {
            let body_len = body.len() as i64;
            let body_head = body.as_bytes()[..body.len().min(DOCUMENT_HEAD_GUARD_BYTES)].to_vec();
            let ranges = compute_chunk_ranges(&body, &pages);
            PrecomputedDoc {
                id,
                stamp,
                body_len,
                body_head,
                ranges,
            }
        })
        .collect();

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut prepared_any = false;
    for doc in &precomputed {
        prepared_any |=
            prepare_precomputed_document(&tx, doc, has_state, has_pages, require_stamp)?;
    }
    tx.commit()?;
    Ok(prepared_any)
}

fn prepare_precomputed_document(
    tx: &Connection,
    doc: &PrecomputedDoc,
    has_state: bool,
    has_pages: bool,
    require_stamp: bool,
) -> Result<bool> {
    let new = if has_state {
        tx.prepare_cached(
            "UPDATE semantic_document SET prepared=1 WHERE document_id=?1 AND prepared=0
             AND EXISTS(SELECT 1 FROM document d JOIN item i USING(id)
                        LEFT JOIN document_state ds ON ds.id=d.id
                        WHERE d.id=?1 AND ds.stamp IS ?2
                          AND length(CAST(d.body AS BLOB))=?3
                          AND substr(CAST(d.body AS BLOB), 1, 128)=?4
                          AND i.availability IN ('local','provider_metadata_only')
                          AND (NOT ?5 OR ds.stamp IS NOT NULL))",
        )?
        .execute(params![
            doc.id,
            doc.stamp.as_deref(),
            doc.body_len,
            doc.body_head.as_slice(),
            require_stamp
        ])?
    } else {
        tx.prepare_cached(
            "UPDATE semantic_document SET prepared=1 WHERE document_id=?1 AND prepared=0
             AND EXISTS(SELECT 1 FROM document d JOIN item i USING(id)
                        WHERE d.id=?1
                          AND length(CAST(d.body AS BLOB))=?2
                          AND substr(CAST(d.body AS BLOB), 1, 128)=?3
                          AND i.availability IN ('local','provider_metadata_only'))",
        )?
        .execute(params![doc.id, doc.body_len, doc.body_head.as_slice()])?
    };
    if new != 0 {
        insert_document_chunks(tx, doc.id, &doc.ranges)?;
        return Ok(true);
    }

    // Rare concurrent mutation guard: if the document is still pending (`prepared=0`)
    // and eligible but its stamp/body changed while precomputing, re-chunk from fresh DB state.
    let fresh_body: Option<String> = if has_state {
        tx.prepare_cached(
            "SELECT d.body FROM semantic_document p
             JOIN document d ON d.id=p.document_id
             JOIN item i ON i.id=d.id
             WHERE p.document_id=?1 AND p.prepared=0
               AND i.availability IN ('local','provider_metadata_only')
               AND (NOT ?2 OR EXISTS(SELECT 1 FROM document_state ds WHERE ds.id=d.id))",
        )?
        .query_row(params![doc.id, require_stamp], |r| r.get(0))
        .optional()?
    } else if !require_stamp {
        tx.prepare_cached(
            "SELECT d.body FROM semantic_document p
             JOIN document d ON d.id=p.document_id
             JOIN item i ON i.id=d.id
             WHERE p.document_id=?1 AND p.prepared=0
               AND i.availability IN ('local','provider_metadata_only')",
        )?
        .query_row([doc.id], |r| r.get(0))
        .optional()?
    } else {
        None
    };
    let Some(body) = fresh_body else {
        return Ok(false);
    };
    let marked = tx
        .prepare_cached(
            "UPDATE semantic_document SET prepared=1 WHERE document_id=?1 AND prepared=0",
        )?
        .execute([doc.id])?;
    if marked == 0 {
        return Ok(false);
    }
    let pages = load_pages_if_present(tx, has_pages, doc.id)?;
    let ranges = compute_chunk_ranges(&body, &pages);
    insert_document_chunks(tx, doc.id, &ranges)?;
    Ok(true)
}

fn insert_document_chunks(tx: &Connection, id: i64, ranges: &[Range<usize>]) -> Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO semantic_chunk(document_id,start_byte,end_byte) VALUES(?,?,?)",
    )?;
    for range in ranges {
        insert.execute(params![id, range.start as i64, range.end as i64])?;
    }
    Ok(())
}

fn save_vector(
    conn: &mut Connection,
    id: i64,
    vector: &[f32],
    signature: &str,
    expected: Option<&str>,
) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let state = State::read(&tx)?;
    state.check_model(signature, expected)?;
    let candidate: bool = tx
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM semantic_chunk c JOIN item i ON i.id=c.document_id
          WHERE c.id=? AND i.availability IN ('local','provider_metadata_only'))",
        )?
        .query_row([id], |r| r.get(0))?;
    if !candidate {
        // A document change deletes its chunks. AUTOINCREMENT prevents a
        // finishing helper from attaching its vector to a replacement chunk.
        return Ok(false);
    }
    let dims = vector.len() as i64;
    if state.model.as_deref() != Some(signature) {
        clear_model(&tx)?;
        tx.execute(
            "UPDATE semantic_state SET model=?,dimensions=?",
            params![signature, dims],
        )?;
    } else {
        ensure!(
            state.dimensions == Some(dims),
            "local model changed embedding dimensions"
        );
        if state.full() {
            return Ok(false);
        }
    }
    let bytes = pack(vector);
    let changed = tx.execute(
        "UPDATE semantic_chunk SET vector=? WHERE id=? AND vector IS NULL",
        params![bytes, id],
    )? != 0;
    if changed {
        tx.execute(
            "DELETE FROM semantic_skip WHERE chunk_id=? AND model=?",
            params![id, signature],
        )?;
    }
    tx.commit()?;
    Ok(changed)
}

pub(super) fn search(
    conn: &Connection,
    query: &str,
    limit: usize,
    model: ModelBackend<'_>,
) -> Result<Vec<Hit>> {
    if let ModelBackend::Gemma(model) = model {
        ensure!(
            // Preflight before starting the model. Only the ranking snapshot
            // authorizes hits; coverage may change during inference.
            read_gemma_searchable(conn)?,
            "no current Gemma paragraph embeddings: run lumen embed --gemma first"
        );
        return search_gemma(
            conn,
            query,
            limit,
            &mut GemmaQuery::Worker(model.start()?),
            &mut QuantizedMatrixCache::default(),
        );
    }
    if let ModelBackend::LocalOpenAi(config) = model {
        let worker = LocalOpenAiWorker::new(config)?;
        let (model_id, dims) = worker.probe()?;
        ensure!(
            read_model_searchable(conn, &model_id, dims)?,
            "no current local OpenAI paragraph embeddings: run lumen embed --openai-url ... --openai-model ... first"
        );
        let vector = match worker.encode_query(query) {
            Ok(vector) => vector,
            Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        ensure!(
            vector.len() == dims,
            "local OpenAI query vector dimensions ({}) differ from expected ({dims})",
            vector.len()
        );
        return read_snapshot(conn, |snapshot| {
            rank_model(
                snapshot,
                &model_id,
                dims,
                &vector,
                limit,
                &mut QuantizedMatrixCache::default(),
            )
        });
    }
    let mut encoder = model.connect()?;
    let signature = encoder.signature().to_owned();
    let validate = |conn: &Connection| -> Result<State> {
        if !installed(conn)? {
            bail!("no paragraph embeddings: run lumen embed first");
        }
        let state = State::read(conn)?;
        match state.model.as_deref() {
            Some(saved) if saved == signature => Ok(state),
            Some(_) => bail!("model or language changed: build embeddings first"),
            None => bail!("no paragraph embeddings: run lumen embed first"),
        }
    };
    validate(conn)?;
    let vector = encoder.encode(Role::Query, query)?;
    // Read scores and original snippets from the same snapshot while watch
    // may replace documents in the background.
    read_snapshot(conn, |snapshot| {
        let Some(scope) = saved_index_scope(snapshot)?.filter(|scope| scope.documents) else {
            return Ok(Vec::new());
        };
        let state = validate(snapshot)?;
        ensure!(
            state.dimensions == Some(vector.len() as i64),
            "stored and query embedding dimensions differ"
        );
        let matrix = load_paragraphs(snapshot, vector.len(), LEGACY, [], |path| {
            paragraph_path_allowed(&scope, path)
        })?;
        rank(
            snapshot,
            &matrix.rows,
            matrix.scores(&vector),
            limit,
            encoder.match_reason(),
            |score| encoder.includes(score),
        )
    })
}

fn search_gemma(
    conn: &Connection,
    query: &str,
    limit: usize,
    worker: &mut GemmaQuery,
    matrix: &mut QuantizedMatrixCache<Paragraph>,
) -> Result<Vec<Hit>> {
    let vector = match worker.encode(query) {
        Ok(vector) => vector,
        Err(error) if error.is::<Unencodable>() => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    read_snapshot(conn, |snapshot| {
        rank_gemma(snapshot, &vector, limit, matrix)
    })
}

const LEGACY: &str = "SELECT c.document_id, c.id, i.path, c.vector, c.end_byte - c.start_byte FROM semantic_chunk c
    JOIN item i ON i.id=c.document_id WHERE i.availability IN ('local','provider_metadata_only') AND c.vector IS NOT NULL";

pub(crate) struct Paragraph {
    pub(crate) document: i64,
    pub(crate) chunk: i64,
    pub(crate) path: Box<str>,
    pub(crate) bytes: usize,
}

impl SidecarRow for Paragraph {
    fn write_sidecar(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.document.to_le_bytes());
        out.extend_from_slice(&self.chunk.to_le_bytes());
        out.extend_from_slice(&(self.bytes as u64).to_le_bytes());
        write_sidecar_str(out, &self.path);
    }

    fn read_sidecar(cur: &mut &[u8]) -> Option<Self> {
        let document = read_i64_le(cur)?;
        let chunk = read_i64_le(cur)?;
        let bytes = usize::try_from(read_u64_le(cur)?).ok()?;
        let path = read_sidecar_str(cur)?;
        Some(Self {
            document,
            chunk,
            path,
            bytes,
        })
    }
}

fn load_paragraphs(
    snapshot: &Connection,
    dims: usize,
    sql: &str,
    parameters: impl rusqlite::Params,
    allows: impl Fn(&Path) -> bool,
) -> Result<Matrix<Paragraph>> {
    let mut matrix = Matrix::new(dims);
    let mut statement = snapshot.prepare_cached(sql)?;
    let mut rows = statement.query(parameters)?;
    while let Some(row) = rows.next()? {
        let path = row.get_ref(2)?.as_str()?;
        if !allows(Path::new(path)) {
            continue;
        }
        let bytes = row.get::<_, i64>(4)?.max(0) as usize;
        let meta = Paragraph {
            document: row.get(0)?,
            chunk: row.get(1)?,
            path: path.into(),
            bytes,
        };
        ensure!(
            matrix.push(meta, row.get_ref(3)?.as_blob()?),
            "invalid stored paragraph vector"
        );
    }
    Ok(matrix)
}

pub(crate) fn load_quantized_paragraphs(
    snapshot: &Connection,
    dims: usize,
    model_id: &str,
    allows: impl Fn(&Path) -> bool,
) -> Result<(QuantizedMatrix<Paragraph>, DeltaWatermark)> {
    let mut matrix = QuantizedMatrix::new(dims);
    let mut watermark = DeltaWatermark::default();
    let sql = format!(
        "SELECT c.document_id,c.id,i.path,v.vector,c.end_byte-c.start_byte \
         {GEMMA_LIVE} AND {GEMMA_VECTOR} AND i.kind='file' ORDER BY v.chunk_id ASC"
    );
    let mut statement = snapshot.prepare_cached(&sql)?;
    let mut rows = statement.query(params![model_id, vector_bytes(dims)])?;
    while let Some(row) = rows.next()? {
        let chunk_id: i64 = row.get(1)?;
        watermark.sql_count_le += 1;
        watermark.sql_sum_le = watermark.sql_sum_le.wrapping_add(chunk_id);
        let path = row.get_ref(2)?.as_str()?;
        if !allows(Path::new(path)) {
            continue;
        }
        let bytes = row.get::<_, i64>(4)?.max(0) as usize;
        let meta = Paragraph {
            document: row.get(0)?,
            chunk: chunk_id,
            path: path.into(),
            bytes,
        };
        ensure!(
            matrix.push_with_id(chunk_id, meta, row.get_ref(3)?.as_blob()?),
            "invalid stored paragraph vector"
        );
    }
    Ok((matrix, watermark))
}

pub(crate) fn try_append_quantized_paragraphs(
    snapshot: &Connection,
    model_id: &str,
    dims: usize,
    scope: &Scope,
    matrix: &mut QuantizedMatrix<Paragraph>,
    watermark: &mut DeltaWatermark,
) -> Result<DeltaOutcome> {
    let max_id = matrix.max_row_id();
    let agg_sql = format!(
        "SELECT count(*) FILTER (WHERE v.chunk_id <= ?3), \
                coalesce(sum(v.chunk_id) FILTER (WHERE v.chunk_id <= ?3), 0), \
                count(*) FILTER (WHERE v.chunk_id > ?3) \
         {GEMMA_LIVE} AND {GEMMA_VECTOR} AND i.kind='file'"
    );
    let (count_le, sum_le, count_gt): (i64, i64, i64) = snapshot
        .prepare_cached(&agg_sql)?
        .query_row(params![model_id, vector_bytes(dims), max_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if count_le != watermark.sql_count_le || sum_le != watermark.sql_sum_le || count_gt <= 0 {
        return Ok(DeltaOutcome::NeedFullReload);
    }

    let delta_sql = format!(
        "SELECT c.document_id,c.id,i.path,v.vector,c.end_byte-c.start_byte \
         {GEMMA_LIVE} AND {GEMMA_VECTOR} AND i.kind='file' AND v.chunk_id > ?3 \
         ORDER BY v.chunk_id ASC"
    );
    let mut stmt = snapshot.prepare_cached(&delta_sql)?;
    let mut rows = stmt.query(params![model_id, vector_bytes(dims), max_id])?;
    let mut batch: Vec<(i64, Paragraph, Vec<u8>)> = Vec::new();
    let mut added_sql_count = 0_i64;
    let mut added_sql_sum = 0_i64;
    while let Some(row) = rows.next()? {
        let chunk_id: i64 = row.get(1)?;
        added_sql_count += 1;
        added_sql_sum = added_sql_sum.wrapping_add(chunk_id);
        let path = row.get_ref(2)?.as_str()?;
        if !paragraph_path_allowed(scope, Path::new(path)) {
            continue;
        }
        let bytes = row.get::<_, i64>(4)?.max(0) as usize;
        let meta = Paragraph {
            document: row.get(0)?,
            chunk: chunk_id,
            path: path.into(),
            bytes,
        };
        let blob = row.get_ref(3)?.as_blob()?.to_vec();
        batch.push((chunk_id, meta, blob));
    }
    let expected = batch.len();
    let appended = matrix.append_rows(batch);
    ensure!(appended == expected, "invalid stored paragraph vector");
    watermark.sql_count_le += added_sql_count;
    watermark.sql_sum_le = watermark.sql_sum_le.wrapping_add(added_sql_sum);
    Ok(DeltaOutcome::Applied(appended))
}

pub(crate) fn scope_fingerprint(model_id: &str, scope_raw: Option<&str>) -> u64 {
    let mut buf = Vec::with_capacity(model_id.len() + 1 + scope_raw.map_or(0, str::len));
    buf.extend_from_slice(model_id.as_bytes());
    buf.push(0);
    if let Some(raw) = scope_raw {
        buf.extend_from_slice(raw.as_bytes());
    }
    fnv1a_64(&buf)
}

pub(crate) fn paragraph_path_allowed(scope: &Scope, path: &Path) -> bool {
    let filter = &scope.content_filter;
    let filter_roots = scope.content_roots.as_deref().unwrap_or(&scope.roots);
    !crate::external::is_external(path)
        && scope.roots.iter().any(|root| path.starts_with(root))
        && scope.allows(path)
        && (scope.content_roots.is_none() || in_explicit_content_root(scope, path))
        && !filter.excludes(path, filter_roots)
        && DocumentKind::for_path(path).is_some_and(|kind| match kind {
            DocumentKind::Image => scope.image_ocr,
            DocumentKind::Pdf => {
                (scope.pdf_helper.is_some()
                    || scope.pdf_helper_policy == Some(PdfHelperPolicy::Bundled))
                    && filter.category(path).is_some()
            }
            _ => filter.category(path).is_some(),
        })
}

fn rank_gemma(
    snapshot: &Connection,
    query: &[f32],
    limit: usize,
    cache: &mut QuantizedMatrixCache<Paragraph>,
) -> Result<Vec<Hit>> {
    rank_model(snapshot, gemma::ID, gemma::DIMENSIONS, query, limit, cache)
}

fn rank_model(
    snapshot: &Connection,
    model_id: &str,
    dims: usize,
    query: &[f32],
    limit: usize,
    cache: &mut QuantizedMatrixCache<Paragraph>,
) -> Result<Vec<Hit>> {
    ensure!(
        query.len() == dims,
        "stored and query embedding dimensions differ ({} vs {dims})",
        query.len()
    );
    let (scope_raw, docs_enabled) = scope_state(snapshot)?;
    let scope_hash = scope_fingerprint(model_id, scope_raw.as_deref());
    let sidecar = sidecar_path_for(snapshot, model_id);
    let matrix = cache.get_or_update(
        snapshot,
        "vec_generation",
        model_id,
        dims,
        scope_hash,
        sidecar.as_deref(),
        |snapshot, matrix, watermark| {
            if !docs_enabled || !has_gemma_store(snapshot)? {
                return Ok(DeltaOutcome::NeedFullReload);
            }
            let Some(scope) = saved_index_scope(snapshot)?.filter(|s| s.documents) else {
                return Ok(DeltaOutcome::NeedFullReload);
            };
            try_append_quantized_paragraphs(snapshot, model_id, dims, &scope, matrix, watermark)
        },
        |snapshot| {
            if !docs_enabled || !has_gemma_store(snapshot)? {
                return Ok((QuantizedMatrix::new(dims), DeltaWatermark::default()));
            }
            let Some(scope) = saved_index_scope(snapshot)?.filter(|s| s.documents) else {
                return Ok((QuantizedMatrix::new(dims), DeltaWatermark::default()));
            };
            load_quantized_paragraphs(snapshot, dims, model_id, |path| {
                paragraph_path_allowed(&scope, path)
            })
        },
    )?;

    let (corpus_min_cosine, z_threshold) = if model_id == gemma::ID {
        (GEMMA_CORPUS_MIN_COSINE, GEMMA_Z_THRESHOLD)
    } else {
        (LOCAL_OPENAI_CORPUS_MIN_COSINE, LOCAL_OPENAI_Z_THRESHOLD)
    };

    // Fast two-stage CoarseIvf path for large corpora (>= IVF_MIN_ROWS):
    // Stage 1: O(1) strided sample for unbiased adaptive_floor + coarse IVF + binary/i8 shortlist.
    // Stage 2: Exact f16/f32 dot-product rescore from SQLite PK over shortlisted rows only.
    if matrix.has_ivf() {
        let mut sample_scores =
            matrix.sample_scores(query, 512, |row| row.bytes >= GEMMA_MIN_CHUNK_BYTES);
        if sample_scores.len() < 8 {
            sample_scores = matrix.sample_scores(query, 512, |_| true);
        }
        let min_cosine = if sample_scores.len() >= 8 {
            corpus_min_cosine
        } else {
            GEMMA_MIN_COSINE
        };
        let floor = adaptive_floor(&sample_scores, min_cosine, z_threshold);

        let stage1_k = (limit.saturating_mul(24)).clamp(128, 384).min(matrix.len());
        let stage1 = matrix.shortlist(query, stage1_k);
        let shortlist_cap = (limit.saturating_mul(16)).clamp(64, 256).min(stage1.len());

        let mut doc_has_substantive: HashMap<i64, bool> = HashMap::new();
        let mut sub_stmt = snapshot
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM semantic_chunk WHERE document_id=?1 AND end_byte-start_byte>=?2)",
            )
            .ok();
        let mut candidates: Vec<(usize, f32)> = Vec::with_capacity(shortlist_cap);
        for (idx, approx) in stage1 {
            if !approx.is_finite() || f64::from(approx) < floor - 0.04 {
                continue;
            }
            let row = &matrix.rows[idx];
            if row.bytes < GEMMA_MIN_CHUNK_BYTES {
                let has_sub = *doc_has_substantive.entry(row.document).or_insert_with(|| {
                    sub_stmt
                        .as_mut()
                        .and_then(|s| {
                            s.query_row(params![row.document, GEMMA_MIN_CHUNK_BYTES as i64], |r| {
                                r.get::<_, bool>(0)
                            })
                            .ok()
                        })
                        .unwrap_or(false)
                });
                if has_sub {
                    continue;
                }
            }
            candidates.push((idx, approx));
            if candidates.len() >= shortlist_cap {
                break;
            }
        }

        if !candidates.is_empty() && has_gemma_store(snapshot)? {
            let mut exact_stmt = snapshot.prepare_cached(
                "SELECT vector FROM semantic_vector WHERE model=?1 AND chunk_id=?2",
            )?;
            for (idx, score) in &mut candidates {
                let chunk_id = matrix.rows[*idx].chunk;
                if let Ok(Some(blob)) = exact_stmt
                    .query_row(params![model_id, chunk_id], |r| r.get::<_, Vec<u8>>(0))
                    .optional()
                    && let Some(exact) = dot_blob_f32(&blob, query)
                {
                    *score = exact;
                }
            }
        }

        return rank_pairs(
            snapshot,
            candidates
                .into_iter()
                .map(|(idx, score)| (&matrix.rows[idx], score)),
            limit,
            "semantic_candidate",
            |score| f64::from(score) >= floor,
        );
    }

    let mut substantive_docs = std::collections::HashSet::new();
    for row in &matrix.rows {
        if row.bytes >= GEMMA_MIN_CHUNK_BYTES {
            substantive_docs.insert(row.document);
        }
    }

    // Stage 1: Fast quantized Int8 SIMD scoring over the compact in-RAM matrix.
    let mut scores: Vec<f32> = matrix
        .rows
        .iter()
        .zip(matrix.scores(query))
        .map(|(row, score)| {
            if row.bytes < GEMMA_MIN_CHUNK_BYTES && substantive_docs.contains(&row.document) {
                f32::NAN
            } else {
                score
            }
        })
        .collect();

    let finite_count = scores.iter().filter(|s| s.is_finite()).count();
    let min_cosine = if finite_count >= 8 {
        corpus_min_cosine
    } else {
        GEMMA_MIN_COSINE
    };
    let stage1_floor = adaptive_floor(&scores, min_cosine, z_threshold);

    // Stage 2: Exact f16/f32 dot-product rescore for top shortlist candidates from SQLite PK.
    let shortlist_cap = (limit.saturating_mul(16)).clamp(64, 256).min(scores.len());
    let mut shortlist: Vec<(usize, f32)> = scores
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.is_finite() && (scores.len() <= 64 || f64::from(**s) >= stage1_floor - 0.04)
        })
        .map(|(idx, &s)| (idx, s))
        .collect();
    if shortlist.len() > shortlist_cap {
        shortlist.select_nth_unstable_by(shortlist_cap - 1, |a, b| b.1.total_cmp(&a.1));
        shortlist.truncate(shortlist_cap);
    }
    if !shortlist.is_empty() && has_gemma_store(snapshot)? {
        let mut exact_stmt = snapshot
            .prepare_cached("SELECT vector FROM semantic_vector WHERE model=?1 AND chunk_id=?2")?;
        for (idx, _) in shortlist {
            let chunk_id = matrix.rows[idx].chunk;
            if let Ok(Some(blob)) = exact_stmt
                .query_row(params![model_id, chunk_id], |r| r.get::<_, Vec<u8>>(0))
                .optional()
                && let Some(exact) = dot_blob_f32(&blob, query)
            {
                scores[idx] = exact;
            }
        }
    }

    let floor = adaptive_floor(&scores, min_cosine, z_threshold);
    rank(
        snapshot,
        &matrix.rows,
        scores,
        limit,
        "semantic_candidate",
        |score| f64::from(score) >= floor,
    )
}

/// Default Reciprocal Rank Fusion smoothing constant and weighted RRF key fusion,
/// sourced from `lumen_domain::search_fusion` as the single cross-platform implementation.
pub(crate) use lumen_domain::search_fusion::{DEFAULT_RRF_K, fuse_rrf_keys};

/// Fuse lexical (`Hit`) and dense semantic (`Hit`) result lists via Reciprocal Rank Fusion
/// (`1 / (k + rank)`), deduplicating by `path` and boosting dual-evidence hits.
/// Ready for `Mode::All` hybrid wiring in Wave 2.
#[allow(dead_code)]
pub(crate) fn fuse_hybrid_rrf(
    lexical: Vec<Hit>,
    semantic: Vec<Hit>,
    limit: usize,
    k: f64,
) -> Vec<Hit> {
    if limit == 0 || (lexical.is_empty() && semantic.is_empty()) {
        return Vec::new();
    }
    let k = k.max(1.0);
    let mut by_path: HashMap<String, Hit> =
        HashMap::with_capacity(lexical.len().saturating_add(semantic.len()));
    let mut lex_keys: Vec<String> = Vec::with_capacity(lexical.len());
    let mut sem_keys: Vec<String> = Vec::with_capacity(semantic.len());
    let mut seen_lex = std::collections::HashSet::with_capacity(lexical.len());
    let mut seen_sem = std::collections::HashSet::with_capacity(semantic.len());

    for hit in lexical {
        if seen_lex.insert(hit.path.clone()) {
            lex_keys.push(hit.path.clone());
            by_path.insert(hit.path.clone(), hit);
        }
    }
    for hit in semantic {
        if seen_sem.insert(hit.path.clone()) {
            sem_keys.push(hit.path.clone());
            by_path
                .entry(hit.path.clone())
                .and_modify(|existing| {
                    if existing.snippet.is_none() {
                        existing.snippet = hit.snippet.clone();
                    }
                    if existing.pdf_page.is_none() {
                        existing.pdf_page = hit.pdf_page;
                    }
                })
                .or_insert(hit);
        }
    }

    let fused = fuse_rrf_keys(&lex_keys, &sem_keys, k, 1.0, 1.0);
    let mut out = Vec::with_capacity(limit.min(fused.len()));
    for (path, score) in fused.into_iter().take(limit) {
        if let Some(mut hit) = by_path.remove(&path) {
            hit.score = Some(score);
            out.push(hit);
        }
    }
    out
}

fn rank(
    snapshot: &Connection,
    rows: &[Paragraph],
    scores: impl IntoIterator<Item = f32>,
    limit: usize,
    reason: &str,
    includes: impl Fn(f32) -> bool,
) -> Result<Vec<Hit>> {
    rank_pairs(snapshot, rows.iter().zip(scores), limit, reason, includes)
}

fn rank_pairs<'a>(
    snapshot: &Connection,
    pairs: impl IntoIterator<Item = (&'a Paragraph, f32)>,
    limit: usize,
    reason: &str,
    includes: impl Fn(f32) -> bool,
) -> Result<Vec<Hit>> {
    let mut best = HashMap::<i64, (f32, &Paragraph)>::new();
    for (row, score) in pairs {
        if score.is_finite()
            && includes(score)
            && best.get(&row.document).is_none_or(|(prior, meta)| {
                score > *prior || score == *prior && row.chunk < meta.chunk
            })
        {
            best.insert(row.document, (score, row));
        }
    }
    let mut ranked: Vec<_> = best.into_values().collect();
    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
    let mut hits = Vec::new();
    {
        let (stamp, state_join) = document_stamp_sql(snapshot)?;
        let page = if crate::content::has_table(snapshot, "pdf_page")? {
            "(SELECT page FROM pdf_page p WHERE p.document_id=c.document_id AND p.start_byte<=c.start_byte AND c.end_byte<=p.end_byte LIMIT 1)"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT i.path,i.display,i.kind,i.availability,
               CAST(substr(CAST(d.body AS BLOB), c.start_byte+1, c.end_byte-c.start_byte) AS TEXT),
               {stamp} AS document_stamp,{page}
             FROM semantic_chunk c JOIN document d ON d.id=c.document_id JOIN item i ON i.id=d.id
             {state_join} WHERE c.id=?1 AND i.id=?2 AND i.path=?3 AND i.availability IN ('local','provider_metadata_only')"
        );
        let mut hit = snapshot.prepare_cached(&sql)?;
        for (score, meta) in ranked {
            if hits.len() == limit {
                break;
            }
            if let Some(record) = hit
                .query_row(params![meta.chunk, meta.document, &*meta.path], |r| {
                    let mut record = row_hit(r, reason)?;
                    record.snippet = r.get(4)?;
                    record.document_stamp = read_document_stamp(r)?;
                    if record.document_stamp.is_some() {
                        record.pdf_page = r.get(6)?;
                    }
                    record.score = Some(score.into());
                    Ok(record)
                })
                .optional()?
            {
                hits.push(record);
            }
        }
    }
    Ok(hits)
}

fn is_heading_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_some_and(|&b| b == b' ' || b == b'\t')
}

pub(crate) fn chunk_ranges(body: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    let mut paragraph_start = 0;
    for line in body.split_inclusive('\n') {
        if line.trim().is_empty() {
            split_paragraph(&body[paragraph_start..offset], paragraph_start, &mut ranges);
            paragraph_start = offset + line.len();
        } else if is_heading_line(line) && paragraph_start < offset {
            split_paragraph(&body[paragraph_start..offset], paragraph_start, &mut ranges);
            paragraph_start = offset;
        }
        offset += line.len();
    }
    split_paragraph(&body[paragraph_start..], paragraph_start, &mut ranges);
    sample_ranges(ranges)
}

fn sample_ranges(ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.len() <= MAX_DOCUMENT_CHUNKS {
        return ranges;
    }
    // For very long documents, distribute the budget through the entire
    // document, including the last chunk.
    (0..MAX_DOCUMENT_CHUNKS)
        .map(|slot| ranges[slot * (ranges.len() - 1) / (MAX_DOCUMENT_CHUNKS - 1)].clone())
        .collect()
}

fn split_paragraph(text: &str, base_offset: usize, ranges: &mut Vec<Range<usize>>) {
    let mut pos = 0usize;
    let mut last_emitted_start: Option<usize> = ranges.last().map(|r| r.start);
    while pos < text.len() {
        let rem = &text[pos..];
        let mut boundary = rem.len();
        let mut sentence = None;
        let mut word = None;
        for (count, (byte, ch)) in rem.char_indices().enumerate() {
            if count == CHUNK_CHARS {
                boundary = sentence.or(word).unwrap_or(byte);
                break;
            }
            if count + 1 >= EARLIEST_BREAK {
                let after = byte + ch.len_utf8();
                if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '；') {
                    sentence = Some(after);
                } else if ch.is_whitespace() {
                    word = Some(after);
                }
            }
        }
        let chunk = &rem[..boundary];
        let end = chunk.trim_end().len();
        let start = chunk.len() - chunk.trim_start().len();
        if start < end {
            let abs_start = base_offset + pos + start;
            let abs_end = base_offset + pos + end;
            if last_emitted_start.is_none_or(|prev| abs_start > prev) {
                ranges.push(abs_start..abs_end);
                last_emitted_start = Some(abs_start);
            }
        }
        let next_end = pos + boundary;
        if next_end >= text.len() {
            break;
        }
        // Step back by OVERLAP_CHARS characters from `next_end` while guaranteeing
        // strictly increasing UTF-8 `start_byte` offsets per document (INV-47).
        let mut next_pos = text[pos..next_end]
            .char_indices()
            .rev()
            .nth(OVERLAP_CHARS.saturating_sub(1))
            .map_or(next_end, |(rel, _)| pos + rel);
        if next_pos > pos && next_pos < next_end {
            let mut window_limit = (next_pos + 24).min(next_end);
            while window_limit < next_end && !text.is_char_boundary(window_limit) {
                window_limit += 1;
            }
            if let Some(ws_rel) = text[next_pos..window_limit].find(char::is_whitespace) {
                let after_ws = next_pos
                    + ws_rel
                    + text[next_pos + ws_rel..]
                        .chars()
                        .next()
                        .map_or(0, char::len_utf8);
                if after_ws > pos && after_ws < next_end {
                    next_pos = after_ws;
                }
            }
        }
        let min_advance = pos + rem.chars().next().map_or(1, char::len_utf8);
        if next_pos <= pos {
            next_pos = min_advance.min(next_end);
        }
        if let Some(prev) = last_emitted_start {
            while next_pos < next_end {
                let lead = text[next_pos..].len() - text[next_pos..].trim_start().len();
                if base_offset + next_pos + lead > prev {
                    break;
                }
                next_pos += text[next_pos..].chars().next().map_or(1, char::len_utf8);
            }
        }
        if next_pos >= text.len() {
            break;
        }
        pos = next_pos;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_hits_blend_by_score_without_reordering_documents() {
        let hit = |path: &str, matched_by: &str, score: f64| Hit {
            path: path.into(),
            name: path.into(),
            kind: "file".into(),
            availability: "local".into(),
            matched_by: matched_by.into(),
            snippet: None,
            document_stamp: None,
            pdf_page: None,
            score: Some(score),
        };
        let mut hits = vec![
            hit("/d/a.md", "semantic", 0.9),
            hit("/d/b.md", "semantic", 0.8),
            hit("/d/c.md", "semantic", 0.7),
        ];
        blend_image_hits(&mut hits, vec![hit("/p/x.png", "image_embedding", 0.85)], 4);
        let order: Vec<_> = hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(order, ["/d/a.md", "/p/x.png", "/d/b.md", "/d/c.md"]);
        blend_image_hits(&mut hits, vec![hit("/p/y.png", "image_embedding", 0.1)], 4);
        assert_eq!(hits.len(), 4);
        assert!(hits.iter().all(|hit| hit.path != "/p/y.png"));
    }

    #[test]
    fn blend_image_hits_preserves_cross_modal_images_when_higher_scoring_text_fills_limit() {
        let hit = |path: &str, matched_by: &str, score: f64| Hit {
            path: path.into(),
            name: path.into(),
            kind: "file".into(),
            availability: "local".into(),
            matched_by: matched_by.into(),
            snippet: None,
            document_stamp: None,
            pdf_page: None,
            score: Some(score),
        };
        let mut hits = vec![
            hit("/d/1.md", "semantic", 0.85),
            hit("/d/2.md", "semantic", 0.85),
            hit("/d/3.md", "semantic", 0.85),
            hit("/d/4.md", "semantic", 0.85),
        ];
        blend_image_hits(
            &mut hits,
            vec![hit("/p/photo.png", "image_embedding", 0.70)],
            4,
        );
        let order: Vec<_> = hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(order, ["/d/1.md", "/d/2.md", "/d/3.md", "/p/photo.png"]);

        let mut higher = vec![
            hit("/d/1.md", "semantic", 0.85),
            hit("/d/2.md", "semantic", 0.85),
            hit("/d/3.md", "semantic", 0.85),
            hit("/d/4.md", "semantic", 0.85),
        ];
        blend_image_hits(
            &mut higher,
            vec![hit("/p/top.png", "image_embedding", 0.95)],
            4,
        );
        let order: Vec<_> = higher.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(order, ["/p/top.png", "/d/1.md", "/d/2.md", "/d/3.md"]);
    }

    #[test]
    fn gemma_session_search_images_ranks_only_images_and_respects_projector_gate() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-search-images-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let folder = root.join("media");
        fs::create_dir_all(&folder).unwrap();
        let photo = folder.join("sunset.png");
        fs::write(&photo, "image fixture").unwrap();
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![folder.clone()],
                ..Scope::default()
            },
        )
        .unwrap();
        crate::image_scope(&database, Some(&folder)).unwrap();
        let writer = Connection::open(&database).unwrap();
        let query_vector = || {
            let mut v = vec![0.0_f32; gemma::DIMENSIONS];
            v[0] = 1.0;
            v
        };
        let stamp = crate::diagnose::local_stamp(&photo, false).unwrap();
        writer
            .execute(
                "INSERT INTO image_embedding SELECT id,?1,?2,?3 FROM item WHERE path=?4",
                params![
                    crate::IMAGE_MODEL_ID,
                    stamp,
                    pack(&query_vector()),
                    photo.to_str().unwrap()
                ],
            )
            .unwrap();
        drop(writer);

        let mut without_projector = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: None,
        };
        assert!(
            without_projector
                .search_images("sunset beach", 10)
                .unwrap()
                .is_empty()
        );

        let mut with_projector = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: Some(Default::default()),
        };
        let hits = with_projector.search_images("sunset beach", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, photo.to_str().unwrap());
        assert_eq!(hits[0].matched_by, "image_embedding");
        assert!(with_projector.search_images("   ", 10).unwrap().is_empty());

        drop(without_projector);
        drop(with_projector);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_eligibility_uses_current_model_visible_stamp_and_vector_shape() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE item(id INTEGER PRIMARY KEY,availability TEXT);
            CREATE TABLE document(id INTEGER PRIMARY KEY,body TEXT);
            CREATE TABLE document_state(id INTEGER PRIMARY KEY,stamp TEXT);
            CREATE TABLE embedding(id INTEGER PRIMARY KEY,vector BLOB);
            CREATE TABLE info(key TEXT PRIMARY KEY,value TEXT);
            INSERT INTO info VALUES('scope','{\"roots\":[],\"allow\":[],\"deny\":[],\"documents\":true,\"pdf_helper\":null}');
            INSERT INTO item VALUES(1,'local'),(2,'unverified'),(3,'local'),(4,'local');
            INSERT INTO document VALUES(1,'stale model'),(2,'unverified'),(3,'unstamped'),(4,'visible');
            INSERT INTO document_state VALUES(1,'1:2:3:4:5:6:7'),(2,'1:2:3:4:5:6:7'),(4,'1:2:3:4:5:6:7');").unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(VERSIONED_SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO semantic_chunk(id,document_id,start_byte,end_byte)
            VALUES(1,1,0,1),(2,2,0,1),(3,3,0,1),(4,4,0,1);
            INSERT INTO semantic_vector VALUES('old-gemma',1,zeroblob(3072));",
        )
        .unwrap();
        conn.execute("INSERT INTO semantic_vector VALUES(?1,2,zeroblob(3072)),(?1,3,zeroblob(3072)),(?1,4,'wrong type')", [gemma::ID]).unwrap();
        assert!(!gemma_searchable(&conn).unwrap());
        assert!(!gemma_coverage(&conn).unwrap().searchable());
        conn.execute("DELETE FROM semantic_vector WHERE chunk_id=4", [])
            .unwrap();
        let mut vector = vec![0_u8; GEMMA_VECTOR_BYTES as usize];
        vector[..4].copy_from_slice(&1.0_f32.to_le_bytes());
        conn.execute(
            "INSERT INTO semantic_vector VALUES(?1,4,?2)",
            params![gemma::ID, vector],
        )
        .unwrap();
        let coverage = gemma_coverage(&conn).unwrap();
        assert_eq!(coverage.embedded_chunks, 1);
        assert!(coverage.searchable() && coverage.pending);
        assert!(gemma_searchable(&conn).unwrap());
        conn.execute("DELETE FROM document WHERE id=4", []).unwrap();
        assert!(!gemma_searchable(&conn).unwrap());
    }

    use super::*;
    use crate::diagnose::snapshot_tests::{start_benign_writes, stop_benign_writes};
    use std::fs;

    fn query_vector() -> Vec<f32> {
        let mut query = vec![0.0; gemma::DIMENSIONS];
        query[0] = 1.0;
        query
    }

    #[test]
    fn gemma_searches_mixed_rows_caches_the_snapshot_and_gates_a_noisy_corpus() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-matrix-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..8 {
            fs::write(
                docs.join(format!("doc-{i}.txt")),
                format!("Body number {i}"),
            )
            .unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &crate::Scope {
                roots: vec![docs],
                documents: true,
                ..Default::default()
            },
        )
        .unwrap();
        let mut writer = Connection::open(&database).unwrap();
        while prepare_next_document(&mut writer, true).unwrap() {}
        let store = |writer: &Connection, i: usize| {
            let mut vector = vec![0.0_f32; gemma::DIMENSIONS];
            vector[0] = if i == 0 { 0.9375 } else { 0.6875 };
            vector[1] = (1.0 - vector[0].powi(2)).sqrt();
            let bytes = if i.is_multiple_of(2) {
                pack(&vector)
            } else {
                vector
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect()
            };
            assert_eq!(writer.execute(
                "INSERT INTO semantic_vector SELECT ?1,c.id,?2 FROM semantic_chunk c JOIN item i ON i.id=c.document_id WHERE i.display=?3",
                params![gemma::ID, bytes, format!("doc-{i}.txt")],
            ).unwrap(), 1);
        };
        store(&writer, 0);
        store(&writer, 1);
        assert_eq!(gemma_coverage(&writer).unwrap().embedded_chunks, 2);
        let mut session = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: None,
        };
        let lookup = |session: &mut GemmaSearchSession| {
            session
                .search("document fixture", 20)
                .unwrap()
                .into_iter()
                .map(|hit| (hit.name, hit.snippet.unwrap(), hit.score.unwrap()))
                .collect::<Vec<_>>()
        };
        let first = lookup(&mut session);
        assert_eq!(
            first,
            [
                ("doc-0.txt".into(), "Body number 0".into(), 0.9375),
                ("doc-1.txt".into(), "Body number 1".into(), 0.6875)
            ]
        );
        session.conn.execute_batch("BEGIN").unwrap();
        read_snapshot(&session.conn, |snapshot| {
            session
                .matrix
                .get_for_bucket(snapshot, "vec_generation", |_| {
                    panic!("unchanged catalog reloaded the matrix")
                })?;
            Ok(())
        })
        .unwrap();
        std::thread::scope(|thread| {
            thread
                .spawn(|| {
                    let writer = Connection::open(&database).unwrap();
                    let tx = writer.unchecked_transaction().unwrap();
                    for i in 2..8 {
                        store(&tx, i);
                    }
                    tx.commit().unwrap();
                })
                .join()
                .unwrap()
        });
        // The held WAL read transaction remains coherent during a writer commit.
        assert_eq!(lookup(&mut session), first);
        session.conn.execute_batch("COMMIT").unwrap();
        assert_eq!(lookup(&mut session), first[..1]);

        let vec_before = crate::bucket_generation(&session.conn, "vec_generation").unwrap();
        start_benign_writes(&session.conn, &database);
        for _ in 0..8 {
            assert_eq!(lookup(&mut session), first[..1]);
        }
        assert!(stop_benign_writes(&session.conn) >= 8);
        assert_eq!(
            crate::bucket_generation(&session.conn, "vec_generation").unwrap(),
            vec_before
        );
        read_snapshot(&session.conn, |snapshot| {
            session
                .matrix
                .get_for_bucket(snapshot, "vec_generation", |_| {
                    panic!("unrelated item write reloaded semantic matrix")
                })?;
            Ok(())
        })
        .unwrap();

        for (update, expected, revoked) in [
            (
                "UPDATE info SET value=json_set(value,'$.deny',json_array((SELECT path FROM item WHERE display='doc-0.txt'))) WHERE key='scope'",
                7,
                "doc-0.txt",
            ),
            (
                "UPDATE item SET availability='unverified' WHERE display='doc-1.txt'",
                6,
                "doc-1.txt",
            ),
            (
                "UPDATE info SET value=json_set(value,'$.documents',json('false')) WHERE key='scope'",
                0,
                "doc-2.txt",
            ),
        ] {
            let database = database.clone();
            session.worker = GemmaQuery::Fixture(Box::new(move || {
                // The writer commits after search starts but before ranking
                // pins its snapshot. This must invalidate the warm matrix.
                Connection::open(&database)
                    .unwrap()
                    .execute_batch(update)
                    .unwrap();
                query_vector()
            }));
            let hits = lookup(&mut session);
            assert_eq!(hits.len(), expected);
            assert!(hits.iter().all(|(name, _, _)| name != revoked));
        }
        drop(session);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn legacy_search_uses_saved_scope_without_ending_the_callers_transaction() {
        use std::os::unix::fs::PermissionsExt;

        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-legacy-snapshot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let denied = docs.join("deny.txt");
        fs::write(&denied, "Denied paragraph").unwrap();
        fs::write(docs.join("keep.txt"), "Allowed paragraph").unwrap();
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();
        let executable = root.join("encoder");
        fs::write(
            &executable,
            "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '[1,0,0,0,0,0,0,0]'\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let model = Model {
            executable,
            language: "en".into(),
        };
        let backend = ModelBackend::Helper(&model);
        assert_eq!(embed_with_backend(&database, backend, 20).unwrap(), 2);
        let reader = crate::open_read(&database).unwrap();
        let writer = Connection::open(&database).unwrap();
        let lookup = |conn: &Connection| {
            crate::search_with_backend(
                conn,
                "document fixture",
                crate::Mode::Semantic,
                20,
                Some(backend),
            )
            .unwrap()
            .into_iter()
            .map(|hit| hit.name)
            .collect::<Vec<_>>()
        };
        start_benign_writes(&reader, &database);
        for _ in 0..8 {
            assert_eq!(lookup(&reader), ["deny.txt", "keep.txt"]);
        }
        assert!(stop_benign_writes(&reader) >= 8);

        let tx = reader.unchecked_transaction().unwrap();
        assert_eq!(lookup(&tx), ["deny.txt", "keep.txt"]);
        writer
            .execute(
                "UPDATE info SET value=json_set(value,'$.deny',json_array(?1)) WHERE key='scope'",
                [denied.to_str().unwrap()],
            )
            .unwrap();
        let retained: i64 = writer.query_row("SELECT count(*) FROM semantic_chunk c JOIN item i ON i.id=c.document_id WHERE i.path=?1 AND c.vector IS NOT NULL", [denied.to_str().unwrap()], |row| row.get(0)).unwrap();
        assert_eq!(retained, 1);
        // An already pinned caller-owned transaction keeps its old view.
        assert_eq!(lookup(&tx), ["deny.txt", "keep.txt"]);
        assert!(!reader.is_autocommit());
        tx.commit().unwrap();
        assert_eq!(lookup(&reader), ["keep.txt"]);
        drop(reader);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn long_documents_sample_their_tail_at_unicode_boundaries() {
        let text = (0..1200)
            .map(|i| format!("第{i}段落。"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let ranges = chunk_ranges(&text);
        assert_eq!(ranges.len(), MAX_DOCUMENT_CHUNKS);
        assert_eq!(&text[ranges[0].clone()], "第0段落。");
        assert_eq!(&text[ranges[ranges.len() - 1].clone()], "第1199段落。");
        assert!(ranges.iter().all(|range| text.get(range.clone()).is_some()));

        let single_paragraph = "句".repeat(CHUNK_CHARS * 3 + 1);
        let spans = chunk_ranges(&single_paragraph);
        assert!(spans.len() >= 4);
        assert_eq!(spans.first().unwrap().start, 0);
        assert_eq!(spans.last().unwrap().end, single_paragraph.len());
        for pair in spans.windows(2) {
            assert!(
                pair[1].start > pair[0].start && pair[1].start < pair[0].end,
                "overlapping chunks must advance start strictly while overlapping prior window: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
            assert!(single_paragraph.get(pair[0].clone()).is_some());
            assert!(single_paragraph.get(pair[1].clone()).is_some());
        }
        const GIB: u64 = 1024 * 1024 * 1024;
        let b512 = quantized_row_bytes(512) as u64;
        let b768 = quantized_row_bytes(768) as u64;
        let b4096 = quantized_row_bytes(4096) as u64;
        assert_eq!(vector_limit_for_memory(0, 16 * GIB), 0);
        assert_eq!(vector_limit_for_memory(-768, 16 * GIB), 0);
        assert_eq!(
            vector_limit_for_memory(512, 2 * GIB),
            (LOW_RAM_MIN_TEXT_VECTOR_BYTES / b512) as i64
        );
        assert_eq!(
            vector_limit_for_memory(512, 8 * GIB),
            (LOW_RAM_MAX_TEXT_VECTOR_BYTES / b512) as i64
        );
        assert_eq!(
            vector_limit_for_memory(768, 8 * GIB),
            (LOW_RAM_MAX_TEXT_VECTOR_BYTES / b768) as i64
        );
        assert_eq!(
            vector_limit_for_memory(768, 16 * GIB),
            ((16 * GIB / 48) / b768) as i64
        );
        assert_eq!(
            vector_limit_for_memory(4096, 16 * GIB),
            ((16 * GIB / 48) / b4096) as i64
        );
        assert_eq!(
            vector_limit_for_memory(768, 32 * GIB),
            (BALANCED_MAX_TEXT_VECTOR_BYTES / b768) as i64
        );
        assert_eq!(
            vector_limit_for_memory(768, 64 * GIB),
            (MAX_TEXT_VECTOR_BYTES / b768) as i64
        );
        assert_eq!(
            vector_limit_for_memory(4096, 128 * GIB),
            (MAX_TEXT_VECTOR_BYTES / b4096) as i64
        );
        assert_eq!(
            vector_limit_for_memory(768, 64 * GIB),
            vector_limit_for_memory(768, 128 * GIB)
        );
        assert!(vector_limit(768) >= (LOW_RAM_MIN_TEXT_VECTOR_BYTES / b768) as i64);
    }

    #[test]
    fn gemma_stream_connects_once_commits_batches_atomically_and_yields_on_stop_or_scope_change() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-stream-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..5 {
            fs::write(docs.join(format!("doc-{i}.txt")), format!("Paragraph {i}")).unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs.clone()],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        type EncodeCallback = Box<dyn FnMut(usize, &str) -> Result<Vec<f32>>>;
        struct MockEncoder {
            calls: usize,
            on_encode: EncodeCallback,
        }
        impl PassageEncoder for MockEncoder {
            fn encode_passage(&mut self, text: &str) -> Result<Vec<f32>> {
                self.calls += 1;
                (self.on_encode)(self.calls, text)
            }
        }

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        let mut connect_count = 0usize;
        let stop = AtomicBool::new(false);
        let mut batches = Vec::new();
        stream_gemma_with(
            &mut conn,
            2,
            &stop,
            || {
                connect_count += 1;
                Ok(MockEncoder {
                    calls: 0,
                    on_encode: Box::new(|call, _| {
                        if call == 2 {
                            return Err(Unencodable.into());
                        }
                        Ok(query_vector())
                    }),
                })
            },
            |batch| {
                batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(connect_count, 1);
        assert_eq!(batches, [(1, 1, true), (2, 0, true), (1, 0, false)]);
        let coverage = gemma_coverage(&conn).unwrap();
        assert_eq!(coverage.embedded_chunks, 4);
        assert_eq!(coverage.skipped_chunks, 1);
        assert!(!coverage.pending);

        // Clean no-op emission without connecting when nothing is pending.
        let mut idle_connects = 0usize;
        let mut idle_batches = Vec::new();
        stream_gemma_with(
            &mut conn,
            32,
            &stop,
            || {
                idle_connects += 1;
                Ok(MockEncoder {
                    calls: 0,
                    on_encode: Box::new(|_, _| Ok(query_vector())),
                })
            },
            |batch| {
                idle_batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(idle_connects, 0);
        assert_eq!(idle_batches, [(0, 0, false)]);

        // Re-seed 3 new documents to verify mid-batch signal termination and scope-change yielding.
        for i in 5..8 {
            fs::write(docs.join(format!("doc-{i}.txt")), format!("Extra {i}")).unwrap();
        }
        drop(conn);
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs.clone()],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();
        let (mut conn, _lease) = open_write(&database, false).unwrap();
        let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
        let stop_trigger = stop_flag.clone();
        let mut stopped_batches = Vec::new();
        stream_gemma_with(
            &mut conn,
            2,
            &stop_flag,
            || {
                Ok(MockEncoder {
                    calls: 0,
                    on_encode: Box::new(move |call, _| {
                        if call == 1 {
                            stop_trigger.store(true, Ordering::Release);
                        }
                        Ok(query_vector())
                    }),
                })
            },
            |batch| {
                stopped_batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(stopped_batches, [(1, 0, true)]);
        assert_eq!(gemma_coverage(&conn).unwrap().embedded_chunks, 5);

        // Mutate scope mid-run and confirm the stream yields cleanly without committing stale work.
        let db_for_scope = database.clone();
        let mut scope_batches = Vec::new();
        let stop = AtomicBool::new(false);
        stream_gemma_with(
            &mut conn,
            2,
            &stop,
            || {
                Ok(MockEncoder {
                    calls: 0,
                    on_encode: Box::new(move |_, _| {
                        Connection::open(&db_for_scope)
                            .unwrap()
                            .execute(
                                "UPDATE info SET value=json_set(value,'$.deny',json_array('/tmp/x')) WHERE key='scope'",
                                [],
                            )
                            .unwrap();
                        Ok(query_vector())
                    }),
                })
            },
            |batch| {
                scope_batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();
        assert!(scope_batches.is_empty());
        assert_eq!(gemma_coverage(&conn).unwrap().embedded_chunks, 5);

        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_batch_encodes_newest_documents_first_in_one_call() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-newest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let day = std::time::Duration::from_secs(86_400);
        // Creation order differs from age order so ids cannot fake recency.
        for (name, age) in [("middle", 2), ("newest", 1), ("oldest", 3)] {
            let path = docs.join(format!("{name}.txt"));
            fs::write(&path, format!("Paragraph {name}")).unwrap();
            let time = std::time::SystemTime::now() - day * age;
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
                .unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        struct BatchEncoder {
            calls: Vec<Vec<String>>,
        }
        impl PassageEncoder for BatchEncoder {
            fn encode_passage(&mut self, _: &str) -> Result<Vec<f32>> {
                unreachable!("batched encoders receive whole groups")
            }
            fn batch_size(&self) -> usize {
                16
            }
            fn encode_passages(&mut self, texts: &[&str]) -> Result<Vec<Option<Vec<f32>>>> {
                self.calls
                    .push(texts.iter().map(|text| text.to_string()).collect());
                Ok(texts
                    .iter()
                    .map(|text| (!text.contains("middle")).then(query_vector))
                    .collect())
            }
        }

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        let mut encoder = BatchEncoder { calls: Vec::new() };
        let (batch, yielded) = embed_gemma_batch(&mut conn, &mut encoder, 8, None, None).unwrap();
        assert!(!yielded);
        assert_eq!(
            encoder.calls,
            [["Paragraph newest", "Paragraph middle", "Paragraph oldest"]]
        );
        assert_eq!((batch.new_embeddings, batch.skipped_chunks), (2, 1));
        let coverage = gemma_coverage(&conn).unwrap();
        assert_eq!((coverage.embedded_chunks, coverage.skipped_chunks), (2, 1));
        assert!(!coverage.pending);

        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_corpus_floor_rejects_low_cosine_noise_and_skips_micro_chunks() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-noise-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..8 {
            let text = if i == 0 {
                "附件：\n\n这是一份完整的临床试验受试者筛选标准与伦理说明正文段落。"
            } else {
                "这是一份用于验证无关语义查询下限阈值的标准中文测试文档。"
            };
            fs::write(docs.join(format!("doc-{i}.txt")), text).unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();
        let mut writer = Connection::open(&database).unwrap();
        while prepare_next_document(&mut writer, true).unwrap() {}

        let make_vec = |cosine: f32| {
            let mut v = vec![0.0_f32; gemma::DIMENSIONS];
            v[0] = cosine;
            v[1] = (1.0 - cosine * cosine).sqrt();
            pack(&v)
        };
        // doc-0 has micro-stub ("附件：", 9B) and substantive paragraph; all other chunks <= 0.74.
        writer
            .execute(
                "INSERT INTO semantic_vector
                 SELECT ?1, c.id, CASE
                     WHEN i.display='doc-0.txt' AND (c.end_byte-c.start_byte) < 24 THEN ?2
                     WHEN i.display='doc-0.txt' THEN ?3
                     ELSE ?4
                 END
                 FROM semantic_chunk c JOIN item i ON i.id=c.document_id",
                params![gemma::ID, make_vec(0.95), make_vec(0.86), make_vec(0.70)],
            )
            .unwrap();

        let mut session = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: None,
        };
        let hits = session.search("临床受试者筛选", 12).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "doc-0.txt");
        assert!(
            hits[0]
                .snippet
                .as_deref()
                .is_some_and(|s| s.contains("临床试验受试者筛选标准")),
            "expected substantive paragraph instead of micro-stub, got {:?}",
            hits[0].snippet
        );

        // Now lower doc-0 substantive chunk to noise levels (<= 0.76); even the 0.76 outlier must be rejected.
        writer
            .execute(
                "UPDATE semantic_vector SET vector=?2
                 WHERE chunk_id IN (SELECT c.id FROM semantic_chunk c JOIN item i ON i.id=c.document_id WHERE i.display='doc-0.txt' AND c.end_byte-c.start_byte>=24)",
                params![gemma::ID, make_vec(0.76)],
            )
            .unwrap();
        writer
            .execute(
                "UPDATE semantic_vector SET vector=?1
                 WHERE chunk_id IN (SELECT c.id FROM semantic_chunk c JOIN item i ON i.id=c.document_id WHERE i.display='doc-0.txt' AND c.end_byte-c.start_byte<24)",
                params![make_vec(0.76)],
            )
            .unwrap();
        let noise_hits = session.search("哈基米", 12).unwrap();
        assert!(
            noise_hits.is_empty(),
            "noise hits should be rejected, got {noise_hits:?}"
        );

        drop(session);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_pending_chunk_maintains_exact_parity_across_lifecycle() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-queue-parity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..4 {
            fs::write(
                docs.join(format!("doc-{i}.txt")),
                format!("Paragraph {i} with enough content for semantic chunking."),
            )
            .unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        assert!(has_gemma_pending_queue(&conn).unwrap());

        let assert_parity = |conn: &Connection| {
            let queued: Vec<i64> = conn
                .prepare("SELECT chunk_id FROM gemma_pending_chunk ORDER BY chunk_id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let expected: Vec<i64> = conn
                .prepare(
                    "SELECT c.id FROM semantic_chunk c
                     WHERE NOT EXISTS(
                         SELECT 1 FROM semantic_vector v WHERE v.model=?1 AND v.chunk_id=c.id
                     )
                     ORDER BY c.id",
                )
                .unwrap()
                .query_map([gemma::ID], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(
                queued, expected,
                "gemma_pending_chunk diverged from ground truth"
            );
            queued
        };

        // Preparing documents populates gemma_pending_chunk via trigger.
        while prepare_next_document(&mut conn, true).unwrap() {}
        let initial = assert_parity(&conn);
        assert_eq!(initial.len(), 4);
        assert!(gemma_pending(&conn).unwrap());

        // Vectors for another model must not clear Gemma's pending queue.
        conn.execute(
            "INSERT INTO semantic_vector(model,chunk_id,vector) VALUES('other-model',?1,zeroblob(3072))",
            [initial[0]],
        )
        .unwrap();
        assert_eq!(assert_parity(&conn), initial);

        // Embedding a partial batch (1 valid + 1 skipped/NULL) removes both from the queue.
        struct PartialEncoder {
            seen: usize,
        }
        impl PassageEncoder for PartialEncoder {
            fn encode_passage(&mut self, _: &str) -> Result<Vec<f32>> {
                self.seen += 1;
                if self.seen == 2 {
                    return Err(Unencodable.into());
                }
                Ok(query_vector())
            }
        }
        let mut encoder = PartialEncoder { seen: 0 };
        let (batch, yielded) = embed_gemma_batch(&mut conn, &mut encoder, 2, None, None).unwrap();
        assert!(!yielded);
        assert_eq!((batch.new_embeddings, batch.skipped_chunks), (1, 1));
        assert_eq!(assert_parity(&conn).len(), 2);

        // Drain the rest of the queue.
        let (batch2, yielded2) = embed_gemma_batch(&mut conn, &mut encoder, 8, None, None).unwrap();
        assert!(!yielded2);
        assert_eq!(batch2.new_embeddings, 2);
        assert!(assert_parity(&conn).is_empty());
        assert!(!gemma_pending(&conn).unwrap());

        // Deleting a vector for gemma::ID re-queues that exact chunk.
        conn.execute(
            "DELETE FROM semantic_vector WHERE model=?1 AND chunk_id=?2",
            params![gemma::ID, initial[0]],
        )
        .unwrap();
        assert_eq!(assert_parity(&conn), vec![initial[0]]);
        assert!(gemma_pending(&conn).unwrap());

        // Deleting an embedded chunk directly must NOT re-insert an orphan via vector-delete cascade.
        conn.execute("DELETE FROM semantic_chunk WHERE id=?1", [initial[1]])
            .unwrap();
        assert_eq!(assert_parity(&conn), vec![initial[0]]);

        // Deleting a document with an embedded chunk cascades cleanly with zero orphans.
        let doc_of_third: i64 = conn
            .query_row(
                "SELECT document_id FROM semantic_chunk WHERE id=?1",
                [initial[2]],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute("DELETE FROM document WHERE id=?1", [doc_of_third])
            .unwrap();
        assert_eq!(assert_parity(&conn), vec![initial[0]]);

        // Deleting the pending chunk clears the queue completely.
        conn.execute("DELETE FROM semantic_chunk WHERE id=?1", [initial[0]])
            .unwrap();
        assert!(assert_parity(&conn).is_empty());
        assert!(!gemma_pending(&conn).unwrap());

        // Stale model marker + stale queue rows are cleanly rebuilt by ensure_gemma_queue.
        conn.execute(
            "UPDATE info SET value='stale-model' WHERE key='gemma_pending_model'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gemma_pending_chunk(chunk_id) VALUES(999999)",
            [],
        )
        .unwrap();
        assert!(!has_gemma_pending_queue(&conn).unwrap());
        ensure_gemma_queue(&conn).unwrap();
        assert!(has_gemma_pending_queue(&conn).unwrap());
        assert!(assert_parity(&conn).is_empty());

        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_queue_fast_query_plan_uses_pending_table_without_scanning_all_chunks() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-queue-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..3 {
            fs::write(docs.join(format!("plan-{i}.txt")), format!("Body text {i}")).unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        assert!(has_gemma_pending_queue(&conn).unwrap());
        while prepare_next_document(&mut conn, true).unwrap() {}

        let explain = |sql: &str, use_params: bool| -> Vec<String> {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let extract = |r: &rusqlite::Row<'_>| r.get::<_, String>(3);
            if use_params {
                stmt.query_map(params![0_i64, 16_i64], extract)
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap()
            } else {
                stmt.query_map([], extract)
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap()
            }
        };

        let fetch_plan = explain(&gemma_queue_fetch_sql(true), true);
        let fetch_joined = fetch_plan.join("\n");
        let pending_idx = fetch_plan
            .iter()
            .position(|line| line.contains("gemma_pending_chunk"))
            .unwrap_or_else(|| {
                panic!("expected fetch plan to drive from gemma_pending_chunk:\n{fetch_joined}")
            });
        let chunk_idx = fetch_plan
            .iter()
            .position(|line| line.contains("SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"))
            .unwrap_or_else(|| {
                panic!("expected point lookup on semantic_chunk c:\n{fetch_joined}")
            });
        assert!(
            pending_idx < chunk_idx,
            "gemma_pending_chunk must drive before semantic_chunk:\n{fetch_joined}"
        );
        assert!(
            !fetch_joined.contains("SCAN c")
                && !fetch_joined.contains("SCAN semantic_chunk")
                && !fetch_joined.contains("SEARCH c USING INTEGER PRIMARY KEY (rowid>?)"),
            "fetch plan must not scan all of semantic_chunk:\n{fetch_joined}"
        );

        let pending_plan = explain(
            &format!("SELECT EXISTS(SELECT 1 {GEMMA_QUEUE_FAST})"),
            false,
        );
        let pending_joined = pending_plan.join("\n");
        let exists_pending_idx = pending_plan
            .iter()
            .position(|line| line.contains("gemma_pending_chunk"))
            .unwrap_or_else(|| {
                panic!("expected pending plan to drive from gemma_pending_chunk:\n{pending_joined}")
            });
        let exists_chunk_idx = pending_plan
            .iter()
            .position(|line| line.contains("SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"))
            .unwrap_or_else(|| {
                panic!("expected point lookup on semantic_chunk c:\n{pending_joined}")
            });
        assert!(
            exists_pending_idx < exists_chunk_idx,
            "gemma_pending_chunk must drive before semantic_chunk:\n{pending_joined}"
        );
        assert!(
            !pending_joined.contains("SCAN c") && !pending_joined.contains("SCAN semantic_chunk"),
            "pending plan must not scan all of semantic_chunk:\n{pending_joined}"
        );

        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_queue_falls_back_cleanly_when_pending_table_absent() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-gemma-queue-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..2 {
            fs::write(
                docs.join(format!("fb-{i}.txt")),
                format!("Fallback content {i}"),
            )
            .unwrap();
        }
        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        while prepare_next_document(&mut conn, true).unwrap() {}
        // Simulate a legacy DB lacking gemma_pending_chunk.
        conn.execute_batch(
            "DROP TRIGGER IF EXISTS gemma_pending_chunk_inserted;
             DROP TRIGGER IF EXISTS gemma_pending_chunk_deleted;
             DROP TRIGGER IF EXISTS gemma_pending_vector_inserted;
             DROP TRIGGER IF EXISTS gemma_pending_vector_deleted;
             DROP TABLE gemma_pending_chunk;
             DELETE FROM info WHERE key='gemma_pending_model';",
        )
        .unwrap();
        assert!(!has_gemma_pending_queue(&conn).unwrap());

        // Read-only connection sees pending=true without needing write access.
        let ro = crate::open_read(&database).unwrap();
        assert!(gemma_pending(&ro).unwrap());
        assert!(gemma_coverage(&ro).unwrap().pending);
        drop(ro);

        // Legacy fallback in embed_gemma_batch still drains and embeds all chunks cleanly.
        struct SimpleEncoder;
        impl PassageEncoder for SimpleEncoder {
            fn encode_passage(&mut self, _: &str) -> Result<Vec<f32>> {
                Ok(query_vector())
            }
        }
        let mut encoder = SimpleEncoder;
        let (batch, yielded) = embed_gemma_batch(&mut conn, &mut encoder, 8, None, None).unwrap();
        assert!(!yielded);
        assert_eq!(batch.new_embeddings, 2);
        assert!(!batch.has_more);
        assert!(!gemma_pending(&conn).unwrap());

        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_openai_coexists_with_gemma_switches_pending_queue_and_decouples_images() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, AtomicUsize},
            },
            thread,
        };

        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-openai-coexist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        let media = root.join("media");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&media).unwrap();
        let solar = docs.join("solar.txt");
        let finance = docs.join("finance.txt");
        fs::write(
            &solar,
            "Solar panel azimuth and photovoltaic battery guidance.",
        )
        .unwrap();
        fs::write(
            &finance,
            "Quarterly balance sheet and operating margin report.",
        )
        .unwrap();
        let photo = media.join("mountain.png");
        fs::write(&photo, "fake png fixture").unwrap();

        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs.clone(), media.clone()],
                documents: true,
                content_roots: Some(vec![docs.clone()]),
                ..Scope::default()
            },
        )
        .unwrap();
        crate::image_scope(&database, Some(&media)).unwrap();
        crate::index_content(&database, 10).unwrap();

        // Seed built-in Gemma text vectors (768-d) AND Gemma image vector (768-d).
        {
            let (mut conn, _lease) = open_write(&database, false).unwrap();
            while prepare_next_document(&mut conn, true).unwrap() {}
            let mut gemma_vec = vec![0.0_f32; gemma::DIMENSIONS];
            gemma_vec[0] = 1.0;
            conn.execute(
                "INSERT INTO semantic_vector(model,chunk_id,vector)
                 SELECT ?1, c.id, ?2 FROM semantic_chunk c",
                params![gemma::ID, pack(&gemma_vec)],
            )
            .unwrap();
            let stamp = crate::diagnose::local_stamp(&photo, false).unwrap();
            conn.execute(
                "INSERT INTO image_embedding SELECT id,?1,?2,?3 FROM item WHERE path=?4",
                params![
                    crate::IMAGE_MODEL_ID,
                    stamp,
                    pack(&gemma_vec),
                    photo.to_str().unwrap()
                ],
            )
            .unwrap();
            let gcov = gemma_coverage(&conn).unwrap();
            assert_eq!(gcov.embedded_chunks, 2);
            assert!(!gcov.pending);
        }

        // Start a real local loopback OpenAI-compatible mock server serving 16-d vectors.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_flag = stop_server.clone();
        let openai_calls = Arc::new(AtomicUsize::new(0));
        let openai_calls_srv = openai_calls.clone();
        let server = thread::spawn(move || {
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
                            reader.read_line(&mut line).unwrap();
                            let trimmed = line.trim_end_matches(['\r', '\n']);
                            if trimmed.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = trimmed.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap();
                            }
                        }
                        let mut body = vec![0_u8; content_len];
                        if content_len > 0 {
                            reader.read_exact(&mut body).unwrap();
                        }
                        let _ = reader;
                        openai_calls_srv.fetch_add(1, Ordering::AcqRel);
                        let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        let inputs = req["input"].as_array().unwrap();
                        let data: Vec<_> = inputs
                            .iter()
                            .enumerate()
                            .map(|(i, value)| {
                                let text = value.as_str().unwrap_or("");
                                let mut v = vec![0.0_f32; 16];
                                if text.contains("Solar") || text.contains("solar") {
                                    v[0] = 1.0;
                                } else {
                                    v[1] = 1.0;
                                }
                                serde_json::json!({"index": i, "embedding": v})
                            })
                            .collect();
                        let payload =
                            serde_json::to_string(&serde_json::json!({"data": data})).unwrap();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            payload.len(),
                            payload
                        );
                        stream.write_all(response.as_bytes()).unwrap();
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let config = LocalOpenAiConfig {
            url: format!("http://127.0.0.1:{port}/v1"),
            model: "bge-m3".into(),
        };
        let model_id = "openai-local:bge-m3@16";

        // Before embedding with Local OpenAI, diagnose reports PendingGemma while Gemma is Indexed.
        assert_eq!(
            crate::diagnose(&database, &solar).semantic,
            crate::DiagnoseReason::Indexed
        );
        assert_eq!(
            crate::diagnose_local_openai(&database, &solar, &config)
                .unwrap()
                .semantic,
            crate::DiagnoseReason::PendingGemma
        );

        // Stream embed with Local OpenAI: atomically switches gemma_pending_model without deleting Gemma vectors.
        let stop_embed = AtomicBool::new(false);
        let mut streamed = Vec::new();
        stream_local_openai(&database, &config, 1, &stop_embed, |batch| {
            streamed.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
            Ok(())
        })
        .unwrap();
        assert_eq!(streamed, [(1, 0, true), (1, 0, false)]);

        // Re-opening via open_write (like watch/content) must preserve the active openai-local pending queue.
        {
            let (conn, _lease) = open_write(&database, false).unwrap();
            assert!(has_model_pending_queue(&conn, model_id).unwrap());
            let ocov = local_openai_coverage(&conn, model_id, 16).unwrap();
            assert_eq!(ocov.embedded_chunks, 2);
            assert!(!ocov.pending);
            // Coexistence: Gemma's 768-d vectors remain 100% intact!
            let gcov = gemma_coverage(&conn).unwrap();
            assert_eq!(gcov.embedded_chunks, 2);
            assert!(!gcov.pending);
            let status_json = crate::status_with_local_openai(&conn, &config).unwrap();
            assert_eq!(status_json["local_openai"]["model_id"], model_id);
            assert_eq!(status_json["local_openai"]["dimensions"], 16);
            assert_eq!(status_json["gemma"]["embedded_chunks"], 2);
            assert_eq!(status_json["gemma"]["pending"], false);
        }

        // Diagnose now reports Indexed for Local OpenAI as well.
        assert_eq!(
            crate::diagnose_local_openai(&database, &solar, &config)
                .unwrap()
                .semantic,
            crate::DiagnoseReason::Indexed
        );

        // Verify text-vs-image decoupling in GemmaSearchSession:
        // - search() uses 16-d LocalOpenAiWorker against semantic_vector ONLY (never image_embedding)
        // - search_images() uses independent 768-d Gemma image backend against image_embedding ONLY
        let gemma_img_calls = Arc::new(AtomicUsize::new(0));
        let gemma_img_calls_cb = gemma_img_calls.clone();
        let mut session = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::LocalOpenAi {
                worker: LocalOpenAiWorker::new(&config).unwrap(),
                model_id: model_id.into(),
                dims: 16,
                image_backend: LocalOpenAiImageBackend::Fixture(Box::new(move || {
                    gemma_img_calls_cb.fetch_add(1, Ordering::AcqRel);
                    let mut v = vec![0.0_f32; gemma::DIMENSIONS];
                    v[0] = 1.0;
                    v
                })),
            },
            matrix: QuantizedMatrixCache::default(),
            images: Some(Default::default()),
        };

        let text_hits = session.search("solar panel guidance", 10).unwrap();
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].name, "solar.txt");
        assert_eq!(text_hits[0].matched_by, "semantic_candidate");
        // Image backend was NEVER invoked during text search, and no image hit leaked in!
        assert_eq!(gemma_img_calls.load(Ordering::Acquire), 0);

        let calls_before_img = openai_calls.load(Ordering::Acquire);
        let img_hits = session.search_images("mountain landscape", 10).unwrap();
        assert_eq!(img_hits.len(), 1);
        assert_eq!(img_hits[0].path, photo.to_str().unwrap());
        assert_eq!(img_hits[0].matched_by, "image_embedding");
        // Local OpenAI server was NEVER called for image search; Gemma image backend ran once!
        assert_eq!(openai_calls.load(Ordering::Acquire), calls_before_img);
        assert_eq!(gemma_img_calls.load(Ordering::Acquire), 1);

        // Switching pending queue back to Gemma atomically restores gemma_pending_model.
        {
            let (conn, _lease) = open_write(&database, false).unwrap();
            ensure_gemma_queue(&conn).unwrap();
            assert!(has_gemma_pending_queue(&conn).unwrap());
            assert_eq!(
                local_openai_coverage(&conn, model_id, 16)
                    .unwrap()
                    .embedded_chunks,
                2
            );
            assert_eq!(gemma_coverage(&conn).unwrap().embedded_chunks, 2);
        }

        drop(session);
        stop_server.store(true, Ordering::Release);
        server.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_openai_dimension_upgrade_and_offline_status_fallback() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            sync::{Arc, atomic::AtomicUsize},
            thread,
        };

        let root = std::env::temp_dir().join(format!(
            "lumen-local-openai-dims-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let alpha = docs.join("alpha.txt");
        let beta = docs.join("beta.txt");
        fs::write(
            &alpha,
            "Solar photovoltaic array tilt calibration for seasonal maximum output.",
        )
        .unwrap();
        fs::write(
            &beta,
            "Sourdough fermentation schedule with hydration ratios and cold proofing.",
        )
        .unwrap();
        let database = root.join("lumen.sqlite");
        let scope = Scope {
            roots: vec![docs.clone()],
            documents: true,
            ..Scope::default()
        };
        crate::scan(&database, &scope).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_flag = stop_server.clone();
        let active_dims = Arc::new(AtomicUsize::new(16));
        let server_dims = active_dims.clone();
        let server = thread::spawn(move || {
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
                            reader.read_line(&mut line).unwrap();
                            let trimmed = line.trim_end_matches(['\r', '\n']);
                            if trimmed.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = trimmed.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap();
                            }
                        }
                        let mut body = vec![0_u8; content_len];
                        if content_len > 0 {
                            reader.read_exact(&mut body).unwrap();
                        }
                        let _ = reader;
                        let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        let inputs = req["input"].as_array().unwrap();
                        let dims = server_dims.load(Ordering::Acquire);
                        let data: Vec<_> = inputs
                            .iter()
                            .enumerate()
                            .map(|(i, value)| {
                                let text = value.as_str().unwrap_or("");
                                let mut v = vec![0.0_f32; dims];
                                if text.contains("Solar") || text.contains("solar") {
                                    v[0] = 1.0;
                                } else {
                                    v[1] = 1.0;
                                }
                                serde_json::json!({"index": i, "embedding": v})
                            })
                            .collect();
                        let payload =
                            serde_json::to_string(&serde_json::json!({"data": data})).unwrap();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            payload.len(),
                            payload
                        );
                        stream.write_all(response.as_bytes()).unwrap();
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let config = LocalOpenAiConfig {
            url: format!("http://127.0.0.1:{port}/v1"),
            model: "embed-upgrade".into(),
        };

        // 1. Embed at 16d and verify status/search.
        let batch_16 = embed_local_openai_batch(&database, &config, 10).unwrap();
        assert_eq!(batch_16.new_embeddings, 2);
        {
            let conn = crate::open_read(&database).unwrap();
            let status_16 = crate::status_with_local_openai(&conn, &config).unwrap();
            assert_eq!(
                status_16["local_openai"]["model_id"],
                "openai-local:embed-upgrade@16"
            );
            assert_eq!(status_16["local_openai"]["dimensions"], 16);
            assert_eq!(status_16["local_openai"]["coverage"]["embedded_chunks"], 2);
            assert_eq!(status_16["local_openai"]["coverage"]["pending"], false);
        }

        // 2. Upgrade the SAME model name from 16d -> 24d: live probe MUST win over stored @16.
        active_dims.store(24, Ordering::Release);
        {
            let conn = crate::open_read(&database).unwrap();
            let status_24_before = crate::status_with_local_openai(&conn, &config).unwrap();
            assert_eq!(
                status_24_before["local_openai"]["model_id"],
                "openai-local:embed-upgrade@24"
            );
            assert_eq!(status_24_before["local_openai"]["dimensions"], 24);
            assert_eq!(
                status_24_before["local_openai"]["coverage"]["embedded_chunks"],
                0
            );
            assert_eq!(
                status_24_before["local_openai"]["coverage"]["pending"],
                true
            );
        }
        assert_eq!(
            crate::diagnose_local_openai(&database, &alpha, &config)
                .unwrap()
                .semantic,
            crate::DiagnoseReason::PendingGemma
        );

        let batch_24 = embed_local_openai_batch(&database, &config, 10).unwrap();
        assert_eq!(batch_24.new_embeddings, 2);
        {
            let conn = crate::open_read(&database).unwrap();
            let status_24_after = crate::status_with_local_openai(&conn, &config).unwrap();
            assert_eq!(
                status_24_after["local_openai"]["model_id"],
                "openai-local:embed-upgrade@24"
            );
            assert_eq!(status_24_after["local_openai"]["dimensions"], 24);
            assert_eq!(
                status_24_after["local_openai"]["coverage"]["embedded_chunks"],
                2
            );
            assert_eq!(
                status_24_after["local_openai"]["coverage"]["pending"],
                false
            );
        }
        let mut session_24 =
            GemmaSearchSession::open_local_openai(&database, &config, None).unwrap();
        assert_eq!(
            session_24.search("solar panel tilt", 5).unwrap()[0].name,
            "alpha.txt"
        );
        drop(session_24);

        // 3. Switch back 24d -> 16d (and via localhost URL): reuses existing @16 vectors cleanly!
        active_dims.store(16, Ordering::Release);
        let localhost_config = LocalOpenAiConfig {
            url: format!("http://localhost:{port}/v1"),
            model: "embed-upgrade".into(),
        };
        {
            let conn = crate::open_read(&database).unwrap();
            let status_back_16 = crate::status_with_local_openai(&conn, &localhost_config).unwrap();
            assert_eq!(
                status_back_16["local_openai"]["model_id"],
                "openai-local:embed-upgrade@16"
            );
            assert_eq!(status_back_16["local_openai"]["dimensions"], 16);
            assert_eq!(
                status_back_16["local_openai"]["coverage"]["embedded_chunks"],
                2
            );
            assert_eq!(status_back_16["local_openai"]["coverage"]["pending"], false);
        }
        let reuse_batch = embed_local_openai_batch(&database, &localhost_config, 10).unwrap();
        assert_eq!(reuse_batch.new_embeddings, 0);
        let mut session_16 =
            GemmaSearchSession::open_local_openai(&database, &localhost_config, None).unwrap();
        assert_eq!(
            session_16.search("solar panel tilt", 5).unwrap()[0].name,
            "alpha.txt"
        );
        drop(session_16);

        // 4. Stop server: status_with_local_openai MUST fall back cleanly to read-only stored coverage
        //    even when loopback HTTP is offline, Unix socket is missing, or URL is misconfigured.
        stop_server.store(true, Ordering::Release);
        server.join().unwrap();
        {
            let conn = crate::open_read(&database).unwrap();
            let offline_http = crate::status_with_local_openai(&conn, &config).unwrap();
            assert_eq!(
                offline_http["local_openai"]["model_id"],
                "openai-local:embed-upgrade@16"
            );
            assert_eq!(offline_http["local_openai"]["dimensions"], 16);
            assert_eq!(
                offline_http["local_openai"]["coverage"]["embedded_chunks"],
                2
            );

            let sock_url = if cfg!(unix) {
                format!("unix://{}", root.join("stopped.sock").display())
            } else {
                "unix:///nonexistent/stopped.sock".to_owned()
            };
            let offline_unix = crate::status_with_local_openai(
                &conn,
                &LocalOpenAiConfig {
                    url: sock_url,
                    model: "embed-upgrade".into(),
                },
            )
            .unwrap();
            assert_eq!(
                offline_unix["local_openai"]["model_id"],
                "openai-local:embed-upgrade@16"
            );
            assert_eq!(offline_unix["local_openai"]["dimensions"], 16);

            let invalid_cfg = LocalOpenAiConfig {
                url: "https://api.openai.com/v1".into(),
                model: "never-indexed".into(),
            };
            let degraded = crate::status_with_local_openai(&conn, &invalid_cfg).unwrap();
            assert_eq!(degraded["documents"], 2);
            assert!(degraded["local_openai"]["model_id"].is_null());
            assert!(degraded["local_openai"]["dimensions"].is_null());
            assert_eq!(degraded["local_openai"]["coverage"]["embedded_chunks"], 0);
            assert_eq!(degraded["local_openai"]["coverage"]["pending"], true);
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gemma_search_uses_one_wal_snapshot_across_paragraphs_and_images() {
        use rusqlite::ffi;

        struct TraceSwap {
            writer: Connection,
            next_root: String,
            fired: bool,
        }
        unsafe extern "C" fn swap_scope_during_read(
            _: std::ffi::c_uint,
            ctx: *mut std::ffi::c_void,
            stmt: *mut std::ffi::c_void,
            _: *mut std::ffi::c_void,
        ) -> std::ffi::c_int {
            let db = unsafe { ffi::sqlite3_db_handle(stmt.cast()) };
            if unsafe { ffi::sqlite3_txn_state(db, c"main".as_ptr()) } == ffi::SQLITE_TXN_READ {
                let state = unsafe { &mut *ctx.cast::<TraceSwap>() };
                if !state.fired {
                    state.fired = true;
                    state
                        .writer
                        .execute(
                            "UPDATE info SET value=json_set(value,'$.content_roots',json_array(?1)) WHERE key='scope'",
                            [&state.next_root],
                        )
                        .unwrap();
                }
            }
            0
        }
        struct TraceGuard(*mut ffi::sqlite3);
        impl Drop for TraceGuard {
            fn drop(&mut self) {
                unsafe {
                    ffi::sqlite3_trace_v2(self.0, 0, None, std::ptr::null_mut());
                }
            }
        }

        let raw_temp =
            fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        #[cfg(windows)]
        let clean_temp = raw_temp
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map_or_else(|| raw_temp.clone(), PathBuf::from);
        #[cfg(not(windows))]
        let clean_temp = raw_temp;
        let root = clean_temp.join(format!("lumen-gemma-single-wal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        let media = root.join("media");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&media).unwrap();
        let doc = docs.join("doc.txt");
        let photo = media.join("photo.png");
        fs::write(&doc, "Paragraph fixture inside docs root.").unwrap();
        fs::write(&photo, "image fixture inside media root").unwrap();

        let database = root.join("index.sqlite");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs.clone(), media.clone()],
                documents: true,
                content_roots: Some(vec![docs.clone()]),
                ..Scope::default()
            },
        )
        .unwrap();
        crate::index_content(&database, 10).unwrap();
        let writer = Connection::open(&database).unwrap();
        let mut prep_conn = Connection::open(&database).unwrap();
        while prepare_next_document(&mut prep_conn, true).unwrap() {}
        drop(prep_conn);
        let inserted_chunks = writer
            .execute(
                "INSERT INTO semantic_vector SELECT ?1,c.id,?2 FROM semantic_chunk c JOIN item i ON i.id=c.document_id WHERE i.display='doc.txt'",
                params![gemma::ID, pack(&query_vector())],
            )
            .unwrap();
        assert_eq!(inserted_chunks, 1);
        let stamp = crate::diagnose::local_stamp(&photo, false).unwrap();
        let inserted_images = writer
            .execute(
                "INSERT INTO image_embedding SELECT id,?1,?2,?3 FROM item WHERE path=?4",
                params![
                    crate::IMAGE_MODEL_ID,
                    stamp,
                    pack(&query_vector()),
                    photo.to_str().unwrap()
                ],
            )
            .unwrap();
        assert_eq!(inserted_images, 1);

        let mut session = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: Some(Default::default()),
        };

        let names = |session: &mut GemmaSearchSession| -> Vec<String> {
            session
                .search("cross modal fixture", 10)
                .unwrap()
                .into_iter()
                .map(|hit| hit.name)
                .collect()
        };

        // Warm caches at T0 (content_roots = [docs] -> doc.txt visible, photo.png hidden).
        assert_eq!(names(&mut session), ["doc.txt"]);

        // Atomic transition T0 -> T1 ([media]) fired mid-read: both paragraphs and images
        // must observe T0 without producing a split-brain [doc.txt, photo.png] result.
        for cold in [false, true] {
            writer
                .execute(
                    "UPDATE info SET value=json_set(value,'$.content_roots',json_array(?1)) WHERE key='scope'",
                    [docs.to_str().unwrap()],
                )
                .unwrap();
            if cold {
                session.matrix = QuantizedMatrixCache::default();
                session.images = Some(Default::default());
            } else {
                assert_eq!(names(&mut session), ["doc.txt"]);
            }

            let mut swap = TraceSwap {
                writer: Connection::open(&database).unwrap(),
                next_root: media.to_str().unwrap().to_owned(),
                fired: false,
            };
            let handle = unsafe { session.conn.handle() };
            let guard = TraceGuard(handle);
            unsafe {
                ffi::sqlite3_trace_v2(
                    handle,
                    ffi::SQLITE_TRACE_PROFILE,
                    Some(swap_scope_during_read),
                    (&raw mut swap).cast(),
                );
            }
            let mid_hits = names(&mut session);
            drop(guard);
            assert!(swap.fired, "expected writer commit during read transaction");
            assert_eq!(
                mid_hits,
                ["doc.txt"],
                "paragraphs and images split across WAL snapshots (cold={cold})"
            );
            assert_eq!(names(&mut session), ["photo.png"]);
        }

        drop(session);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paragraph_path_allowed_enforces_content_filter_rules() {
        let raw_temp =
            fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        #[cfg(windows)]
        let clean_temp = raw_temp
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map_or_else(|| raw_temp.clone(), PathBuf::from);
        #[cfg(not(windows))]
        let clean_temp = raw_temp;
        let root = clean_temp.join(format!("lumen-paragraph-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(docs.join("secret")).unwrap();
        fs::create_dir_all(docs.join("dist")).unwrap();
        fs::create_dir_all(docs.join("src")).unwrap();
        let note = docs.join("note.txt");
        let secret = docs.join("secret").join("hidden.txt");
        let bundle = docs.join("dist").join("bundle.txt");
        let code = docs.join("src").join("lib.rs");
        let log = docs.join("run.log");
        for path in [&note, &secret, &bundle, &code, &log] {
            fs::write(path, "Searchable paragraph content.").unwrap();
        }

        let default_scope = Scope {
            roots: vec![docs.clone()],
            documents: true,
            ..Scope::default()
        };
        assert!(paragraph_path_allowed(&default_scope, &note));
        assert!(!paragraph_path_allowed(&default_scope, &bundle));
        assert!(!paragraph_path_allowed(&default_scope, &code));
        assert!(paragraph_path_allowed(&default_scope, &log));

        let ocr_scope = Scope {
            image_ocr: true,
            content_filter: crate::ContentFilter {
                enable_images: false,
                ..Default::default()
            },
            ..default_scope.clone()
        };
        assert!(paragraph_path_allowed(&ocr_scope, &docs.join("scan.png")));
        assert!(!paragraph_path_allowed(
            &ocr_scope,
            &docs.join("dist").join("scan.png")
        ));

        let pdf_scope = Scope {
            pdf_helper_policy: Some(PdfHelperPolicy::Bundled),
            ..default_scope.clone()
        };
        assert!(paragraph_path_allowed(&pdf_scope, &docs.join("paper.pdf")));
        let no_pdf_scope = Scope {
            content_filter: crate::ContentFilter {
                enable_pdf: false,
                ..Default::default()
            },
            ..pdf_scope
        };
        assert!(!paragraph_path_allowed(
            &no_pdf_scope,
            &docs.join("paper.pdf")
        ));

        // End-to-end semantic search respects content_filter updates immediately.
        let database = root.join("index.sqlite");
        crate::scan(&database, &default_scope).unwrap();
        let writer = Connection::open(&database).unwrap();
        let mut prep_conn = Connection::open(&database).unwrap();
        while prepare_next_document(&mut prep_conn, true).unwrap() {}
        drop(prep_conn);
        writer
            .execute(
                "INSERT INTO semantic_vector SELECT ?1,c.id,?2 FROM semantic_chunk c",
                params![gemma::ID, pack(&query_vector())],
            )
            .unwrap();

        let mut session = GemmaSearchSession {
            conn: crate::open_read(&database).unwrap(),
            worker: GemmaQuery::Fixture(Box::new(query_vector)),
            matrix: QuantizedMatrixCache::default(),
            images: None,
        };
        let hits = |session: &mut GemmaSearchSession| -> Vec<String> {
            let mut names: Vec<String> = session
                .search("paragraph", 10)
                .unwrap()
                .into_iter()
                .map(|hit| hit.name)
                .collect();
            names.sort();
            names
        };
        assert_eq!(hits(&mut session), ["hidden.txt", "note.txt", "run.log"]);

        writer
            .execute(
                "UPDATE info SET value=json_set(value,'$.content_filter',json('{\"deny_folders\":[\"secret\"],\"deny_extensions\":[\"log\"]}')) WHERE key='scope'",
                [],
            )
            .unwrap();
        assert_eq!(hits(&mut session), ["note.txt"]);

        drop(session);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stream_model_drains_zero_chunk_docs_and_terminates_on_true_stall() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-semantic-drain-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 1..=2 {
            let path = docs.join(format!("real-{i}.txt"));
            fs::write(&path, format!("Substantive report number {i}")).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
                .unwrap();
        }
        let database = root.join("index.db");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs.clone()],
                documents: true,
                content_roots: Some(vec![docs.clone()]),
                ..Scope::default()
            },
        )
        .unwrap();
        let content_batch = crate::index_content(&database, 10).unwrap();
        assert_eq!(content_batch.indexed, 2);

        // Seed 2056 newer whitespace-only documents (> 32 * 64 = 2048 docs prepared in one batch)
        // so the first stream batch prepares 2048 zero-chunk docs with has_more=true.
        {
            let conn = Connection::open(&database).unwrap();
            conn.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<=2056)
                 INSERT INTO item(path,display,kind,availability,mtime,name,full,initials,searchable_path)
                 SELECT '/tmp/empty-'||i||'.txt','empty-'||i||'.txt','file','local',2000000000+i,'empty','empty','e','empty' FROM n;
                 INSERT INTO document(id,body,normalized)
                 SELECT id,'   \n\t   ','' FROM item WHERE path LIKE '/tmp/empty-%';
                 INSERT INTO document_state(id,stamp)
                 SELECT id,'stub-stamp' FROM item WHERE path LIKE '/tmp/empty-%';",
            )
            .unwrap();
        }

        struct SimpleEncoder;
        impl PassageEncoder for SimpleEncoder {
            fn encode_passage(&mut self, _: &str) -> Result<Vec<f32>> {
                Ok(query_vector())
            }
        }

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        let stop = AtomicBool::new(false);
        let mut batches = Vec::new();
        stream_gemma_with(
            &mut conn,
            1,
            &stop,
            || Ok(SimpleEncoder),
            |batch| {
                batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(batches, [(0, 0, true), (1, 0, true), (1, 0, false)]);
        let cov = gemma_coverage(&conn).unwrap();
        assert_eq!(cov.embedded_chunks, 2);
        assert!(!cov.pending);

        // True stall (pending semantic_document row missing document body) must terminate cleanly.
        conn.execute_batch(
            "INSERT INTO item(path,display,kind,availability,mtime,name,full,initials,searchable_path)
             VALUES ('/tmp/orphan.txt','orphan.txt','file','local',2100000000,'orphan','orphan','o','orphan');
             INSERT INTO document_state(id,stamp)
             SELECT id,'stub' FROM item WHERE path='/tmp/orphan.txt';
             INSERT INTO semantic_document(document_id,prepared)
             SELECT id,0 FROM item WHERE path='/tmp/orphan.txt';",
        )
        .unwrap();
        let mut stall_batches = Vec::new();
        stream_gemma_with(
            &mut conn,
            1,
            &stop,
            || Ok(SimpleEncoder),
            |batch| {
                stall_batches.push((batch.new_embeddings, batch.skipped_chunks, batch.has_more));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(stall_batches, [(0, 0, true)]);

        drop(conn);
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepare_next_document_batches_64_precomputes_chunks_and_guards_body_updates() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-semantic-prep64-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let first = docs.join("doc-00.txt");
        fs::write(&first, "First substantive paragraph.").unwrap();
        let database = root.join("index.db");
        crate::scan(
            &database,
            &Scope {
                roots: vec![docs],
                documents: true,
                ..Scope::default()
            },
        )
        .unwrap();

        let (mut conn, _lease) = open_write(&database, false).unwrap();
        // Seed 69 additional documents (70 total) to verify PREPARE_DOCUMENTS = 64 batching.
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<69)
             INSERT INTO item(path,display,kind,availability,mtime,name,full,initials,searchable_path)
             SELECT '/tmp/prep-'||i||'.txt','prep-'||i||'.txt','file','local',1900000000+i,'prep','prep','p','prep' FROM n;
             INSERT INTO document(id,body,normalized)
             SELECT id,'Document paragraph '||id,'document paragraph' FROM item WHERE path LIKE '/tmp/prep-%';
             INSERT INTO document_state(id,stamp)
             SELECT id,'stamp-'||id FROM item WHERE path LIKE '/tmp/prep-%';",
        )
        .unwrap();

        assert!(prepare_next_document(&mut conn, true).unwrap());
        let prepared_1: i64 = conn
            .query_row(
                "SELECT count(*) FROM semantic_document WHERE prepared=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(prepared_1, 64);

        assert!(prepare_next_document(&mut conn, true).unwrap());
        let prepared_2: i64 = conn
            .query_row(
                "SELECT count(*) FROM semantic_document WHERE prepared=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(prepared_2, 70);
        assert!(!prepare_next_document(&mut conn, true).unwrap());

        // Verify direct concurrent-guard path on a large (> 128B) document with stamp + length + head check.
        let large_body = format!(
            "Header sentence for large body. {}\n\nTail sentence here.",
            "word ".repeat(30_000)
        );
        conn.execute(
            "INSERT INTO item(path,display,kind,availability,mtime,name,full,initials,searchable_path)
             VALUES('/tmp/large.txt','large.txt','file','local',2200000000,'large','large','l','large')",
            [],
        )
        .unwrap();
        let large_id: i64 = conn
            .query_row("SELECT id FROM item WHERE path='/tmp/large.txt'", [], |r| {
                r.get(0)
            })
            .unwrap();
        conn.execute(
            "INSERT INTO document(id,body,normalized) VALUES(?1,?2,'')",
            params![large_id, &large_body],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO document_state(id,stamp) VALUES(?1,'large-v1')",
            [large_id],
        )
        .unwrap();
        let pages = load_pages_if_present(&conn, true, large_id).unwrap();
        let doc = PrecomputedDoc {
            id: large_id,
            stamp: Some("large-v1".into()),
            body_len: large_body.len() as i64,
            body_head: large_body.as_bytes()[..DOCUMENT_HEAD_GUARD_BYTES].to_vec(),
            ranges: compute_chunk_ranges(&large_body, &pages),
        };
        // Simulate a concurrent stamp/body update between read and write transactions.
        let updated_body = "Replaced short paragraph after concurrent update.";
        conn.execute(
            "UPDATE document SET body=?2 WHERE id=?1",
            params![large_id, updated_body],
        )
        .unwrap();
        conn.execute(
            "UPDATE document_state SET stamp='large-v2' WHERE id=?1",
            [large_id],
        )
        .unwrap();
        {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            assert!(prepare_precomputed_document(&tx, &doc, true, false, true).unwrap());
            tx.commit().unwrap();
        }
        let chunk_text: String = conn
            .query_row(
                "SELECT CAST(substr(CAST(d.body AS BLOB), c.start_byte+1, c.end_byte-c.start_byte) AS TEXT)
                 FROM semantic_chunk c JOIN document d ON d.id=c.document_id
                 WHERE c.document_id=?1",
                [large_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chunk_text, updated_body);

        drop(conn);
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rank_model_activates_coarse_ivf_shortlist_and_preserves_exact_top10_recall() {
        const DIMS: usize = 32;
        const ROWS: usize = 4_500; // >= IVF_MIN_ROWS (4096) activates CoarseIvf
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("lumen-sem-ivf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let docs = root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let db = root.join("index.sqlite");
        let (mut writer, _lease) = open_write(&db, false).unwrap();
        let scope = Scope {
            roots: vec![docs.clone()],
            documents: true,
            content_roots: Some(vec![docs.clone()]),
            ..Scope::default()
        };
        writer
            .execute(
                "INSERT OR REPLACE INTO info(key,value) VALUES('scope', ?1)",
                [serde_json::to_string(&scope).unwrap()],
            )
            .unwrap();

        let model_id = "ivf-test-model@32";
        let mut query = vec![0.0_f32; DIMS];
        query[0] = 1.0;

        // Deterministic unit-vector generator.
        let mut seed = 0x5eed_cafe_0001_u64;
        let mut next_f32 = || -> f32 {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let u = ((z ^ (z >> 31)) >> 40) as f32 / ((1_u32 << 24) as f32);
            u * 2.0 - 1.0
        };

        // Plant 10 strongly aligned documents at scattered positions in the 4,500-row corpus.
        let planted: Vec<(usize, f32)> = (0..10)
            .map(|rank| (rank * 431 + 19, 0.98 - (rank as f32) * 0.015))
            .collect();
        let planted_map: HashMap<usize, f32> = planted.iter().copied().collect();

        let tx = writer.transaction().unwrap();
        for idx in 0..ROWS {
            let id = (idx + 1) as i64;
            let name = format!("doc_{idx:04}.txt");
            let path = docs.join(&name);
            let path_s = path.to_str().unwrap();
            let body = format!("Substantive document body text for semantic item {idx:04}.");
            tx.execute(
                "INSERT INTO item(id,path,display,kind,availability,name,full,initials,searchable_path,mtime)
                 VALUES(?1,?2,?3,'file','local',?3,'','',?4,?1)",
                params![id, path_s, name, path_s.to_lowercase()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO document(id,body,normalized) VALUES(?1,?2,?3)",
                params![id, body, body.to_lowercase()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO document_state(id,stamp) VALUES(?1,'0:0:60:1:0:text-v1')",
                [id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO semantic_chunk(id,document_id,start_byte,end_byte) VALUES(?1,?1,0,?2)",
                params![id, body.len() as i64],
            )
            .unwrap();
            let mut v: Vec<f32> = (0..DIMS).map(|_| next_f32()).collect();
            if let Some(&alpha) = planted_map.get(&idx) {
                v[0] = 0.0;
                let n = v.iter().map(|&x| x * x).sum::<f32>().sqrt().max(1e-6);
                let beta = (1.0 - alpha * alpha).sqrt();
                for x in &mut v {
                    *x = (*x / n) * beta;
                }
                v[0] = alpha;
            } else {
                // Keep background vectors near-orthogonal to query[0] so planted targets are uniquely Top-10.
                v[0] *= 0.12;
                let n = v.iter().map(|&x| x * x).sum::<f32>().sqrt().max(1e-6);
                for x in &mut v {
                    *x /= n;
                }
            }
            tx.execute(
                "INSERT INTO semantic_vector(model,chunk_id,vector) VALUES(?1,?2,?3)",
                params![model_id, id, pack(&v)],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        drop((writer, _lease));

        let reader = crate::open_read(&db).unwrap();
        let mut cache = QuantizedMatrixCache::<Paragraph>::default();
        let hits = read_snapshot(&reader, |snapshot| {
            rank_model(snapshot, model_id, DIMS, &query, 10, &mut cache)
        })
        .unwrap();

        assert_eq!(hits.len(), 10);
        let expected_names: Vec<String> = planted
            .iter()
            .map(|(idx, _)| format!("doc_{idx:04}.txt"))
            .collect();
        let got_names: Vec<String> = hits.into_iter().map(|h| h.name).collect();
        assert_eq!(
            got_names, expected_names,
            "CoarseIvf two-stage rank_model must recover exact Top-10 ordering"
        );
        drop(reader);
        let _ = fs::remove_dir_all(&root);
    }
}
