use std::ops::ControlFlow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rusqlite::{Connection, ErrorCode, params};

use crate::{Error, EventId, History, NewEvent, OcrSpan, Origin, Result, storage::read_spans};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    /// AND of word prefixes and contiguous CJK runs, in any order.
    #[default]
    Words,
    /// Case-insensitive literal match, including punctuation and spaces.
    Substring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchScope {
    #[default]
    All,
    Images,
    /// As in Clipboard History, a mixed image and text item belongs to Images.
    Text,
    /// Preserve each occurrence in the order it will be copied.
    Queue,
}

#[derive(Clone, Debug)]
pub struct Search<'a> {
    pub text: &'a str,
    pub mode: SearchMode,
    pub scope: SearchScope,
    pub limit: usize,
    pub after: Option<Cursor>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub folder_id: Option<i64>,
    pub tag: Option<&'a str>,
    pub favorites_only: bool,
}

impl<'a> Search<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            mode: SearchMode::Words,
            scope: SearchScope::All,
            limit: 50,
            after: None,
            cancel: None,
            folder_id: None,
            tag: None,
            favorites_only: false,
        }
    }
}

/// Resume the same query after the last hit. Restart after changing the
/// query or recording a use, which can move an event in the ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub quality: i64,
    pub uses: u64,
    /// The enqueue position for a queue query. Event IDs can repeat there.
    pub recency: i64,
    pub id: EventId,
}

#[derive(Debug, PartialEq)]
pub struct SearchHit {
    pub event_id: EventId,
    pub origin: Origin,
    pub timestamp_ms: i64,
    pub cursor: Cursor,
    /// (derived representation ordinal, matching OCR region) in source order.
    pub highlights: Vec<(usize, OcrSpan)>,
}

fn cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11ff | 0x3040..=0x30ff | 0x3130..=0x318f | 0x31f0..=0x31ff |
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa960..=0xa97f | 0xac00..=0xd7ff |
        0xf900..=0xfaff | 0xff66..=0xffdc | 0x1b000..=0x1b16f | 0x20000..=0x323af)
}

/// Split identifiers from adjacent CJK even when there is no whitespace.
pub(crate) fn runs(text: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut remaining = text;
    std::iter::from_fn(move || {
        let token = |c: char| c.is_alphanumeric() || c == '_';
        remaining = remaining.trim_start_matches(|c| !token(c));
        let asian = cjk(remaining.chars().next()?);
        let end = remaining
            .find(|c| !token(c) || cjk(c) != asian)
            .unwrap_or(remaining.len());
        let (run, rest) = remaining.split_at(end);
        remaining = rest;
        Some((asian, run))
    })
}

fn bigrams(run: &str, out: &mut String) {
    for (first, second) in run.chars().zip(run.chars().skip(1)) {
        out.extend([first, second, ' ']);
    }
}

pub(crate) struct Document {
    pub body: String,
    words: String,
    grams: String,
}

impl Document {
    pub fn new(event: &NewEvent<'_>) -> Self {
        let mut fields = Vec::new();
        for d in &event.derived {
            if !d.searchable_text.is_empty() {
                fields.push(d.searchable_text.as_str());
            }
            if let Some(plain) = d.plain_text.as_deref()
                && !plain.is_empty()
                && plain != d.searchable_text
            {
                fields.push(plain);
            }
            fields.extend(d.ocr.iter().map(|s| s.text.as_str()));
        }
        let body = fields.join("\n").replace('\0', " ").to_lowercase();
        let mut words = String::new();
        let mut grams = String::new();
        for (asian, run) in runs(&body) {
            if asian {
                // Unigrams also separate consecutive bigram phrases, so a
                // phrase can never match across words, fields or OCR spans.
                for c in run.chars() {
                    grams.extend([c, ' ']);
                }
                bigrams(run, &mut grams);
            } else {
                words.push_str(run);
                words.push(' ');
            }
        }
        Self { body, words, grams }
    }

