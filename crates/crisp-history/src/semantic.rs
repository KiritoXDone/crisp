//! Bounded, lexical similarity search. Each event has a sparse sketch of
//! 64 weighted features in a 24-bit hash space. FTS5 supplies compressed
//! posting lists. Compute TF-IDF cosine on the local candidate corpus so
//! inserts/deletes never require rewriting the weights of older events.

use std::{collections::HashMap, fmt::Write};

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, EventId, History, HistoryCollection, Result, search::runs};

const SLOTS: usize = 64;
const PROBES: usize = 32;
const POSTINGS: usize = 320;
const CANDIDATES: usize = 512;
type Sketch = [u8; SLOTS * 4];

// Group common clipboard vocabulary without discarding surface trigrams.
fn concept(word: &str) -> &str {
    match word {
        "screenshot" | "snapshot" | "screencap" | "capture" | "截屏" | "截图" => "capture",
        "picture" | "photo" | "image" | "图片" | "图像" | "照片" => "image",
        "find" | "search" | "lookup" | "查询" | "搜索" | "查找" => "search",
        "fast" | "quick" | "rapid" | "快速" | "迅速" => "fast",
        "remove" | "delete" | "删除" | "移除" => "delete",
        "copy" | "duplicate" | "复制" | "拷贝" => "copy",
        "bill" | "invoice" | "发票" => "invoice",
        "meet" | "meeting" | "conference" | "会议" => "meeting",
        _ => word,
    }
}

fn stem(word: &str) -> &str {
    if word.len() > 4 && word.is_ascii() {
        for suffix in ["ing", "ed", "s"] {
            if let Some(base) = word.strip_suffix(suffix)
                && base.len() >= 3
                && !base.ends_with('s')
            {
                return base;
            }
        }
    }
    word
}

fn sketch(text: &str) -> Sketch {
    let mut counts = HashMap::new();
    let mut add = |token: &str, weight: u8| {
        let [a, b, c, ..] = *blake3::hash(token.as_bytes()).as_bytes();
        let feature = u32::from_le_bytes([a, b, c, 0]);
        let (tf, importance) = counts.entry(feature).or_insert((0u16, 0u8));
        *tf = tf.saturating_add(1);
        *importance = (*importance).max(weight);
    };
    let text = text.chars().take(4096).collect::<String>().to_lowercase();
    for (asian, run) in runs(&text) {
        if !asian {
            add(concept(stem(run)), 6);
        }
        // Slice on scalar boundaries, including overlapping CJK pairs.
        let mut prev = None;
        let mut before = None;
        for (offset, c) in run.char_indices() {
            let end = offset + c.len_utf8();
            if asian {
                add(&run[offset..end], 2);
                if let Some(start) = prev {
                    add(concept(&run[start..end]), 6);
                }
            }
            if let Some(start) = before {
                add(&run[start..end], 3);
            }
            before = prev;
            prev = Some(offset);
        }
    }
    let mut weighted: Vec<_> = counts
        .into_iter()
        .map(|(feature, (tf, importance))| {
            let weight = (importance as f32 * (1.0 + (tf as f32).ln()) * 3.0).round() as u8;
            ((weight as u32) << 24) | feature
        })
        .collect();
    weighted.sort_unstable_by(|a, b| b.cmp(a));
    let mut result = [0; SLOTS * 4];
    for (slot, value) in result.as_chunks_mut::<4>().0.iter_mut().zip(weighted) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    result
}

fn features(vector: &Sketch) -> impl Iterator<Item = (u32, f32)> + '_ {
    vector
        .as_chunks::<4>()
        .0
        .iter()
        .take_while(|slot| slot[3] != 0)
        .map(|&[a, b, c, tf]| (u32::from_le_bytes([a, b, c, 0]), tf as f32))
}

pub(crate) fn index(db: &Connection, id: i64, body: &str) -> rusqlite::Result<()> {
    let vector = sketch(body);
    let mut terms = String::with_capacity(SLOTS * 8);
    for (feature, _) in features(&vector) {
        write!(terms, "f{feature:x} ").unwrap();
    }
    if !terms.is_empty() {
        db.prepare_cached("INSERT INTO semantic_vectors(event_id,sketch) VALUES (?,?)")?
            .execute(params![id, vector])?;
        db.prepare_cached("INSERT INTO semantic_terms(rowid,features) VALUES (?,?)")?
            .execute(params![id, terms])?;
    }
    Ok(())
}

pub(crate) fn backfill(db: &Connection) -> rusqlite::Result<()> {
    let mut stmt = db.prepare("SELECT event_id,substr(search_text,1,4096) FROM events")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        index(db, row.get(0)?, row.get_ref(1)?.as_str()?)?;
    }
    Ok(())
}

impl History {
    /// Approximate, local matching over derived text, plain text and OCR.
    /// Rerank at most 512 candidates, favoring newer IDs on equal scores.
    pub fn semantic_search(&self, text: &str, limit: usize) -> Result<Vec<(EventId, f32)>> {
        self.semantic_search_in(HistoryCollection::All, text, limit)
    }

