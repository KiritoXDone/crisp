use crate::{Message, dto::*, invalid};
use crisp_core::{EventId, RectI32};
use serde::{
    Deserialize, Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use std::{fmt, io, marker::PhantomData};

const MAX_COUNTDOWN_SECS: u8 = 10;

/// Even a small frame can claim an enormous count, or encode many empty
/// strings. Reject oversized counts before reserving space for their elements.
pub(crate) fn bounded_vec<'de, D, T, const MAX: usize>(de: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct List<T, const MAX: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for List<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {MAX} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let hint = seq.size_hint().unwrap_or(0);
            if hint > MAX {
                return Err(A::Error::invalid_length(hint, &self));
            }
            // A truncated payload might contain far fewer elements than claimed.
            let mut values = Vec::with_capacity(hint.min(64));
            while let Some(value) = seq.next_element()? {
                if values.len() == MAX {
                    return Err(A::Error::invalid_length(MAX + 1, &self));
                }
                values.push(value);
            }
            Ok(values)
        }
    }

    de.deserialize_seq(List::<T, MAX>(PhantomData))
}

fn validate_pin(pin: &PinOpenDto) -> io::Result<()> {
    if let Some(desc) = &pin.snapshot_desc {
        desc.validate()?;
    }
    validate_qrs(&pin.qr_payloads)
}

fn valid_rect(rect: RectI32) -> bool {
    !rect.size.is_empty() && rect.end().is_some()
}

fn normalized(x: f64, y: f64, w: f64, h: f64) -> bool {
    // Range checks also exclude NaN and both infinities. Only the sums
    // tolerate rounding at the image edge.
    [x, y, w, h].into_iter().all(|v| (0.0..=1.0).contains(&v))
        && w > 0.0
        && h > 0.0
        && x + w <= 1.0 + 1e-6
        && y + h <= 1.0 + 1e-6
}

fn validate_spans(spans: &[OcrHighlightDto]) -> io::Result<()> {
    if spans.len() > MAX_SPANS
        || spans
            .iter()
            .any(|s| !normalized(s.x, s.y, s.w, s.h) || !(0.0..=1.0).contains(&s.confidence))
    {
        return Err(invalid("invalid OCR highlights"));
    }
    Ok(())
}

fn validate_qrs(qrs: &[QrDto]) -> io::Result<()> {
    if qrs.len() > MAX_QRS || qrs.iter().any(|q| !normalized(q.x, q.y, q.w, q.h)) {
        return Err(invalid("invalid QR payloads"));
    }
    Ok(())
}

fn require(valid: bool, reason: &'static str) -> io::Result<()> {
    if valid { Ok(()) } else { Err(invalid(reason)) }
}

fn valid_event(id: EventId) -> bool {
    (1..=i64::MAX as u64).contains(&id.0)
}

fn label(value: &str, limit: usize) -> bool {
    value.len() <= limit && !value.trim().is_empty() && !value.chars().any(char::is_control)
}

fn semantic_query(query: &str, limit: u16) -> bool {
    (1..=MAX_HITS).contains(&usize::from(limit)) && label(query, MAX_QUERY_BYTES)
}

fn name(value: &str) -> bool {
    label(value, MAX_NAME_BYTES)
}

fn shortcut_list(value: &str, limit: usize) -> bool {
    value.len() <= MAX_SHORTCUT_ALIASES * (limit + SHORTCUT_SEPARATOR.len())
        && value
            .split(SHORTCUT_SEPARATOR)
            .enumerate()
            .all(|(i, stroke)| i < MAX_SHORTCUT_ALIASES && label(stroke, limit))
}

fn valid_global_binding(binding: &HotkeyBindingDto) -> bool {
    binding
        .shortcut
        .as_deref()
        .is_none_or(|s| shortcut_list(s, 64) && s.bytes().all(|c| (0x20..0x7f).contains(&c)))
}

fn path(value: &str) -> bool {
    label(value, MAX_PATH_BYTES)
}

