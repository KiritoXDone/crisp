use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crisp_core::{
    ClipboardExclusionFlags as Flags, ColorSpaceRef, EventId, PrivacyPolicy, SizeU32,
};
use crisp_sync::{
    BlobHash, BlobRef, BlobSink, CHUNK_BYTES, ClipboardSyncItem, DeviceIdentity, MAX_FRAME_BYTES,
    Origin, PortableFormat, Representation, Result, Role, SyncError, SyncSession, SyncStateDir,
    TransferStats, TrustStore, prepare_sync_item,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn sockets() -> io::Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (server, _) = listener.accept()?;
    for stream in [&client, &server] {
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
    }
    Ok((client, server))
}

struct Device {
    identity: DeviceIdentity,
    trust: TrustStore,
}

impl Device {
    fn new() -> Result<Self> {
        Ok(Self {
            identity: DeviceIdentity::generate()?,
            trust: TrustStore::default(),
        })
    }
}

fn pair(
    (client, server): (TcpStream, TcpStream),
    a: &mut Device,
    b: &mut Device,
) -> Result<(SyncSession, SyncSession)> {
    // These channels model the independent human comparison, outside TCP.
    let (a_tx, a_rx) = mpsc::channel();
    let (b_tx, b_rx) = mpsc::channel();
    thread::scope(|scope| {
        let left = scope.spawn(move || {
            SyncSession::pair(
                client,
                Role::Initiator,
                &a.identity,
                &mut a.trust,
                |_, sas| {
                    assert_eq!(sas.len(), 6);
                    assert!(sas.bytes().all(|b| b.is_ascii_digit()));
                    a_tx.send(sas.to_owned()).unwrap();
                    b_rx.recv_timeout(TIMEOUT).unwrap() == sas
                },
            )
        });
        let right = SyncSession::pair(
            server,
            Role::Responder,
            &b.identity,
            &mut b.trust,
            |_, sas| {
                b_tx.send(sas.to_owned()).unwrap();
                a_rx.recv_timeout(TIMEOUT).unwrap() == sas
            },
        );
        Ok((left.join().unwrap()?, right?))
    })
}

fn reconnect(a: &Device, b: &Device) -> Result<(Result<SyncSession>, Result<SyncSession>)> {
    let (client, server) = sockets()?;
    thread::scope(|scope| {
        let left = scope.spawn(|| {
            SyncSession::authenticate(
                client,
                Role::Initiator,
                &a.identity,
                &a.trust,
                b.identity.id(),
            )
        });
        let right = SyncSession::authenticate(
            server,
            Role::Responder,
            &b.identity,
            &b.trust,
            a.identity.id(),
        );
        Ok((left.join().unwrap(), right))
    })
}

#[test]
fn pair_restore_reconnect_then_revoke() -> Result<()> {
    let (mut a, mut b) = (Device::new()?, Device::new()?);
    let (left, right) = pair(sockets()?, &mut a, &mut b)?;
    assert_eq!(left.peer_id(), b.identity.id());
    assert_eq!(
        right.peer_id().0,
        *blake3::hash(&a.identity.public_key()).as_bytes()
    );
    assert!(a.trust.is_trusted(&b.identity.public_key()));
    assert!(b.trust.is_trusted(&a.identity.public_key()));
    drop((left, right));

    a.identity = DeviceIdentity::from_secret(*a.identity.secret_bytes());
    a.trust = postcard::from_bytes(&postcard::to_stdvec(&a.trust)?)?;
    let (left, right) = reconnect(&a, &b)?;
    right?.goodbye()?;
    assert_eq!(left?.receive_item(&mut Sink::default())?, None);

    assert!(a.trust.forget(&b.identity.public_key()));
    let (left, right) = reconnect(&a, &b)?;
    assert!(matches!(left, Err(SyncError::UntrustedPeer)));
    assert!(right.is_err());
    Ok(())
}

