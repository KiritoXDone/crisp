//! Build bounded desktop and CLI history pages without loading clipboard payloads.
use super::{Agent, history::origin};
use crisp_core::EventId;
use crisp_history::{self as db, History};
use crisp_ipc::{self as ipc, Message};
use std::{
    io,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn hit(
    history: &History,
    id: EventId,
    thumbnails: &std::path::Path,
    highlights: impl Iterator<Item = db::OcrSpan>,
) -> db::Result<Option<ipc::HistoryHitDto>> {
    let Some(mut event) = history.preview(id, ipc::HISTORY_PREVIEW_CHARS, ipc::MAX_FORMATS)? else {
        return Ok(None);
    };
    for name in event.source_app.iter_mut().chain(&mut event.format_names) {
        display_label(name);
    }
    Ok(Some(ipc::HistoryHitDto {
        event_id: event.event_id,
        timestamp_ms: event.timestamp_ms,
        origin: origin(event.origin),
        source_app: event.source_app,
        preview_text: event.text,
        has_image: event.has_image,
        format_names: event.format_names,
        favorite: event.favorite,
        pinned: event.pinned,
        use_count: event.use_count,
        thumbnail_path: event.thumbnail.map(|hash| {
            thumbnails
                .join(hash.to_hex().as_str())
                .to_string_lossy()
                .into_owned()
        }),
        ocr_highlights: highlights
            .take(ipc::MAX_SPANS)
            .map(|s| ipc::OcrHighlightDto {
                text: s.text,
                x: s.x,
                y: s.y,
                w: s.w,
                h: s.h,
                confidence: s.confidence as f32,
            })
            .collect(),
    }))
}

/// Format names can come from another app. Keep the registered name intact
/// in storage and make the label safe for a one-line metadata field.
pub(super) fn display_label(value: &mut String) {
    if value.chars().any(char::is_control) {
        *value = value.replace(char::is_control, "�");
    }
    if value.trim().is_empty() {
        *value = "…".into();
    } else if value.len() > ipc::MAX_WINDOW_TITLE_BYTES {
        let mut end = ipc::MAX_WINDOW_TITLE_BYTES - "…".len();
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
        value.push('…');
    }
}

// Upper bounds for postcard lengths, fixed fields and the enclosing frame.
const PAGE_BYTES: usize = ipc::MAX_FRAME - 1024;

fn row_bytes(hit: &ipc::HistoryHitDto) -> usize {
    128 + hit.preview_text.len()
        + hit.source_app.as_ref().map_or(0, String::len)
        + hit.thumbnail_path.as_ref().map_or(0, String::len)
        + hit.format_names.iter().map(|s| s.len() + 5).sum::<usize>()
        + hit
            .ocr_highlights
            .iter()
            .map(|s| s.text.len() + 42)
            .sum::<usize>()
}

fn list_hits(
    db: &History,
    thumbnails: &std::path::Path,
    ids: impl IntoIterator<Item = EventId>,
) -> db::Result<Vec<ipc::HistoryHitDto>> {
    let ids: Vec<_> = ids.into_iter().take(ipc::MAX_HITS).collect();
    let mut remaining = PAGE_BYTES;
    let mut hits = Vec::new();
    for (i, &id) in ids.iter().enumerate() {
        let Some(mut row) = hit(db, id, thumbnails, std::iter::empty())? else {
            continue;
        };
        // The shelf and semantic results have no cursor. Bound the badges
        // per row, keeping each event, thumbnail and full text preview.
        let share = remaining / (ids.len() - i);
        let mut size = row_bytes(&row);
        if size > share {
            while size + 8 > share
                && let Some(name) = row.format_names.pop()
            {
                size -= name.len() + 5;
            }
            if size + 8 <= share {
                row.format_names.push("…".into());
                size += 8;
            }
        }
        remaining = remaining
            .checked_sub(size)
            .ok_or(db::Error::Invalid("history metadata exceeds frame limit"))?;
        hits.push(row);
    }
    Ok(hits)
}

impl Agent {
    pub(super) fn hits(
        &mut self,
        ids: impl IntoIterator<Item = EventId>,
    ) -> io::Result<Vec<ipc::HistoryHitDto>> {
        let thumbnails = self.data.join("thumbnails");
        list_hits(self.history()?, &thumbnails, ids).map_err(io::Error::other)
    }

    pub(super) fn semantic_search(
        &mut self,
        collection: db::HistoryCollection,
        query: &str,
        limit: u16,
        cancel: Option<Arc<AtomicBool>>,
    ) -> io::Result<Message> {
        let thumbnails = self.data.join("thumbnails");
        let hits = self
            .history()?
            .cancellable(cancel, |db| {
                let rows = db.semantic_search_in(collection, query, limit.into())?;
                list_hits(db, &thumbnails, rows.into_iter().map(|(id, _)| id))
            })
            .map_err(io::Error::other)?;
        Ok(Message::HistoryOrgResponse(
            ipc::HistoryOrgResponse::SemanticHits(hits),
        ))
    }

    pub fn search(
        &mut self,
        query: &ipc::HistorySearchDto,
    ) -> io::Result<ipc::HistorySearchResultsDto> {
        self.search_page(query, db::SearchScope::All, None)
    }

    pub(super) fn desktop_search(
        &mut self,
        frame: &ipc::Frame,
        cancel: Arc<AtomicBool>,
    ) -> io::Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let token = Some(cancel.clone());
        let result = match &frame.message {
            Message::HistorySearch(query) => self
                .search_page(query, db::SearchScope::All, token)
                .map(Message::HistorySearchResults),
            Message::HistoryBrowse { scope, search } => {
                let scope = match scope {
                    ipc::HistoryScopeDto::Images => db::SearchScope::Images,
                    ipc::HistoryScopeDto::Text => db::SearchScope::Text,
                    ipc::HistoryScopeDto::Queue => db::SearchScope::Queue,
                };
                self.search_page(search, scope, token)
                    .map(Message::HistorySearchResults)
            }
            Message::HistoryOrgRequest(ipc::HistoryOrgRequest::SemanticSearch { query, limit }) => {
                self.semantic_search(db::HistoryCollection::All, query, *limit, token)
            }
            Message::HistorySemantic {
                collection,
                query,
                limit,
            } => self.semantic_search(*collection, query, *limit, token),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.desktop
            .send(frame.request_id, result.unwrap_or_else(super::failure))
    }

    fn search_page(
        &mut self,
        query: &ipc::HistorySearchDto,
        scope: db::SearchScope,
        cancel: Option<Arc<AtomicBool>>,
    ) -> io::Result<ipc::HistorySearchResultsDto> {
        let paused = self.paused;
        let thumbnails = self.data.join("thumbnails");
        let history = self.history()?;
        let mut search = db::Search::new(&query.query);
        search.cancel = cancel;
        search.scope = scope;
        search.limit = query.limit.into();
        search.folder_id = query.folder_id;
        search.tag = query.tag.as_deref();
        search.favorites_only = query.favorites_only;
        if query.substring {
            search.mode = db::SearchMode::Substring
        }
        search.after = query.cursor.map(|c| db::Cursor {
            quality: c.quality,
            uses: c.uses,
            recency: c.recency,
            id: c.id,
        });
        let mut hits = Vec::new();
        let mut remaining = PAGE_BYTES;
        let mut cursor = None;
        let mut full = false;
        history
            .visit_search(search, |history, row| {
                let Some(hit) = hit(
                    history,
                    row.event_id,
                    &thumbnails,
                    row.highlights.into_iter().map(|(_, s)| s),
                )?
                else {
                    return Ok(ControlFlow::Continue(()));
                };
                let bytes = row_bytes(&hit);
                if bytes > remaining {
                    if cursor.is_none() {
                        return Err(db::Error::Invalid("history hit exceeds frame limit"));
                    }
                    full = true;
                    return Ok(ControlFlow::Break(()));
                }
                remaining -= bytes;
                let c = row.cursor;
                cursor = Some(ipc::HistoryCursorDto {
                    quality: c.quality,
                    uses: c.uses,
                    recency: c.recency,
                    id: c.id,
                });
                hits.push(hit);
                Ok(ControlFlow::Continue(()))
            })
            .map_err(io::Error::other)?;
        full |= hits.len() == usize::from(query.limit);
        Ok(ipc::HistorySearchResultsDto {
            hits,
            next_cursor: if full { cursor } else { None },
            paused,
            total_events: history.count().map_err(io::Error::other)?,
        })
    }
}

#[cfg(test)]
#[path = "../../tests/agent/search.rs"]
mod tests;
