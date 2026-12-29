//! Bulk transfer between the coordinator and its sync child. The control
//! frame contains only the manifest. Each unique encoded blob then follows
//! as a separate exact-length binary stream, never in JSON or postcard.
use crisp_clipboard::{Bytes, ClipboardSnapshot, NativeRepresentation, Platform};
use crisp_core::{ColorSpaceRef, EventId, PrivacyPolicy, SizeU32};
use crisp_ipc::{Channel, Frame, Message};
use crisp_sync::{
    self as sync, BlobHash, BlobRef, ClipboardSyncItem, PortableFormat as Format, Representation,
    SyncTransferPolicy,
};
use memmap2::MmapMut;
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
};

/// Both ends of the private channel bind the confirmation to this exact
/// handshake. Session IDs are random and request IDs never repeat in a session.
pub fn challenge_id(frame: &Frame, peer: &str, sas: &str) -> u64 {
    let binding = format!("{}:{}:{peer}:{sas}", frame.session_id.0, frame.request_id);
    let digest = BlobRef::for_bytes(binding.as_bytes()).hash;
    u64::from_le_bytes(digest[..8].try_into().unwrap()).max(1)
}

pub struct Transfer {
    pub peer: Option<sync::DeviceId>,
    pub item: ClipboardSyncItem,
    pub blobs: Blobs,
}

#[derive(Default)]
pub struct Blobs {
    pub data: BTreeMap<BlobHash, Bytes>,
    size: u64,
}

pub struct Pending {
    map: MmapMut,
    len: usize,
}

impl Write for Pending {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let n = (&mut self.map[self.len..]).write(input)?;
        self.len += n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl sync::BlobSink for Blobs {
    type Pending = Pending;
    fn contains(&self, blob: BlobRef) -> io::Result<bool> {
        Ok(self.data.contains_key(&blob.hash))
    }
    fn begin(&mut self, blob: BlobRef, policy: PrivacyPolicy) -> io::Result<Pending> {
        self.size = self.size.checked_add(blob.byte_len).ok_or_else(invalid)?;
        if !policy.allow_sync || self.size > SyncTransferPolicy::default().max_auto_blob_bytes {
            return Err(invalid());
        }
        Ok(Pending {
            map: MmapMut::map_anon(blob.byte_len.max(1) as usize)?,
            len: 0,
        })
    }
    fn commit(&mut self, blob: BlobRef, pending: Pending) -> io::Result<()> {
        if pending.len as u64 != blob.byte_len {
            return Err(invalid());
        }
        self.data.insert(
            blob.hash,
            Bytes::from_owner(pending.map.make_read_only()?).slice(..pending.len),
        );
        Ok(())
    }
}

impl Transfer {
    pub fn from_local(
        snapshot: &ClipboardSnapshot,
        policy: PrivacyPolicy,
        event_id: EventId,
        timestamp_ms: i64,
        origin: sync::Origin,
    ) -> Option<Self> {
        if !policy.allow_sync {
            return None;
        }
        let mut blobs = Blobs::default();
        let mut representations = Vec::new();
        for n in &snapshot.native {
            let format = match n.format.as_str() {
                "public.utf8-plain-text" | "text/plain" => Format::PlainTextUtf8,
                "public.html" | "text/html" => Format::HtmlUtf8,
                "public.rtf" | "text/rtf" => Format::Rtf,
                "public.png" | "image/png" | "PNG" if n.bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
                    let size = SizeU32 {
                        width: u32::from_be_bytes(n.bytes.get(16..20)?.try_into().ok()?),
                        height: u32::from_be_bytes(n.bytes.get(20..24)?.try_into().ok()?),
                    };
                    Format::Png {
                        size,
                        color_space: ColorSpaceRef::Srgb,
                    }
                }
                _ => continue,
            };
            if n.bytes.len() as u64 > SyncTransferPolicy::default().max_auto_blob_bytes {
                return None;
            }
            let blob = BlobRef::for_bytes(&n.bytes);
            if blobs.data.insert(blob.hash, n.bytes.clone()).is_none() {
                blobs.size += blob.byte_len;
            }
            if blobs.size > SyncTransferPolicy::default().max_auto_blob_bytes {
                return None;
            }
            representations.push(Representation {
                item_order: n.item_index.try_into().ok()?,
                format,
                blob,
            });
        }
        let item = sync::prepare_sync_item(&ClipboardSyncItem {
            event_id,
            timestamp_ms,
            origin,
            provenance_parent_id: None,
            policy,
            flags: snapshot.exclusion_flags(),
            representations,
        })
        .ok()?;
        Some(Self {
            item,
            blobs,
            peer: None,
        })
    }

    pub fn snapshot(&self) -> io::Result<ClipboardSnapshot> {
        let mut native = Vec::new();
        let mut size = 0u64;
        for rep in &self.item.representations {
            size = size.checked_add(rep.blob.byte_len).ok_or_else(invalid)?;
            if size > SyncTransferPolicy::default().max_auto_blob_bytes || rep.item_order > 255 {
                return Err(invalid());
            }
            let data = self.blobs.data.get(&rep.blob.hash).ok_or_else(invalid)?;
            let format = match rep.format {
                Format::Png { size, .. } => {
                    if crate::image::Image::decode(io::Cursor::new(data))?.size != size {
                        return Err(invalid());
                    }
                    "public.png"
                }
                Format::PlainTextUtf8 | Format::HtmlUtf8 => {
                    std::str::from_utf8(data).map_err(io::Error::other)?;
                    if rep.format == Format::HtmlUtf8 {
                        "public.html"
                    } else {
                        "public.utf8-plain-text"
                    }
                }
                Format::Rtf => "public.rtf",
            };
            native.push(NativeRepresentation::new(
                Platform::MacOs,
                rep.item_order as usize,
                format,
                data.clone(),
            ));
        }
        Ok(ClipboardSnapshot { native })
    }

    pub fn send(&self, mut channel: &Channel, session_id: crisp_core::SessionId) -> io::Result<()> {
        Frame {
            session_id,
            request_id: 0,
            message: Message::SyncManifest(serde_json::to_string(&(self.peer, &self.item))?),
        }
        .write(&mut channel)?;
        for data in self.blobs.data.values() {
            channel.write_all(data)?;
        }
        Ok(())
    }

    pub fn read(manifest: &str, mut channel: &Channel) -> io::Result<Self> {
        use sync::BlobSink;
        let (peer, item): (Option<sync::DeviceId>, ClipboardSyncItem) =
            serde_json::from_str(manifest)?;
        let item = sync::prepare_sync_item(&item).map_err(io::Error::other)?;
        let mut blobs = Blobs::default();
        let mut unique = BTreeMap::new();
        for r in &item.representations {
            if unique
                .insert(r.blob.hash, r.blob)
                .is_some_and(|other| other != r.blob)
            {
                return Err(invalid());
            }
        }
        for blob in unique.into_values() {
            let mut pending = blobs.begin(blob, item.policy)?;
            pending.len = blob.byte_len as usize;
            let data = &mut pending.map[..pending.len];
            channel.read_exact(data)?;
            if BlobRef::for_bytes(data) != blob {
                return Err(invalid());
            }
            blobs.commit(blob, pending)?;
        }
        Ok(Self { item, blobs, peer })
    }
}