fn valid_org_request(request: &HistoryOrgRequest) -> bool {
    use HistoryOrgRequest::*;
    match request {
        ListFolders | ListTags | ListSnippets | QueuePopNext | QueueClear | QueueStatus => true,
        CreateFolder {
            parent_id,
            name: title,
        } => parent_id.is_none_or(|id| id > 0) && name(title),
        DeleteFolder(id) => *id > 0,
        MoveToFolder {
            event_id,
            folder_id,
        } => valid_event(*event_id) && folder_id.is_none_or(|id| id > 0),
        AddTag { event_id, tag } | RemoveTag { event_id, tag } => {
            valid_event(*event_id) && name(tag)
        }
        SetSnippet { event_id, shortcut } => valid_event(*event_id) && name(shortcut),
        RemoveSnippet(id)
        | GetTimeline(id)
        | GetFormats(id)
        | QueueEnqueue(id)
        | ApplyTransform { event_id: id, .. } => valid_event(*id),
        SemanticSearch { query, limit } => semantic_query(query, *limit),
    }
}

fn validate_highlights(spans: &[OcrHighlightDto]) -> io::Result<()> {
    validate_spans(spans)?;
    require(
        spans.iter().all(|s| s.text.len() <= MAX_PREVIEW_BYTES),
        "oversized OCR text",
    )
}

fn validate_hits(hits: &[HistoryHitDto]) -> io::Result<()> {
    require(hits.len() <= MAX_HITS, "too many history hits")?;
    for hit in hits {
        require(
            valid_event(hit.event_id)
                && hit
                    .source_app
                    .as_ref()
                    .is_none_or(|app| app.len() <= MAX_WINDOW_TITLE_BYTES)
                && hit.preview_text.len() <= MAX_PREVIEW_BYTES
                && hit.format_names.len() <= MAX_FORMATS
                && hit
                    .format_names
                    .iter()
                    .all(|f| label(f, MAX_WINDOW_TITLE_BYTES))
                && hit.thumbnail_path.as_deref().is_none_or(path),
            "invalid history hit metadata",
        )?;
        validate_highlights(&hit.ocr_highlights)?;
    }
    Ok(())
}

fn validate_org_response(response: &HistoryOrgResponse) -> io::Result<()> {
    use HistoryOrgResponse::*;
    let valid = match response {
        Tags(items) => {
            items.len() <= MAX_ORG_ITEMS && items.iter().all(|(tag, count)| name(tag) && *count > 0)
        }
        Folders(items) => {
            items.len() <= MAX_ORG_ITEMS
                && items.iter().all(|f| {
                    f.id > 0 && f.parent_id.is_none_or(|p| p > 0 && p != f.id) && name(&f.name)
                })
        }
        Snippets(items) => {
            items.len() <= MAX_ORG_ITEMS
                && items.iter().all(|s| {
                    valid_event(s.event_id)
                        && name(&s.shortcut)
                        && s.preview.len() <= MAX_PREVIEW_BYTES
                })
        }
        Timeline(items) => {
            items.len() <= MAX_ORG_ITEMS
                && items.iter().all(|node| {
                    valid_event(node.event_id)
                        && node
                            .provenance_parent_id
                            .is_none_or(|p| valid_event(p) && p < node.event_id)
                        && node.preview.len() <= MAX_PREVIEW_BYTES
                })
        }
        Formats(items) => {
            items.len() <= MAX_FORMATS
                && items.iter().all(|f| {
                    name(&f.platform)
                        && label(&f.format_name, MAX_WINDOW_TITLE_BYTES)
                        && name(&f.transfer_semantics)
                })
        }
        Transformed { event_id, preview } => {
            valid_event(*event_id) && preview.len() <= MAX_PREVIEW_BYTES
        }
        Queue(ids) => ids.len() <= MAX_ORG_ITEMS && ids.iter().copied().all(valid_event),
        QueueNext(id) => id.is_none_or(valid_event),
        SemanticHits(hits) => return validate_hits(hits),
        Ack(text) => text.len() <= MAX_PREVIEW_BYTES,
    };
    require(valid, "invalid history organization response")
}

