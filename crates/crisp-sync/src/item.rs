use std::collections::BTreeMap;

use crisp_core::{ClipboardExclusionFlags, ColorSpaceRef, EventId, PrivacyPolicy, SizeU32};
use serde::{Deserialize, Serialize};

use crate::{Result, SyncError};

pub type BlobHash = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub hash: BlobHash,
    pub byte_len: u64,
}

impl BlobRef {
    pub fn for_bytes(bytes: &[u8]) -> Self {
        Self {
            hash: *blake3::hash(bytes).as_bytes(),
            byte_len: bytes.len() as u64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Capture,
    Clipboard,
    Pin,
    Remote,
}

/// Text, HTML and RTF bytes are content-addressed just like encoded images.
/// No platform handles, paths, or raw pixels are embedded in the metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PortableFormat {
    PlainTextUtf8,
    HtmlUtf8,
    Rtf,
    Png {
        size: SizeU32,
        color_space: ColorSpaceRef,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Representation {
    pub item_order: u32,
    pub format: PortableFormat,
    pub blob: BlobRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSyncItem {
    pub event_id: EventId,
    pub timestamp_ms: i64,
    pub origin: Origin,
    pub provenance_parent_id: Option<EventId>,
    pub policy: PrivacyPolicy,
    pub flags: ClipboardExclusionFlags,
    pub representations: Vec<Representation>,
}

/// Apply OS markers before processing even the first representation. Keep the
/// effective history restriction on the wire, including for sync-only items.
pub fn prepare_sync_item(item: &ClipboardSyncItem) -> Result<ClipboardSyncItem> {
    let policy = item.policy.restrict(item.flags);
    if !policy.allow_sync {
        return Err(SyncError::SyncExcluded);
    }
    if !(1..=256).contains(&item.representations.len()) {
        return Err(SyncError::Protocol);
    }
    Ok(ClipboardSyncItem {
        policy,
        ..item.clone()
    })
}

// Bound total work per item independently of the limit on individual frames.
// Sorted unique hashes give both peers the same transfer order.
pub(crate) fn manifest(item: &ClipboardSyncItem) -> Result<BTreeMap<BlobHash, u64>> {
    let mut blobs = BTreeMap::new();
    let mut remaining = 1024 * 1024 * 1024_u64;
    for rep in &item.representations {
        if let PortableFormat::Png { size, .. } = rep.format
            && (size.is_empty() || rep.blob.byte_len == 0)
        {
            return Err(SyncError::Protocol);
        }
        let BlobRef { hash, byte_len } = rep.blob;
        match blobs.insert(hash, byte_len) {
            Some(previous) if previous != byte_len => return Err(SyncError::Protocol),
            Some(_) => {}
            None => remaining = remaining.checked_sub(byte_len).ok_or(SyncError::Protocol)?,
        }
    }
    Ok(blobs)
}
