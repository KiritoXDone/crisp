//! AppKit clipboard I/O. Use from the agent's serialized clipboard worker.
//! Access to promised native formats can block. Reads reject incomplete snapshots.
use crate::{
    ClipboardBackend, ClipboardSnapshot, NativeRepresentation, Platform, Transfer, payload,
};
use objc2::{
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSString, NSUUID};
use std::io;

pub struct MacPasteboard {
    board: Retained<NSPasteboard>,
    release_on_drop: bool,
}

impl MacPasteboard {
    pub fn general() -> Self {
        Self {
            board: NSPasteboard::generalPasteboard(),
            release_on_drop: false,
        }
    }

    pub fn named(name: &str) -> Self {
        Self {
            board: NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
            release_on_drop: false,
        }
    }

    /// The owner of a unique board must outlive any named clients.
    pub fn unique() -> Self {
        // AppKit's pasteboardWithUniqueName can return the same name to
        // concurrent callers. Give each owner its own cross-process UUID.
        let name = NSUUID::UUID().UUIDString();
        Self {
            board: NSPasteboard::pasteboardWithName(&name),
            release_on_drop: true,
        }
    }

    pub fn name(&self) -> String {
        self.board.name().to_string()
    }
}

impl Drop for MacPasteboard {
    fn drop(&mut self) {
        if self.release_on_drop {
            // SAFETY: Only a unique board we created receives this no-argument,
            // oneway void message, omitted from the generated AppKit bindings.
            let _: () = unsafe { msg_send![&*self.board, releaseGlobally] };
        }
    }
}

fn stage(
    snapshot: &ClipboardSnapshot,
) -> io::Result<Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>>> {
    let mut items = Vec::new();
    for rep in &snapshot.native {
        if rep.platform != Platform::MacOs
            || rep.transfer != Transfer::Immediate
            || rep.format.is_empty()
            || rep.item_index > items.len()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pasteboard representation",
            ));
        }
        if rep.item_index == items.len() {
            items.push(NSPasteboardItem::new());
        }
        let item = &items[rep.item_index];
        let uti = NSString::from_str(&rep.format);
        if rep.item_index + 1 != items.len() || item.types().containsObject(&uti) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unordered item or duplicate UTI",
            ));
        }
        if !item.setData_forType(&NSData::with_bytes(&rep.bytes), &uti) {
            return Err(io::Error::other("AppKit rejected pasteboard data"));
        }
    }
    let objects: Vec<_> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    Ok(NSArray::from_slice(&objects))
}

impl ClipboardBackend for MacPasteboard {
    fn platform(&self) -> Platform {
        Platform::MacOs
    }

    fn change_count(&self) -> io::Result<u64> {
        self.board
            .changeCount()
            .try_into()
            .map_err(io::Error::other)
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        autoreleasepool(|_| {
            let before = self.change_count()?;
            let items = self
                .board
                .pasteboardItems()
                .ok_or_else(|| io::Error::other("cannot read pasteboard"))?;
            let mut snapshot = ClipboardSnapshot::default();
            let mut remaining = 256 * 1024 * 1024usize;
            for (index, item) in items.iter().enumerate() {
                for uti in item.types().iter() {
                    let data = item
                        .dataForType(&uti)
                        .ok_or_else(|| io::Error::other("unavailable pasteboard format"))?;
                    remaining = remaining
                        .checked_sub(data.len())
                        .ok_or_else(|| io::Error::other("pasteboard size limit"))?;
                    // SAFETY: The retained, immutable NSData from AppKit stays
                    // alive for the entire copy, and no slice escapes this call.
                    let bytes = payload(unsafe { data.as_bytes_unchecked() })?;
                    snapshot.native.push(NativeRepresentation::new(
                        Platform::MacOs,
                        index,
                        uti.to_string(),
                        bytes,
                    ));
                }
            }
            if self.change_count()? != before {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "pasteboard changed during read",
                ));
            }
            Ok(snapshot)
        })
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        autoreleasepool(|_| {
            let items = stage(snapshot)?;
            // AppKit has no atomic compare-and-clear. Keep these calls adjacent,
            // check the claimed sequence, and never retry a lost write.
            let before = self.change_count()?;
            if expected.is_some_and(|n| n != before) {
                return Ok(None);
            }
            let claimed = self
                .board
                .prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
            let claimed = u64::try_from(claimed).map_err(io::Error::other)?;
            if before.checked_add(1) != Some(claimed) || self.change_count()? != claimed {
                return Ok(None);
            }
            let written = items.is_empty() || self.board.writeObjects(&items);
            if self.change_count()? != claimed {
                return Ok(None);
            }
            if !written {
                return Err(io::Error::other(
                    "AppKit failed to publish pasteboard items",
                ));
            }
            Ok(Some(claimed))
        })
    }
}
