//! List rows never need a native payload, an HTML document or all OCR boxes.
use crate::{EventId, Hash, History, NewEvent, Origin, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::LazyLock;

// CASE compares the name once without a temporary SQLite index per query.
pub(crate) const IMAGE_FORMAT: &str = "(CASE format_name
    WHEN 'public.png' THEN 1 WHEN 'public.tiff' THEN 1 WHEN 'public.jpeg' THEN 1
    WHEN 'PNG' THEN 1 WHEN 'CF_DIB' THEN 1 WHEN 'CF_DIBV5' THEN 1
    ELSE format_name GLOB 'image/*' END)";

pub(crate) static IMAGE_IDS: LazyLock<String> = LazyLock::new(|| {
    format!("SELECT n.event_id FROM native AS n INDEXED BY native_images WHERE {IMAGE_FORMAT}")
});

pub(crate) fn image_filter(images: bool) -> String {
    let negate = if images { "" } else { "NOT " };
    format!(
        " AND {negate}EXISTS ({} AND n.event_id=events.event_id)",
        *IMAGE_IDS
    )
}

static FORMATS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT format_name, {IMAGE_FORMAT} FROM native INDEXED BY native_formats
         WHERE event_id=?1 ORDER BY item_order,ordinal"
    )
});

fn prefix(text: &str, chars: usize) -> &str {
    match text.char_indices().nth(chars) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

// Use the insertion inputs directly. Reading derived back through its
// WITHOUT ROWID key can materialize the whole HTML document in SQLite.
pub(crate) fn insert(
    db: &Connection,
    id: i64,
    event: &NewEvent<'_>,
    thumbnail: Option<&Hash>,
) -> rusqlite::Result<()> {
    let text = event
        .derived
        .iter()
        .flat_map(|item| {
            std::iter::once(item.searchable_text.as_str())
                .chain(item.plain_text.as_deref())
                .chain(item.ocr.iter().map(|span| span.text.as_str()))
        })
        .find(|text| !text.is_empty())
        .unwrap_or_default();
    db.prepare_cached(
        "INSERT INTO event_previews(event_id,preview_text,thumbnail_hash) VALUES (?,?,?)",
    )?
    .execute(params![
        id,
        prefix(text, History::PREVIEW_CHARS),
        thumbnail.map(Hash::as_bytes)
    ])?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct EventPreview {
    pub event_id: EventId,
    pub timestamp_ms: i64,
    pub origin: Origin,
    pub source_app: Option<String>,
    pub favorite: bool,
    pub pinned: bool,
    pub use_count: u64,
    pub text: String,
    pub thumbnail: Option<Hash>,
    pub format_names: Vec<String>,
    pub has_image: bool,
}

impl History {
    /// Maximum Unicode scalar count for list text (at most 2048 UTF-8 bytes).
    pub const PREVIEW_CHARS: usize = 512;

    /// Return just the live row shown in a list. The text limit is clamped to
    /// [Self::PREVIEW_CHARS]. Copy and edit operations still use [Self::get].
    pub fn preview(
        &self,
        id: EventId,
        text_chars: usize,
        max_formats: usize,
    ) -> Result<Option<EventPreview>> {
        let text_chars = text_chars.min(Self::PREVIEW_CHARS);
        let Some((mut preview, cached)) = self
            .db
            .prepare_cached(
                "SELECT timestamp_ms, origin, coalesce(bundle_id,exe), favorite, pinned, use_count,
                        preview_text, thumbnail_hash
                 FROM events LEFT JOIN event_previews USING(event_id)
                 WHERE event_id=?1
                   AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)",
            )?
            .query_row([id.0], |row| {
                let text = row.get_ref(6)?.as_str_or_null()?;
                let preview = EventPreview {
                    event_id: id,
                    timestamp_ms: row.get(0)?,
                    origin: Origin::read(row, 1)?,
                    source_app: row.get(2)?,
                    favorite: row.get(3)?,
                    pinned: row.get(4)?,
                    use_count: row.get(5)?,
                    thumbnail: row.get::<_, Option<[u8; 32]>>(7)?.map(Hash::from_bytes),
                    text: prefix(text.unwrap_or_default(), text_chars).to_owned(),
                    format_names: Vec::new(),
                    has_image: false,
                };
                Ok((preview, text.is_some()))
            })
            .optional()?
        else {
            return Ok(None);
        };
        if !cached {
            self.legacy_preview(&mut preview, text_chars)?;
        }

        let mut formats = self.db.prepare_cached(&FORMATS)?;
        let mut rows = formats.query([id.0])?;
        while let Some(row) = rows.next()? {
            preview.has_image |= row.get::<_, bool>(1)?;
            if preview.format_names.len() < max_formats {
                preview.format_names.push(row.get(0)?);
            }
            if preview.has_image && preview.format_names.len() == max_formats {
                break;
            }
        }
        Ok(Some(preview))
    }

    // Older v2 writers have no preview row. Preserve per-item precedence and
    // embedded NULs without a full-history rewrite when opening the database.
    fn legacy_preview(&self, preview: &mut EventPreview, text_chars: usize) -> Result<()> {
        let mut stmt = self.db.prepare_cached(
            "SELECT coalesce(nullif(searchable_text,''), nullif(plain_text,''),
                (SELECT text FROM ocr WHERE event_id=?1 AND derived_ordinal=d.ordinal
                 AND text<>'' ORDER BY ordinal LIMIT 1), ''), thumbnail_hash
             FROM derived d WHERE event_id=?1 ORDER BY ordinal",
        )?;
        let mut rows = stmt.query([preview.event_id.0])?;
        while let Some(row) = rows.next()? {
            if preview.text.is_empty() && text_chars > 0 {
                let text = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
                preview.text = prefix(text, text_chars).to_owned();
            }
            if preview.thumbnail.is_none() {
                preview.thumbnail = row.get::<_, Option<[u8; 32]>>(1)?.map(Hash::from_bytes);
            }
            if preview.thumbnail.is_some() && (text_chars == 0 || !preview.text.is_empty()) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DerivedRepresentation, NativeRepresentation, OcrSpan, common};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    #[test]
    fn preview_skips_payloads_and_respects_item_order_and_limits() -> Result<()> {
        let dir = common::private_tempdir()?;
        let mut history = History::open(dir.path())?;
        let mut event = NewEvent::new(100, Origin::Clipboard);
        event.source_app.bundle_id = Some("org.example".into());
        event.source_app.exe = Some("Example".into());
        for (order, name) in [(2, "image/png"), (0, "text/plain"), (0, "text/html")] {
            event.native.push(NativeRepresentation {
                platform: "X11".into(),
                format_name: name.into(),
                item_order: order,
                transfer_semantics: "Immediate".into(),
                payload: b"inline",
            });
        }
        let span = |text: &str| OcrSpan {
            text: text.into(),
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
            confidence: 1.,
        };
        event.derived.push(DerivedRepresentation::default());
        event.derived.push(DerivedRepresentation {
            ocr: vec![span(""), span("图\0📷 tail"), span("other")],
            ..Default::default()
        });
        event.derived.push(DerivedRepresentation {
            searchable_text: "later".into(),
            html_preview: Some("x".repeat(1024 * 1024)),
            thumbnail: Some(b"thumb"),
            ..Default::default()
        });
        let id = history.insert(&event)?;
        history.set_favorite(id, true)?;
        history.record_use(id, 200)?;

        // The format index must cover every column. Reading the primary key
        // can materialize inline bytes even when SQL never names the column.
        let plan: String =
            history
                .db
                .query_row(&format!("EXPLAIN QUERY PLAN {}", *FORMATS), [id.0], |r| {
                    r.get(3)
                })?;
        assert!(plan.contains("COVERING INDEX native_formats"), "{plan}");
        history
            .db
            .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                AuthAction::Read {
                    table_name: "native",
                    column_name: "inline_bytes" | "blob_hash",
                }
                | AuthAction::Read {
                    table_name: "derived" | "ocr",
                    ..
                } => Authorization::Deny,
                _ => Authorization::Allow,
            }))?;
        let expected = Some(EventPreview {
            event_id: id,
            timestamp_ms: 100,
            origin: Origin::Clipboard,
            source_app: Some("org.example".into()),
            favorite: true,
            pinned: false,
            use_count: 1,
            text: "图\0📷".into(),
            thumbnail: Some(blake3::hash(b"thumb")),
            format_names: vec!["text/plain".into(), "text/html".into()],
            has_image: true,
        });
        assert_eq!(history.preview(id, 3, 2)?, expected);
        drop(history);

        // Reopen the same data as a v2 database predating both projections.
        Connection::open(dir.path().join("history.sqlite3"))?
            .execute_batch("DROP TABLE event_previews; DROP INDEX native_formats;")?;
        let history = History::open(dir.path())?;
        assert_eq!(history.preview(id, 3, 2)?, expected);
        assert_eq!(
            history
                .db
                .query_row("SELECT count(*) FROM event_previews", [], |r| r
                    .get::<_, u64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn preview_is_atomic_with_the_event_and_empty_text_is_cached() -> Result<()> {
        let dir = common::private_tempdir()?;
        let mut history = History::open(dir.path())?;
        let event = NewEvent::new(1, Origin::Pin);
        history.db.execute_batch(
            "CREATE TEMP TRIGGER reject_preview BEFORE INSERT ON event_previews
             BEGIN SELECT raise(ABORT, 'failed preview'); END;",
        )?;
        assert!(history.insert(&event).is_err());
        assert_eq!(history.count()?, 0);
        history.db.execute_batch("DROP TRIGGER reject_preview;")?;
        let id = history.insert(&event)?;
        assert_eq!(history.preview(id, 1, 1)?.unwrap().text, "");
        let cached = |h: &History| {
            h.db.query_row(
                "SELECT count(*) FROM event_previews WHERE preview_text=''",
                [],
                |r| r.get::<_, u64>(0),
            )
        };
        assert_eq!(cached(&history)?, 1);
        history.delete(id)?;
        assert_eq!(cached(&history)?, 0);
        Ok(())
    }

    #[test]
    fn preview_hides_expired_entries_and_keeps_full_text_for_copy() -> Result<()> {
        let dir = common::private_tempdir()?;
        let mut history = History::open(dir.path())?;
        let mut event = NewEvent::new(42, Origin::Clipboard);
        event.source_app.exe = Some("Example".into());
        event.derived.push(DerivedRepresentation {
            plain_text: Some(format!("📷中文{}", "📷".repeat(History::PREVIEW_CHARS))),
            ..Default::default()
        });
        let id = history.insert(&event)?;
        let preview = history.preview(id, 2, 0)?.unwrap();
        assert_eq!(preview.text, "📷中");
        assert_eq!(preview.source_app, event.source_app.exe);
        assert!(!preview.has_image);
        assert_eq!(
            history
                .preview(id, usize::MAX, 0)?
                .unwrap()
                .text
                .chars()
                .count(),
            History::PREVIEW_CHARS
        );
        assert!(history.preview(id, 0, 0)?.unwrap().text.is_empty());
        assert_eq!(
            history.get(id)?.unwrap().derived[0].plain_text,
            event.derived[0].plain_text
        );
        event.expiry_ms = Some(1);
        let expired = history.insert(&event)?;
        assert!(history.preview(expired, 2, 2)?.is_none());
        history.delete(id)?;
        assert!(history.preview(id, 2, 2)?.is_none());
        Ok(())
    }
}