fn valid_rule(rule: &ActionRuleDto) -> bool {
    name(&rule.id)
        && name(&rule.trigger)
        && rule.match_pattern.len() <= MAX_QUERY_BYTES
        && !rule.match_pattern.contains('\0')
        && label(&rule.action, MAX_QUERY_BYTES)
}

// Match crisp-sync's 32-byte device IDs and six decimal SAS digits without
// importing the optional sync implementation into the core binary.
fn device_id(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn address(value: &str) -> bool {
    // Allow both numeric endpoints and Tailscale DNS names. Resolution and
    // connection policy belong to the sync worker.
    !value.is_empty()
        && value.len() <= MAX_NAME_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]%".contains(&b))
}

fn endpoint(value: &str) -> Option<bool> {
    use crisp_core::sync_route::{RouteKind, classify_endpoint};
    let addr = value.parse().ok()?;
    Some(classify_endpoint(addr)? == RouteKind::Tailscale)
}

fn ordered_endpoints<'a>(addrs: impl Iterator<Item = (&'a str, Option<bool>)>) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut tail = false;
    for (addr, expected) in addrs {
        let Ok(parsed) = addr.parse::<std::net::SocketAddr>() else {
            return false;
        };
        let Some(class) = crisp_core::sync_route::classify_endpoint(parsed) else {
            return false;
        };
        let kind = class == crisp_core::sync_route::RouteKind::Tailscale;
        if expected.is_some_and(|k| k != kind)
            || tail && !kind
            || !seen.insert(parsed)
            || seen.len() > MAX_SYNC_ROUTES
        {
            return false;
        }
        tail = kind;
    }
    true
}

fn valid_route_peer(entry: &SyncRoutePeerDto) -> bool {
    let peer = &entry.peer;
    let routes = &entry.routes;
    let primary = routes.iter().find(|r| r.active).or_else(|| {
        // A LAN hint can precede the first saved route without being promoted.
        routes.iter().find(|r| {
            r.address == peer.address
                && (!peer.paired || r.source != SyncRouteSourceDto::Discovered)
        })
    });
    device_id(&peer.device_id_hex)
        && name(&peer.name)
        && primary
            .is_some_and(|p| p.address == peer.address && p.via_tailscale == peer.via_tailscale)
        && routes.iter().filter(|r| r.active).count() <= 1
        && routes.iter().all(|r| {
            let hint = r.source == SyncRouteSourceDto::Discovered;
            (!r.active || !hint) && (peer.paired || hint)
        })
        && ordered_endpoints(
            routes
                .iter()
                .map(|r| (r.address.as_str(), Some(r.via_tailscale))),
        )
}

fn valid_sync_response(response: &SyncControlResponse) -> bool {
    use SyncControlResponse::*;
    match response {
        Status {
            device_id_hex,
            listen_addr,
            ..
        } => device_id(device_id_hex) && listen_addr.as_deref().is_none_or(address),
        Peers(peers) => {
            peers.len() <= MAX_SYNC_PEERS
                && peers
                    .iter()
                    .all(|p| device_id(&p.device_id_hex) && name(&p.name) && address(&p.address))
        }
        RouteStatus {
            enabled,
            device_id_hex,
            listen_addrs,
            paired_count,
            ..
        } => {
            device_id(device_id_hex)
                && *enabled != listen_addrs.is_empty()
                && *paired_count <= MAX_SYNC_PEERS as u32
                && ordered_endpoints(listen_addrs.iter().map(|a| (a.as_str(), None)))
        }
        RoutePeers(peers) => peers.len() <= MAX_SYNC_PEERS && peers.iter().all(valid_route_peer),
        ProbeResult {
            device_id_hex,
            selected_address,
            selected_via_tailscale,
            routes,
        } => {
            let chosen = routes.iter().find(|r| r.reachable);
            device_id(device_id_hex)
                && !routes.is_empty()
                && chosen.map(|r| &r.address) == selected_address.as_ref()
                && chosen.map(|r| r.via_tailscale) == *selected_via_tailscale
                && routes.iter().all(|r| {
                    r.reachable == r.rtt_ms.is_some()
                        && r.reachable == r.error.is_none()
                        && r.error.as_ref().is_none_or(|s| label(s, MAX_NAME_BYTES))
                })
                && ordered_endpoints(
                    routes
                        .iter()
                        .map(|r| (r.address.as_str(), Some(r.via_tailscale))),
                )
        }
        PairingChallenge {
            peer_id_hex,
            sas,
            challenge_id,
        } => {
            device_id(peer_id_hex)
                && sas.len() == 6
                && sas.bytes().all(|b| b.is_ascii_digit())
                && challenge_id.len() == 16
                && challenge_id.bytes().all(|b| b.is_ascii_hexdigit())
        }
        SasPrompt { peer_id_hex, sas } => {
            device_id(peer_id_hex) && sas.len() == 6 && sas.bytes().all(|b| b.is_ascii_digit())
        }
        Ack(text) => text.len() <= MAX_PREVIEW_BYTES,
    }
}

