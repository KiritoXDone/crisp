//! Wire-independent X11 clipboard target filtering and INCR assembly.
#![forbid(unsafe_code)]

use crate::Bytes;
use memmap2::MmapMut;
use std::io;

pub const MIME: [&str; 7] = [
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/html",
    "text/rtf",
    "image/png",
    "image/bmp",
    "text/uri-list",
];

pub fn targets(atoms: &[u32; MIME.len()], offered: &[u8]) -> io::Result<Vec<(u32, &'static str)>> {
    let (words, tail) = offered.as_chunks::<4>();
    if !tail.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut result = Vec::new();
    for atom in words.iter().copied().map(u32::from_ne_bytes) {
        if let Some(i) = atoms.iter().position(|a| *a == atom)
            && !result.contains(&(atom, MIME[i]))
        {
            result.push((atom, MIME[i]));
        }
    }
    Ok(result)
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
fn offered_targets_keep_order_and_skip_duplicates_and_unknown_atoms() {
    let atoms = [11, 12, 13, 14, 15, 16, 17];
    let offered: Vec<_> = [15u32, 90, 12, 15, 11, 17, 13, 14, 16]
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect();
    let supported = targets(&atoms, &offered).unwrap();
    assert_eq!(supported.len(), 7);
    assert_eq!(
        &supported[..3],
        &[
            (15, "image/png"),
            (12, "text/plain;charset=utf-8"),
            (11, "UTF8_STRING")
        ]
    );
    assert!(targets(&atoms, &offered[1..]).is_err());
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
