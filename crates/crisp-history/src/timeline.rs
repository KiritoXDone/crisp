use std::{cmp::Reverse, collections::BinaryHeap};

use rusqlite::{OptionalExtension, params};

use crate::{EventId, History, NativeFormatInfo, Origin, Result, TimelineNode};

const MAX_NODES: usize = 1024;

impl History {
    /// Include the selected event, its visible ancestors and its own subtree.
    /// Parent precedes child even with skewed clocks. Among eligible children
    /// the earliest timestamp wins, then the lowest ID. Expiry breaks a link.
    /// Keep the nearest ancestors if the chain exceeds the IPC item budget.
    pub fn timeline_chain(&self, id: EventId) -> Result<Vec<TimelineNode>> {
        let mut lookup = self.db.prepare_cached(
            "SELECT provenance_parent_id, origin, timestamp_ms,
                coalesce((SELECT substr(coalesce(nullif(searchable_text,''),plain_text),1,192)
                    FROM derived WHERE event_id=e.event_id AND
                    (searchable_text<>'' OR plain_text<>'') ORDER BY ordinal LIMIT 1),
                    (SELECT substr(text,1,192) FROM ocr WHERE event_id=e.event_id
                     ORDER BY derived_ordinal,ordinal LIMIT 1), ''),
                EXISTS(SELECT 1 FROM native WHERE event_id=e.event_id AND
                    (format_name LIKE 'image/%' OR format_name IN
                     ('public.png','public.tiff','public.jpeg','PNG','CF_DIB','CF_DIBV5'))),
                (SELECT count(*) FROM ocr WHERE event_id=e.event_id)
             FROM events e WHERE event_id=?1
                AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)",
        )?;
        let mut node = |event_id: EventId| {
            lookup
                .query_row([event_id.0], |r| {
                    Ok(TimelineNode {
                        event_id,
                        // Enforce the v1 parent invariant even on a damaged DB.
                        parent_id: r
                            .get::<_, Option<u64>>(0)?
                            .map(EventId)
                            .filter(|p| *p < event_id),
                        origin: Origin::read(r, 1)?,
                        timestamp_ms: r.get(2)?,
                        preview: r.get(3)?,
                        has_image: r.get(4)?,
                        ocr_count: r.get(5)?,
                    })
                })
                .optional()
        };
        let mut chain = Vec::new();
        let mut next = Some(id);
        while let Some(current) = next {
            let Some(item) = node(current)? else { break };
            next = item.parent_id;
            chain.push(item);
            if chain.len() == MAX_NODES {
                break;
            }
        }
        if chain.is_empty() {
            return Ok(chain);
        }
        chain.reverse();
        chain[0].parent_id = None;

        // Merge ordered sibling streams. Only one pending child per expanded
        // parent, even if a single capture has millions of reuse events.
        let mut siblings = self.db.prepare_cached(
            "SELECT timestamp_ms,event_id FROM events WHERE provenance_parent_id=?1
             AND event_id>?1 AND (timestamp_ms,event_id)>(?2,?3)
             AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
             ORDER BY timestamp_ms,event_id LIMIT 1",
        )?;
        let mut frontier = BinaryHeap::new();
        let mut advance =
            |heap: &mut BinaryHeap<_>, p: EventId, time: i64, after: u64| -> Result<()> {
                if let Some(pair) = siblings
                    .query_row(params![p.0, time, after], |r| {
                        Ok(Reverse((r.get::<_, i64>(0)?, EventId(r.get(1)?), p)))
                    })
                    .optional()?
                {
                    heap.push(pair);
                }
                Ok(())
            };
        advance(&mut frontier, id, i64::MIN, 0)?;
        while chain.len() < MAX_NODES {
            let Some(Reverse((time, child, p))) = frontier.pop() else {
                break;
            };
            advance(&mut frontier, p, time, child.0)?;
            if let Some(item) = node(child)? {
                chain.push(item);
                advance(&mut frontier, child, i64::MIN, 0)?;
            }
        }
        Ok(chain)
    }

    /// Read descriptors only, preserving item and representation order.
    pub fn native_format_details(&self, id: EventId) -> Result<Vec<NativeFormatInfo>> {
        Ok(self.db.prepare_cached(
            "SELECT format_name,platform,item_order,transfer_semantics,byte_len,blob_hash IS NOT NULL
             FROM native JOIN events USING(event_id) WHERE event_id=?1
             AND (expiry_ms IS NULL OR expiry_ms > unixepoch('subsec') * 1000)
             ORDER BY item_order,ordinal",
        )?.query_map([id.0], |row| {
            Ok(NativeFormatInfo {
                format_name: row.get(0)?,
                platform: row.get(1)?,
                item_order: row.get(2)?,
                transfer_semantics: row.get(3)?,
                byte_len: row.get(4)?,
                stored_as_blob: row.get(5)?,
            })
        })?.collect::<rusqlite::Result<_>>()?)
    }
}