impl PinFileDto {
    /// Build fresh metadata at each trust boundary without reading the file.
    pub fn from_path(target: &std::path::Path) -> io::Result<Self> {
        let metadata = target.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let file = Self {
            path: target.to_str().ok_or(io::ErrorKind::InvalidInput)?.into(),
            file_name: target
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(io::ErrorKind::InvalidInput)?
                .into(),
            byte_len: metadata.len(),
        };
        file.validate()?;
        Ok(file)
    }

    /// Do not allow the displayed file name to disguise the drag target.
    /// File existence is checked at gesture time, outside the wire decoder.
    pub fn validate(&self) -> io::Result<()> {
        let target = std::path::Path::new(&self.path);
        require(
            path(&self.path)
                && name(&self.file_name)
                && target.is_absolute()
                && target.file_name().and_then(|s| s.to_str()) == Some(&self.file_name),
            "invalid file pin",
        )
    }
}

impl UiPreferencesDto {
    /// Apply the same limits to saved JSON and control frames.
    pub fn validate(&self) -> io::Result<()> {
        require(
            self.hidden_tools.len() <= MAX_HIDDEN_TOOLS
                && self.hidden_tools.iter().all(|tool| name(tool))
                && self.controls.toolbar.len() <= MAX_HIDDEN_TOOLS
                && self
                    .controls
                    .toolbar
                    .iter()
                    .enumerate()
                    .all(|(i, (id, _))| {
                        name(id)
                            && id.len() <= 48
                            && !self.controls.toolbar[..i]
                                .iter()
                                .any(|(other, _)| other == id)
                    })
                && self.controls.shortcuts.len() <= MAX_WINDOW_SHORTCUTS
                && self
                    .controls
                    .shortcuts
                    .iter()
                    .enumerate()
                    .all(|(i, (id, chord))| {
                        name(id)
                            && id.len() <= 48
                            && !self.controls.shortcuts[..i]
                                .iter()
                                .any(|(other, _)| other == id)
                            && chord.as_ref().is_none_or(|s| shortcut_list(s, 48))
                    }),
            "invalid hidden tools",
        )
    }
}