    /// Restrict each posting list before capping it. Otherwise a popular
    /// word can exhaust the candidate budget with unrelated categories.
    pub fn semantic_search_in(
        &self,
        collection: HistoryCollection,
        text: &str,
        limit: usize,
    ) -> Result<Vec<(EventId, f32)>> {
        if !(1..=256).contains(&limit) || text.len() > 1024 || text.contains('\0') {
            return Err(Error::Invalid(
                "expected 1..=256 hits and at most 1024 query bytes without NUL",
            ));
        }
        let query = sketch(text);
        let probes: Vec<_> = features(&query).take(PROBES).collect();
        if probes.is_empty() {
            return Ok(Vec::new());
        }
        let candidates = self.semantic_candidates(collection, &probes)?;
        let mut vectors = Vec::new();
        let mut df = HashMap::new();
        let mut read = self.db.prepare_cached(
            "SELECT sketch FROM semantic_vectors JOIN events USING(event_id)
             WHERE event_id=?1 AND (expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000)",
        )?;
        for id in candidates {
            if let Some(vector) = read
                .query_row([id.0], |r| r.get::<_, Sketch>(0))
                .optional()?
            {
                // A small collection can include events that would never
                // occur in the posting lists. Keep them out of IDF as well.
                if !features(&vector).any(|(f, _)| probes.iter().any(|&(p, _)| f == p)) {
                    continue;
                }
                for (feature, _) in features(&vector) {
                    *df.entry(feature).or_insert(0u32) += 1;
                }
                vectors.push((id, vector));
            }
        }
        let docs = vectors.len() as f32 + 1.;
        let idf = |feature| 1. + (docs / (1. + df.get(&feature).copied().unwrap_or(0) as f32)).ln();
        let q: HashMap<_, _> = features(&query).map(|(f, tf)| (f, tf * idf(f))).collect();
        let q_norm = features(&query)
            .map(|(f, _)| q[&f].powi(2))
            .sum::<f32>()
            .sqrt();
        let mut hits = Vec::new();
        for (id, vector) in vectors {
            let mut dot = 0.;
            let mut norm = 0.;
            for (feature, tf) in features(&vector) {
                let v = tf * idf(feature);
                dot += v * q.get(&feature).copied().unwrap_or_default();
                norm += v * v;
            }
            if dot > 0. {
                hits.push((id, (dot / (q_norm * norm.sqrt())).min(1.)));
            }
        }
        hits.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
        hits.truncate(limit);
        Ok(hits)
    }

    fn semantic_candidates(
        &self,
        collection: HistoryCollection,
        probes: &[(u32, f32)],
    ) -> Result<Vec<EventId>> {
        // When the whole collection fits in a single posting list, reading
        // its IDs from the covering index avoids scanning one global list
        // per feature. The vector lookup still excludes expired events.
        let small = match collection {
            HistoryCollection::Images => Some(format!(
                "SELECT DISTINCT event_id FROM ({}) LIMIT ?1",
                *crate::preview::IMAGE_IDS
            )),
            HistoryCollection::Favorites => Some(
                "SELECT event_id FROM events INDEXED BY favorite_events WHERE favorite LIMIT ?1"
                    .into(),
            ),
            HistoryCollection::All | HistoryCollection::Text => None,
        };
        if let Some(sql) = small {
            let ids = self
                .db
                .prepare_cached(&sql)?
                .query_map([POSTINGS + 1], |r| Ok(EventId(r.get(0)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if ids.len() <= POSTINGS {
                return Ok(ids);
            }
        }
        let filter = match collection {
            HistoryCollection::All => String::new(),
            HistoryCollection::Favorites => " AND events.favorite".to_owned(),
            HistoryCollection::Images | HistoryCollection::Text => {
                crate::preview::image_filter(collection == HistoryCollection::Images)
            }
        };
        let mut postings = self.db.prepare_cached(&format!(
            "SELECT semantic_terms.rowid FROM semantic_terms
             JOIN events ON events.event_id = semantic_terms.rowid
             WHERE semantic_terms MATCH ?1{filter}
               AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
             ORDER BY semantic_terms.rowid DESC LIMIT ?2"
        ))?;
        let mut overlap = HashMap::new();
        for &(feature, weight) in probes {
            let ids = postings.query_map(params![format!("f{feature:x}"), POSTINGS], |r| {
                r.get::<_, u64>(0)
            })?;
            for id in ids {
                *overlap.entry(EventId(id?)).or_insert(0u32) += weight as u32;
            }
        }
        let mut candidates: Vec<_> = overlap.into_iter().map(|(id, w)| (w, id)).collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a));
        Ok(candidates
            .into_iter()
            .take(CANDIDATES)
            .map(|(_, id)| id)
            .collect())
    }
}
