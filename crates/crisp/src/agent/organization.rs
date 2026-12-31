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

/// Compute the same value for preview and publication. Only preview replies are bounded.
pub(super) fn transformed_text(
    event: &crisp_history::HistoryEvent,
    transform: ipc::TextTransformKind,
) -> crisp_history::Result<String> {
    let mut text: Vec<_> = event
        .derived
        .iter()
        .filter_map(|d| d.plain_text.as_deref())
        .collect();
    if text.is_empty() {
        text.extend(
            event
                .derived
                .iter()
                .flat_map(|d| &d.ocr)
                .map(|s| s.text.as_str()),
        );
    }
    if text.is_empty() {
        return Err(crisp_history::Error::Invalid("no text"));
    }
    Ok(crisp_clipboard::apply_transform(
        &text.join("\n"),
        super::rules::transform(transform),
    )?)
}

impl Agent {
    pub(super) fn organize(&mut self, r: &Request) -> io::Result<Message> {
        use Request::*;
        if let SemanticSearch { query, limit } = r {
            return self.semantic_search(crisp_core::HistoryCollection::All, query, *limit, None);
        }
        if let QueuePopNext = r {
            // The agent serializes requests. Keep the write and conditional
            // dequeue together so no later copy can consume this request.
            let next = self
                .history()?
                .peek_all()
                .map_err(io::Error::other)?
                .first()
                .copied();
            if let Some(id) = next {
                self.paste(id, false, false)?;
                self.history()?.consume_next(id).map_err(io::Error::other)?;
                self.changed();
            }
            return Ok(Message::HistoryOrgResponse(Response::QueueNext(next)));
        }
        let db = self.history()?;
        let response = (|| -> crisp_history::Result<_> {
            let ack = Response::Ack("ok".into());
            Ok(match r {
                ListFolders => folders(db)?,
                ListTags => {
                    let mut tags = db.tag_counts(ipc::MAX_ORG_ITEMS)?;
                    // A legacy rule may have assigned a tag that cannot be used as a filter.
                    tags.retain(|(name, _)| {
                        name.len() <= ipc::MAX_NAME_BYTES
                            && !name.trim().is_empty()
                            && !name.chars().any(char::is_control)
                    });
                    Response::Tags(tags)
                }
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
                        .map(|mut n| {
                            super::search::display_label(&mut n.format_name);
                            ipc::FormatDetailDto {
                                platform: n.platform,
                                format_name: n.format_name,
                                item_order: n.item_order,
                                transfer_semantics: n.transfer_semantics,
                                byte_len: n.byte_len,
                            }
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
                    let value = transformed_text(&event, *transform)?;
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
            CreateFolder { .. }
                | MoveToFolder { .. }
                | DeleteFolder(_)
                | SetSnippet { .. }
                | RemoveSnippet(_)
                | AddTag { .. }
                | RemoveTag { .. }
                | QueueEnqueue(_)
                | QueueClear
        ) {
            self.changed();
        }
        Ok(Message::HistoryOrgResponse(response))
    }
}

#[test]
fn tag_counts_cover_all_live_pages_and_follow_edits() -> Result<(), Box<dyn std::error::Error>> {
    use crisp_history::{NewEvent, Origin};
    let root = super::history::private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let db = agent.history()?;
    let mut event = NewEvent::new(1, Origin::Capture);
    let oldest = db.insert(&event)?;
    db.set_tags(oldest, &["work", "截图", "work"])?;
    for batch in vec![event.clone(); ipc::MAX_HITS].chunks(128) {
        db.insert_batch(batch)?;
    }
    let recent = db.insert(&event)?;
    event.expiry_ms = Some(2);
    let expired = db.insert(&event)?;
    db.set_tags(expired, &["work", "expired"])?;
    let edit = Request::AddTag {
        event_id: recent,
        tag: "work".into(),
    };
    agent.organize(&edit)?;
    let list = Message::HistoryOrgRequest(Request::ListTags);
    assert_eq!(
        agent.history_request(&list)?,
        Message::HistoryOrgResponse(Response::Tags(vec![("work".into(), 2), ("截图".into(), 1)]))
    );
    assert_eq!(agent.history()?.tag_counts(1)?, [("work".into(), 2)]);
    agent.organize(&Request::RemoveTag {
        event_id: oldest,
        tag: "work".into(),
    })?;
    agent.history()?.delete(recent)?;
    assert_eq!(
        agent.history_request(&list)?,
        Message::HistoryOrgResponse(Response::Tags(vec![("截图".into(), 1)]))
    );
    Ok(())
}
