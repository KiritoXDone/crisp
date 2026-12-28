use std::time::{Duration, Instant};

use crisp_core::{EventId, PrivacyPolicy};
use crisp_sync::{BlobRef, ClipboardSyncItem, EchoFilter, Origin, PortableFormat, Representation};

fn item(text: &[u8]) -> ClipboardSyncItem {
    ClipboardSyncItem {
        event_id: EventId(1),
        timestamp_ms: 100,
        origin: Origin::Remote,
        provenance_parent_id: None,
        policy: PrivacyPolicy {
            allow_history: false,
            allow_sync: true,
        },
        flags: Default::default(),
        representations: vec![Representation {
            item_order: 0,
            format: PortableFormat::PlainTextUtf8,
            blob: BlobRef::for_bytes(text),
        }],
    }
}

#[test]
fn repeated_local_notifications_match_remote_content_until_ttl() {
    let mut filter = EchoFilter::default();
    let now = Instant::now();
    let mut remote = item(b"hello");
    remote.representations.push(Representation {
        item_order: 0,
        format: PortableFormat::HtmlUtf8,
        blob: BlobRef::for_bytes(b"<p>hello</p>"),
    });
    filter.record_received(&remote, now);
    let mut local = remote.clone();
    local.event_id = EventId(7);
    local.timestamp_ms += 25;
    local.origin = Origin::Clipboard;
    local.policy.allow_history = true;
    local.representations.reverse();
    assert!(filter.is_echo(&local, now));
    assert!(filter.is_echo(&local, now + Duration::from_secs(29)));
    assert!(!filter.is_echo(&local, now + Duration::from_secs(30)));
    local.representations[0].blob = BlobRef::for_bytes(b"<b>hello</b>");
    assert!(!filter.is_echo(&local, now));
}

#[test]
fn repeated_receives_refresh_an_entry_without_evicting_other_content() {
    let mut filter = EchoFilter::new(2, Duration::from_secs(30));
    let start = Instant::now();
    let later = start + Duration::from_secs(15);
    let (a, b, c) = (item(b"a"), item(b"b"), item(b"c"));
    filter.record_received(&a, start);
    filter.record_received(&b, start);
    filter.record_received(&a, later);
    assert!(filter.is_echo(&b, later));
    filter.record_received(&c, later);
    assert!(!filter.is_echo(&b, later));
    assert!(filter.is_echo(&a, later + Duration::from_secs(20)));
    assert!(filter.is_echo(&c, later));
}
