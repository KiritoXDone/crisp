use crate::{dto::*, invalid, validation::bounded_vec};
use crisp_core::{
    ColorSpaceRef, EventId, Generation, HistoryCollection, PixelFormat, PointI32, Rational,
    RectI32, SessionId, SizeU32, SnapshotId,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 24;
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, PartialEq, Eq)]
pub struct Envelope {
    pub version: u16,
    pub kind: u16,
    pub request_id: u64,
    pub session_id: u64,
    pub payload_len: u32,
}

impl Envelope {
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut header = [0; HEADER_LEN];
        header[0..2].copy_from_slice(&self.version.to_le_bytes());
        header[2..4].copy_from_slice(&self.kind.to_le_bytes());
        header[4..12].copy_from_slice(&self.request_id.to_le_bytes());
        header[12..20].copy_from_slice(&self.session_id.to_le_bytes());
        header[20..24].copy_from_slice(&self.payload_len.to_le_bytes());
        header
    }

    pub fn decode(bytes: [u8; HEADER_LEN]) -> io::Result<Self> {
        let header = Self {
            version: u16::from_le_bytes(bytes[0..2].try_into().unwrap()),
            kind: u16::from_le_bytes(bytes[2..4].try_into().unwrap()),
            request_id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            session_id: u64::from_le_bytes(bytes[12..20].try_into().unwrap()),
            payload_len: u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
        };
        if !Message::known_kind(header.kind) {
            return Err(invalid("unknown message kind"));
        }
        if header.version != VERSION || header.payload_len as usize > MAX_FRAME - HEADER_LEN {
            return Err(invalid("unsupported version or oversized control frame"));
        }
        Ok(header)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDesc {
    pub id: SnapshotId,
    pub generation: Generation,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub byte_len: u64,
    pub format: PixelFormat,
    pub color_space: ColorSpaceRef,
    pub physical_origin: PointI32,
    pub scale: Rational,
    pub handle_slot: u16,
}

impl SnapshotDesc {
    pub fn validate(&self) -> io::Result<usize> {
        let rect = RectI32 {
            origin: self.physical_origin,
            size: SizeU32 {
                width: self.width,
                height: self.height,
            },
        };
        let bpp = self.format.bytes_per_pixel();
        let min_stride = self
            .width
            .checked_mul(bpp)
            .ok_or_else(|| invalid("stride overflow"))?;
        let length = u64::from(self.stride)
            .checked_mul(u64::from(self.height))
            .ok_or_else(|| invalid("size overflow"))?;
        if self.id.0 == 0
            || self.generation.0 == 0
            || self.handle_slot != 0
            || rect.size.is_empty()
            || rect.end().is_none()
            || self.stride < min_stride
            || !self.stride.is_multiple_of(bpp)
            || length != self.byte_len
            || length > isize::MAX as u64
        {
            return Err(invalid("invalid snapshot metadata"));
        }
        Ok(length as usize)
    }

    pub fn key(&self) -> LeaseKey {
        LeaseKey {
            id: self.id,
            generation: self.generation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseKey {
    pub id: SnapshotId,
    pub generation: Generation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub agent_pid: u32,
    pub ui_pid: Option<u32>,
    pub leases: u32,
    pub mapped: u64,
    pub released: u64,
    pub clean_exits: u64,
    pub failed_exits: u64,
    pub last_handoff_ns: u64,
    pub last_release_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    Busy,
    PermissionDenied,
    Unsupported,
    UiDisconnected,
    InvalidRequest,
    CaptureFailed,
    Cancelled,
}

// Keep wire tags independent of Rust enum order. Each payload is a standalone
// postcard value; unit messages have no payload and pixels have no wire type.
macro_rules! messages {
    ($(
        $(#[$doc:meta])*
        $tag:literal => $name:ident $(($(#[$tuple_attr:meta])* $ty:ty $(=> $codec:ident)?))?
        $({ $($(#[$attr:meta])* $field:ident: $ft:ty),+ $(,)? })?
    ),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum Message {
            $($(#[$doc])* $name $(($ty))? $({ $($field: $ft),+ })?),*
        }

        impl Message {
            fn known_kind(kind: u16) -> bool { [$($tag),*].contains(&kind) }

            fn encode(&self) -> io::Result<(u16, Vec<u8>)> {
                self.validate()?;
                match self {
                    $(Self::$name $((messages!(@bind $ty, value)))? $({ $($field),+ })? => {
                        let bytes = messages!(@payload $(($ty, value $(=> $codec)?))? $({ $($field),+ })?);
                        Ok(($tag, bytes))
                    }),*
                }
            }

            fn decode(tag: u16, payload: &[u8]) -> io::Result<Self> {
                let message = match tag {
                    $($tag => messages!(@decode payload, $name $(($(#[$tuple_attr])* $ty $(=> $codec)?))?
                        $({ $($(#[$attr])* $field: $ft),+ })?
                    )),*,
                    _ => return Err(invalid("unknown message kind")),
                };
                message.validate()?;
                Ok(message)
            }
        }
    };
    (@bind $ty:ty, $value:ident) => { $value };
    (@payload ($ty:ty, $value:ident => $codec:ident)) => { $codec::encode($value)? };
    (@payload ($ty:ty, $value:ident)) => { encode_payload($value)? };
    (@payload { $($field:ident),+ }) => { encode_payload(&($($field,)+))? };
    (@payload) => { Vec::new() };
    (@decode $payload:ident, $name:ident ($ty:ty => $codec:ident)) => {
        Self::$name($codec::decode($payload)?)
    };
    (@decode $payload:ident, $name:ident ($(#[$attr:meta])+ $ty:ty)) => {{
        #[derive(Deserialize)]
        struct Field($(#[$attr])+ $ty);
        let Field(value) = decode_payload($payload)?;
        Self::$name(value)
    }};
    (@decode $payload:ident, $name:ident ($ty:ty)) => {
        Self::$name(decode_payload::<$ty>($payload)?)
    };
    // Postcard structs are tuples on the wire. Keep serde field attributes
    // on the decoder so the public variant can use ordinary Vec fields.
    (@decode $payload:ident, $name:ident { $($(#[$attr:meta])* $field:ident: $ft:ty),+ }) => {{
        #[derive(Deserialize)]
        struct Fields { $($(#[$attr])* $field: $ft),+ }
        let Fields { $($field),+ } = decode_payload($payload)?;
        Self::$name { $($field),+ }
    }};
    (@decode $payload:ident, $name:ident) => {{
        decode_payload::<()>($payload)?;
        Self::$name
    }};
}

struct BoundedVec {
    buf: Vec<u8>,
    overflowed: bool,
}

impl Write for BoundedVec {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > (MAX_FRAME - HEADER_LEN).saturating_sub(self.buf.len()) {
            self.overflowed = true;
            return Err(invalid("oversized frame"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_payload<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    // Bound the payload in a single pass so oversized frames fail before
    // allocating past MAX_FRAME - HEADER_LEN or writing any wire bytes.
    let mut out = BoundedVec {
        buf: Vec::new(),
        overflowed: false,
    };
    let ok = postcard::to_io(value, &mut out).is_ok();
    if ok {
        Ok(out.buf)
    } else if out.overflowed {
        Err(invalid("oversized frame"))
    } else {
        Err(invalid("encoding failed"))
    }
}

fn decode_payload<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> io::Result<T> {
    let (value, rest) =
        postcard::take_from_bytes(payload).map_err(|_| invalid("invalid postcard payload"))?;
    if !rest.is_empty() {
        return Err(invalid("unexpected trailing payload"));
    }
    Ok(value)
}

// Postcard structs have no field count. serde(default) handles old JSON, but
// an absent last field on the wire would be an unexpected EOF. Keep sending
// the original v1 payload when the language follows the system.
mod preferences {
    use super::*;

    pub(super) fn encode(prefs: &UiPreferencesDto) -> io::Result<Vec<u8>> {
        if prefs.controls != UiControlsDto::default() {
            encode_payload(prefs)
        } else if prefs.language == UiLanguageDto::System {
            encode_payload(&(prefs.theme, prefs.history_card_layout, &prefs.hidden_tools))
        } else {
            encode_payload(&(
                prefs.theme,
                prefs.history_card_layout,
                &prefs.hidden_tools,
                prefs.language,
            ))
        }
    }

    // v1 ends after shortcuts. Read exactly that prefix so a missing mode
    // means Smart without accepting a truncated toolbar or key binding.
    fn controls(bytes: &[u8]) -> io::Result<(UiLanguageDto, UiControlsDto)> {
        #[derive(Deserialize)]
        struct V1 {
            language: UiLanguageDto,
            setup_complete: bool,
            disable_capture: bool,
            pause_on_start: bool,
            disable_global_shortcuts: bool,
            compact_history: bool,
            hide_key_hints: bool,
            #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HIDDEN_TOOLS>")]
            toolbar: Vec<(String, ToolbarPosition)>,
            #[serde(deserialize_with = "bounded_vec::<_, _, MAX_WINDOW_SHORTCUTS>")]
            shortcuts: Vec<(String, Option<String>)>,
        }
        let (v, extra) =
            postcard::take_from_bytes::<V1>(bytes).map_err(|_| invalid("invalid UI controls"))?;
        let snap_mode = match extra {
            [] => UiSnapMode::Smart,
            // Only the two non-default one-byte variants extend the v1 frame.
            [1] | [2] => decode_payload(extra)?,
            _ => return Err(invalid("unexpected snap mode suffix")),
        };
        Ok((
            v.language,
            UiControlsDto {
                setup_complete: v.setup_complete,
                disable_capture: v.disable_capture,
                pause_on_start: v.pause_on_start,
                disable_global_shortcuts: v.disable_global_shortcuts,
                compact_history: v.compact_history,
                hide_key_hints: v.hide_key_hints,
                toolbar: v.toolbar,
                shortcuts: v.shortcuts,
                snap_mode,
            },
        ))
    }

    pub(super) fn decode(payload: &[u8]) -> io::Result<UiPreferencesDto> {
        #[derive(Deserialize)]
        struct Prefix {
            theme: UiThemeDto,
            history_card_layout: bool,
            #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HIDDEN_TOOLS>")]
            hidden_tools: Vec<String>,
        }
        let (prefix, rest) = postcard::take_from_bytes::<Prefix>(payload)
            .map_err(|_| invalid("invalid UI preferences"))?;
        let (language, controls) = match rest.len() {
            0 => (UiLanguageDto::System, UiControlsDto::default()),
            1 => (decode_payload(rest)?, UiControlsDto::default()),
            _ => controls(rest)?,
        };
        Ok(UiPreferencesDto {
            theme: prefix.theme,
            history_card_layout: prefix.history_card_layout,
            hidden_tools: prefix.hidden_tools,
            language,
            controls,
        })
    }
}

// Keep the v1 region payload readable by existing agents. The final bit must
// be clear. Reject older requests for input injection instead of changing them.
mod scroll_start {
    use super::*;

    pub(super) fn encode(region: &RectI32) -> io::Result<Vec<u8>> {
        encode_payload(&(region, false))
    }

    pub(super) fn decode(payload: &[u8]) -> io::Result<RectI32> {
        let (region, false) = decode_payload::<(RectI32, bool)>(payload)? else {
            return Err(invalid("unsupported scroll capture mode"));
        };
        Ok(region)
    }
}

messages! {
    1 => Hello(u32),
    2 => Negotiated(u32),
    3 => CaptureRequest,
    4 => SnapshotReady(SnapshotDesc),
    5 => SnapshotMapped(LeaseKey),
    6 => SnapshotReleased(LeaseKey),
    7 => Cancel,
    8 => Error(ErrorCode),
    9 => WorkerExited(u32),
    10 => Ping,
    11 => Pong,
    12 => StatusRequest,
    13 => StatusResponse(Status),
    14 => Shutdown,
    15 => Activate,
    16 => Clip,
    17 => Mcp,
    18 => MemoryPressure,

    19 => CaptureWithMode(CaptureMode),
    20 => OverlayOpen {
        display_count: u16,
        mode: CaptureMode,
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_WINDOWS>")]
        windows: Vec<WindowCandidateDto>,
    },
    21 => OverlayCommit(OverlayCommitDto),
    22 => OverlayResult(OverlayResultDto),
    23 => PinOpen(PinOpenDto),
    /// Only start warm idle once the last pin and all other windows have closed.
    24 => PinClose(u64),
    25 => OverlayCancel,
    /// The UI has torn down the overlay for this session.
    26 => OverlayClosed,

    27 => HistoryOpen,
    28 => HistorySearch(HistorySearchDto),
    29 => HistorySearchResults(HistorySearchResultsDto),
    30 => HistoryAction(HistoryActionDto),
    31 => HistoryActionResult(HistoryActionResultDto),
    32 => ClipboardStatusRequest,
    33 => ClipboardStatusResponse(ClipboardStatusDto),
    34 => HistoryClose,
    /// Invalidate the displayed page without broadcasting clipboard data.
    35 => HistoryChanged,
    /// The envelope request ID identifies the outstanding search.
    36 => HistorySearchCancel,

    /// Pair with SnapshotReady and its handle on the same private session/request.
    37 => VisionRequest {
        job_id: u64,
        kind: VisionJobKind,
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_LANGUAGES>")]
        languages: Vec<String>,
    },
    38 => VisionResponse(VisionResponseDto),
    39 => VisionCancel(u64),
    40 => VisionError { job_id: u64, code: ErrorCode },

    /// Explicit user decision from the trusted UI, never from a calling client.
    41 => McpGrant { capability: McpCapability, granted: bool },
    42 => McpCall(McpCallDto),
    43 => McpCallResult(McpCallResultDto),
    /// Explicit grant command on the authenticated local control endpoint only.
    44 => McpGrantRequest(McpCapability),
    /// Local CLI only. The agent opens the file and sends a lease to vision.
    45 => OcrFile(String),
    46 => PinFile(String),
    47 => PinOpened(u64),
    /// Import a local image through the same secure editor export as a live capture.
    48 => ImportPng {path:String,action:CaptureCommitAction},
    /// Agent to the private editor only, after the single imported lease.
    49 => OverlayExport(CaptureCommitAction),
    50 => McpRevokeRequest(McpCapability),
    /// One disk-spooled job. Frame data never enters the control stream.
    51 => ExportApng {
        output:String,
        frame_ms:u16,
        #[serde(deserialize_with="bounded_vec::<_, _, 4096>")]
        frames:Vec<String>,
    },

    52 => HistoryOrgRequest(HistoryOrgRequest),
    53 => HistoryOrgResponse(HistoryOrgResponse),
    54 => PinWorkspaceRequest(PinWorkspaceRequest),
    55 => PinWorkspaceResponse(PinWorkspaceResponse),
    56 => ShelfOpen,
    57 => ShelfAdd(EventId),
    58 => ShelfRemove(EventId),
    59 => ShelfClear,
    60 => ShelfState(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_HITS>")] Vec<HistoryHitDto>),
    61 => FullScreenDrawOpen,
    62 => FullScreenDrawClose,
    63 => CollageOpen(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_HITS>")] Vec<EventId>),
    64 => CollageExport {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HITS>")]
        paths: Vec<String>,
        layout: String,
        output: String,
    },
    65 => SplitImageRequest { input: String, slices: u16, vertical: bool, output_dir: String },

    66 => ScrollCaptureStart(RectI32 => scroll_start),
    67 => ScrollCaptureStop,
    68 => ScrollCaptureStatus {
        frames: u32,
        height: u32,
        active: bool,
        output_path: Option<String>,
    },
    69 => RecordStart { region: RectI32, fps: u8, format: RecordFormat, output_path: String },
    70 => RecordStop { trim_start_ms: Option<u64>, trim_end_ms: Option<u64> },
    71 => RecordStatus {
        active: bool,
        frames: u32,
        duration_ms: u64,
        output_path: Option<String>,
    },

    72 => TranslateRequest {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
        spans: Vec<OcrHighlightDto>,
        target_lang: String,
        side_by_side: bool,
    },
    73 => TranslateResponse {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
        blocks: Vec<TranslatedBlockDto>,
        markdown: String,
    },
    74 => MathRequest {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
        spans: Vec<OcrHighlightDto>,
    },
    75 => MathResponse {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
        expressions: Vec<MathExprDto>,
    },
    76 => SettingsOpen,
    77 => SettingsRequest(SettingsRequest),
    78 => SettingsResponse(SettingsResponse),
    79 => SyncControlRequest(SyncControlRequest),
    80 => SyncControlResponse(SyncControlResponse),

    // Additive commands preserve tags 1–80 and the APNG-only client contract.
    81 => OwnedImagePathRequest,
    82 => OwnedImagePath(String),
    83 => ExportMedia {
        format: RecordFormat, output: String, frame_ms: u16,
        #[serde(deserialize_with="bounded_vec::<_, _, 4096>")]
        frames: Vec<String>,
        trim_start_ms: Option<u64>, trim_end_ms: Option<u64>,
    },
    84 => MathSvgRequest(#[serde(deserialize_with="bounded_vec::<_, _, MAX_SPANS>")] Vec<OcrHighlightDto>),
    85 => MathSvgResponse(#[serde(deserialize_with="bounded_vec::<_, _, MAX_SPANS>")] Vec<(MathExprDto, String)>),
    /// Private sync worker only. Manifest precedes separate binary blob streams.
    86 => SyncManifest(String),
    87 => PinLayout(PinLayoutDto),
    88 => PinRestore { pin: Box<PinOpenDto>, layout: PinLayoutDto },

    /// Agent resolves the history offset and supplies a single leased image.
    89 => CaptureRecall { offset: u16 },
    /// On the private channel, pair with OverlayOpen using the same request ID.
    90 => QuickTranslateCapture,
    91 => ExportPdfRequest {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_PDF_INPUTS>")]
        inputs: Vec<String>,
        output: String,
        page_size: PdfPageSizeDto,
        split_tall_height: Option<u32>,
    },
    92 => PinOpenFile(PinFileDto),
    93 => UpdateUiPreferences(UiPreferencesDto => preferences),
    94 => UiPreferencesState(UiPreferencesDto => preferences),
    95 => ExportBatchPngs {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_BATCH_INPUTS>")]
        inputs: Vec<String>,
        output_dir: String,
        scale: BatchScaleDto,
    },
    /// Read current settings without launching an interactive host.
    96 => UiPreferencesRequest,
    97 => TranslationStatus,
    98 => TranslationConfig(TranslationSettingsDto),
    99 => TranslateWithProvider {
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
        spans: Vec<OcrHighlightDto>,
        target_lang: String,
        side_by_side: bool,
        provider: String,
    },
    100 => TranslationInfo(String),
    101 => TranslationError(String),

    102 => RecordPause,
    103 => RecordResume,
    /// Countdown ticks and pause transitions supplement the original RecordStatus.
    104 => RecordPausedState { paused: bool, countdown_secs: u8, duration_ms: u64 },
    105 => RecordStartOptions(RecordStartOptionsDto),

    106 => RecordPreviewReady(RecordPreviewDto),
    /// Zero-based frame index. The worker checks it against the current spool.
    107 => RecordPreviewSeek(u32),
    108 => RecordPreviewExport(RecordPreviewExportDto),
    /// Drop the spool and exit the media worker without exporting.
    109 => RecordPreviewDiscard,

    /// Open the region selector for scrolling capture.
    110 => CaptureSelectScroll,
    /// Open the region selector for recording.
    111 => CaptureSelectRecord,
    112 => LiveRegionFrame(LiveRegionFrameDto),
    113 => HotkeysRequest,
    114 => HotkeysUpdate(
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HOTKEYS>")] Vec<HotkeyBindingDto>
    ),
    115 => HotkeysState(HotkeysStateDto),
    /// Internal desktop launch. Explicit background agents stay quiet.
    116 => WelcomeOpen,
    // Tag 117 was a private scroll mode notification. Do not reuse it.
    /// Private UI reply when no clipboard service is running. Keep the public
    /// v1 status payload intact, including history counts for offline use.
    118 => ClipboardMonitorOffline { status: ClipboardStatusDto, disabled: bool },
    /// Private window requests. Select the capture by its stable event ID, not by row.
    119 => RecentCaptures,
    120 => ReopenCapture(EventId),
    121 => LauncherAction(HotkeyActionDto),
    /// The worker retained system audio. Keep silent previews wire-compatible.
    122 => RecordPreviewWithAudio(RecordPreviewDto),
    /// Private agent → UI advisory. Drop the warm interval after the last window
    /// or pending operation closes. Explicit MemoryPressure remains forceful.
    123 => EvictWhenIdle,
    /// Private desktop session only. Yield registered accelerators to the
    /// focused shortcut search/editor without changing user preferences.
    124 => ShortcutRecorder { active: bool },
    /// Private overlay → agent. Physical coordinates on the selected display.
    /// Vision receives only this crop and returns boxes normalized to the crop.
    125 => DetectPii { job_id: u64, region: RectI32 },
    /// Credential writes are only accepted from the live desktop session.
    126 => TranslationKey(TranslationKeyDto),
    127 => TranslationModelsRequest(TranslationModelsRequestDto),
    128 => TranslationModels(TranslationModelsDto),
    129 => QrFile(String),
    /// Return only the caller's own text while waiting for a service choice.
    130 => TranslationChoiceRequired(TranslationInputDto),
    /// A positive choice applies to this request and future translations.
    131 => TranslateFirst { input: TranslationInputDto, choice: FirstTranslationChoice },
    /// The selected offline service needs a model for this target.
    132 => TranslationPackRequired(TranslationInputDto),
    /// Private UI → agent. Pin edits echo their SnapshotReady request.
    /// Decorated overlays echo OverlayOpen. Both retain the original lease.
    133 => SnapshotCommit { commit: OverlayCommitDto, decoration: SnapshotLayoutDto },
    /// Filter before paginating. Queue cursors follow enqueue order.
    134 => HistoryBrowse { scope: HistoryScopeDto, search: HistorySearchDto },
    135 => HistorySemantic { collection: HistoryCollection, query: String, limit: u16 },
}

impl TranslationInputDto {
    /// Pin a resumed request to the newly installed local provider even if
    /// another window selects an online service while the download runs.
    pub fn retry_offline(self) -> Message {
        Message::TranslateWithProvider {
            provider: "firefox".into(),
            spans: self.spans,
            target_lang: self.target_lang,
            side_by_side: self.side_by_side,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub request_id: u64,
    pub session_id: SessionId,
    pub message: Message,
}

impl Frame {
    pub fn reply(&self, message: Message) -> Self {
        Self { message, ..*self }
    }

    pub fn write(&self, writer: impl Write) -> io::Result<()> {
        self.write_encoded(writer, self.message.encode()?)
    }

    /// A local validation or size error can fail a single request without
    /// closing the channel. Never retry a transport error after a partial write.
    pub fn write_reply(&self, writer: impl Write) -> io::Result<()> {
        match self.message.encode() {
            Ok(encoded) => self.write_encoded(writer, encoded),
            Err(_) => self
                .reply(Message::Error(ErrorCode::InvalidRequest))
                .write(writer),
        }
    }

    fn write_encoded(
        &self,
        mut writer: impl Write,
        (kind, payload): (u16, Vec<u8>),
    ) -> io::Result<()> {
        writer.write_all(
            &Envelope {
                version: VERSION,
                kind,
                request_id: self.request_id,
                session_id: self.session_id.0,
                payload_len: payload.len() as u32,
            }
            .encode(),
        )?;
        writer.write_all(&payload)
    }

    pub fn read(mut reader: impl Read) -> io::Result<Self> {
        let mut bytes = [0; HEADER_LEN];
        reader.read_exact(&mut bytes)?;
        let header = Envelope::decode(bytes)?;
        let mut payload = vec![0; header.payload_len as usize];
        reader.read_exact(&mut payload)?;
        Ok(Self {
            request_id: header.request_id,
            session_id: SessionId(header.session_id),
            message: Message::decode(header.kind, &payload)?,
        })
    }
}