    pub fn index(&self, db: &Connection, id: i64) -> rusqlite::Result<()> {
        db.prepare_cached("INSERT INTO terms(rowid,words,grams) VALUES (?,?,?)")?
            .execute(params![id, self.words, self.grams])?;
        db.prepare_cached("INSERT INTO substrings(rowid,body) VALUES (?,?)")?
            .execute(params![id, self.body])?;
        crate::semantic::index(db, id, &self.body)
    }
}

fn expression(terms: &[(bool, &str)]) -> String {
    let mut expr = String::new();
    for &(asian, run) in terms {
        if !expr.is_empty() {
            expr.push_str(" AND ");
        }
        if asian {
            expr.push_str("grams:\"");
            if run.chars().nth(1).is_none() {
                expr.push_str(run);
            } else {
                bigrams(run, &mut expr);
                expr.pop();
            }
            expr.push('"');
        } else {
            expr.push_str("words:\"");
            expr.push_str(run);
            expr.push_str("\"*");
        }
    }
    expr
}

impl History {
    /// Count the same visible events as an unfiltered browse, without loading payloads.
    pub fn count(&self) -> Result<u64> {
        // Keep both counts in one snapshot. SQLite can count a compact index
        // directly and use the partial expiry index for the second range.
        Ok(self
            .db
            .prepare_cached(
                "SELECT (SELECT count(*) FROM events) -
                        (SELECT count(*) FROM events WHERE expiry_ms <= unixepoch('subsec') * 1000)",
            )?
            .query_row([], |row| row.get(0))?)
    }

