//! Local clipboard monitor policy. No clipboard bytes are retained.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::{BlobHash, ClipboardSyncItem};

/// Track successful remote writes across all peers. Observation does not
/// consume an entry since one OS write may trigger several notifications.
pub struct EchoFilter {
    recent: VecDeque<(BlobHash, Instant)>,
    capacity: usize,
    ttl: Duration,
}

impl Default for EchoFilter {
    fn default() -> Self {
        Self::new(64, Duration::from_secs(30))
    }
}

impl EchoFilter {
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            recent: VecDeque::new(),
            capacity,
            ttl,
        }
    }

    /// Call after verifying the complete item, before publishing it locally.
    pub fn record_received(&mut self, item: &ClipboardSyncItem, now: Instant) {
        if self.capacity == 0 || self.ttl.is_zero() {
            return;
        }
        let key = fingerprint(item);
        self.recent.retain(|&(other, received)| {
            other != key && now.saturating_duration_since(received) < self.ttl
        });
        if self.recent.len() == self.capacity {
            self.recent.pop_front();
        }
        self.recent.push_back((key, now));
    }

    pub fn is_echo(&self, item: &ClipboardSyncItem, now: Instant) -> bool {
        let key = fingerprint(item);
        self.recent.iter().any(|&(other, received)| {
            other == key && now.saturating_duration_since(received) < self.ttl
        })
    }
}

// The monitor may assign new event metadata and enumerate formats in a
// different order. Keep clipboard item positions and unique BLAKE3 digests.
fn fingerprint(item: &ClipboardSyncItem) -> BlobHash {
    let mut content: Vec<_> = item
        .representations
        .iter()
        .map(|rep| (rep.item_order, rep.blob.hash))
        .collect();
    content.sort_unstable();
    content.dedup();
    let mut hash = blake3::Hasher::new();
    for (position, digest) in content {
        hash.update(&position.to_le_bytes());
        hash.update(&digest);
    }
    *hash.finalize().as_bytes()
}

/// Automatic sends count unique blob bytes per item, even on a cache hit.
/// Raise the limit explicitly to opt in to large transfers. The protocol's
/// absolute 1 GiB limit and the privacy gate always apply.
#[derive(Debug, Clone, Copy)]
pub struct SyncTransferPolicy {
    pub max_auto_blob_bytes: u64,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
    pub lan_connect_timeout: Duration,
    pub lan_recovery_interval: Duration,
}

impl Default for SyncTransferPolicy {
    fn default() -> Self {
        Self {
            max_auto_blob_bytes: 8 * 1024 * 1024,
            connect_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(30),
            lan_connect_timeout: Duration::from_millis(600),
            lan_recovery_interval: Duration::from_secs(20),
        }
    }
}
