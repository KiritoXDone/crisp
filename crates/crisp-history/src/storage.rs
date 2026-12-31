use rusqlite::{Connection, OptionalExtension, params};

use crate::search::Document;
use crate::{
    DerivedRepresentation, Error, EventId, Hash, History, HistoryEvent, NativeRepresentation,
    NewEvent, OcrSpan, Origin, Payload, PrivacyPolicy, Result, SourceApp,
};

struct Staged {
    native: Vec<Option<Hash>>,
    thumbnails: Vec<Option<Hash>>,
    document: Document,
}

impl History {
    pub fn insert(&mut self, event: &NewEvent<'_>) -> Result<EventId> {
        Ok(self.insert_batch(std::slice::from_ref(event))?[0])
    }

    /// Import a small batch atomically. Validate the *whole* batch before any
    /// file I/O, then publish blobs before taking the SQLite write transaction.
    pub fn insert_batch(&mut self, events: &[NewEvent<'_>]) -> Result<Vec<EventId>> {
        if events.len() > 128 {
            return Err(Error::Invalid("at most 128 events per transaction"));
        }
        for event in events {
            if !event.privacy_policy.allow_history {
                return Err(Error::Excluded);
            }
            for native in &event.native {
                let name = native.format_name.trim();
                if name.is_empty()
                    || name.contains('\0')
                    || name.bytes().all(|b| b.is_ascii_digit())
                    || name
                        .strip_prefix("0x")
                        .or_else(|| name.strip_prefix("0X"))
                        .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err(Error::Invalid("expected a registered format name"));
                }
            }
            for span in event.derived.iter().flat_map(|d| &d.ocr) {
                if !(span.x >= 0.
                    && span.y >= 0.
                    && span.w > 0.
                    && span.h > 0.
                    && span.x + span.w <= 1.
                    && span.y + span.h <= 1.
                    && (0.0..=1.0).contains(&span.confidence))
                {
                    return Err(Error::Invalid("invalid normalized OCR span"));
                }
            }
        }
        let mut staged = Vec::with_capacity(events.len());
        for event in events {
            let native = event
                .native
                .iter()
                .map(|n| {
                    (n.payload.len() >= self.blob_threshold)
                        .then(|| self.blobs.publish(n.payload))
                        .transpose()
                })
                .collect::<Result<_>>()?;
            let thumbnails = event
                .derived
                .iter()
                .map(|d| {
                    d.thumbnail
                        .map(|bytes| self.thumbnails.publish(bytes))
                        .transpose()
                })
                .collect::<Result<_>>()?;
            staged.push(Staged {
                native,
                thumbnails,
                document: Document::new(event),
            });
        }
        self.write(|db| {
            let tx = db.transaction()?;
            let mut ids = Vec::with_capacity(events.len());
            for (event, files) in events.iter().zip(staged) {
                ids.push(insert_event(&tx, event, files)?);
            }
            tx.commit()?;
            Ok(ids)
        })
    }

    /// Zero-based capture order is independent of search ranking and paste frequency.
    pub fn capture_at(&self, offset: u16) -> Result<Option<EventId>> {
        Ok(self.capture_ids(offset, 1)?.pop())
    }

