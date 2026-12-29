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

#[derive(Clone, Debug)]
pub struct Search<'a> {
    pub text: &'a str,
    pub mode: SearchMode,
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
        Ok(self.db.query_row(
            "SELECT count(*) FROM events WHERE expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000",
            [], |row| row.get(0),
        )?)
    }

    /// Empty text browses history. Search never reads native bytes or images.
    pub fn search(&mut self, request: Search<'_>) -> Result<Vec<SearchHit>> {
        if !(1..=256).contains(&request.limit)
            || request.text.len() > 1024
            || request.text.contains('\0')
        {
            return Err(Error::Invalid(
                "expected 1..=256 hits and at most 1024 query bytes without NUL",
            ));
        }
        let Some(cancel) = request.cancel.clone() else {
            return query(&self.db, &request);
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        self.db
            .progress_handler(500, Some(move || cancel.load(Ordering::Relaxed)))?;
        let result = query(&self.db, &request);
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

fn query(db: &Connection, request: &Search<'_>) -> Result<Vec<SearchHit>> {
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
    // Omit the constant quality key when browsing so SQLite can seek
    // directly into the timeline index without a temporary sort.
    let (order, seek) = if text.is_empty() {
        ("", "(use_count,recency,event_id) < (?7,?8,?9)")
    } else {
        (
            "quality DESC,",
            "(quality,use_count,recency,event_id) < (?6,?7,?8,?9)",
        )
    };
    let cursor = request.after;
    let seek = if cursor.is_some() { seek } else { "1" };
    let sql = format!(
        "WITH ranked AS (
            SELECT event_id, origin, timestamp_ms, use_count,
                coalesce(last_used_ms,timestamp_ms) AS recency,
                CASE WHEN ?1='' THEN 0 WHEN search_text=?1 THEN 2
                     WHEN substr(search_text,1,length(?1))=?1 THEN 1 ELSE 0 END AS quality
            FROM {source} WHERE {filter}
                AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
                AND (?3 IS NULL OR folder_id=?3) AND (NOT ?4 OR favorite)
                AND (?5 IS NULL OR EXISTS(SELECT 1 FROM tags
                     WHERE tags.event_id=events.event_id AND name=?5))
        )
        SELECT event_id,origin,timestamp_ms,quality,use_count,recency FROM ranked
        WHERE {seek}
        ORDER BY {order} use_count DESC,recency DESC,event_id DESC LIMIT ?10"
    );
    let mut hits = db
        .prepare_cached(&sql)?
        .query_map(
            params![
                text,
                pattern,
                request.folder_id,
                request.favorites_only,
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
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !text.is_empty() {
        for hit in &mut hits {
            if request
                .cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                return Err(Error::Cancelled);
            }
            hit.highlights = read_spans(db, hit.event_id)?
                .into_iter()
                .filter(|(_, span)| {
                    let lower = span.text.to_lowercase();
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
                })
                .collect();
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthContext, Authorization};

    #[test]
    fn cancels_during_sql_and_unregisters_progress_callback() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
        let mut h = History::open(dir.path())?;
        h.insert_batch(&vec![NewEvent::new(0, Origin::Pin); 128])?;
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        // Flip only once the statement is being prepared. An empty query
        // skips highlight hydration, so only the SQL callback can stop it.
        h.db.authorizer(Some(move |_: AuthContext<'_>| {
            flag.store(true, Ordering::Relaxed);
            Authorization::Allow
        }))?;
        let request = Search {
            cancel: Some(cancel),
            ..Search::new("")
        };
        assert!(matches!(h.search(request), Err(Error::Cancelled)));
        assert_eq!(h.search(Search::new(""))?.len(), 50);
        Ok(())
    }
}
