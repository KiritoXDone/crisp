use crate::{EventId, Hash, PrivacyPolicy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Capture,
    Clipboard,
    Pin,
    Remote,
}

impl Origin {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Clipboard => "clipboard",
            Self::Pin => "pin",
            Self::Remote => "remote",
        }
    }

    pub(crate) fn read(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Self> {
        match row.get_ref(index)?.as_str()? {
            "capture" => Ok(Self::Capture),
            "clipboard" => Ok(Self::Clipboard),
            "pin" => Ok(Self::Pin),
            "remote" => Ok(Self::Remote),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceApp {
    pub bundle_id: Option<String>,
    pub exe: Option<String>,
    pub title: Option<String>,
}

/// Supply bytes borrowed from the caller's mapping. Reads return descriptors
/// so browsing the timeline never materializes a large payload on the heap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRepresentation<T> {
    pub platform: String,
    pub format_name: String,
    pub item_order: u32,
    pub transfer_semantics: String,
    pub payload: T,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Inline(Vec<u8>),
    Blob { hash: Hash, byte_len: u64 },
}

impl Payload {
    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Inline(bytes) => bytes.len() as u64,
            Self::Blob { byte_len, .. } => *byte_len,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrSpan {
    pub text: String,
    /// Normalized top-left origin and extent in the source image.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub confidence: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DerivedRepresentation<T> {
    pub searchable_text: String,
    pub plain_text: Option<String>,
    pub html_preview: Option<String>,
    pub thumbnail: Option<T>,
    pub ocr: Vec<OcrSpan>,
}

#[derive(Debug, Clone)]
pub struct NewEvent<'a> {
    pub timestamp_ms: i64,
    pub origin: Origin,
    pub source_app: SourceApp,
    pub privacy_policy: PrivacyPolicy,
    pub expiry_ms: Option<i64>,
    pub provenance_parent_id: Option<EventId>,
    pub native: Vec<NativeRepresentation<&'a [u8]>>,
    pub derived: Vec<DerivedRepresentation<&'a [u8]>>,
}

impl<'a> NewEvent<'a> {
    pub fn new(timestamp_ms: i64, origin: Origin) -> Self {
        Self {
            timestamp_ms,
            origin,
            source_app: SourceApp::default(),
            privacy_policy: PrivacyPolicy::default(),
            expiry_ms: None,
            provenance_parent_id: None,
            native: Vec::new(),
            derived: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct HistoryEvent {
    pub event_id: EventId,
    pub timestamp_ms: i64,
    pub origin: Origin,
    pub source_app: SourceApp,
    pub privacy_policy: PrivacyPolicy,
    pub expiry_ms: Option<i64>,
    pub provenance_parent_id: Option<EventId>,
    pub favorite: bool,
    pub pinned: bool,
    pub use_count: u64,
    pub last_used_ms: Option<i64>,
    pub folder_id: Option<i64>,
    pub tags: Vec<String>,
    pub snippet: Option<String>,
    pub native: Vec<NativeRepresentation<Payload>>,
    pub derived: Vec<DerivedRepresentation<Hash>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Folder {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineNode {
    pub event_id: EventId,
    pub parent_id: Option<EventId>,
    pub origin: Origin,
    pub timestamp_ms: i64,
    pub preview: String,
    pub has_image: bool,
    pub ocr_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeFormatInfo {
    pub format_name: String,
    pub platform: String,
    pub item_order: u32,
    pub transfer_semantics: String,
    pub byte_len: u64,
    pub stored_as_blob: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedPin {
    pub event_id: EventId,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub zoom: f32,
    pub opacity: f32,
    pub click_through: bool,
    pub text_snippet: Option<String>,
}

/// The agent interprets the trigger, match pattern and action. History never
/// executes code or dispatches actions while reading settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRule {
    pub id: String,
    pub trigger: String,
    pub match_pattern: String,
    pub action: String,
    pub enabled: bool,
    pub priority: i32,
}
