//! Control data only. Images stay in leased snapshots or private files.
//! Postcard encodes fields and inner enum discriminants in declaration order.

use crate::SnapshotDesc;
use crate::validation::bounded_vec;
use crisp_core::{ClipboardProjectionMode, EventId, RectI32, SnapshotId};
use serde::{Deserialize, Serialize};

pub const MAX_WINDOWS: usize = 512;
pub const MAX_WINDOW_TITLE_BYTES: usize = 1024;
pub const MAX_QUERY_BYTES: usize = 1024;
pub const MAX_HITS: usize = 256;
pub const MAX_FORMATS: usize = 256;
pub const MAX_LANGUAGES: usize = 64;
pub const MAX_SPANS: usize = 16_384;
pub const MAX_QRS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    Region,
    FullMonitor,
    AllMonitors,
    DelayedMs(u32),
    Scroll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowCandidateDto {
    pub id: u64,
    pub bounds: RectI32,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureCommitAction {
    CopyImage,
    CopyPath,
    SavePng(Option<String>),
    Pin,
    RunOcr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayCommitDto {
    pub display_id: SnapshotId,
    pub crop: RectI32,
    pub action: CaptureCommitAction,
    /// Flattened, sanitized export. The agent must verify the private path
    /// and the crop against this session's snapshot before using either.
    pub sanitized_png_path: Option<String>,
    pub annotation_summary: Option<String>,
}

/// Only a preset's geometry can change the output dimensions. Keep the
/// selection in source coordinates and bind this export to its original lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotLayoutDto {
    pub generation: crisp_core::Generation,
    pub padded: bool,
    pub aspect: crisp_core::AspectPreset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayResultDto {
    pub event_id: Option<EventId>,
    pub saved_path: Option<String>,
    pub pasted_path: Option<String>,
    pub message: String,
}

impl OverlayResultDto {
    /// The requested file or clipboard write succeeded. Do not repeat it.
    pub const HISTORY_FAILED: &'static str = "Output complete. Could not add to history.";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinOpenDto {
    pub pin_id: u64,
    pub title: String,
    /// References a SnapshotReady lease. PinOpen carries no additional handle.
    pub snapshot_desc: Option<SnapshotDesc>,
    pub text_snippet: Option<String>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_QRS>")]
    pub qr_payloads: Vec<QrDto>,
}

/// Logical window bounds, keyed by the pin's request ID.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PinLayoutDto {
    pub bounds: RectI32,
    pub zoom: f32,
    pub opacity: f32,
    pub click_through: bool,
}

/// Keyset for the same search, ordered like the history store's cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryCursorDto {
    pub quality: i64,
    pub uses: u64,
    pub recency: i64,
    pub id: EventId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySearchDto {
    pub query: String,
    pub substring: bool,
    pub favorites_only: bool,
    pub tag: Option<String>,
    pub folder_id: Option<i64>,
    pub limit: u16,
    pub cursor: Option<HistoryCursorDto>,
}

/// Private desktop scopes. The regular CLI and desktop search keep tag 28.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryScopeDto {
    Images,
    Text,
    Queue,
}