#[test]
fn persistent_pins_belong_to_one_identity_and_match_the_confirmed_key() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("sync");
    let mut state = SyncStateDir::open(&dir)?;
    let mut a = Device {
        identity: DeviceIdentity::from_secret(*state.identity().secret_bytes()),
        trust: state.trust_store(),
    };
    let mut b = Device::new()?;
    let (left, right) = pair(sockets()?, &mut a, &mut b)?;
    let addr = "[fd7a:115c:a1e0::42]:4242".parse().unwrap();
    assert!(matches!(
        state.save_peer(&right, "wrong identity", addr),
        Err(SyncError::UntrustedPeer)
    ));
    state.save_peer(&left, "Phone", addr)?;
    assert!(state.save_peer(&left, "", addr).is_err());
    drop(state);
    let path = dir.join("trust.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
    }
    let state = SyncStateDir::open(&dir)?;
    assert_eq!(state.peers().len(), 1);
    let peer = &state.peers()[0];
    assert_eq!(peer.device_id, b.identity.id());
    assert_eq!(peer.public_key, b.identity.public_key());
    assert_eq!(peer.name, "Phone");
    assert_eq!(peer.last_address, addr);
    assert!(peer.via_tailscale);
    assert!(state.trust_store().is_trusted(&b.identity.public_key()));
    drop(state);

    let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?).unwrap();
    saved["peers"][0]["public_key"] = serde_json::json!(a.identity.public_key());
    std::fs::write(path, saved.to_string())?;
    assert!(matches!(
        SyncStateDir::open(&dir),
        Err(SyncError::InvalidState)
    ));
    Ok(())
}

#[test]
fn rejection_by_one_user_prevents_both_pins() -> Result<()> {
    let (client, server) = sockets()?;
    let (mut a, mut b) = (Device::new()?, Device::new()?);
    thread::scope(|scope| {
        let left = scope.spawn(|| {
            SyncSession::pair(
                client,
                Role::Initiator,
                &a.identity,
                &mut a.trust,
                |_, _| false,
            )
        });
        let right = SyncSession::pair(
            server,
            Role::Responder,
            &b.identity,
            &mut b.trust,
            |_, _| true,
        );
        assert!(matches!(
            left.join().unwrap(),
            Err(SyncError::PairingRejected)
        ));
        assert!(right.is_err());
    });
    assert!(!a.trust.is_trusted(&b.identity.public_key()));
    assert!(!b.trust.is_trusted(&a.identity.public_key()));
    Ok(())
}

#[test]
fn rogue_device_cannot_open_a_session_even_with_a_known_id() -> Result<()> {
    let (mut a, mut b) = (Device::new()?, Device::new()?);
    drop(pair(sockets()?, &mut a, &mut b)?);
    let rogue = Device::new()?;
    let (left, right) = reconnect(&a, &rogue)?;
    assert!(matches!(left, Err(SyncError::UntrustedPeer)));
    assert!(matches!(right, Err(SyncError::UntrustedPeer)));
    // An unrelated but pinned peer cannot stand in for the intended target.
    let (client, server) = sockets()?;
    thread::scope(|scope| {
        let left = scope.spawn(|| {
            SyncSession::authenticate(
                client,
                Role::Initiator,
                &a.identity,
                &a.trust,
                rogue.identity.id(),
            )
        });
        let right = SyncSession::authenticate(
            server,
            Role::Responder,
            &b.identity,
            &b.trust,
            a.identity.id(),
        );
        assert!(matches!(
            left.join().unwrap(),
            Err(SyncError::UntrustedPeer)
        ));
        assert!(right.is_err());
    });
    Ok(())
}

#[derive(Default)]
struct Sink {
    blobs: BTreeMap<BlobHash, Vec<u8>>,
    policies: Vec<PrivacyPolicy>,
}

impl BlobSink for Sink {
    type Pending = Vec<u8>;

    fn contains(&self, blob: BlobRef) -> io::Result<bool> {
        Ok(self
            .blobs
            .get(&blob.hash)
            .is_some_and(|bytes| BlobRef::for_bytes(bytes) == blob))
    }

    fn begin(&mut self, _: BlobRef, policy: PrivacyPolicy) -> io::Result<Self::Pending> {
        self.policies.push(policy);
        Ok(Vec::new())
    }

    fn commit(&mut self, blob: BlobRef, bytes: Self::Pending) -> io::Result<()> {
        assert_eq!(BlobRef::for_bytes(&bytes), blob);
        assert!(self.blobs.insert(blob.hash, bytes).is_none());
        Ok(())
    }
}

fn text_item() -> ClipboardSyncItem {
    ClipboardSyncItem {
        event_id: EventId(31),
        timestamp_ms: 1730000000000,
        provenance_parent_id: Some(EventId(26)),
        origin: Origin::Clipboard,
        policy: PrivacyPolicy {
            allow_sync: true,
            allow_history: true,
        },
        flags: Flags::default(),
        representations: vec![Representation {
            item_order: 0,
            format: PortableFormat::PlainTextUtf8,
            blob: BlobRef::for_bytes(b"hello"),
        }],
    }
}

