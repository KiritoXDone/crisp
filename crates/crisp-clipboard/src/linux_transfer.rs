//! Shared formats, staging and bounds for X11 and Wayland selection data.
#![forbid(unsafe_code)]

use crate::{
    Bytes, ClipboardSnapshot, NativeRepresentation, Platform, Transfer,
    privacy::{KDE_APP_HINT, KDE_HINT},
};
use memmap2::MmapMut;
use std::io;

pub const LIMIT: usize = 256 << 20;
pub const TEXT: &str = "text/plain;charset=utf-8";
pub const MIME: [&str; 10] = [
    "UTF8_STRING",
    TEXT,
    "text/plain",
    "text/html",
    "text/rtf",
    "image/png",
    "image/bmp",
    "text/uri-list",
    KDE_HINT,
    KDE_APP_HINT,
];

pub fn stage(snapshot: &ClipboardSnapshot, platform: Platform) -> io::Result<ClipboardSnapshot> {
    let mut remaining = LIMIT;
    for (i, rep) in snapshot.native.iter().enumerate() {
        if rep.platform != platform
            || rep.item_index != 0
            || rep.transfer != Transfer::Immediate
            || !MIME.contains(&rep.format.as_str())
            || snapshot.native[..i].iter().any(|r| r.format == rep.format)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        remaining = remaining
            .checked_sub(rep.bytes.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
    }
    // Some clients request just one spelling. Preserve explicit targets and
    // only offer an unlabelled text/plain payload as UTF-8 if it decodes.
    let mut staged = snapshot.clone();
    let find = |name: &str| snapshot.native.iter().find(|rep| rep.format == name);
    let text = find(TEXT)
        .or_else(|| find("UTF8_STRING"))
        .or_else(|| find("text/plain"));
    if let Some(text) = text
        && text.bytes.len() <= remaining
        && (text.format != "text/plain" || std::str::from_utf8(&text.bytes).is_ok())
    {
        let aliases = if platform == Platform::X11 {
            [TEXT, "UTF8_STRING", "text/plain"]
        } else {
            [TEXT, "text/plain", "UTF8_STRING"]
        };
        // Each alias borrows the same storage, but a reader may request all
        // of them. Charge wire bytes after reserving every native format.
        for alias in aliases {
            if find(alias).is_none() && text.bytes.len() <= remaining {
                remaining -= text.bytes.len();
                staged.native.push(NativeRepresentation::new(
                    platform,
                    0,
                    alias,
                    text.bytes.clone(),
                ));
            }
        }
    }
    Ok(staged)
}

// The INCR announcement is a lower bound, never a trusted allocation size.
// One transfer can grow only within the remaining whole-snapshot budget.
pub struct Incoming {
    map: MmapMut,
    len: usize,
    minimum: usize,
}

impl Incoming {
    pub fn new(minimum: usize, limit: usize) -> io::Result<Self> {
        if minimum > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Anonymous mappings are demand-paged. Unwritten pages stay uncommitted.
        Ok(Self {
            map: MmapMut::map_anon(limit)?,
            len: 0,
            minimum,
        })
    }

    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let dst = self.map[self.len..]
            .get_mut(..bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        dst.copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }

    pub fn finish(self) -> io::Result<Bytes> {
        if self.len < self.minimum {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if self.len < 1024 * 1024 {
            return Ok(Bytes::copy_from_slice(&self.map[..self.len]));
        }
        Ok(Bytes::from_owner(self.map.make_read_only()?).slice(..self.len))
    }
}

#[test]
fn incr_accepts_unknown_or_lower_bound_lengths_but_rejects_overflow_and_truncation() {
    for hint in [0, 2, 5] {
        let mut transfer = Incoming::new(hint, 5).unwrap();
        transfer.append(b"ab").unwrap();
        transfer.append(b"cde").unwrap();
        assert_eq!(transfer.finish().unwrap(), b"abcde"[..]);
    }
    assert!(Incoming::new(6, 5).is_err());
    let mut short = Incoming::new(5, 5).unwrap();
    short.append(b"1234").unwrap();
    assert!(short.append(b"56").is_err());
    assert_eq!(
        short.finish().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert!(Incoming::new(0, 0).unwrap().finish().unwrap().is_empty());
}

#[test]
fn staging_rejects_wrong_platform_duplicate_mime_and_non_immediate_data() {
    let text = NativeRepresentation::plain_text(Platform::Wayland, "ok");
    let mut clip = ClipboardSnapshot {
        native: vec![text.clone()],
    };
    assert!(stage(&clip, Platform::Wayland).is_ok());
    assert!(stage(&clip, Platform::X11).is_err());
    clip.native.push(text);
    assert!(stage(&clip, Platform::Wayland).is_err());
    clip.native.pop();
    clip.native[0].transfer = Transfer::Stream;
    assert!(stage(&clip, Platform::Wayland).is_err());
    clip.native[0].transfer = Transfer::Immediate;
    clip.native[0].format = "application/unknown".into();
    assert!(stage(&clip, Platform::Wayland).is_err());
}

#[test]
fn text_aliases_share_storage_but_still_fit_the_total_read_budget() -> io::Result<()> {
    let data = Bytes::from_owner(MmapMut::map_anon(LIMIT / 2)?.make_read_only()?);
    for platform in [Platform::X11, Platform::Wayland] {
        let mut clip = ClipboardSnapshot {
            native: vec![NativeRepresentation::new(platform, 0, TEXT, data.clone())],
        };
        let staged = stage(&clip, platform)?;
        assert_eq!(staged.native.len(), 2);
        assert_eq!(
            staged.native[1].format,
            if platform == Platform::X11 {
                "UTF8_STRING"
            } else {
                "text/plain"
            }
        );
        assert_eq!(staged.native[1].bytes.as_ptr(), data.as_ptr());
        assert!(stage(&staged, platform).is_ok());

        clip.native.push(NativeRepresentation::new(
            platform,
            0,
            KDE_HINT,
            Bytes::from_static(b"secret"),
        ));
        let staged = stage(&clip, platform)?;
        assert_eq!(staged.native.len(), 2);
        assert!(staged.exclusion_flags().concealed);
    }
    Ok(())
}

#[test]
fn text_aliases_preserve_explicit_targets_and_leave_binary_data_alone() {
    for platform in [Platform::X11, Platform::Wayland] {
        let rep = |name, bytes: &'static [u8]| {
            NativeRepresentation::new(platform, 0, name, Bytes::from_static(bytes))
        };
        let mut clip = ClipboardSnapshot {
            native: vec![rep("image/png", b"image"), rep(KDE_HINT, b"secret")],
        };
        assert_eq!(stage(&clip, platform).unwrap(), clip);
        clip.native.push(rep("text/plain", b"\xff"));
        assert_eq!(stage(&clip, platform).unwrap(), clip);
        clip.native.push(rep("UTF8_STRING", "截图".as_bytes()));
        let staged = stage(&clip, platform).unwrap();
        assert_eq!(staged.native[..4], clip.native);
        assert_eq!(staged.native[4..], [rep(TEXT, "截图".as_bytes())]);
        assert!(staged.exclusion_flags().concealed);
        assert_eq!(stage(&staged, platform).unwrap(), staged);
    }
}
