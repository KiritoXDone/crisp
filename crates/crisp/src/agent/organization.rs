use super::{Agent, history::origin};
use crisp_core::EventId;
use crisp_history::History;
use crisp_ipc::{
    self as ipc, HistoryOrgRequest as Request, HistoryOrgResponse as Response, Message,
};
use std::io;

fn folders(db: &History) -> crisp_history::Result<Response> {
    Ok(Response::Folders(
        db.folders()?
            .into_iter()
            .take(ipc::MAX_ORG_ITEMS)
            .map(|f| ipc::FolderDto {
                id: f.id,
                parent_id: f.parent_id,
                name: f.name,
            })
            .collect(),
    ))
}

fn snippets(db: &History) -> crisp_history::Result<Response> {
    Ok(Response::Snippets(
        db.snippets(ipc::MAX_ORG_ITEMS)?
            .into_iter()
            .map(|(event_id, shortcut, preview)| ipc::SnippetDto {
                event_id,
                shortcut,
                preview,
            })
            .collect(),
    ))
}

pub(super) fn tag(
    db: &mut History,
    id: EventId,
    tag: &str,
    add: bool,
) -> crisp_history::Result<()> {
    let event = db
        .get(id)?
        .ok_or(crisp_history::Error::Invalid("missing event"))?;
    let mut tags: Vec<_> = event
        .tags
        .iter()
        .map(String::as_str)
        .filter(|t| *t != tag.trim())
        .collect();
    if add {
        tags.push(tag.trim());
    }
    db.set_tags(id, &tags)
}

impl Agent {
    pub(super) fn organize(&mut self, r: &Request, ui: bool) -> io::Result<Message> {
        use Request::*;
        if let SemanticSearch { query, limit } = r {
            let rows = self
                .history()?
                .semantic_search(query, (*limit).into())
                .map_err(io::Error::other)?;
            return Ok(Message::HistoryOrgResponse(Response::SemanticHits(
                self.hits(rows.into_iter().map(|(id, _)| id))?,
            )));
        }
        if let QueuePopNext = r {
            // The private history panel issues Paste on QueueNext. Public CLI
            // calls complete here. Never consume a failed clipboard write.
            let next = self
                .history()?
                .peek_all()
                .map_err(io::Error::other)?
                .first()
                .copied();
            if ui {
                self.desktop.queue_next = next;
            } else if let Some(id) = next {
                self.paste(id, false, false)?;
                self.history()?.consume_next(id).map_err(io::Error::other)?;
            }
            return Ok(Message::HistoryOrgResponse(Response::QueueNext(next)));
        }
        let db = self.history()?;
        let response = (|| -> crisp_history::Result<_> {
            let ack = Response::Ack("ok".into());
            Ok(match r {
                ListFolders => folders(db)?,
                CreateFolder { parent_id, name } => {
                    db.create_folder(*parent_id, name)?;
                    folders(db)?
                }
                DeleteFolder(id) => {
                    db.delete_folder(*id)?;
                    ack
                }
                MoveToFolder {
                    event_id,
                    folder_id,
                } => {
                    if !db.file_in(*event_id, *folder_id)? {
                        return Err(crisp_history::Error::Invalid("missing event"));
                    }
                    ack
                }
                AddTag { event_id, tag: t } | RemoveTag { event_id, tag: t } => {
                    tag(db, *event_id, t, matches!(r, AddTag { .. }))?;
                    ack
                }
                ListSnippets => snippets(db)?,
                SetSnippet { event_id, shortcut } => {
                    db.set_snippet(*event_id, Some(shortcut))?;
                    snippets(db)?
                }
                RemoveSnippet(id) => {
                    db.set_snippet(*id, None)?;
                    snippets(db)?
                }
                GetTimeline(id) => Response::Timeline(
                    db.timeline_chain(*id)?
                        .into_iter()
                        .map(|n| ipc::TimelineNodeDto {
                            event_id: n.event_id,
                            provenance_parent_id: n.parent_id,
                            origin: origin(n.origin),
                            timestamp_ms: n.timestamp_ms,
                            preview: n.preview,
                        })
                        .collect(),
                ),
                GetFormats(id) => Response::Formats(
                    db.native_format_details(*id)?
                        .into_iter()
                        .take(ipc::MAX_FORMATS)
                        .map(|n| ipc::FormatDetailDto {
                            platform: n.platform,
                            format_name: n.format_name,
                            item_order: n.item_order,
                            transfer_semantics: n.transfer_semantics,
                            byte_len: n.byte_len,
                        })
                        .collect(),
                ),
                ApplyTransform {
                    event_id,
                    transform,
                } => {
                    let event = db
                        .get(*event_id)?
                        .ok_or(crisp_history::Error::Invalid("missing event"))?;
                    let text = event
                        .derived
                        .iter()
                        .filter_map(|d| d.plain_text.as_deref())
                        .collect::<Vec<_>>();
                    let text = if text.is_empty() {
                        event
                            .derived
                            .iter()
                            .flat_map(|d| &d.ocr)
                            .map(|s| s.text.as_str())
                            .collect()
                    } else {
                        text
                    };
                    if text.is_empty() {
                        return Err(crisp_history::Error::Invalid("no text"));
                    }
                    let value = crisp_clipboard::apply_transform(
                        &text.join("\n"),
                        super::rules::transform(*transform),
                    )?;
                    let preview = value
                        .chars()
                        .scan(ipc::MAX_PREVIEW_BYTES, |left, c| {
                            *left = left.checked_sub(c.len_utf8())?;
                            Some(c)
                        })
                        .collect();
                    Response::Transformed {
                        event_id: *event_id,
                        preview,
                    }
                }
                QueueEnqueue(_) | QueueClear | QueueStatus => {
                    if let QueueEnqueue(id) = r {
                        if db.peek_all()?.len() >= ipc::MAX_ORG_ITEMS {
                            return Err(crisp_history::Error::Invalid("queue full"));
                        }
                        db.enqueue(*id)?;
                    } else if matches!(r, QueueClear) {
                        db.clear()?;
                    }
                    Response::Queue(db.peek_all()?)
                }
                QueuePopNext | SemanticSearch { .. } => unreachable!(),
            })
        })()
        .map_err(io::Error::other)?;
        if matches!(
            r,
            MoveToFolder { .. } | DeleteFolder(_) | AddTag { .. } | RemoveTag { .. }
        ) {
            self.changed();
        }
        Ok(Message::HistoryOrgResponse(response))
    }
}
