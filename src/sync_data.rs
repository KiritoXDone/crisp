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

fn portable(n: &NativeRepresentation) -> Option<(Format, Bytes)> {
    let data = n.bytes.clone();
    match n.format.as_str() {
        "CF_UNICODETEXT" | "HTML Format" => {
            // Reuse the clipboard parser for UTF-16 terminators, allocator
            // padding and byte-based CF_HTML fragment offsets.
            let item = ClipboardSnapshot {
                native: vec![n.clone()],
            }
            .derive()
            .pop()?;
            if n.format == "CF_UNICODETEXT" {
                Some((Format::PlainTextUtf8, item.plain_text?.into()))
            } else {
                Some((Format::HtmlUtf8, item.html_fragment?.into()))
            }
        }
        "public.utf8-plain-text" | "text/plain" | "UTF8_STRING" | "text/plain;charset=utf-8" => {
            Some((Format::PlainTextUtf8, data))
        }
        "public.html" | "text/html" => Some((Format::HtmlUtf8, data)),
        "public.rtf" | "text/rtf" | "Rich Text Format" => Some((Format::Rtf, data)),
        "public.png" | "image/png" | "PNG" if data.starts_with(b"\x89PNG\r\n\x1a\n") => {
            let size = SizeU32 {
                width: u32::from_be_bytes(data.get(16..20)?.try_into().ok()?),
                height: u32::from_be_bytes(data.get(20..24)?.try_into().ok()?),
            };
            Some((
                Format::Png {
                    size,
                    color_space: ColorSpaceRef::Srgb,
                },
                data,
            ))
        }
        _ => None,
    }
}

fn windows_html(fragment: &str) -> Bytes {
    const BEFORE: &str = "<html><body><!--StartFragment-->";
    const AFTER: &str = "<!--EndFragment--></body></html>";
    let header = |start: usize| {
        let first = start + BEFORE.len();
        let last = first + fragment.len();
        let end = last + AFTER.len();
        format!(
            "Version:1.0\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{first:010}\r\nEndFragment:{last:010}\r\n"
        )
    };
    let header = header(header(0).len());
    format!("{header}{BEFORE}{fragment}{AFTER}\0").into()
}

fn reconstruct(
    platform: Platform,
    format: Format,
    data: &Bytes,
) -> io::Result<NativeRepresentation> {
    let names = |mac, windows, linux| match platform {
        Platform::MacOs => mac,
        Platform::Windows => windows,
        _ => linux,
    };
    let (name, bytes) = match format {
        Format::Png { size, .. } => {
            if crate::image::Image::decode(io::Cursor::new(data))?.size != size {
                return Err(invalid());
            }
            (names("public.png", "PNG", "image/png"), data.clone())
        }
        Format::PlainTextUtf8 => {
            let text = std::str::from_utf8(data).map_err(io::Error::other)?;
            if text.contains('\0') {
                return Err(invalid());
            }
            return Ok(NativeRepresentation::plain_text(platform, text));
        }
        Format::HtmlUtf8 => {
            let html = std::str::from_utf8(data).map_err(io::Error::other)?;
            let bytes = if platform == Platform::Windows {
                windows_html(html)
            } else {
                data.clone()
            };
            (names("public.html", "HTML Format", "text/html"), bytes)
        }
        Format::Rtf => (
            names("public.rtf", "Rich Text Format", "text/rtf"),
            data.clone(),
        ),
    };
    Ok(NativeRepresentation::new(platform, 0, name, bytes))
}