/// The wire type is independent of the agent's SQLite-backed history crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryOriginDto {
    Capture,
    Clipboard,
    Pin,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryHitDto {
    pub event_id: EventId,
    pub origin: HistoryOriginDto,
    pub timestamp_ms: i64,
    pub source_app: Option<String>,
    pub preview_text: String,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_FORMATS>")]
    pub format_names: Vec<String>,
    pub favorite: bool,
    pub pinned: bool,
    pub use_count: u64,
    pub has_image: bool,
    pub thumbnail_path: Option<String>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
    pub ocr_highlights: Vec<OcrHighlightDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistorySearchResultsDto {
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HITS>")]
    pub hits: Vec<HistoryHitDto>,
    pub next_cursor: Option<HistoryCursorDto>,
    pub paused: bool,
    pub total_events: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryActionDto {
    Paste {
        event_id: EventId,
        plain_text: bool,
    },
    CopyPath {
        event_id: EventId,
    },
    ToggleFavorite {
        event_id: EventId,
    },
    TogglePin {
        event_id: EventId,
    },
    Delete {
        event_id: EventId,
    },
    SetPaused(bool),
    PruneExpired,
    Copy {
        event_id: EventId,
    },
    /// Apply the chosen transform to the full stored text. No preview bytes are input.
    CopyTransformed {
        event_id: EventId,
        transform: TextTransformKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryActionResultDto {
    pub ok: bool,
    pub paused: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardStatusDto {
    pub total_events: u64,
    pub paused: bool,
    pub smart_paste_owned: bool,
    pub projection: ClipboardProjectionMode,
    pub last_app: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisionJobKind {
    Ocr,
    Barcodes,
    OcrAndPii,
    TableToMarkdown,
    Full,
    /// Redaction assistant. No recognized text or labels leave the worker.
    PiiOnly,
    /// Local QR only. Never invokes an OCR or external barcode provider.
    Qr,
}

/// All vision boxes use normalized top-left coordinates and positive extents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrHighlightDto {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QrDto {
    pub raw: String,
    pub kind: String,
    pub summary: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PiiBoxDto {
    pub kind: String,
    pub preserved_label: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisionResponseDto {
    pub job_id: u64,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
    pub spans: Vec<OcrHighlightDto>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_QRS>")]
    pub qrs: Vec<QrDto>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
    pub pii_boxes: Vec<PiiBoxDto>,
    pub markdown_table: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpCapability {
    Status,
    ScreenCapture,
    ClipboardHistory,
    Ocr,
}

/// The agent must check the method's required capability and an explicit
/// grant for that capability. A caller's declaration is never authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCallDto {
    pub capability: McpCapability,
    pub method: String,
    pub argument: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCallResultDto {
    pub ok: bool,
    /// Structured response metadata only, never encoded image data.
    pub json_body: String,
}

// Phase 2–4 control metadata. Limits are in UTF-8 bytes or number of items.
// Individual limits never relax the aggregate frame cap.
pub const MAX_NAME_BYTES: usize = 256;
pub const MAX_PATH_BYTES: usize = 32 * 1024;
pub const MAX_PREVIEW_BYTES: usize = 16 * 1024;
pub const HISTORY_PREVIEW_CHARS: usize = 512;
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
pub const MAX_ORG_ITEMS: usize = 1024;
pub const MAX_ACTION_RULES: usize = 256;
pub use crisp_core::sync_route::MAX_SYNC_ROUTES;
pub const MAX_SYNC_PEERS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderDto {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetDto {
    pub event_id: EventId,
    pub shortcut: String,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineNodeDto {
    pub event_id: EventId,
    pub provenance_parent_id: Option<EventId>,
    pub origin: HistoryOriginDto,
    pub timestamp_ms: i64,
    pub preview: String,
}

/// Native representation metadata only. The agent retains the payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatDetailDto {
    pub platform: String,
    pub format_name: String,
    pub item_order: u32,
    pub transfer_semantics: String,
    pub byte_len: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextTransformKind {
    Trim,
    PlainText,
    JsonPretty,
    JsonMinify,
    UrlEncode,
    UrlDecode,
    Base64Encode,
    Base64Decode,
    Uppercase,
    Lowercase,
    TitleCase,
    SingleLine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryOrgRequest {
    ListFolders,
    CreateFolder {
        parent_id: Option<i64>,
        name: String,
    },
    DeleteFolder(i64),
    MoveToFolder {
        event_id: EventId,
        folder_id: Option<i64>,
    },
    AddTag {
        event_id: EventId,
        tag: String,
    },
    RemoveTag {
        event_id: EventId,
        tag: String,
    },
    ListSnippets,
    SetSnippet {
        event_id: EventId,
        shortcut: String,
    },
    RemoveSnippet(EventId),
    GetTimeline(EventId),
    GetFormats(EventId),
    ApplyTransform {
        event_id: EventId,
        transform: TextTransformKind,
    },
    QueueEnqueue(EventId),
    QueuePopNext,
    QueueClear,
    QueueStatus,
    SemanticSearch {
        query: String,
        limit: u16,
    },
    ListTags,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HistoryOrgResponse {
    Folders(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<FolderDto>),
    Snippets(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<SnippetDto>),
    Timeline(
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<TimelineNodeDto>,
    ),
    Formats(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_FORMATS>")] Vec<FormatDetailDto>),
    Transformed {
        event_id: EventId,
        preview: String,
    },
    Queue(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<EventId>),
    QueueNext(Option<EventId>),
    SemanticHits(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_HITS>")] Vec<HistoryHitDto>),
    Ack(String),
    /// Tag names and counts of unexpired entries, independent of the search page.
    Tags(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<(String, u64)>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinWorkspaceRequest {
    Save(String),
    Restore(String),
    List,
}

/// Restored pins arrive separately via PinOpen and their snapshot leases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinWorkspaceResponse {
    Workspaces(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_ORG_ITEMS>")] Vec<String>),
    Ack(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordFormat {
    Gif,
    Apng,
    Webp,
    Mp4H264,
    Mp4Hevc,
}

impl RecordFormat {
    pub fn is_mp4(self) -> bool {
        matches!(self, Self::Mp4H264 | Self::Mp4Hevc)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordStartOptionsDto {
    pub region: RectI32,
    pub fps: u8,
    pub format: RecordFormat,
    /// When omitted, the agent picks a private timestamped path in captures/recordings.
    pub output_path: Option<String>,
    /// Seconds before recording begins (0..=10).
    pub countdown_secs: u8,
    /// Keep the LZ4 spool for interactive preview and trimming on stop.
    pub preview_before_save: bool,
    /// Explicit opt-in to system output audio. Never use microphone input.
    pub capture_audio: bool,
}

/// Ten minutes at 60 fps, even with maximum-width postcard timestamps.
pub const MAX_PREVIEW_FRAMES: usize = 36_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordPreviewDto {
    pub total_frames: u32,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u8,
    pub format: RecordFormat,
    pub default_output_path: String,
    /// One non-decreasing recording-relative timestamp per seekable frame.
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_PREVIEW_FRAMES>")]
    pub timestamps_ms: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordPreviewExportDto {
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub format: RecordFormat,
    pub action: CaptureCommitAction,
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveRegionKind {
    Scroll,
    Recording,
}

/// Hollow viewfinder around a live capture. Inactive frames hide it and may
/// omit the previous geometry by sending an empty region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveRegionFrameDto {
    pub region: RectI32,
    pub kind: LiveRegionKind,
    pub active: bool,
    pub paused: bool,
    pub countdown_secs: u8,
}

/// Coordinates follow the same normalized convention as OcrHighlightDto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslatedBlockDto {
    pub source: String,
    pub translated: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MathExprDto {
    pub latex: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRuleDto {
    pub id: String,
    pub trigger: String,
    pub match_pattern: String,
    pub action: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsRequest {
    ListActionRules,
    SetActionRule(ActionRuleDto),
    RemoveActionRule(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsResponse {
    ActionRules(
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_ACTION_RULES>")] Vec<ActionRuleDto>,
    ),
    Ack(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPeerDto {
    pub device_id_hex: String,
    pub name: String,
    pub address: String,
    pub via_tailscale: bool,
    pub online: bool,
    pub paired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncRouteSourceDto {
    Paired,
    Learned,
    Discovered,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRouteDto {
    pub address: String,
    pub via_tailscale: bool,
    pub active: bool,
    pub source: SyncRouteSourceDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRoutePeerDto {
    pub peer: SyncPeerDto,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SYNC_ROUTES>")]
    pub routes: Vec<SyncRouteDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncProbeRouteDto {
    pub address: String,
    pub via_tailscale: bool,
    pub reachable: bool,
    pub rtt_ms: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncControlRequest {
    Status,
    ListPeers,
    Pair {
        address: String,
    },
    ConfirmSas {
        address: String,
        accepted: bool,
    },
    /// The hex-encoded device ID of the peer to remove.
    Unpair(String),
    SetEnabled(bool),
    AddRoute {
        device_id_hex: String,
        address: String,
    },
    RemoveRoute {
        device_id_hex: String,
        address: String,
    },
    ProbePeer(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncControlResponse {
    Status {
        enabled: bool,
        device_id_hex: String,
        listen_addr: Option<String>,
        paired_count: u32,
        tailscale_available: bool,
    },
    Peers(#[serde(deserialize_with = "bounded_vec::<_, _, MAX_SYNC_PEERS>")] Vec<SyncPeerDto>),
    SasPrompt {
        peer_id_hex: String,
        sas: String,
    },
    Ack(String),
    // Append-only extensions. Legacy Status, Peers and SAS payloads are unchanged.
    RouteStatus {
        enabled: bool,
        device_id_hex: String,
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SYNC_ROUTES>")]
        listen_addrs: Vec<String>,
        paired_count: u32,
        tailscale_available: bool,
    },
    RoutePeers(
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SYNC_PEERS>")] Vec<SyncRoutePeerDto>,
    ),
    ProbeResult {
        device_id_hex: String,
        selected_address: Option<String>,
        selected_via_tailscale: Option<bool>,
        #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SYNC_ROUTES>")]
        routes: Vec<SyncProbeRouteDto>,
    },
    /// A UI cannot use the CLI's one-shot session ID as its own session.
    PairingChallenge {
        peer_id_hex: String,
        sas: String,
        challenge_id: String,
    },
}

pub const MAX_BATCH_INPUTS: usize = 256;
pub const MAX_PDF_INPUTS: usize = 256;
pub const MAX_HIDDEN_TOOLS: usize = 32;
pub const MAX_WINDOW_SHORTCUTS: usize = 256;
/// The original single-string format is also a one-element key list. A
/// stroke contains no whitespace, a local two-stroke chord uses one space.
/// No stroke (including a literal pipe key) can contain two pipe characters.
pub const SHORTCUT_SEPARATOR: &str = " || ";
pub const MAX_SHORTCUT_ALIASES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PdfPageSizeDto {
    FitImage,
    A4,
    Letter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatchScaleDto {
    Original,
    Percent(u8),
    MaxDimension(u32),
}

/// Metadata only. The envelope request ID identifies the pin until PinClose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinFileDto {
    pub path: String,
    pub file_name: String,
    pub byte_len: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiThemeDto {
    #[default]
    System,
    /// Winc Daylight. Keep the original Light and Dark names and wire indices.
    Light,
    /// Winc Night Flight.
    Dark,
    RicePaper,
    DistantHills,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiLanguageDto {
    #[default]
    System,
    ZhCn,
    En,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPreferencesDto {
    pub theme: UiThemeDto,
    pub history_card_layout: bool,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HIDDEN_TOOLS>")]
    pub hidden_tools: Vec<String>,
    #[serde(default)]
    pub language: UiLanguageDto,
    #[serde(default, skip_serializing_if = "UiControlsDto::is_default")]
    pub controls: UiControlsDto,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiSnapMode {
    #[default]
    Smart,
    Window,
    Off,
}

impl UiSnapMode {
    fn is_smart(&self) -> bool {
        *self == Self::Smart
    }
}

/// Empty collections retain the platform defaults, including legacy hidden_tools.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiControlsDto {
    pub setup_complete: bool,
    #[serde(default)]
    pub disable_capture: bool,
    pub pause_on_start: bool,
    pub disable_global_shortcuts: bool,
    pub compact_history: bool,
    pub hide_key_hints: bool,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HIDDEN_TOOLS>")]
    pub toolbar: Vec<(String, ToolbarPosition)>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_WINDOW_SHORTCUTS>")]
    // Stable window.command id and ordered shortcuts, or an explicit unbind.
    pub shortcuts: Vec<(String, Option<String>)>,
    #[serde(default, skip_serializing_if = "UiSnapMode::is_smart")]
    pub snap_mode: UiSnapMode,
}

impl UiControlsDto {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolbarPosition {
    Bar,
    Menu,
    Hidden,
}

// A credential may be encoded on the private postcard channel only.
fn private_field<S: serde::Serializer, T: Serialize>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        return Err(serde::ser::Error::custom("private translation credential"));
    }
    value.serialize(serializer)
}

/// Fetch models without applying the form. The worker may consult its saved
/// credential only for an exact match of protocol and translation URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationModelsRequestDto {
    pub provider: String,
    pub endpoint: String,
    pub use_saved_key: bool,
    #[serde(serialize_with = "private_field")]
    pub key: Option<String>,
}
impl std::fmt::Debug for TranslationModelsRequestDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TranslationModelsRequestDto([redacted])")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationModelsDto {
    #[serde(deserialize_with = "bounded_vec::<_, _, {crisp_core::translation::MAX_MODELS}>")]
    pub ids: Vec<String>,
    pub truncated: bool,
}

/// One-way credential write on the private UI → agent → vision channel.
/// The endpoint and model are stored atomically with the new credential.
/// This must not be included in settings replies, CLI arguments, or traces.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationKeyDto {
    pub provider: String,
    pub endpoint: String,
    pub model: Option<String>,
    #[serde(serialize_with = "private_field")]
    pub key: String,
}

impl std::fmt::Debug for TranslationKeyDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TranslationKeyDto([redacted])")
    }
}

impl TranslationKeyDto {
    pub fn valid_key(key: &str) -> bool {
        !key.is_empty() && key.len() <= 8192 && key.bytes().all(|b| b.is_ascii_graphic())
    }
}

/// A settings patch may refer to a key but never carries credentials.
/// For optional fields other than the provider, omission keeps the saved
/// value and an empty string explicitly clears it. Key references are exclusive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationSettingsDto {
    pub reset: bool,
    pub provider: Option<String>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key_file: Option<String>,
    pub api_key_env: Option<String>,
    pub pack_dir: Option<String>,
}

/// The first translation waits in the requesting window, never in the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationInputDto {
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_SPANS>")]
    pub spans: Vec<OcrHighlightDto>,
    pub target_lang: String,
    pub side_by_side: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirstTranslationChoice {
    Offline,
    Bilibili,
}

pub const RECENT_CAPTURES: u16 = 6;
pub const MAX_HOTKEYS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotkeyActionDto {
    CaptureRegion,
    CaptureFullDisplay,
    ClipboardHistory,
    ScrollCapture,
    RecordRegion,
    QuickTranslate,
    RecallLast,
    Shelf,
    Collage,
    Draw,
    Settings,
}

impl HotkeyActionDto {
    /// Default system bindings add Cmd/Ctrl + Alt to this letter.
    pub fn default_letter(self) -> Option<char> {
        Some(match self {
            Self::CaptureRegion => 'A',
            Self::CaptureFullDisplay => 'S',
            Self::ClipboardHistory => 'V',
            Self::ScrollCapture => 'L',
            Self::RecordRegion => 'R',
            _ => return None,
        })
    }

    pub fn requires_capture(self) -> bool {
        matches!(
            self,
            Self::CaptureRegion | Self::CaptureFullDisplay | Self::ScrollCapture
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBindingDto {
    pub action: HotkeyActionDto,
    /// Canonical system accelerators joined with SHORTCUT_SEPARATOR, or None when unbound.
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeysStateDto {
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HOTKEYS>")]
    pub bindings: Vec<HotkeyBindingDto>,
    #[serde(deserialize_with = "bounded_vec::<_, _, MAX_HOTKEYS>")]
    pub errors: Vec<String>,
}