    /// Empty text browses history. Search never reads native bytes or images.
    pub fn search(&mut self, request: Search<'_>) -> Result<Vec<SearchHit>> {
        let mut hits = Vec::new();
        self.visit_search(request, |_, hit| {
            hits.push(hit);
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(hits)
    }

    /// Visit ranked hits one at a time. Stop when the consumer's page is full,
    /// before loading the remaining OCR matches. Resume with the last accepted
    /// hit's cursor, even if a later hit did not fit.
    pub fn visit_search(
        &mut self,
        request: Search<'_>,
        mut visit: impl FnMut(&Self, SearchHit) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        if !(1..=256).contains(&request.limit)
            || request.text.len() > 1024
            || request.text.contains('\0')
        {
            return Err(Error::Invalid(
                "expected 1..=256 hits and at most 1024 query bytes without NUL",
            ));
        }
        self.cancellable(request.cancel.clone(), |history| {
            query(&history.db, &request, &mut |hit| visit(history, hit))
        })
    }

    /// Share the interruption boundary between ranked and semantic queries.
    /// The closure only borrows the reader, so it cannot replace this handler.
    pub fn cancellable<T>(
        &mut self,
        cancel: Option<Arc<AtomicBool>>,
        read: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let Some(cancel) = cancel else {
            return read(self);
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        self.db
            .progress_handler(500, Some(move || cancel.load(Ordering::Relaxed)))?;
        let result = read(self);
        self.db.progress_handler(0, None::<fn() -> bool>)?;
        match result {
            Err(Error::Database(e))
                if e.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) =>
            {
                Err(Error::Cancelled)
            }
            other => other,
        }
    }
}

fn query(
    db: &Connection,
    request: &Search<'_>,
    visit: &mut dyn FnMut(SearchHit) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let text = match request.mode {
        SearchMode::Words => request.text.trim(),
        SearchMode::Substring => request.text,
    }
    .to_lowercase();
    let terms: Vec<_> = runs(&text).collect();
    let literal = request.mode == SearchMode::Substring || terms.is_empty();
    // Only fixed fragments enter SQL. MATCH receives either safe alphanumeric
    // runs or a quoted FTS string, never user-provided query syntax.
    let short_cjk = terms == [(true, text.as_str())] && text.chars().count() <= 2;
    let (source, filter, pattern) = if text.is_empty() {
        ("events", "1", None)
    } else if !literal || short_cjk {
        (
            "terms CROSS JOIN events ON event_id=terms.rowid",
            "terms MATCH ?2",
            Some(expression(&terms)),
        )
    } else if text.chars().count() >= 3 {
        (
            "substrings CROSS JOIN events ON event_id=substrings.rowid",
            "substrings MATCH ?2",
            Some(format!("\"{}\"", text.replace('"', "\"\""))),
        )
    } else {
        // Trigram tokenizers cannot answer one/two-character literals.
        // Short CJK has already taken the indexed path above.
        ("events", "instr(search_text, ?2)>0", Some(text.clone()))
    };
    // Apply the scope before LIMIT. A sparse category otherwise requires the
    // agent and UI to hydrate and send every intervening page.
    let mut join = "";
    let mut recency = "coalesce(last_used_ms,timestamp_ms)";
    let mut constraints = String::new();
    if request.folder_id.is_some() {
        constraints.push_str(" AND folder_id=?3");
    }
    if request.tag.is_some() {
        constraints.push_str(" AND event_id IN (SELECT event_id FROM tags WHERE name=?4)");
    }
    if request.favorites_only {
        constraints.push_str(" AND favorite");
    }
    match request.scope {
        SearchScope::All => (),
        SearchScope::Images | SearchScope::Text => {
            let images = crate::preview::IMAGE_IDS.as_str();
            // Small image collections can drive the lookup directly. For a
            // large library, seek in timeline order and stop at a full page
            // instead of sorting every screenshot on every scroll.
            let sparse = request.scope == SearchScope::Images
                && text.is_empty()
                && !db
                    .prepare_cached(&format!("SELECT EXISTS({images} LIMIT 1 OFFSET 2048)"))?
                    .query_row([], |row| row.get::<_, bool>(0))?;
            if sparse {
                constraints.push_str(&format!(" AND event_id IN ({images})"));
            } else {
                constraints.push_str(&crate::preview::image_filter(
                    request.scope == SearchScope::Images,
                ));
            }
        }
        SearchScope::Queue => {
            join = "JOIN paste_queue USING(event_id)";
            recency = "position";
        }
    }
    // Omit the constant quality key when browsing so SQLite can seek
    // directly into the timeline index without a temporary sort.
    let (order, seek) = if request.scope == SearchScope::Queue {
        ("recency ASC", "recency > ?7")
    } else if text.is_empty() {
        (
            "use_count DESC,recency DESC,event_id DESC",
            "(use_count,recency,event_id) < (?6,?7,?8)",
        )
    } else {
        (
            "quality DESC,use_count DESC,recency DESC,event_id DESC",
            "(quality,use_count,recency,event_id) < (?5,?6,?7,?8)",
        )
    };
    let cursor = request.after;
    let seek = if cursor.is_some() { seek } else { "1" };
    let sql = format!(
        "WITH ranked AS (
            SELECT event_id, origin, timestamp_ms, use_count,
                {recency} AS recency,
                CASE WHEN ?1='' THEN 0 WHEN search_text=?1 THEN 2
                     WHEN substr(search_text,1,length(?1))=?1 THEN 1 ELSE 0 END AS quality
            FROM {source} {join} WHERE {filter}{constraints}
                AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
        )
        SELECT event_id,origin,timestamp_ms,quality,use_count,recency FROM ranked
        WHERE {seek}
        ORDER BY {order} LIMIT ?9"
    );
    let mut statement = db.prepare_cached(&sql)?;
    let hits = statement.query_map(
        params![
            text,
            pattern,
            request.folder_id,
            request.tag,
            cursor.map(|c| c.quality),
            cursor.map(|c| c.uses),
            cursor.map(|c| c.recency),
            cursor.map(|c| c.id.0),
            request.limit
        ],
        |r| {
            let id = EventId(r.get(0)?);
            Ok(SearchHit {
                event_id: id,
                origin: Origin::read(r, 1)?,
                timestamp_ms: r.get(2)?,
                cursor: Cursor {
                    quality: r.get(3)?,
                    uses: r.get(4)?,
                    recency: r.get(5)?,
                    id,
                },
                highlights: Vec::new(),
            })
        },
    )?;
    for hit in hits {
        let mut hit = hit?;
        if request
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(Error::Cancelled);
        }
        if !text.is_empty() {
            hit.highlights = read_spans(db, hit.event_id, |span| {
                let lower = span.to_lowercase();
                if literal {
                    lower.contains(&text)
                } else {
                    terms.iter().any(|&(asian, run)| {
                        if asian {
                            lower.contains(run)
                        } else {
                            runs(&lower).any(|(_, word)| word.starts_with(run))
                        }
                    })
                }
            })?;
        }
        if visit(hit)?.is_break() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthContext, Authorization};

