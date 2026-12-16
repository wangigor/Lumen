//! Query-local event/entity retrieval. Reuse the resident trigram and bigram
//! postings as reverse indexes. No database upgrade or source-file reads.
use super::*;

pub(crate) fn entities(event: &str, terms: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    for word in event.split(|c: char| !c.is_alphanumeric()) {
        let key = norm(word);
        if key.is_empty() || terms.iter().any(|t| t.contains(&key)) {
            continue;
        }
        let n = key.chars().count();
        if word.chars().all(is_cjk) {
            if (2..=8).contains(&n) {
                keys.push(key.clone());
            }
            keys.extend(
                crate::index::extract_cjk_bigrams(&key)
                    .into_iter()
                    .filter(|g| !terms.iter().any(|t| t.contains(g))),
            );
        } else if (3..=48).contains(&n)
            && !is_en_stopword(&key)
            && word.chars().any(char::is_alphabetic)
            && (word.chars().any(char::is_uppercase)
                || word.chars().any(char::is_numeric)
                || n >= 7)
        {
            keys.push(key);
        }
    }
    keys.sort();
    keys.dedup();
    keys.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
    keys.truncate(12);
    keys
}

pub(super) fn expand(
    db: &Connection,
    prefix: &str,
    terms: &[String],
    seeds: &[CandidateExcerpt],
) -> Result<Vec<CandidateExcerpt>> {
    let mut links = Vec::new();
    for (idx, seed) in seeds.iter().take(4).enumerate() {
        if seed.score == 0 || seed.matched_by == "scope_recent" {
            continue;
        }
        for key in entities(&seed.excerpt, terms) {
            links.push((idx, key));
        }
    }
    if links.is_empty() {
        return Ok(vec![]);
    }
    // Each entity connects its seed events to scoped documents at query time.
    // Bound fan-out before fetching any source text, suppress ubiquitous keys.
    let mut stmt = db.prepare_cached(
        r#"
        WITH links AS (
          SELECT value->>0 AS seed, value->>1 AS entity FROM json_each(?1)
        ), keys AS (SELECT DISTINCT entity FROM links),
        postings AS MATERIALIZED (
          SELECT entity, hit.value AS doc FROM keys CROSS JOIN json_each(
            CASE WHEN length(entity)>=3 THEN
              (SELECT json_group_array(rowid) FROM
                (SELECT rowid FROM content_fts WHERE body MATCH ('"' || entity || '"') LIMIT 33))
            ELSE
              (SELECT json_group_array(doc_id) FROM
                (SELECT doc_id FROM content_cjk_bigram WHERE gram=entity LIMIT 33))
            END
          ) hit
        ), rare AS (SELECT entity FROM postings GROUP BY entity HAVING count(*)<=32)
        SELECT p.doc, i.path, i.display, coalesce(i.mtime,0),json_group_array(DISTINCT entity),
               count(DISTINCT seed) AS votes
        FROM postings p JOIN rare USING(entity) JOIN links USING(entity)
        JOIN item i ON i.id=p.doc
        WHERE instr(i.searchable_path,?2)=1 AND i.availability IN ('local','provider_metadata_only')
        GROUP BY p.doc ORDER BY votes DESC,count(DISTINCT entity) DESC,i.path LIMIT 16
    "#,
    )?;
    let mut rows = stmt.query(params![serde_json::to_string(&links)?, prefix])?;
    let mut result = Vec::new();
    let mut source = db.prepare_cached("SELECT body FROM document WHERE id=?1")?;
    // For libraries with persisted events, rank chunks by overlap with the
    // query-local entity vector. Older snapshots retain the lexical fallback.
    let mut vectors = db
        .prepare_cached(
            "SELECT start,sum(weight) FROM event WHERE doc=?1 AND entity IN
         (SELECT value FROM json_each(?2)) GROUP BY start",
        )
        .ok();
    while let Some(row) = rows.next()? {
        let path: String = row.get(1)?;
        if seeds.iter().any(|s| s.path == path && s.score > 0) {
            continue;
        }
        let id: i64 = row.get(0)?;
        let keys: Vec<String> = serde_json::from_str(&row.get::<_, String>(4)?)?;
        let Some(body) = source
            .query_row([id], |r| r.get::<_, String>(0))
            .optional()?
        else {
            continue;
        };
        // A document hit alone is insufficient. Score a single contiguous
        // event and always return its original bytes, never generated text.
        let mut scores = HashMap::new();
        if let Some(stmt) = vectors.as_mut() {
            let mapped = stmt.query_map(params![id, serde_json::to_string(&keys)?], |r| {
                Ok((r.get::<_, i64>(0)? as usize, r.get::<_, f64>(1)?))
            })?;
            for pair in mapped {
                let (start, score) = pair?;
                scores.insert(start, score);
            }
        }
        let mut best = None;
        let pages = content::pages(db, id).unwrap_or_default();
        for span in semantic::compute_chunk_ranges(&body, &pages) {
            let text = &body[span.clone()];
            let normalized = norm(text);
            let weight: usize = keys
                .iter()
                .filter(|k| normalized.contains(k.as_str()))
                .map(|k| k.chars().count().min(8))
                .sum();
            let weight =
                weight + (scores.get(&span.start).copied().unwrap_or(0.) * 8.).round() as usize;
            if weight > 0 && best.as_ref().is_none_or(|(w, _)| weight > *w) {
                best = Some((weight, span));
            }
        }
        if let Some((weight, span)) = best {
            let (excerpt, _) = best_excerpt_window(&body[span.clone()], &keys, MAX_EXCERPT_CHARS);
            result.push(CandidateExcerpt {
                path,
                name: row.get(2)?,
                mtime: row.get(3)?,
                pdf_page: pdf_page_for_byte_span(db, id, span.start, span.end),
                matched_by: "sag_entity",
                excerpt,
                score: weight * row.get::<_, i64>(5)? as usize,
            });
        }
    }
    result.sort_by_key(|r| std::cmp::Reverse(r.score));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joins_only_scoped_resident_events_and_keeps_original_evidence() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE item(id INTEGER PRIMARY KEY,path,display,searchable_path,mtime,availability);
          CREATE TABLE document(id INTEGER PRIMARY KEY,body,normalized);
          CREATE VIRTUAL TABLE content_fts USING fts5(body,tokenize='trigram');
          CREATE TABLE content_cjk_bigram(gram,doc_id);
          CREATE TABLE pdf_page(document_id,page,start_byte,end_byte);")?;
        for (id, path, body, availability) in [
            (1, "/lab/plan", "deadline Orion77 星河", "local"),
            (2, "/lab/cost", "Orion77 costs 42 credits", "local"),
            (3, "/lab2/out", "Orion77 secret", "local"),
            (4, "/lab/cloud", "Orion77 cloud", "placeholder"),
            (5, "/lab/team", "星河由小王负责", "local"),
        ] {
            db.execute(
                "INSERT INTO item VALUES(?1,?2,?2,?2,0,?3)",
                params![id, path, availability],
            )?;
            db.execute(
                "INSERT INTO document VALUES(?1,?2,?3)",
                params![id, body, norm(body)],
            )?;
            db.execute(
                "INSERT INTO content_fts(rowid,body) VALUES(?1,?2)",
                params![id, norm(body)],
            )?;
            for g in crate::index::extract_cjk_bigrams(body) {
                db.execute(
                    "INSERT INTO content_cjk_bigram VALUES(?1,?2)",
                    params![g, id],
                )?;
            }
        }
        let mut req = RagRequest {
            query: "deadline".into(),
            scope_dir: Some("/lab".into()),
            ..Default::default()
        };
        let ctx = retrieve(Some(&db), &req)?;
        assert_eq!(ctx.citations.len(), 3, "{:?}", ctx.citations);
        assert_eq!(ctx.citations[0].path, "/lab/plan");
        assert!(
            ctx.citations
                .iter()
                .any(|c| c.matched_by == "sag_entity" && c.excerpt == "Orion77 costs 42 credits")
        );
        assert!(ctx.citations.iter().any(|c| c.excerpt == "星河由小王负责"));
        req.files.push("/lab/plan".into());
        assert_eq!(retrieve(Some(&db), &req)?.citations.len(), 1);
        Ok(())
    }
}