#[test]
fn exclusions_precede_validation_blob_reads_and_every_socket_byte() -> Result<()> {
    let streams = sockets()?;
    let tx = streams.0.try_clone()?;
    let mut rx = streams.1.try_clone()?;
    let (mut sender, _receiver) = pair(streams, &mut Device::new()?, &mut Device::new()?)?;
    for flags in [
        Flags::default(),
        Flags {
            exclude_sync: true,
            ..Flags::default()
        },
        Flags {
            concealed: true,
            ..Flags::default()
        },
        Flags {
            transient: true,
            ..Flags::default()
        },
        Flags {
            auto_generated: true,
            ..Flags::default()
        },
    ] {
        let mut item = text_item();
        if flags == Flags::default() {
            item.policy = PrivacyPolicy::default();
        }
        item.flags = flags;
        for _ in 0..2 {
            assert!(matches!(
                prepare_sync_item(&item),
                Err(SyncError::SyncExcluded)
            ));
            assert!(matches!(
                sender.send_item(&item, |_| -> io::Result<io::Empty> {
                    panic!("excluded data opened")
                }),
                Err(SyncError::SyncExcluded)
            ));
            item.representations.clear();
        }
    }
    // A FIN gives a deterministic end to the byte count, without a sleep or
    // a race against delivery of a late packet.
    tx.shutdown(Shutdown::Write)?;
    assert_eq!(rx.read_to_end(&mut Vec::new())?, 0);
    Ok(())
}

#[test]
fn local_history_exclusion_still_allows_transient_sync() -> Result<()> {
    let (mut sender, mut receiver) = pair(sockets()?, &mut Device::new()?, &mut Device::new()?)?;
    let mut item = text_item();
    item.flags.exclude_history = true;
    let mut sink = Sink::default();
    thread::scope(|scope| -> Result<()> {
        let sent = scope.spawn(|| sender.send_item(&item, |_| Ok(&b"hello"[..])));
        let received = receiver.receive_item(&mut sink)?.unwrap();
        assert_eq!(sent.join().unwrap()?.chunks, 1);
        assert_eq!(received, prepare_sync_item(&item)?);
        assert!(!received.policy.allow_history);
        assert_eq!(sink.policies, [received.policy]);
        Ok(())
    })
}

#[test]
fn multiformat_transfer_reuses_existing_and_duplicate_hashes() -> Result<()> {
    let (mut sender, mut receiver) = pair(sockets()?, &mut Device::new()?, &mut Device::new()?)?;
    let mut item = text_item();
    let mut source = BTreeMap::new();
    let mut sink = Sink::default();
    let text = item.representations[0].blob;
    sink.blobs.insert(text.hash, b"hello".to_vec());
    // Two distinct clipboard positions reference the same encoded image.
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 256, 180);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::NoCompression);
        let pixels: Vec<_> = (0..256 * 180 * 3).map(|i| i as u8).collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    assert_eq!(image.len().div_ceil(CHUNK_BYTES), 3);
    for (format, bytes) in [
        (PortableFormat::HtmlUtf8, "<b>截图</b>".as_bytes().to_vec()),
        (PortableFormat::Rtf, br"{\rtf1 hello}".to_vec()),
        (
            PortableFormat::Png {
                size: SizeU32 {
                    width: 256,
                    height: 180,
                },
                color_space: ColorSpaceRef::DisplayP3,
            },
            image,
        ),
    ] {
        let blob = BlobRef::for_bytes(&bytes);
        source.insert(blob.hash, bytes);
        item.representations.push(Representation {
            item_order: 0,
            format,
            blob,
        });
    }
    item.representations.push(Representation {
        item_order: 1,
        ..item.representations[3]
    });
    thread::scope(|scope| -> Result<()> {
        let sent = scope.spawn(|| -> Result<()> {
            let stats = sender.send_item(&item, |blob| Ok(source[&blob.hash].as_slice()))?;
            assert_eq!(
                stats,
                TransferStats {
                    blobs: 3,
                    chunks: 5,
                    bytes: source.values().map(|v| v.len() as u64).sum(),
                    ..Default::default()
                }
            );
            let stats = sender.send_item(&item, |_| -> io::Result<io::Empty> {
                panic!("cache hit reopened")
            })?;
            assert_eq!(stats, TransferStats::default());
            sender.goodbye()
        });
        for _ in 0..2 {
            assert_eq!(receiver.receive_item(&mut sink)?.as_ref(), Some(&item));
        }
        assert!(receiver.receive_item(&mut sink)?.is_none());
        sent.join().unwrap()
    })?;
    assert_eq!(sink.policies.len(), 3);
    for (hash, bytes) in source {
        assert_eq!(sink.blobs[&hash], bytes);
    }
    Ok(())
}