    /// Use the same eligibility and ordering for recent thumbnails and the editor.
    pub fn capture_ids(&self, offset: u16, limit: u16) -> Result<Vec<EventId>> {
        if limit > 256 {
            return Err(Error::Invalid("at most 256 recent captures"));
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT event_id FROM events e
             WHERE origin = 'capture'
               AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
               AND EXISTS (SELECT 1 FROM native n WHERE n.event_id = e.event_id
                           AND n.format_name IN ('public.png', 'image/png', 'PNG'))
             ORDER BY timestamp_ms DESC, event_id DESC LIMIT ?2 OFFSET ?1",
            )?
            .query_map([offset, limit], |r| r.get(0).map(EventId))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Recheck a derived capture's source at commit time, even if the editor
    /// has been open for a while. No window title, image or OCR is needed.
    pub fn source_policy(&self, id: EventId) -> Result<Option<(SourceApp, PrivacyPolicy)>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT bundle_id,exe,allow_history,allow_sync FROM events
                 WHERE event_id=?1 AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)",
            )?
            .query_row([id.0], |row| {
                Ok((
                    SourceApp {
                        bundle_id: row.get(0)?,
                        exe: row.get(1)?,
                        title: None,
                    },
                    PrivacyPolicy {
                        allow_history: row.get(2)?,
                        allow_sync: row.get(3)?,
                    },
                ))
            })
            .optional()?)
    }

    pub fn get(&self, id: EventId) -> Result<Option<HistoryEvent>> {
        let Some(mut event) = self
            .db
            .prepare_cached(
                "SELECT timestamp_ms, origin, bundle_id, exe, title, allow_history, allow_sync,
                    expiry_ms, provenance_parent_id, favorite, pinned, use_count, last_used_ms,
                    folder_id, shortcut FROM events LEFT JOIN snippets USING(event_id)
             WHERE event_id=?1 AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)",
            )?
            .query_row([id.0], |r| {
                Ok(HistoryEvent {
                    event_id: id,
                    timestamp_ms: r.get(0)?,
                    origin: Origin::read(r, 1)?,
                    source_app: SourceApp {
                        bundle_id: r.get(2)?,
                        exe: r.get(3)?,
                        title: r.get(4)?,
                    },
                    privacy_policy: PrivacyPolicy {
                        allow_history: r.get(5)?,
                        allow_sync: r.get(6)?,
                    },
                    expiry_ms: r.get(7)?,
                    provenance_parent_id: r.get::<_, Option<u64>>(8)?.map(EventId),
                    favorite: r.get(9)?,
                    pinned: r.get(10)?,
                    use_count: r.get(11)?,
                    last_used_ms: r.get(12)?,
                    folder_id: r.get(13)?,
                    snippet: r.get(14)?,
                    tags: Vec::new(),
                    native: Vec::new(),
                    derived: Vec::new(),
                })
            })
            .optional()?
        else {
            return Ok(None);
        };
        event.tags = self
            .db
            .prepare_cached("SELECT name FROM tags WHERE event_id=?1 ORDER BY name")?
            .query_map([id.0], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        event.native = self
            .db
            .prepare_cached(
                "SELECT platform,format_name,item_order,transfer_semantics,
                    inline_bytes,blob_hash,byte_len
             FROM native WHERE event_id=?1 ORDER BY item_order,ordinal",
            )?
            .query_map([id.0], |r| {
                Ok(NativeRepresentation {
                    platform: r.get(0)?,
                    format_name: r.get(1)?,
                    item_order: r.get(2)?,
                    transfer_semantics: r.get(3)?,
                    payload: match r.get::<_, Option<[u8; 32]>>(5)? {
                        Some(hash) => Payload::Blob {
                            hash: Hash::from_bytes(hash),
                            byte_len: r.get(6)?,
                        },
                        None => Payload::Inline(r.get(4)?),
                    },
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        event.derived = self
            .db
            .prepare_cached(
                "SELECT searchable_text,plain_text,html_preview,thumbnail_hash
             FROM derived WHERE event_id=?1 ORDER BY ordinal",
            )?
            .query_map([id.0], |r| {
                Ok(DerivedRepresentation {
                    searchable_text: r.get(0)?,
                    plain_text: r.get(1)?,
                    html_preview: r.get(2)?,
                    thumbnail: r.get::<_, Option<[u8; 32]>>(3)?.map(Hash::from_bytes),
                    ocr: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (ordinal, span) in read_spans(&self.db, id, |_| true)? {
            let derived = event
                .derived
                .get_mut(ordinal)
                .ok_or(Error::Invalid("missing derived representation"))?;
            derived.ocr.push(span);
        }
        Ok(Some(event))
    }

    /// Deletes metadata atomically. Schedule [Self::gc_orphans] after a batch
    /// of deletions to recover disk space without scanning on every delete.
    pub fn delete(&mut self, id: EventId) -> Result<bool> {
        Ok(self.execute("DELETE FROM events WHERE event_id=?1", [id.0])? != 0)
    }

    /// Explicit expiry overrides favorites, pins and snippets. These are
    /// protected from optional age-based retention. Both cutoffs are epoch ms.
    pub fn prune(&mut self, now_ms: i64, retain_since_ms: Option<i64>) -> Result<usize> {
        let mut total = 0;
        for (predicate, cutoff) in [
            ("expiry_ms <= ?1", Some(now_ms)),
            (
                "timestamp_ms < ?1 AND NOT favorite AND NOT pinned
              AND NOT EXISTS(SELECT 1 FROM snippets s WHERE s.event_id=events.event_id)",
                retain_since_ms,
            ),
        ] {
            let Some(cutoff) = cutoff else { continue };
            let sql = format!(
                "DELETE FROM events WHERE event_id IN
                 (SELECT event_id FROM events WHERE {predicate} LIMIT 128)"
            );
            loop {
                let count = self.write(|db| Ok(db.prepare_cached(&sql)?.execute([cutoff])?))?;
                total += count;
                if count < 128 {
                    break;
                }
            }
        }
        self.gc_orphans()?;
        Ok(total)
    }
}

fn insert_event(db: &Connection, event: &NewEvent<'_>, staged: Staged) -> Result<EventId> {
    let app = &event.source_app;
    let id = db
        .prepare_cached(
            "INSERT INTO events(timestamp_ms,origin,bundle_id,exe,title,allow_history,allow_sync,
         expiry_ms,provenance_parent_id,search_text) VALUES (?,?,?,?,?,?,?,?,?,?)",
        )?
        .insert(params![
            event.timestamp_ms,
            event.origin.name(),
            app.bundle_id,
            app.exe,
            app.title,
            event.privacy_policy.allow_history,
            event.privacy_policy.allow_sync,
            event.expiry_ms,
            event.provenance_parent_id.map(|id| id.0),
            staged.document.body,
        ])?;
    for (ordinal, (n, hash)) in event.native.iter().zip(staged.native).enumerate() {
        db.prepare_cached(
            "INSERT INTO native(event_id,ordinal,platform,format_name,item_order,
             transfer_semantics,inline_bytes,blob_hash,byte_len) VALUES (?,?,?,?,?,?,?,?,?)",
        )?
        .execute(params![
            id,
            ordinal,
            n.platform,
            n.format_name,
            n.item_order,
            n.transfer_semantics,
            hash.is_none().then_some(n.payload),
            hash.as_ref().map(Hash::as_bytes),
            n.payload.len(),
        ])?;
    }
    crate::preview::insert(db, id, event, staged.thumbnails.iter().flatten().next())?;
    for (ordinal, (d, hash)) in event.derived.iter().zip(staged.thumbnails).enumerate() {
        db.prepare_cached(
            "INSERT INTO derived(event_id,ordinal,searchable_text,plain_text,
             html_preview,thumbnail_hash) VALUES (?,?,?,?,?,?)",
        )?
        .execute(params![
            id,
            ordinal,
            d.searchable_text,
            d.plain_text,
            d.html_preview,
            hash.as_ref().map(Hash::as_bytes),
        ])?;
        for (index, span) in d.ocr.iter().enumerate() {
            db.prepare_cached(
                "INSERT INTO ocr(event_id,derived_ordinal,ordinal,text,x,y,w,h,confidence)
                 VALUES (?,?,?,?,?,?,?,?,?)",
            )?
            .execute(params![
                id,
                ordinal,
                index,
                span.text,
                span.x,
                span.y,
                span.w,
                span.h,
                span.confidence
            ])?;
        }
    }
    staged.document.index(db, id)?;
    Ok(EventId(id as u64))
}

pub(crate) fn read_spans(
    db: &Connection,
    id: EventId,
    keep: impl Fn(&str) -> bool,
) -> rusqlite::Result<Vec<(usize, OcrSpan)>> {
    let mut statement = db.prepare_cached(
        "SELECT derived_ordinal,text,x,y,w,h,confidence FROM ocr
         WHERE event_id=?1 ORDER BY derived_ordinal,ordinal",
    )?;
    let mut rows = statement.query([id.0])?;
    let mut spans = Vec::new();
    while let Some(r) = rows.next()? {
        let text = r.get_ref(1)?.as_str()?;
        if !keep(text) {
            continue;
        }
        spans.push((
            r.get(0)?,
            OcrSpan {
                text: text.to_owned(),
                x: r.get(2)?,
                y: r.get(3)?,
                w: r.get(4)?,
                h: r.get(5)?,
                confidence: r.get(6)?,
            },
        ));
    }
    Ok(spans)
}