impl Transfer {
    pub fn from_local(
        snapshot: &ClipboardSnapshot,
        policy: PrivacyPolicy,
        event_id: EventId,
        timestamp_ms: i64,
        origin: sync::Origin,
    ) -> Option<Self> {
        let flags = snapshot.exclusion_flags();
        let policy = policy.restrict(flags);
        if !policy.allow_sync {
            return None;
        }
        let mut blobs = Blobs::default();
        let mut representations = Vec::<Representation>::new();
        for n in &snapshot.native {
            // Bound native conversion before allocating UTF-8 or parsing HTML.
            if matches!(n.format.as_str(), "CF_UNICODETEXT" | "HTML Format")
                && n.bytes.len() as u64 > SyncTransferPolicy::default().max_auto_blob_bytes * 2
            {
                return None;
            }
            let Some((format, data)) = portable(n) else {
                continue;
            };
            let item_order = n.item_index.try_into().ok()?;
            // X11 may advertise the same UTF-8 content under multiple targets.
            if representations
                .iter()
                .any(|r| r.item_order == item_order && r.format == format)
            {
                continue;
            }
            let blob = BlobRef::for_bytes(&data);
            if blobs.data.insert(blob.hash, data).is_none() {
                blobs.size = blobs.size.checked_add(blob.byte_len)?;
            }
            if blobs.size > SyncTransferPolicy::default().max_auto_blob_bytes {
                return None;
            }
            representations.push(Representation {
                item_order,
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
            flags,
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
        self.snapshot_for(if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::X11
        })
    }

    fn snapshot_for(&self, platform: Platform) -> io::Result<ClipboardSnapshot> {
        let mut native = Vec::<NativeRepresentation>::new();
        let mut unique = BTreeMap::new();
        let mut size = 0u64;
        let mut converted = Vec::<(Format, BlobRef, NativeRepresentation)>::new();
        for rep in &self.item.representations {
            let data = self.blobs.data.get(&rep.blob.hash).ok_or_else(invalid)?;
            if data.len() as u64 != rep.blob.byte_len || rep.item_order > 255 {
                return Err(invalid());
            }
            if unique.insert(rep.blob.hash, ()).is_none() {
                size = size.checked_add(rep.blob.byte_len).ok_or_else(invalid)?;
                if size > SyncTransferPolicy::default().max_auto_blob_bytes {
                    return Err(invalid());
                }
            }
            // Reuse expanded UTF-16 and CF_HTML as well as the wire blob.
            let mut entry = match converted
                .iter()
                .find(|(fmt, blob, _)| *fmt == rep.format && *blob == rep.blob)
            {
                Some((_, _, entry)) => entry.clone(),
                None => {
                    let entry = reconstruct(platform, rep.format, data)?;
                    converted.push((rep.format, rep.blob, entry.clone()));
                    entry
                }
            };
            entry.item_index = rep.item_order as usize;
            if native
                .iter()
                .any(|other| other.item_index == entry.item_index && other.format == entry.format)
            {
                continue;
            }
            if platform == Platform::X11 && rep.format == Format::PlainTextUtf8 {
                native.push(NativeRepresentation {
                    format: "UTF8_STRING".into(),
                    ..entry.clone()
                });
            }
            native.push(entry);
        }
        if !self.item.policy.restrict(self.item.flags).allow_history {
            let (marker, value): (&str, &[u8]) = match platform {
                Platform::Windows => (
                    "ExcludeClipboardContentFromMonitorProcessing",
                    &[1, 0, 0, 0],
                ),
                Platform::MacOs => ("org.nspasteboard.TransientType", &[1, 0, 0, 0]),
                Platform::X11 | Platform::Wayland => ("x-kde-passwordManagerHint", b"secret"),
            };
            native.push(NativeRepresentation::new(
                platform,
                0,
                marker,
                Bytes::from_static(value),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(snapshot: &ClipboardSnapshot) -> Transfer {
        Transfer::from_local(
            snapshot,
            PrivacyPolicy {
                allow_history: true,
                allow_sync: true,
            },
            EventId(1),
            1,
            sync::Origin::Clipboard,
        )
        .unwrap()
    }

    #[test]
    fn native_text_rich_text_and_exclusions_round_trip() -> io::Result<()> {
        let mut snapshot = ClipboardSnapshot {
            native: vec![
                NativeRepresentation::plain_text(Platform::Windows, "截图📷"),
                NativeRepresentation::new(
                    Platform::Windows,
                    0,
                    "HTML Format",
                    windows_html("<em>图📷</em>"),
                ),
                NativeRepresentation::new(
                    Platform::Windows,
                    0,
                    "Rich Text Format",
                    Bytes::from_static(br"{\rtf1 test}"),
                ),
            ],
        };
        for platform in [Platform::X11, Platform::MacOs, Platform::Windows] {
            let data = transfer(&snapshot);
            assert_eq!(data.item.representations.len(), 3);
            snapshot = data.snapshot_for(platform)?;
            let item = snapshot.derive().pop().unwrap();
            assert_eq!(item.plain_text.as_deref(), Some("截图📷"));
            assert_eq!(item.html_fragment.as_deref(), Some("<em>图📷</em>"));
            assert_eq!(item.rtf.as_deref(), Some(br"{\rtf1 test}".as_slice()));
        }
        snapshot.native.push(NativeRepresentation::new(
            Platform::Windows,
            0,
            "ExcludeClipboardContentFromMonitorProcessing",
            Bytes::from_static(&[1, 0, 0, 0]),
        ));
        assert!(
            Transfer::from_local(
                &snapshot,
                PrivacyPolicy {
                    allow_history: true,
                    allow_sync: true,
                },
                EventId(1),
                1,
                sync::Origin::Clipboard,
            )
            .is_none()
        );
        snapshot.native.pop();
        snapshot.native.push(NativeRepresentation::new(
            Platform::Windows,
            0,
            "CanIncludeInClipboardHistory",
            Bytes::from_static(&[0, 0, 0, 0]),
        ));
        let data = transfer(&snapshot);
        assert!(!data.item.policy.allow_history);
        for platform in [
            Platform::MacOs,
            Platform::Windows,
            Platform::X11,
            Platform::Wayland,
        ] {
            let published = data.snapshot_for(platform)?;
            let policy = published.privacy_policy(PrivacyPolicy::default(), &Default::default());
            assert!(!policy.allow_history, "{platform:?}");
            assert_eq!(published.derive()[0].plain_text.as_deref(), Some("截图📷"));
            match platform {
                Platform::MacOs => assert!(published.exclusion_flags().transient),
                Platform::Windows => assert!(published.exclusion_flags().exclude_history),
                Platform::X11 | Platform::Wayland => {
                    assert!(published.native.contains(&NativeRepresentation::new(
                        platform,
                        0,
                        "x-kde-passwordManagerHint",
                        Bytes::from_static(b"secret"),
                    )));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn unique_budget_applies_to_the_whole_transfer() -> io::Result<()> {
        let data = Bytes::from(vec![b'x'; 5 << 20]);
        let snapshot = ClipboardSnapshot {
            native: (0..2)
                .map(|i| {
                    NativeRepresentation::new(
                        Platform::MacOs,
                        i,
                        "public.utf8-plain-text",
                        data.clone(),
                    )
                })
                .collect(),
        };
        let mut wire = transfer(&snapshot);
        assert_eq!(wire.blobs.data.len(), 1);
        assert_eq!(wire.snapshot_for(Platform::MacOs)?.native.len(), 2);
        wire.item.representations[1].blob.byte_len += 1;
        assert!(wire.snapshot_for(Platform::MacOs).is_err());
        Ok(())
    }
}
