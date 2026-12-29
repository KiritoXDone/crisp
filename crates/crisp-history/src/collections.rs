use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{ActionRule, Error, EventId, History, Result, SavedPin};

pub(super) fn require_live(db: &Connection, id: EventId) -> Result<()> {
    if !db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM events WHERE event_id=?1 AND
         (expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000))",
        )?
        .query_row([id.0], |r| r.get::<_, bool>(0))?
    {
        return Err(Error::Invalid("missing or expired event"));
    }
    Ok(())
}

fn valid_label(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.contains('\0')
}

impl History {
    /// Repetitions are meaningful in a paste sequence.
    pub fn enqueue(&mut self, id: EventId) -> Result<()> {
        require_live(&self.db, id)?;
        self.execute("INSERT INTO paste_queue(event_id) VALUES (?)", [id.0])?;
        Ok(())
    }

    /// Claim one live item atomically, including when stale entries remain
    /// until the next retention pass.
    pub fn pop_next(&mut self) -> Result<Option<EventId>> {
        self.write(|db| {
            Ok(db
                .query_row(
                    "DELETE FROM paste_queue WHERE position=(
                SELECT position FROM paste_queue JOIN events USING(event_id)
                WHERE expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000
                ORDER BY position LIMIT 1) RETURNING event_id",
                    [],
                    |r| Ok(EventId(r.get(0)?)),
                )
                .optional()?)
        })
    }

    /// Acknowledge a successful paste without consuming a different event
    /// if the original head expired while the OS was publishing it.
    pub fn consume_next(&mut self, expected: EventId) -> Result<bool> {
        Ok(self.execute(
            "DELETE FROM paste_queue WHERE event_id=? AND position=(
            SELECT position FROM paste_queue JOIN events USING(event_id)
            WHERE expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000
            ORDER BY position LIMIT 1)",
            [expected.0],
        )? != 0)
    }

    pub fn peek_all(&self) -> Result<Vec<EventId>> {
        self.ordered_events("paste_queue")
    }

    /// Clear the paste queue only. History and the shelf are independent.
    pub fn clear(&mut self) -> Result<()> {
        self.execute("DELETE FROM paste_queue", [])?;
        Ok(())
    }

    /// Adding a staged event again leaves its position unchanged.
    pub fn shelf_add(&mut self, id: EventId) -> Result<bool> {
        require_live(&self.db, id)?;
        Ok(self.execute(
            "INSERT INTO staging_shelf(event_id) VALUES (?) ON CONFLICT DO NOTHING",
            [id.0],
        )? != 0)
    }

    pub fn shelf_remove(&mut self, id: EventId) -> Result<bool> {
        Ok(self.execute("DELETE FROM staging_shelf WHERE event_id=?", [id.0])? != 0)
    }

    pub fn shelf_list(&self) -> Result<Vec<EventId>> {
        self.ordered_events("staging_shelf")
    }

    pub fn shelf_clear(&mut self) -> Result<()> {
        self.execute("DELETE FROM staging_shelf", [])?;
        Ok(())
    }

    fn ordered_events(&self, table: &'static str) -> Result<Vec<EventId>> {
        Ok(self
            .db
            .prepare_cached(&format!(
                "SELECT event_id FROM {table} JOIN events USING(event_id)
             WHERE expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000 ORDER BY position"
            ))?
            .query_map([], |r| Ok(EventId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Replace the entire ordered layout or leave the old one intact.
    pub fn save_workspace(&mut self, name: &str, pins: &[SavedPin]) -> Result<()> {
        if !valid_label(name, 256) || pins.len() > 1024 {
            return Err(Error::Invalid("invalid workspace name or pin count"));
        }
        self.write(|db| {
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO pin_workspaces VALUES (?) ON CONFLICT DO NOTHING",
                [name],
            )?;
            tx.execute("DELETE FROM workspace_pins WHERE name=?", [name])?;
            for (ordinal, pin) in pins.iter().enumerate() {
                pin.validate()?;
                require_live(&tx, pin.event_id)?;
                let data =
                    postcard::to_stdvec(pin).map_err(|_| Error::Invalid("invalid saved pin"))?;
                tx.prepare_cached(
                    "INSERT INTO workspace_pins(name,ordinal,event_id,pin) VALUES (?,?,?,?)",
                )?
                .execute(params![name, ordinal, pin.event_id.0, data])?;
            }
            Ok(tx.commit()?)
        })
    }

    /// Distinguish a missing workspace from an empty saved layout.
    pub fn load_workspace(&self, name: &str) -> Result<Option<Vec<SavedPin>>> {
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pin_workspaces WHERE name=?)",
            [name],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT event_id,pin FROM workspace_pins JOIN events USING(event_id)
             WHERE name=? AND (expiry_ms IS NULL OR expiry_ms>unixepoch('subsec')*1000)
             ORDER BY ordinal",
        )?;
        let mut rows = stmt.query([name])?;
        let mut pins = Vec::new();
        while let Some(row) = rows.next()? {
            let pin: SavedPin =
                postcard::from_bytes(row.get_ref(1)?.as_blob().map_err(rusqlite::Error::from)?)
                    .map_err(|_| Error::Invalid("corrupt saved pin"))?;
            pin.validate()?;
            if pin.event_id.0 != row.get::<_, u64>(0)? {
                return Err(Error::Invalid("saved pin event mismatch"));
            }
            pins.push(pin);
        }
        Ok(Some(pins))
    }

    pub fn list_workspaces(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT name FROM pin_workspaces ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_workspace(&mut self, name: &str) -> Result<bool> {
        Ok(self.execute("DELETE FROM pin_workspaces WHERE name=?", [name])? != 0)
    }

    pub fn set_action_rule(&mut self, rule: &ActionRule) -> Result<()> {
        if !valid_label(&rule.id, 256)
            || !valid_label(&rule.trigger, 256)
            || rule.match_pattern.len() > 1024
            || rule.match_pattern.contains('\0')
            || !valid_label(&rule.action, 1024)
        {
            return Err(Error::Invalid("invalid action rule"));
        }
        self.execute(
            "INSERT INTO action_rules(id,trigger,match_pattern,action,enabled,priority) VALUES (?,?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET trigger=excluded.trigger, match_pattern=excluded.match_pattern,
                action=excluded.action, enabled=excluded.enabled, priority=excluded.priority",
            params![rule.id,rule.trigger,rule.match_pattern,rule.action,rule.enabled,rule.priority]
        )?;
        Ok(())
    }

    pub fn get_action_rule(&self, id: &str) -> Result<Option<ActionRule>> {
        Ok(self.db.query_row(
            "SELECT id,trigger,match_pattern,action,enabled,priority FROM action_rules WHERE id=?",
            [id],read_rule
        ).optional()?)
    }

    pub fn list_action_rules(&self) -> Result<Vec<ActionRule>> {
        Ok(self.db.prepare(
            "SELECT id,trigger,match_pattern,action,enabled,priority FROM action_rules ORDER BY priority DESC,id"
        )?.query_map([],read_rule)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_action_rule(&mut self, id: &str) -> Result<bool> {
        Ok(self.execute("DELETE FROM action_rules WHERE id=?", [id])? != 0)
    }
}

impl SavedPin {
    fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.x.checked_add_unsigned(self.width).is_none()
            || self.y.checked_add_unsigned(self.height).is_none()
            || !self.zoom.is_finite()
            || self.zoom <= 0.
            || !(0.0..=1.0).contains(&self.opacity)
            || self.title.len() > 1024
            || self
                .text_snippet
                .as_ref()
                .is_some_and(|s| s.len() > 256 * 1024)
        {
            return Err(Error::Invalid("invalid saved pin layout or text"));
        }
        Ok(())
    }
}

fn read_rule(row: &Row<'_>) -> rusqlite::Result<ActionRule> {
    Ok(ActionRule {
        id: row.get(0)?,
        trigger: row.get(1)?,
        match_pattern: row.get(2)?,
        action: row.get(3)?,
        enabled: row.get(4)?,
        priority: row.get(5)?,
    })
}
