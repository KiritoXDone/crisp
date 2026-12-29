//! Shared bounds for X11 and Wayland selection data.
#![forbid(unsafe_code)]

use crate::{Bytes, ClipboardSnapshot, Platform, Transfer};
use memmap2::MmapMut;
use std::io;

pub const LIMIT: usize = 256 << 20;

pub fn validate(snapshot: &ClipboardSnapshot, platform: Platform, mime: &[&str]) -> io::Result<()> {
    let mut remaining = LIMIT;
    for (i, rep) in snapshot.native.iter().enumerate() {
        if rep.platform != platform
            || rep.item_index != 0
            || rep.transfer != Transfer::Immediate
            || !mime.contains(&rep.format.as_str())
            || snapshot.native[..i].iter().any(|r| r.format == rep.format)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        remaining = remaining
            .checked_sub(rep.bytes.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
    }
    Ok(())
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
    use crate::NativeRepresentation;
    let mime = ["text/plain;charset=utf-8"];
    let text = NativeRepresentation::plain_text(Platform::Wayland, "ok");
    let mut clip = ClipboardSnapshot {
        native: vec![text.clone()],
    };
    assert!(validate(&clip, Platform::Wayland, &mime).is_ok());
    assert!(validate(&clip, Platform::X11, &mime).is_err());
    assert!(validate(&clip, Platform::Wayland, &[]).is_err());
    clip.native.push(text);
    assert!(validate(&clip, Platform::Wayland, &mime).is_err());
    clip.native.pop();
    clip.native[0].transfer = Transfer::Stream;
    assert!(validate(&clip, Platform::Wayland, &mime).is_err());
}
