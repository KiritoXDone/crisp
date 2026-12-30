use crate::{EventId, Folder, History, Result};
use rusqlite::{OptionalExtension, params};

impl History {
    pub fn create_folder(&mut self, parent_id: Option<i64>, name: &str) -> Result<i64> {
        self.write(|db| {
            Ok(db
                .prepare_cached("INSERT INTO folders(parent_id,name) VALUES (?,?)")?
                .insert(params![parent_id, name])?)
        })
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        Ok(self
            .db
            .prepare("SELECT id,parent_id,name FROM folders ORDER BY id")?
            .query_map([], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    name: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Remove a subtree. Its events become unfiled.
    pub fn delete_folder(&mut self, id: i64) -> Result<bool> {
        Ok(self.execute("DELETE FROM folders WHERE id=?1", [id])? != 0)
    }

    pub fn file_in(&mut self, event: EventId, folder: Option<i64>) -> Result<bool> {
        Ok(self.execute(
            "UPDATE events SET folder_id=?2 WHERE event_id=?1",
            params![event.0, folder],
        )? != 0)
    }

    /// Count live entries without loading their text, thumbnails or representations.
    pub fn tag_counts(&self, limit: usize) -> Result<Vec<(String, u64)>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT name, count(*) FROM tags JOIN events USING(event_id)
                 WHERE expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000
                 GROUP BY name ORDER BY name LIMIT ?",
            )?
            .query_map([limit], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_tags(&mut self, event: EventId, names: &[&str]) -> Result<()> {
        self.write(|db| {
            let tx = db.transaction()?;
            tx.execute("DELETE FROM tags WHERE event_id=?1", [event.0])?;
            for name in names {
                tx.prepare_cached(
                    "INSERT INTO tags(event_id,name) VALUES (?,?) ON CONFLICT DO NOTHING",
                )?
                .execute(params![event.0, name.trim()])?;
            }
            Ok(tx.commit()?)
        })
    }

    pub fn set_favorite(&mut self, event: EventId, favorite: bool) -> Result<bool> {
        Ok(self.execute(
            "UPDATE events SET favorite=?2 WHERE event_id=?1",
            params![event.0, favorite],
        )? != 0)
    }

    pub fn set_pinned(&mut self, event: EventId, pinned: bool) -> Result<bool> {
        Ok(self.execute(
            "UPDATE events SET pinned=?2 WHERE event_id=?1",
            params![event.0, pinned],
        )? != 0)
    }

    pub fn set_snippet(&mut self, event: EventId, shortcut: Option<&str>) -> Result<()> {
        self.write(|db| {
            let tx = db.transaction()?;
            crate::collections::require_live(&tx, event)?;
            if let Some(name) = shortcut {
                tx.execute(
                    "DELETE FROM snippets WHERE shortcut=?1 AND EXISTS (
                        SELECT 1 FROM events WHERE event_id=snippets.event_id
                        AND expiry_ms <= unixepoch('subsec') * 1000
                    )",
                    [name],
                )?;
                tx.execute(
                    "INSERT INTO snippets(event_id,shortcut) VALUES (?,?)
                     ON CONFLICT(event_id) DO UPDATE SET shortcut=excluded.shortcut",
                    params![event.0, name],
                )?;
            } else {
                tx.execute("DELETE FROM snippets WHERE event_id=?1", [event.0])?;
            }
            Ok(tx.commit()?)
        })
    }

    /// Fetch just the live shortcuts and bounded previews, without scanning history.
    pub fn snippets(&self, limit: usize) -> Result<Vec<(EventId, String, String)>> {
        Ok(self.db.prepare(
            "SELECT event_id, shortcut, substr(search_text,1,160) FROM snippets JOIN events USING(event_id)
             WHERE expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000 ORDER BY shortcut LIMIT ?"
        )?.query_map([limit], |r| Ok((EventId(r.get(0)?), r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn snippet(&self, shortcut: &str) -> Result<Option<EventId>> {
        Ok(self
            .db
            .query_row(
                "SELECT event_id FROM snippets JOIN events USING(event_id) WHERE shortcut=?1
             AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)",
                [shortcut],
                |r| Ok(EventId(r.get(0)?)),
            )
            .optional()?)
    }

    pub fn record_use(&mut self, event: EventId, when_ms: i64) -> Result<bool> {
        Ok(self.execute(
            "UPDATE events SET use_count=use_count+1, last_used_ms=?2 WHERE event_id=?1",
            params![event.0, when_ms],
        )? != 0)
    }
}