impl Message {
    /// Apply identical constraints to locally constructed and decoded messages.
    pub(crate) fn validate(&self) -> io::Result<()> {
        if let Self::PinLayout(layout) | Self::PinRestore { layout, .. } = self {
            require(
                valid_rect(layout.bounds)
                    && layout.bounds.size.width <= 16384
                    && layout.bounds.size.height <= 16384
                    && (0.25..=4.).contains(&layout.zoom)
                    && (0.25..=1.).contains(&layout.opacity),
                "invalid pin layout",
            )?;
        }
        match self {
            Self::CaptureRecall { offset } => require(*offset < 256, "invalid recall offset")?,
            Self::ReopenCapture(event) => require(event.0 != 0, "invalid capture event")?,
            Self::ExportPdfRequest {
                inputs,
                output,
                split_tall_height,
                ..
            } => require(
                (1..=MAX_PDF_INPUTS).contains(&inputs.len())
                    && inputs.iter().all(|input| path(input))
                    && path(output)
                    && *split_tall_height != Some(0),
                "invalid PDF export",
            )?,
            Self::PinOpenFile(pin) => pin.validate()?,
            Self::ExportBatchPngs {
                inputs,
                output_dir,
                scale,
            } => require(
                (1..=MAX_BATCH_INPUTS).contains(&inputs.len())
                    && inputs.iter().all(|input| path(input))
                    && path(output_dir)
                    && matches!(
                        scale,
                        BatchScaleDto::Original
                            | BatchScaleDto::Percent(1..=100)
                            | BatchScaleDto::MaxDimension(1..)
                    ),
                "invalid batch PNG export",
            )?,
            Self::UpdateUiPreferences(prefs) | Self::UiPreferencesState(prefs) => {
                prefs.validate()?
            }
            Self::SyncManifest(metadata) => {
                require(metadata.len() <= 128 * 1024, "oversized sync manifest")?
            }
            Self::OwnedImagePath(value) => require(
                path(value) && std::path::Path::new(value).is_absolute(),
                "invalid owned path",
            )?,
            Self::ExportMedia {
                frames,
                output,
                frame_ms,
                trim_start_ms,
                trim_end_ms,
                ..
            } => {
                let duration = u64::from(*frame_ms) * frames.len() as u64;
                let end = trim_end_ms.unwrap_or(duration);
                require(
                    (1..=4096).contains(&frames.len())
                        && frames.iter().all(|p| path(p))
                        && path(output)
                        && trim_start_ms.unwrap_or(0) < end
                        && end <= duration,
                    "invalid media job",
                )?;
            }
            Self::MathSvgRequest(spans) => validate_highlights(spans)?,
            Self::MathSvgResponse(items) => require(
                items.len() <= MAX_SPANS
                    && items.iter().all(|(e, svg)| {
                        normalized(e.x, e.y, e.w, e.h)
                            && e.latex.len() <= MAX_PREVIEW_BYTES
                            && svg.len() <= MAX_TEXT_BYTES
                    }),
                "invalid SVG result",
            )?,
            Self::ExportApng {
                frames,
                frame_ms,
                output,
            } if frames.is_empty()
                || frames.len() > 4096
                || *frame_ms == 0
                || output.is_empty() =>
            {
                return Err(invalid("invalid APNG job"));
            }
            Self::SnapshotReady(desc) => {
                desc.validate()?;
            }
            Self::OverlayOpen {
                display_count,
                windows,
                ..
            } => {
                if *display_count == 0
                    || windows.len() > MAX_WINDOWS
                    || windows
                        .iter()
                        .any(|w| !valid_rect(w.bounds) || w.title.len() > MAX_WINDOW_TITLE_BYTES)
                {
                    return Err(invalid("invalid overlay geometry or window list"));
                }
            }
            Self::SnapshotCommit { decoration, .. } if decoration.generation.0 == 0 => {
                return Err(invalid("invalid snapshot commit generation"));
            }
            Self::OverlayCommit(commit) | Self::SnapshotCommit { commit, .. } => {
                if commit.display_id.0 == 0 || !valid_rect(commit.crop) {
                    return Err(invalid("invalid overlay crop or snapshot"));
                }
            }
            Self::PinOpen(pin) => validate_pin(pin)?,
            Self::PinRestore { pin, .. } => validate_pin(pin)?,
            Self::HistoryAction(HistoryActionDto::CopyTransformed { event_id, .. }) => {
                require(valid_event(*event_id), "invalid transform event")?;
            }
            Self::HistorySemantic { query, limit, .. } => {
                require(semantic_query(query, *limit), "invalid semantic query")?;
            }
            Self::HistorySearch(search) | Self::HistoryBrowse { search, .. } => {
                if !(1..=MAX_HITS).contains(&usize::from(search.limit))
                    || search.query.len() > MAX_QUERY_BYTES
                {
                    return Err(invalid("invalid search limit or query length"));
                }
            }
            Self::HistorySearchResults(page) => {
                if page.hits.len() > MAX_HITS {
                    return Err(invalid("too many history hits"));
                }
                for hit in &page.hits {
                    if hit.format_names.len() > MAX_FORMATS {
                        return Err(invalid("too many clipboard formats"));
                    }
                    validate_spans(&hit.ocr_highlights)?;
                }
            }
            Self::DetectPii { job_id, region } => require(
                *job_id != 0
                    && valid_rect(*region)
                    && region.size.width >= 2
                    && region.size.height >= 2,
                "invalid PII selection",
            )?,
            Self::VisionRequest { languages, .. } if languages.len() > MAX_LANGUAGES => {
                return Err(invalid("too many vision languages"));
            }
            Self::VisionResponse(result) => {
                validate_spans(&result.spans)?;
                validate_qrs(&result.qrs)?;
                if result.pii_boxes.len() > MAX_SPANS
                    || result
                        .pii_boxes
                        .iter()
                        .any(|b| !normalized(b.x, b.y, b.w, b.h))
                {
                    return Err(invalid("invalid PII boxes"));
                }
            }
            Self::HistoryOrgRequest(request) => {
                require(
                    valid_org_request(request),
                    "invalid history organization request",
                )?;
            }
            Self::HistoryOrgResponse(response) => validate_org_response(response)?,
            Self::PinWorkspaceRequest(request) => match request {
                PinWorkspaceRequest::Save(title) | PinWorkspaceRequest::Restore(title) => {
                    require(name(title), "invalid workspace name")?;
                }
                PinWorkspaceRequest::List => {}
            },
            Self::PinWorkspaceResponse(response) => {
                let valid = match response {
                    PinWorkspaceResponse::Workspaces(items) => {
                        items.len() <= MAX_ORG_ITEMS && items.iter().all(|s| name(s))
                    }
                    PinWorkspaceResponse::Ack(text) => text.len() <= MAX_PREVIEW_BYTES,
                };
                require(valid, "invalid pin workspace response")?;
            }
            Self::ShelfAdd(id) | Self::ShelfRemove(id) => {
                require(valid_event(*id), "invalid shelf event")?;
            }
            Self::ShelfState(hits) => validate_hits(hits)?,
            Self::CollageOpen(ids) => require(
                ids.len() <= MAX_HITS && ids.iter().copied().all(valid_event),
                "invalid collage events",
            )?,
            Self::CollageExport {
                paths,
                layout,
                output,
            } => require(
                !paths.is_empty()
                    && paths.len() <= MAX_HITS
                    && paths.iter().all(|p| path(p))
                    && name(layout)
                    && path(output),
                "invalid collage export",
            )?,
            Self::SplitImageRequest {
                input,
                slices,
                output_dir,
                ..
            } => require(
                *slices > 0 && path(input) && path(output_dir),
                "invalid image split",
            )?,
            Self::ScrollCaptureStart(region) => {
                require(valid_rect(*region), "invalid scroll capture region")?;
            }
            Self::ScrollCaptureStatus { output_path, .. }
            | Self::RecordStatus { output_path, .. } => {
                require(
                    output_path.as_deref().is_none_or(path),
                    "invalid output path",
                )?;
            }
            Self::RecordStart {
                region,
                fps,
                output_path,
                ..
            } => require(
                valid_rect(*region) && *fps > 0 && path(output_path),
                "invalid recording settings",
            )?,
            Self::RecordStop {
                trim_start_ms,
                trim_end_ms,
            } => require(
                trim_end_ms.is_none_or(|end| end > trim_start_ms.unwrap_or(0)),
                "invalid recording trim interval",
            )?,
            Self::RecordPausedState { countdown_secs, .. } => require(
                *countdown_secs <= MAX_COUNTDOWN_SECS,
                "invalid recording countdown",
            )?,
            Self::RecordStartOptions(options) => require(
                valid_rect(options.region)
                    && (1..=60).contains(&options.fps)
                    && (!options.capture_audio || options.format.is_mp4())
                    && options.countdown_secs <= MAX_COUNTDOWN_SECS
                    && options.output_path.as_deref().is_none_or(path),
                "invalid recording options",
            )?,
            Self::RecordPreviewReady(preview) | Self::RecordPreviewWithAudio(preview) => require(
                (1..=MAX_PREVIEW_FRAMES).contains(&preview.timestamps_ms.len())
                    && (!matches!(self, Self::RecordPreviewWithAudio(_))
                        || preview.format.is_mp4())
                    && preview.total_frames as usize == preview.timestamps_ms.len()
                    && preview.duration_ms > 0
                    && preview.width > 0
                    && preview.height > 0
                    && (1..=60).contains(&preview.fps)
                    && path(&preview.default_output_path)
                    && preview.timestamps_ms.is_sorted()
                    && preview
                        .timestamps_ms
                        .last()
                        .is_some_and(|&t| t <= preview.duration_ms),
                "invalid recording preview",
            )?,
            Self::RecordPreviewSeek(index) => require(
                (*index as usize) < MAX_PREVIEW_FRAMES,
                "invalid preview frame index",
            )?,
            Self::RecordPreviewExport(export) => {
                require(
                    export.trim_start_ms < export.trim_end_ms
                        && export.output_path.as_deref().is_none_or(path),
                    "invalid recording preview export",
                )?;
                if let CaptureCommitAction::SavePng(Some(target)) = &export.action {
                    require(path(target), "invalid recording action path")?;
                }
            }
            Self::LiveRegionFrame(frame) => require(
                (!frame.active || valid_rect(frame.region))
                    && frame.countdown_secs <= MAX_COUNTDOWN_SECS,
                "invalid live region frame",
            )?,
            Self::TranslationModelsRequest(input) => require(
                matches!(
                    input.provider.as_str(),
                    "openai" | "responses" | "messages" | "ollama"
                ) && label(&input.endpoint, 4096)
                    && (!input.use_saved_key || input.key.is_none())
                    && (input.provider != "ollama"
                        || (!input.use_saved_key && input.key.is_none()))
                    && input
                        .key
                        .as_deref()
                        .is_none_or(TranslationKeyDto::valid_key),
                "invalid model lookup",
            )?,
            Self::TranslationModels(list) => require(
                list.ids.len() <= crisp_core::translation::MAX_MODELS
                    && list
                        .ids
                        .iter()
                        .all(|s| crisp_core::translation::valid_model(s)),
                "invalid translation model list",
            )?,
            Self::TranslationKey(input) => require(
                matches!(
                    input.provider.as_str(),
                    "openai" | "responses" | "messages" | "deepl"
                ) && label(&input.endpoint, 4096)
                    && input.model.as_deref().is_none_or(|s| label(s, 256))
                    && (!matches!(input.provider.as_str(), "responses" | "messages")
                        || input.model.is_some())
                    && TranslationKeyDto::valid_key(&input.key),
                "invalid translation credential",
            )?,
            Self::TranslationConfig(options) => require(
                options.provider.as_deref().is_none_or(|s| label(s, 32))
                    && options
                        .endpoint
                        .as_deref()
                        .is_none_or(|s| s.is_empty() || label(s, 4096))
                    && options
                        .model
                        .as_deref()
                        .is_none_or(|s| s.is_empty() || label(s, 256))
                    && options
                        .api_key_env
                        .as_deref()
                        .is_none_or(|s| s.is_empty() || label(s, 256))
                    && options
                        .api_key_file
                        .as_deref()
                        .is_none_or(|s| s.is_empty() || path(s))
                    && options
                        .pack_dir
                        .as_deref()
                        .is_none_or(|s| s.is_empty() || path(s))
                    && !(options.api_key_env.is_some() && options.api_key_file.is_some()),
                "invalid translation settings",
            )?,
            Self::TranslationInfo(text) => require(label(text, 65536), "invalid translation info")?,
            Self::TranslationError(text) => {
                require(label(text, 1024), "invalid translation error")?
            }
            Self::TranslateWithProvider {
                spans,
                target_lang,
                provider,
                ..
            } => {
                require(
                    label(provider, 32) && label(target_lang, 64),
                    "invalid translation provider or language",
                )?;
                validate_highlights(spans)?;
            }
            Self::TranslationPackRequired(input) => {
                require(
                    crisp_core::translation::offline_pack(&input.target_lang).is_some(),
                    "invalid offline translation target",
                )?;
                validate_highlights(&input.spans)?;
            }
            Self::TranslateRequest {
                spans, target_lang, ..
            }
            | Self::TranslationChoiceRequired(TranslationInputDto {
                spans, target_lang, ..
            })
            | Self::TranslateFirst {
                input:
                    TranslationInputDto {
                        spans, target_lang, ..
                    },
                ..
            } => {
                require(label(target_lang, 64), "invalid target language")?;
                validate_highlights(spans)?;
            }
            Self::TranslateResponse { blocks, markdown } => require(
                markdown.len() <= MAX_TEXT_BYTES
                    && blocks.len() <= MAX_SPANS
                    && blocks.iter().all(|b| {
                        normalized(b.x, b.y, b.w, b.h)
                            && b.source.len() <= MAX_PREVIEW_BYTES
                            && b.translated.len() <= MAX_PREVIEW_BYTES
                    }),
                "invalid translation result",
            )?,
            Self::MathRequest { spans } => validate_highlights(spans)?,
            Self::MathResponse { expressions } => require(
                expressions.len() <= MAX_SPANS
                    && expressions.iter().all(|e| {
                        normalized(e.x, e.y, e.w, e.h) && e.latex.len() <= MAX_PREVIEW_BYTES
                    }),
                "invalid math result",
            )?,
            Self::SettingsRequest(request) => match request {
                SettingsRequest::ListActionRules => {}
                SettingsRequest::SetActionRule(rule) => {
                    require(valid_rule(rule), "invalid action rule")?
                }
                SettingsRequest::RemoveActionRule(id) => {
                    require(name(id), "invalid action rule id")?
                }
            },
            Self::SettingsResponse(response) => {
                let valid = match response {
                    SettingsResponse::ActionRules(rules) => {
                        rules.len() <= MAX_ACTION_RULES && rules.iter().all(valid_rule)
                    }
                    SettingsResponse::Ack(text) => text.len() <= MAX_PREVIEW_BYTES,
                };
                require(valid, "invalid settings response")?;
            }
            Self::SyncControlRequest(request) => match request {
                SyncControlRequest::Pair { address: addr }
                | SyncControlRequest::ConfirmSas { address: addr, .. } => {
                    require(address(addr), "invalid sync address")?;
                }
                SyncControlRequest::AddRoute {
                    device_id_hex,
                    address,
                }
                | SyncControlRequest::RemoveRoute {
                    device_id_hex,
                    address,
                } => {
                    require(
                        device_id(device_id_hex) && endpoint(address).is_some(),
                        "invalid sync route",
                    )?;
                }
                SyncControlRequest::ProbePeer(id) | SyncControlRequest::Unpair(id) => {
                    require(device_id(id), "invalid device id")?
                }
                SyncControlRequest::Status
                | SyncControlRequest::ListPeers
                | SyncControlRequest::SetEnabled(_) => {}
            },
            Self::SyncControlResponse(response) => {
                require(valid_sync_response(response), "invalid sync response")?;
            }
            Self::HotkeysUpdate(bindings) => require(
                bindings.len() <= MAX_HOTKEYS && bindings.iter().all(valid_global_binding),
                "invalid hotkey bindings",
            )?,
            Self::HotkeysState(state) => require(
                state.bindings.len() <= MAX_HOTKEYS
                    && state.errors.len() <= MAX_HOTKEYS
                    && state.bindings.iter().all(valid_global_binding)
                    && state.errors.iter().all(|e| e.len() <= MAX_PREVIEW_BYTES),
                "invalid hotkeys state",
            )?,
            // Unit messages admit only the empty payload checked by decode_payload.
            Self::TranslationStatus
            | Self::QuickTranslateCapture
            | Self::UiPreferencesRequest
            | Self::HotkeysRequest
            | Self::ShelfOpen
            | Self::ShelfClear
            | Self::FullScreenDrawOpen
            | Self::FullScreenDrawClose
            | Self::ScrollCaptureStop
            | Self::ShortcutRecorder { .. }
            | Self::RecordPause
            | Self::RecordResume
            | Self::RecordPreviewDiscard
            | Self::CaptureSelectScroll
            | Self::CaptureSelectRecord
            | Self::SettingsOpen => {}
            _ => {}
        }
        Ok(())
    }
}
