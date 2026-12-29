//! Wire-independent X11 clipboard target filtering and INCR assembly.
#![forbid(unsafe_code)]

use crate::{
    Bytes,
    privacy::{KDE_APP_HINT, KDE_HINT},
};
use std::{
    io,
    time::{Duration, Instant},
};

pub const TIMEOUT: Duration = Duration::from_secs(3);
pub const CHUNK: usize = 64 << 10;
const RETAINED_LIMIT: usize = 32 << 20;

/// An accepted transfer outlives selection ownership. Charge its entire
/// backing payload until the final empty chunk or the inactivity deadline.
pub struct Outgoing {
    pub requestor: u32,
    pub property: u32,
    pub target: u32,
    pub expires: Instant,
    data: Bytes,
    offset: usize,
}

impl Outgoing {
    pub fn accept(
        active: &[Self],
        requestor: u32,
        property: u32,
        target: u32,
        data: &Bytes,
    ) -> Option<Self> {
        let retained: usize = active.iter().map(|t| t.data.len()).sum();
        if active.len() >= 8 || data.len() > RETAINED_LIMIT - retained {
            return None;
        }
        Some(Self {
            requestor,
            property,
            target,
            expires: Instant::now() + TIMEOUT,
            data: data.clone(),
            offset: 0,
        })
    }

    pub fn next_chunk(&mut self) -> &[u8] {
        let start = self.offset;
        self.offset = self.data.len().min(start + CHUNK);
        self.expires = Instant::now() + TIMEOUT;
        &self.data[start..self.offset]
    }
}

#[test]
fn outgoing_keeps_original_bytes_through_replacement_and_bounds_retention() {
    let mut current = Bytes::from(vec![42; CHUNK + 3]);
    let mut t = Outgoing::accept(&[], 7, 8, 9, &current).unwrap();
    assert_eq!((t.requestor, t.property, t.target), (7, 8, 9));
    assert_eq!(t.next_chunk(), vec![42; CHUNK]);
    current = Bytes::from(vec![99; RETAINED_LIMIT / 4]);
    assert_eq!(t.next_chunk(), [42; 3]);
    assert!(t.next_chunk().is_empty());
    let mut active = Vec::new();
    for win in 0..4 {
        active.push(Outgoing::accept(&active, win, 1, 2, &current).unwrap());
    }
    assert!(Outgoing::accept(&active, 5, 1, 2, &current).is_none());
    active.pop();
    assert!(Outgoing::accept(&active, 5, 1, 2, &current).is_some());
}

pub const MIME: [&str; 9] = [
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/html",
    "text/rtf",
    "image/png",
    "image/bmp",
    "text/uri-list",
    KDE_HINT,
    KDE_APP_HINT,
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

#[test]
fn offered_targets_keep_order_and_skip_duplicates_and_unknown_atoms() {
    let atoms = [11, 12, 13, 14, 15, 16, 17, 18, 19];
    let offered: Vec<_> = [15u32, 90, 12, 15, 11, 17, 13, 14, 16, 18, 19]
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect();
    let supported = targets(&atoms, &offered).unwrap();
    assert_eq!(supported.len(), MIME.len());
    assert_eq!(&supported[7..], &[(18, KDE_HINT), (19, KDE_APP_HINT)]);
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
