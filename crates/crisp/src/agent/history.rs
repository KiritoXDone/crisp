//! One lazy SQLite writer. Only bounded previews, cursors and OCR matches cross IPC.
use super::{Agent, clipboard::Clipboard};
use crisp_clipboard::{
    Bytes, ClipboardSnapshot, ForegroundAppIdentity, NativeRepresentation, Platform, Transfer,
};
use crisp_core::{EventId, PrivacyPolicy, SnapshotId};
use crisp_history::{self as db, History, Origin};
use crisp_ipc::{self as ipc, HistoryActionDto as Action, Message};
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

/// The privacy decision is bound to the exact image and source. Resolving it
/// does not publish history or sync anything before the output succeeds.
pub(super) struct CaptureRecord<'a> {
    source: &'a ForegroundAppIdentity,
    inherited: Option<ForegroundAppIdentity>,
    snapshot: &'a ClipboardSnapshot,
    parent: Option<EventId>,
    policy: PrivacyPolicy,
}

impl CaptureRecord<'_> {
    pub(super) fn write(
        self,
        agent: &mut Agent,
        spans: &[ipc::OcrHighlightDto],
    ) -> io::Result<Option<EventId>> {
        if !self.policy.allow_history && !self.policy.allow_sync {
            return Ok(None);
        }
        agent.store(
            Origin::Capture,
            self.inherited.as_ref().unwrap_or(self.source),
            self.snapshot,
            spans,
            self.policy,
            self.parent,
        )
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(super) fn origin(value: Origin) -> ipc::HistoryOriginDto {
    match value {
        Origin::Capture => ipc::HistoryOriginDto::Capture,
        Origin::Clipboard => ipc::HistoryOriginDto::Clipboard,
        Origin::Remote => ipc::HistoryOriginDto::Remote,
        Origin::Pin => ipc::HistoryOriginDto::Pin,
    }
}
fn hit(
    event: db::HistoryEvent,
    thumbnails: &std::path::Path,
    highlights: impl Iterator<Item = db::OcrSpan>,
) -> ipc::HistoryHitDto {
    let preview = event
        .derived
        .iter()
        .flat_map(|d| std::iter::once(&d.searchable_text).chain(d.ocr.iter().map(|s| &s.text)))
        .find(|s| !s.is_empty());
    ipc::HistoryHitDto {
        event_id: event.event_id,
        timestamp_ms: event.timestamp_ms,
        origin: origin(event.origin),
        source_app: event.source_app.bundle_id.or(event.source_app.exe),
        preview_text: preview.map_or_else(String::new, |text| {
            text.chars().take(ipc::HISTORY_PREVIEW_CHARS).collect()
        }),
        has_image: event.native.iter().any(|n| {
            matches!(
                n.format_name.as_str(),
                "public.png" | "public.tiff" | "public.jpeg" | "PNG" | "CF_DIB" | "CF_DIBV5"
            ) || n.format_name.starts_with("image/")
        }),
        format_names: event
            .native
            .into_iter()
            .take(ipc::MAX_FORMATS)
            .map(|n| n.format_name)
            .collect(),
        favorite: event.favorite,
        pinned: event.pinned,
        use_count: event.use_count,
        thumbnail_path: event.derived.iter().find_map(|d| d.thumbnail).map(|hash| {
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
    }
}
fn native_tags(platform: &str, transfer: &str) -> io::Result<(Platform, Transfer)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let platform = match platform {
        "Windows" => Platform::Windows,
        "MacOs" => Platform::MacOs,
        "X11" => Platform::X11,
        "Wayland" => Platform::Wayland,
        _ => return Err(invalid()),
    };
    let transfer = match transfer {
        "Immediate" => Transfer::Immediate,
        "Promised" => Transfer::Promised,
        "Stream" => Transfer::Stream,
        value => Transfer::VirtualFile {
            descriptor_index: value
                .strip_prefix("VirtualFile { descriptor_index: ")
                .and_then(|s| s.strip_suffix(" }"))
                .and_then(|s| s.parse().ok())
                .ok_or_else(invalid)?,
        },
    };
    Ok((platform, transfer))
}

fn native_snapshot(
    db: &History,
    items: Vec<db::NativeRepresentation<db::Payload>>,
    transformed: Option<(Platform, &str)>,
) -> io::Result<ClipboardSnapshot> {
    let mut snapshot = ClipboardSnapshot::default();
    for item in items {
        let (platform, transfer) = native_tags(&item.platform, &item.transfer_semantics)?;
        if let Some((target, _)) = transformed
            && !platform.is_privacy_marker(&item.format_name)
            && !target.is_privacy_marker(&item.format_name)
        {
            continue;
        }
        let bytes = match item.payload {
            db::Payload::Inline(v) => Bytes::from(v),
            db::Payload::Blob { hash, .. } => {
                Bytes::from_owner(db.read_blob(hash).map_err(io::Error::other)?)
            }
        };
        snapshot.native.push(NativeRepresentation {
            platform,
            transfer,
            item_index: item.item_order as usize,
            format: item.format_name,
            bytes,
        });
    }
    if let Some((platform, text)) = transformed {
        return snapshot.with_plain_text(platform, text);
    }
    Ok(snapshot)
}

fn transformed_snapshot(
    db: &History,
    id: EventId,
    transform: ipc::TextTransformKind,
    platform: Platform,
) -> io::Result<ClipboardSnapshot> {
    let event = db
        .get(id)
        .map_err(io::Error::other)?
        .ok_or(io::ErrorKind::NotFound)?;
    let value =
        super::organization::transformed_text(&event, transform).map_err(io::Error::other)?;
    native_snapshot(db, event.native, Some((platform, &value)))
}

#[test]
fn stored_tags_roundtrip() {
    for platform in [
        Platform::MacOs,
        Platform::Windows,
        Platform::X11,
        Platform::Wayland,
    ] {
        for transfer in [
            Transfer::Immediate,
            Transfer::Promised,
            Transfer::Stream,
            Transfer::VirtualFile {
                descriptor_index: 37,
            },
        ] {
            assert_eq!(
                native_tags(&format!("{platform:?}"), &format!("{transfer:?}")).unwrap(),
                (platform, transfer)
            );
        }
    }
    assert!(native_tags("unknown", "Immediate").is_err());
}

impl Agent {
    pub(super) fn hits(
        &mut self,
        ids: impl IntoIterator<Item = EventId>,
    ) -> io::Result<Vec<ipc::HistoryHitDto>> {
        let thumbnails = self.data.join("thumbnails");
        let db = self.history()?;
        let mut hits = Vec::new();
        for id in ids.into_iter().take(ipc::MAX_HITS) {
            if let Some(event) = db.get(id).map_err(io::Error::other)? {
                hits.push(hit(event, &thumbnails, std::iter::empty()));
            }
        }
        Ok(hits)
    }

    pub(super) fn finish_maintenance(&mut self) -> io::Result<()> {
        if let Some(worker) = self.maintenance.take() {
            self.db = worker
                .join()
                .map_err(|_| io::Error::other("maintenance worker stopped"))?;
        }
        // A lost vault writer must never fall through to History::open.
        if self.vault && self.db.is_none() {
            return Err(io::Error::other("vault unavailable after maintenance"));
        }
        Ok(())
    }

    pub(super) fn maintain(&mut self) -> io::Result<()> {
        if self
            .maintenance
            .as_ref()
            .is_some_and(|work| !work.is_finished())
        {
            return Ok(());
        }
        self.finish_maintenance()?;
        // History::prune commits 128 rows at a time and includes orphan GC.
        // Move the sole writer to one bounded background job so GC cannot
        // stall foreground projection, shutdown requests or child watchdogs.
        let data = self.data.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel::<Option<History>>(1);
        let worker = std::thread::Builder::new()
            .name("maintenance".into())
            .spawn(move || {
                let mut db = rx.recv().ok()?;
                let temp = data.join("tmp-pngs");
                if temp.is_dir()
                    && let Err(e) = crisp_clipboard::TempPngStore::new(temp)
                {
                    // Constructing the store calls prune_expired with the current time.
                    eprintln!("temporary image cleanup: {e}");
                }
                let cold = db.is_none();
                if cold && data.join("history.sqlite3").is_file() {
                    match History::open(&data) {
                        Ok(history) => db = Some(history),
                        Err(e) => eprintln!("history maintenance: {e}"),
                    }
                }
                if let Some(history) = &mut db
                    && let Err(e) = history.prune(now(), None)
                {
                    eprintln!("history cleanup: {e}");
                }
                if cold { None } else { db }
            });
        match worker {
            Ok(worker) => {
                self.maintenance = Some(worker);
                if let Err(e) = tx.send(self.db.take()) {
                    self.db = e.0;
                }
            }
            Err(e) => eprintln!("cannot schedule maintenance: {e}"),
        }
        Ok(())
    }

    pub(super) fn history(&mut self) -> io::Result<&mut History> {
        self.finish_maintenance()?;
        if self.db.is_none() {
            self.db = Some(History::open(&self.data).map_err(io::Error::other)?);
        }
        Ok(self.db.as_mut().unwrap())
    }

    pub(super) fn history_image(&mut self, id: EventId) -> io::Result<crate::image::Image> {
        let db = self.history()?;
        let event = db
            .get(id)
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
        let png = event
            .native
            .into_iter()
            .find(|n| matches!(n.format_name.as_str(), "public.png" | "image/png" | "PNG"))
            .ok_or(io::ErrorKind::Unsupported)?;
        let bytes = match png.payload {
            db::Payload::Inline(bytes) => Bytes::from(bytes),
            db::Payload::Blob { hash, .. } => {
                Bytes::from_owner(db.read_blob(hash).map_err(io::Error::other)?)
            }
        };
        crate::image::Image::decode(io::Cursor::new(bytes))
    }

    pub fn clipboard(&mut self) -> io::Result<&mut Clipboard> {
        self.clipboard
            .as_mut()
            .ok_or_else(|| io::ErrorKind::Unsupported.into())
    }

    pub fn record(
        &mut self,
        origin: Origin,
        source: &ForegroundAppIdentity,
        snapshot: &ClipboardSnapshot,
        spans: &[ipc::OcrHighlightDto],
    ) -> io::Result<Option<EventId>> {
        self.store(
            origin,
            source,
            snapshot,
            spans,
            PrivacyPolicy::default(),
            None,
        )
    }

    // Only a monitored copy or a successfully published capture can leave this
    // device. Saving, pinning and OCR also create history, but stay local.
    pub fn record_copy(
        &mut self,
        origin: Origin,
        source: &ForegroundAppIdentity,
        snapshot: &ClipboardSnapshot,
    ) -> io::Result<Option<EventId>> {
        self.store(origin, source, snapshot, &[], self.copy_policy(), None)
    }

    fn copy_policy(&self) -> PrivacyPolicy {
        let policy = PrivacyPolicy::default();
        #[cfg(feature = "sync")]
        let policy = PrivacyPolicy {
            allow_sync: self.sync.enabled,
            ..policy
        };
        policy
    }

    pub(super) fn record_capture(
        &mut self,
        source: &ForegroundAppIdentity,
        snapshot: &ClipboardSnapshot,
        spans: &[ipc::OcrHighlightDto],
        parent: Option<EventId>,
        copied: bool,
    ) -> io::Result<Option<EventId>> {
        self.prepare_capture(source, snapshot, parent, copied)?
            .write(self, spans)
    }

    pub(super) fn prepare_capture<'a>(
        &mut self,
        source: &'a ForegroundAppIdentity,
        snapshot: &'a ClipboardSnapshot,
        parent: Option<EventId>,
        copied: bool,
    ) -> io::Result<CaptureRecord<'a>> {
        let policy = if self.paused {
            PrivacyPolicy {
                allow_history: false,
                allow_sync: false,
            }
        } else if copied {
            self.copy_policy()
        } else {
            PrivacyPolicy::default()
        };
        let mut record = CaptureRecord {
            source,
            inherited: None,
            snapshot,
            parent,
            policy: snapshot.privacy_policy(policy, source),
        };
        if let Some(id) = parent
            && (record.policy.allow_history || record.policy.allow_sync)
        {
            // A pin, recall or pending OCR can outlive its original entry.
            // Allow the requested output without resurrecting deleted content.
            let Some((app, original)) = self
                .history()?
                .source_policy(id)
                .map_err(io::Error::other)?
            else {
                record.policy.allow_history = false;
                record.policy.allow_sync = false;
                return Ok(record);
            };
            let inherited = ForegroundAppIdentity {
                bundle_id: app.bundle_id.or_else(|| source.bundle_id.clone()),
                executable: app.exe.unwrap_or_else(|| source.executable.clone()),
                ..Default::default()
            };
            record.policy.allow_history &= original.allow_history;
            record.policy.allow_sync &= original.allow_sync;
            record.policy = snapshot.privacy_policy(record.policy, &inherited);
            record.inherited = Some(inherited);
        }
        Ok(record)
    }

    fn store(
        &mut self,
        origin: Origin,
        source: &ForegroundAppIdentity,
        snapshot: &ClipboardSnapshot,
        spans: &[ipc::OcrHighlightDto],
        base: PrivacyPolicy,
        parent: Option<EventId>,
    ) -> io::Result<Option<EventId>> {
        let policy = snapshot.privacy_policy(base, source);
        if self.paused || !policy.allow_history || snapshot.native.is_empty() {
            #[cfg(feature = "sync")]
            self.sync_local(snapshot, policy, origin, None, now());
            return Ok(None);
        }
        let mut event = db::NewEvent::new(now(), origin);
        event.privacy_policy = policy;
        event.provenance_parent_id = parent;
        event.source_app.bundle_id.clone_from(&source.bundle_id);
        event.source_app.exe = (!source.executable.is_empty()).then(|| source.executable.clone());
        for item in &snapshot.native {
            event.native.push(db::NativeRepresentation {
                platform: format!("{:?}", item.platform),
                format_name: item.format.clone(),
                item_order: item.item_index.try_into().map_err(io::Error::other)?,
                transfer_semantics: format!("{:?}", item.transfer),
                payload: &item.bytes,
            });
        }
        for item in snapshot.derive() {
            event.derived.push(db::DerivedRepresentation {
                searchable_text: item.searchable_text,
                plain_text: item.plain_text,
                html_preview: item.html_fragment,
                ..Default::default()
            });
        }
        event.derived[0].ocr = spans
            .iter()
            .map(|s| db::OcrSpan {
                text: s.text.clone(),
                x: s.x,
                y: s.y,
                w: s.w,
                h: s.h,
                confidence: s.confidence.into(),
            })
            .collect();
        let preview = if self.vault {
            None
        } else {
            snapshot
                .native
                .iter()
                .find(|n| matches!(n.format.as_str(), "public.png" | "image/png" | "PNG"))
                .and_then(|n| {
                    crate::image::Image::decode(io::Cursor::new(&n.bytes))
                        .and_then(|i| i.thumbnail())
                        .ok()
                })
                .or_else(|| {
                    snapshot
                        .native
                        .iter()
                        .find_map(crate::image::bitmap_thumbnail)
                })
        };
        event.derived[0].thumbnail = preview.as_deref();
        let actions = self.actions(source, snapshot, &mut event)?;
        let id = self.insert_observed(&mut event)?;
        self.run_actions(id, actions, snapshot, &event);
        #[cfg(feature = "sync")]
        self.sync_local(snapshot, policy, origin, Some(id), event.timestamp_ms);
        self.changed();
        Ok(Some(id))
    }

    fn insert_observed(&mut self, event: &mut db::NewEvent<'_>) -> io::Result<EventId> {
        // Subsecond clock corrections can reverse two consecutive copies. Tie
        // them on time so the existing event ID ordering keeps the newest first.
        // Keep expiry, sync and actions on the observed clock, and accept larger
        // changes immediately instead of dating new events far into the future.
        let last = self.last_history_ms;
        let history = self.history()?;
        let observed = event.timestamp_ms;
        if (1..1_000).contains(&last.saturating_sub(observed)) {
            event.timestamp_ms = last;
        }
        let result = history.insert(event);
        let stored = std::mem::replace(&mut event.timestamp_ms, observed);
        let id = result.map_err(io::Error::other)?;
        self.last_history_ms = stored;
        Ok(id)
    }

    pub fn search(
        &mut self,
        query: &ipc::HistorySearchDto,
    ) -> io::Result<ipc::HistorySearchResultsDto> {
        let paused = self.paused;
        let thumbnails = self.data.join("thumbnails");
        let history = self.history()?;
        let mut search = db::Search::new(&query.query);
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
        let rows = history.search(search).map_err(io::Error::other)?;
        let mut page = ipc::HistorySearchResultsDto {
            hits: Vec::new(),
            next_cursor: None,
            paused,
            total_events: history.count().map_err(io::Error::other)?,
        };
        let mut remaining = ipc::MAX_FRAME - 1024;
        let mut cursor = None;
        for row in rows {
            let Some(event) = history.get(row.event_id).map_err(io::Error::other)? else {
                continue;
            };
            let hit = hit(
                event,
                &thumbnails,
                row.highlights.into_iter().map(|(_, s)| s),
            );
            let bytes = 128
                + hit.preview_text.len()
                + hit.source_app.as_ref().map_or(0, String::len)
                + hit.thumbnail_path.as_ref().map_or(0, String::len)
                + hit.format_names.iter().map(|s| s.len() + 5).sum::<usize>()
                + hit
                    .ocr_highlights
                    .iter()
                    .map(|s| s.text.len() + 42)
                    .sum::<usize>();
            if bytes > remaining {
                if cursor.is_none() {
                    return Err(io::Error::other("history hit exceeds frame limit"));
                }
                page.next_cursor = cursor;
                break;
            }
            remaining -= bytes;
            let c = row.cursor;
            cursor = Some(ipc::HistoryCursorDto {
                quality: c.quality,
                uses: c.uses,
                recency: c.recency,
                id: c.id,
            });
            page.hits.push(hit);
        }
        if page.hits.len() == usize::from(query.limit) {
            page.next_cursor = cursor;
        }
        Ok(page)
    }

    pub(super) fn paste(&mut self, id: EventId, plain: bool, path: bool) -> io::Result<()> {
        let db = self.history()?;
        let event = db
            .get(id)
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
        let mut snapshot = native_snapshot(db, event.native, None)?;
        if !path && !plain {
            self.apply_paste_rules(&mut snapshot, &event.source_app, event.privacy_policy)?;
        }
        if path || (event.origin == Origin::Capture && !plain) {
            let png = snapshot
                .native
                .into_iter()
                .find(|n| matches!(n.format.as_str(), "public.png" | "PNG" | "image/png"))
                .ok_or(io::ErrorKind::Unsupported)?
                .bytes;
            let image = crate::image::Image::decode(io::Cursor::new(&png))?;
            self.image_clipboard()?
                .copy_image(SnapshotId(id.0), png, &image, path)?;
        } else {
            self.clipboard()?.restore(snapshot, plain)?;
        }
        self.history()?
            .record_use(id, now())
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn act(&mut self, action: Action) -> io::Result<Message> {
        match action {
            Action::SetPaused(paused) => {
                if self.paused != paused
                    && let Some(clipboard) = &self.clipboard
                    && let Err(e) = clipboard.checkpoint(paused)
                {
                    // A failed resume stays paused. Confirm the actual
                    // coordinator state back to the optimistic tray.
                    self.changed();
                    return Err(e);
                }
                self.paused = paused;
            }
            Action::Paste {
                event_id,
                plain_text,
            } => self.paste(event_id, plain_text, false)?,
            Action::Copy { event_id } => self.paste(event_id, false, false)?,
            Action::CopyTransformed {
                event_id,
                transform,
            } => {
                let platform = self.clipboard()?.platform();
                let snapshot =
                    transformed_snapshot(self.history()?, event_id, transform, platform)?;
                self.clipboard()?.restore(snapshot, false)?;
                self.history()?
                    .record_use(event_id, now())
                    .map_err(io::Error::other)?;
            }
            Action::CopyPath { event_id } => self.paste(event_id, false, true)?,
            Action::ToggleFavorite { event_id } | Action::TogglePin { event_id } => {
                let db = self.history()?;
                let event = db
                    .get(event_id)
                    .map_err(io::Error::other)?
                    .ok_or(io::ErrorKind::NotFound)?;
                if matches!(action, Action::ToggleFavorite { .. }) {
                    db.set_favorite(event_id, !event.favorite)
                } else {
                    db.set_pinned(event_id, !event.pinned)
                }
                .map_err(io::Error::other)?;
            }
            Action::Delete { event_id } => {
                if !self.history()?.delete(event_id).map_err(io::Error::other)? {
                    return Err(io::ErrorKind::NotFound.into());
                }
            }
            Action::PruneExpired => {
                self.history()?
                    .prune(now(), None)
                    .map_err(io::Error::other)?;
            }
        }
        // Publishing a transform leaves the source and the current preview
        // intact. A HistoryChanged broadcast would clear the open inspector.
        if !matches!(action, Action::CopyTransformed { .. }) {
            self.changed();
        }
        Ok(Message::HistoryActionResult(ipc::HistoryActionResultDto {
            ok: true,
            paused: self.paused,
            message: "ok".into(),
        }))
    }

    pub(super) fn desktop_clipboard_status(&mut self) -> io::Result<Message> {
        let reply = self.history_request(&Message::ClipboardStatusRequest)?;
        match reply {
            Message::ClipboardStatusResponse(status) if self.clipboard.is_none() => {
                Ok(Message::ClipboardMonitorOffline {
                    status,
                    disabled: self.monitor_disabled,
                })
            }
            _ => Ok(reply),
        }
    }

    pub fn history_request(&mut self, message: &Message) -> io::Result<Message> {
        match message {
            Message::SettingsRequest(r) => self.settings(r),
            Message::HistoryOrgRequest(r) => self.organize(r, false),
            Message::HistorySearch(query) => self.search(query).map(Message::HistorySearchResults),
            Message::HistoryAction(action) => self.act(*action),
            Message::ClipboardStatusRequest => {
                let mut dto = ipc::ClipboardStatusDto {
                    total_events: self.history()?.count().map_err(io::Error::other)?,
                    paused: self.paused,
                    smart_paste_owned: false,
                    projection: Default::default(),
                    last_app: None,
                };
                if let Some(board) = &mut self.clipboard {
                    (dto.smart_paste_owned, dto.projection) = board.status()?;
                    dto.last_app.clone_from(&board.last_app);
                }
                Ok(Message::ClipboardStatusResponse(dto))
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

#[cfg(test)]
pub(super) fn private_tempdir() -> io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
    }
    #[cfg(not(unix))]
    {
        tempfile::tempdir()
    }
}

#[test]
fn clock_correction_preserves_copy_order_across_search_pages() -> io::Result<()> {
    let root = private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let mut ids = vec![];
    for ms in [10_000, 9_810, 9_905, 10_030] {
        let mut event = db::NewEvent::new(ms, Origin::Clipboard);
        ids.push(agent.insert_observed(&mut event)?);
        assert_eq!(event.timestamp_ms, ms);
    }
    let mut query = db::Search::new("");
    query.limit = 1;
    for expected in ids.into_iter().rev() {
        let page = agent
            .history()?
            .search(query.clone())
            .map_err(io::Error::other)?;
        assert_eq!(page[0].event_id, expected);
        query.after = Some(page[0].cursor);
    }
    let id = agent.insert_observed(&mut db::NewEvent::new(1_000, Origin::Clipboard))?;
    let event = agent.history()?.get(id).map_err(io::Error::other)?.unwrap();
    assert_eq!(event.timestamp_ms, 1_000);
    Ok(())
}

#[test]
fn offline_monitors_preserve_counts_and_the_public_status_contract() -> io::Result<()> {
    let root = private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    for disabled in [false, true] {
        agent.monitor_disabled = disabled;
        let Message::ClipboardStatusResponse(public) =
            agent.history_request(&Message::ClipboardStatusRequest)?
        else {
            panic!()
        };
        assert_eq!(
            agent.desktop_clipboard_status()?,
            Message::ClipboardMonitorOffline {
                status: public,
                disabled
            }
        );
    }
    Ok(())
}

#[test]
fn transformed_copy_uses_full_event_text_and_preserves_privacy_markers()
-> Result<(), Box<dyn std::error::Error>> {
    use crisp_clipboard::{ClipboardBackend, MemoryClipboard};
    use ipc::{HistoryOrgRequest, HistoryOrgResponse, TextTransformKind as Tx};

    let root = private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let platform = Platform::Windows;
    let mut board = MemoryClipboard::new(platform);
    let prefix = "x".repeat(ipc::MAX_PREVIEW_BYTES - 1);
    let original = format!("{prefix}📷\n\tend");
    let source = ClipboardSnapshot {
        native: vec![
            NativeRepresentation::plain_text(platform, &original),
            NativeRepresentation::new(
                platform,
                0,
                "CanUploadToCloudClipboard",
                Bytes::from_static(&[0; 4]),
            ),
        ],
    };
    let event_id = agent
        .record_copy(Origin::Clipboard, &Default::default(), &source)?
        .unwrap();
    assert_eq!(agent.hits([event_id])?[0].preview_text.len(), 512);
    for (transform, expected) in [
        (Tx::SingleLine, format!("{prefix}📷 end")),
        (Tx::Uppercase, original.to_uppercase()),
    ] {
        let preview = agent.organize(
            &HistoryOrgRequest::ApplyTransform {
                event_id,
                transform,
            },
            true,
        )?;
        let Message::HistoryOrgResponse(HistoryOrgResponse::Transformed { preview, .. }) = preview
        else {
            panic!("expected transform preview");
        };
        // The four-byte character straddles the limit and must not be split.
        assert_eq!(preview, expected[..ipc::MAX_PREVIEW_BYTES - 1]);
        let full = transformed_snapshot(agent.history()?, event_id, transform, platform)?;
        board.write(&full, None)?.unwrap();
        let copied = board.read()?;
        assert_eq!(copied.plain_text(&[])?.unwrap(), expected);
        assert!(copied.exclusion_flags().exclude_sync);
    }
    assert!(transformed_snapshot(agent.history()?, event_id, Tx::JsonPretty, platform).is_err());
    assert_eq!(
        agent.history()?.get(event_id)?.unwrap().derived[0]
            .plain_text
            .as_deref(),
        Some(original.as_str())
    );
    agent.history()?.delete(event_id)?;
    assert!(transformed_snapshot(agent.history()?, event_id, Tx::SingleLine, platform).is_err());
    Ok(())
}

#[test]
fn clipboard_bitmap_hits_have_png_thumbnails_only_outside_the_vault() -> io::Result<()> {
    use crate::image::Image;

    // Bottom-up 24-bit CF_DIB with one padding byte per row.
    let mut dib = vec![0; 40];
    dib[..16].copy_from_slice(&[40, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0]);
    dib.extend_from_slice(&[4, 5, 6, 0, 1, 2, 3, 0]);
    let mut image = Image {
        size: crisp_core::SizeU32 {
            width: 1,
            height: 2,
        },
        pixels: memmap2::MmapMut::map_anon(8)?,
    };
    image.pixels.copy_from_slice(&[1, 2, 3, 128, 4, 5, 6, 255]);
    for vault in [false, true] {
        let root = private_tempdir()?;
        let (events, _receiver) = std::sync::mpsc::sync_channel(2);
        let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
        if vault {
            agent.vault = true;
            agent.db = Some(
                History::open_vault(root.path().join("vault"), "test").map_err(io::Error::other)?,
            );
        }
        for (platform, format, bytes, alpha) in [
            (
                Platform::Windows,
                "CF_DIB",
                Bytes::copy_from_slice(&dib),
                255,
            ),
            (Platform::Windows, "CF_DIBV5", image.dibv5()?, 128),
            (Platform::X11, "image/bmp", image.bmp()?, 128),
        ] {
            let snapshot = ClipboardSnapshot {
                native: vec![NativeRepresentation::new(platform, 0, format, bytes)],
            };
            let id = agent
                .record_copy(Origin::Clipboard, &Default::default(), &snapshot)?
                .unwrap();
            let hit = agent.hits([id])?.pop().unwrap();
            assert!(hit.has_image);
            if vault {
                assert!(hit.thumbnail_path.is_none(), "{format}");
            } else {
                let preview = Image::open(hit.thumbnail_path.as_deref().unwrap().as_ref())?;
                assert_eq!(preview.size, image.size);
                assert_eq!(
                    &preview.pixels[..],
                    &[1, 2, 3, alpha, 4, 5, 6, 255],
                    "{format}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn maintenance_prunes_expired_rows_and_idle_paths() -> io::Result<()> {
    use std::fs;
    let root = private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let mut event = db::NewEvent::new(1, Origin::Capture);
    event.expiry_ms = Some(2);
    agent.history()?.insert(&event).map_err(io::Error::other)?;
    let store = crisp_clipboard::TempPngStore::new(root.path().join("tmp-pngs"))?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(store.directory())?;
    let expired = store
        .directory()
        .join("crisp-0123456789abcdef0123456789abcdef.png");
    let current = store
        .directory()
        .join("crisp-0123456789abcdef0123456789abcdee.png");
    fs::File::create_new(&expired)?.set_modified(SystemTime::now() - crisp_clipboard::PNG_TTL)?;
    fs::write(&current, b"current")?;
    agent.maintain()?;
    assert_eq!(agent.history()?.count().map_err(io::Error::other)?, 0);
    assert!(!expired.exists());
    assert!(current.exists());
    Ok(())
}

#[test]
fn missing_vault_writer_never_opens_plaintext_history() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    agent.vault = true;
    agent.maintenance = Some(std::thread::spawn(|| None));
    assert!(agent.history().is_err());
    assert!(agent.history().is_err());
    assert!(!root.path().join("history.sqlite3").exists());
    Ok(())
}

#[test]
fn recalled_edits_and_ocr_keep_their_capture_parent() -> io::Result<()> {
    let root = private_tempdir()?;
    let (events, _receiver) = std::sync::mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_path_buf());
    let source = ForegroundAppIdentity::default();
    let clip = ClipboardSnapshot {
        native: vec![NativeRepresentation::plain_text(Platform::MacOs, "test")],
    };
    let parent = agent
        .record_capture(&source, &clip, &[], None, false)?
        .unwrap();
    let spans = [ipc::OcrHighlightDto {
        text: "test".into(),
        x: 0.,
        y: 0.,
        w: 1.,
        h: 1.,
        confidence: 1.,
    }];
    for (text, copied) in [(&[][..], true), (&spans[..], false)] {
        let id = agent
            .record_capture(&source, &clip, text, Some(parent), copied)?
            .unwrap();
        let event = agent.history()?.get(id).map_err(io::Error::other)?.unwrap();
        assert_eq!(event.provenance_parent_id, Some(parent));
        assert_eq!(event.derived[0].ocr.len(), text.len());
    }
    Ok(())
}