    #[test]
    fn live_count_does_not_scan_the_history_for_every_page() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
        let mut h = History::open(dir.path())?;
        let mut events = vec![NewEvent::new(1, Origin::Clipboard); 128];
        events[0].expiry_ms = Some(1);
        events[1].expiry_ms = Some(i64::MAX);
        for _ in 0..8 {
            h.insert_batch(&events)?;
        }
        // A full scan of 1,024 rows takes several thousand VM instructions.
        // The indexed count visits just the eight expired entries.
        h.db.progress_handler(1_000, Some(|| true))?;
        let count = h.count();
        h.db.progress_handler(0, None::<fn() -> bool>)?;
        assert_eq!(count?, 8 * 127);
        assert_eq!(h.prune(2, None)?, 8);
        assert_eq!(h.count()?, 8 * 127);
        Ok(())
    }

    #[test]
    fn sparse_library_filters_do_not_walk_unrelated_events() -> Result<()> {
        use crate::HistoryCollection::{Favorites, Images};
        let dir = crate::common::private_tempdir()?;
        let mut h = History::open(dir.path())?;
        let mut event = NewEvent::new(1, Origin::Clipboard);
        event.derived.push(crate::DerivedRepresentation {
            searchable_text: "Quick screenshot".into(),
            ..Default::default()
        });
        let events = vec![event; 128];
        for _ in 0..8 {
            h.insert_batch(&events)?;
        }
        h.set_favorite(EventId(1), true)?;
        let folder = h.create_folder(None, "Notes")?;
        h.file_in(EventId(1), Some(folder))?;
        h.set_tags(EventId(1), &["note"])?;
        let base = Search::new("");
        for request in [
            Search {
                scope: SearchScope::Images,
                ..base.clone()
            },
            Search {
                favorites_only: true,
                ..base.clone()
            },
            Search {
                folder_id: Some(folder),
                ..base.clone()
            },
            Search {
                tag: Some("note"),
                ..base.clone()
            },
        ] {
            h.db.progress_handler(1_000, Some(|| true))?;
            let hits = h.search(request.clone());
            h.db.progress_handler(0, None::<fn() -> bool>)?;
            assert_eq!(
                hits?.len(),
                usize::from(request.scope != SearchScope::Images)
            );
        }
        for (collection, expected) in [(Images, 0), (Favorites, 1)] {
            h.db.progress_handler(1_000, Some(|| true))?;
            let hits = h.semantic_search_in(collection, "fast snapshot", 10);
            h.db.progress_handler(0, None::<fn() -> bool>)?;
            assert_eq!(hits?.len(), expected);
        }
        Ok(())
    }

    #[test]
    fn cancels_during_sql_and_unregisters_progress_callback() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
        let mut h = History::open(dir.path())?;
        h.insert_batch(&vec![NewEvent::new(0, Origin::Pin); 128])?;
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        // No event contains this short literal. No row reaches the consumer,
        // so only the SQL progress callback can interrupt this scan.
        h.db.authorizer(Some(move |_: AuthContext<'_>| {
            flag.store(true, Ordering::Relaxed);
            Authorization::Allow
        }))?;
        let request = Search {
            mode: SearchMode::Substring,
            cancel: Some(cancel),
            ..Search::new("q")
        };
        assert!(matches!(h.search(request), Err(Error::Cancelled)));
        h.db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        assert_eq!(h.search(Search::new(""))?.len(), 50);
        Ok(())
    }
}
