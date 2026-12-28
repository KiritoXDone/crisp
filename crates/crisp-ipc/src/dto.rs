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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayResultDto {
    pub event_id: Option<EventId>,
    pub saved_path: Option<String>,
    pub pasted_path: Option<String>,
    pub message: String,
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
    Paste { event_id: EventId, plain_text: bool },
    CopyPath { event_id: EventId },
    ToggleFavorite { event_id: EventId },
    TogglePin { event_id: EventId },
    Delete { event_id: EventId },
    SetPaused(bool),
    PruneExpired,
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