#[test]
fn mismatched_blob_is_never_published_or_acknowledged() -> Result<()> {
    let (mut sender, mut receiver) = pair(sockets()?, &mut Device::new()?, &mut Device::new()?)?;
    let mut sink = Sink::default();
    thread::scope(|scope| {
        let sent = scope.spawn(|| sender.send_item(&text_item(), |_| Ok(&b"other"[..])));
        assert!(matches!(
            receiver.receive_item(&mut sink),
            Err(SyncError::Integrity)
        ));
        assert!(sent.join().unwrap().is_err());
    });
    assert!(sink.blobs.is_empty());
    assert!(matches!(
        receiver.receive_item(&mut sink),
        Err(SyncError::Closed)
    ));
    Ok(())
}

// Keep independent descriptors to read and re-inject an encrypted record
// without exposing session keys or a raw frame escape hatch in the public API.
fn read_frame(rx: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    rx.read_exact(&mut prefix)?;
    let len = u32::from_le_bytes(prefix) as usize;
    assert!(len <= MAX_FRAME_BYTES - 4);
    let mut bytes = prefix.to_vec();
    bytes.resize(len + 4, 0);
    rx.read_exact(&mut bytes[4..])?;
    Ok(bytes)
}

fn edited_goodbye(edit: impl FnOnce(&mut Vec<u8>)) -> Result<Option<ClipboardSyncItem>> {
    let streams = sockets()?;
    let mut tx = streams.0.try_clone()?;
    let mut rx = streams.1.try_clone()?;
    let (sender, mut receiver) = pair(streams, &mut Device::new()?, &mut Device::new()?)?;
    sender.goodbye()?;
    let mut frame = read_frame(&mut rx)?;
    edit(&mut frame);
    tx.write_all(&frame)?;
    receiver.receive_item(&mut Sink::default())
}

#[test]
fn corrupted_ciphertext_or_header_is_rejected() {
    assert!(matches!(
        edited_goodbye(|bytes| bytes[12] ^= 1),
        Err(SyncError::Authentication)
    ));
    assert!(matches!(
        edited_goodbye(|bytes| {
            bytes[0] += 1;
            bytes.push(0);
        }),
        Err(SyncError::Authentication)
    ));
    assert!(matches!(
        edited_goodbye(|bytes| bytes[4..12].copy_from_slice(&2u64.to_le_bytes())),
        Err(SyncError::Sequence)
    ));
}

#[test]
fn invalid_length_is_rejected_before_reading_the_body() {
    for size in [0, MAX_FRAME_BYTES as u32, u32::MAX] {
        assert!(matches!(
            edited_goodbye(|bytes| *bytes = size.to_le_bytes().to_vec()),
            Err(SyncError::FrameSize)
        ));
    }
}

#[test]
fn replay_of_a_valid_accepted_item_is_rejected() -> Result<()> {
    let streams = sockets()?;
    let mut tx = streams.0.try_clone()?;
    let mut rx = streams.1.try_clone()?;
    let (mut sender, mut receiver) = pair(streams, &mut Device::new()?, &mut Device::new()?)?;
    let mut sink = Sink::default();
    thread::scope(|scope| -> Result<()> {
        let sent = scope.spawn(|| sender.send_item(&text_item(), |_| Ok(&b"hello"[..])));
        let frame = read_frame(&mut rx)?;
        assert_eq!(&frame[4..12], &1u64.to_le_bytes());
        tx.write_all(&frame)?;
        assert_eq!(receiver.receive_item(&mut sink)?, Some(text_item()));
        sent.join().unwrap()?;
        tx.write_all(&frame)?;
        assert!(matches!(
            receiver.receive_item(&mut sink),
            Err(SyncError::Sequence)
        ));
        Ok(())
    })
}
