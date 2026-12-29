use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use crisp_core::PrivacyPolicy;

use crate::item::manifest;
use crate::wire::{Channel, Message};
use crate::{
    BlobHash, BlobRef, ClipboardSyncItem, Result, SyncError, SyncSession, prepare_sync_item,
};

pub const CHUNK_BYTES: usize = 64 * 1024;

/// The agent owns blob storage. Pending writes must be private and discarded
/// on drop. For sync-only items use transient storage, never history. A sink
/// can stage into a file or page-backed mapping even for very large images.
pub trait BlobSink {
    type Pending: Write;

    /// True only for a verified blob that will remain available for this item.
    fn contains(&self, blob: BlobRef) -> io::Result<bool>;
    fn begin(&mut self, blob: BlobRef, policy: PrivacyPolicy) -> io::Result<Self::Pending>;
    /// Called only after the complete byte count and BLAKE3 digest match.
    fn commit(&mut self, blob: BlobRef, pending: Self::Pending) -> io::Result<()>;
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferStats {
    pub blobs: u32,
    pub chunks: u64,
    pub bytes: u64,
    pub route: Option<std::net::SocketAddr>,
    pub route_kind: Option<crate::RouteKind>,
}

/// Own the exact checked offer across the node's connect and authenticate steps.
pub(crate) struct Offer {
    item: ClipboardSyncItem,
    blobs: BTreeMap<BlobHash, u64>,
}

impl Offer {
    pub(crate) fn prepare(item: &ClipboardSyncItem) -> Result<Self> {
        let item = prepare_sync_item(item)?;
        let blobs = manifest(&item)?;
        Ok(Self { item, blobs })
    }

    pub(crate) fn bytes(&self) -> u64 {
        // The manifest already bounds the sum to 1 GiB with checked arithmetic.
        self.blobs.values().sum()
    }
}

impl SyncSession {
    /// Supply an immutable, verified reader for each requested blob. A cache
    /// hit never calls `open`. Local exclusions leave the channel untouched.
    pub fn send_item<R: Read>(
        &mut self,
        item: &ClipboardSyncItem,
        open: impl FnMut(BlobRef) -> io::Result<R>,
    ) -> Result<TransferStats> {
        self.send_offer(Offer::prepare(item)?, open)
    }

    pub(crate) fn send_offer<R: Read>(
        &mut self,
        offer: Offer,
        mut open: impl FnMut(BlobRef) -> io::Result<R>,
    ) -> Result<TransferStats> {
        // Once a transaction begins, any failure drops the channel. Never
        // retry a partial write or interpret its remainder as another record.
        let mut channel = self.channel.take().ok_or(SyncError::Closed)?;
        channel.send(&Message::ClipboardSyncItem(offer.item))?;
        let Message::HaveBlobs(have) = channel.receive()? else {
            return Err(SyncError::Protocol);
        };
        let Message::NeedBlobs(need) = channel.receive()? else {
            return Err(SyncError::Protocol);
        };
        let mut stats = TransferStats::default();
        for (hash, byte_len) in requested_blobs(offer.blobs, have, need)? {
            let blob = BlobRef { hash, byte_len };
            let mut reader = open(blob)?;
            let mut offset = 0;
            // An empty representation still has one authenticated, empty chunk.
            loop {
                let mut bytes = vec![0; chunk_len(byte_len, offset)];
                reader.read_exact(&mut bytes)?;
                let len = bytes.len() as u64;
                channel.send(&Message::BlobChunk {
                    hash,
                    offset,
                    total_len: byte_len,
                    bytes,
                })?;
                offset += len;
                stats.chunks += 1;
                if offset == byte_len {
                    break;
                }
            }
            stats.blobs += 1;
            stats.bytes += byte_len;
        }
        if !matches!(channel.receive()?, Message::Ack) {
            return Err(SyncError::Protocol);
        }
        self.channel = Some(channel);
        Ok(stats)
    }

    /// Return one complete item, or None on an authenticated goodbye.
    pub fn receive_item(&mut self, sink: &mut impl BlobSink) -> Result<Option<ClipboardSyncItem>> {
        let message = self.channel.as_mut().ok_or(SyncError::Closed)?.receive()?;
        self.receive_after(message, sink)
    }

    pub(crate) fn receive_after(
        &mut self,
        message: Message,
        sink: &mut impl BlobSink,
    ) -> Result<Option<ClipboardSyncItem>> {
        let mut channel = self.channel.take().ok_or(SyncError::Closed)?;
        let item = match message {
            Message::Goodbye => return Ok(None),
            Message::ClipboardSyncItem(item) => prepare_sync_item(&item)?,
            _ => return Err(SyncError::Protocol),
        };
        let mut have = Vec::new();
        let mut need = Vec::new();
        // Only disclose cache hits for hashes in this specific item.
        for (hash, byte_len) in manifest(&item)? {
            let blob = BlobRef { hash, byte_len };
            if sink.contains(blob)? {
                have.push(hash);
            } else {
                need.push(blob);
            }
        }
        channel.send(&Message::HaveBlobs(have))?;
        channel.send(&Message::NeedBlobs(
            need.iter().map(|blob| blob.hash).collect(),
        ))?;
        for blob in need {
            receive_blob(&mut channel, blob, item.policy, sink)?;
        }
        channel.send(&Message::Ack)?;
        self.channel = Some(channel);
        Ok(Some(item))
    }
}

// Require the exact sorted complement before granting any read. In particular
// a request must never turn the agent's blob store into a general hash lookup.
fn requested_blobs(
    mut offered: BTreeMap<BlobHash, u64>,
    have: Vec<BlobHash>,
    need: Vec<BlobHash>,
) -> Result<BTreeMap<BlobHash, u64>> {
    for hash in have {
        offered.remove(&hash).ok_or(SyncError::Protocol)?;
    }
    if !offered.keys().copied().eq(need) {
        return Err(SyncError::Protocol);
    }
    Ok(offered)
}

fn chunk_len(total: u64, offset: u64) -> usize {
    (total - offset).min(CHUNK_BYTES as u64) as usize
}

fn receive_blob(
    channel: &mut Channel,
    blob: BlobRef,
    policy: PrivacyPolicy,
    sink: &mut impl BlobSink,
) -> Result<()> {
    let mut pending = sink.begin(blob, policy)?;
    let mut digest = blake3::Hasher::new();
    let mut written = 0;
    loop {
        let Message::BlobChunk {
            hash,
            offset,
            total_len,
            bytes,
        } = channel.receive()?
        else {
            return Err(SyncError::Protocol);
        };
        if hash != blob.hash
            || total_len != blob.byte_len
            || offset != written
            || bytes.len() != chunk_len(blob.byte_len, written)
        {
            return Err(SyncError::Protocol);
        }
        digest.update(&bytes);
        pending.write_all(&bytes)?;
        written += bytes.len() as u64;
        if written == blob.byte_len {
            break;
        }
    }
    if digest.finalize().as_bytes() != &blob.hash {
        return Err(SyncError::Integrity);
    }
    pending.flush()?;
    sink.commit(blob, pending)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_or_overlapping_requests_never_grant_blob_access() {
        let offered = [1; 32];
        let unrelated = [2; 32];
        for (have, need) in [
            (vec![], vec![unrelated]),
            (vec![offered], vec![offered]),
            (vec![], vec![offered, offered]),
            (vec![offered, offered], vec![]),
            (vec![unrelated], vec![offered]),
            (vec![], vec![]),
        ] {
            assert!(matches!(
                requested_blobs(BTreeMap::from([(offered, 1)]), have, need),
                Err(SyncError::Protocol)
            ));
        }
    }
}
