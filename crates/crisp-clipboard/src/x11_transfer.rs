//! Wire-independent X11 clipboard target filtering and INCR assembly.
#![forbid(unsafe_code)]

use crate::{
    Bytes, Platform,
    linux_transfer::{LIMIT, MIME, TEXT},
};
use std::{
    io,
    time::{Duration, Instant},
};

pub const TIMEOUT: Duration = Duration::from_secs(3);
pub const CHUNK: usize = 64 << 10;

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
        if active.len() >= 8 || data.len() > LIMIT - retained {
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

#[cfg(test)]
pub fn bmp_5k() -> io::Result<Bytes> {
    // 32-bit BI_RGB, with a nonzero last pixel in the final short INCR chunk.
    let (width, height) = (5120u32, 2880u32);
    let pixels = width * height * 4;
    let len = 54 + pixels;
    let mut map = memmap2::MmapMut::map_anon(len as usize)?;
    map[..2].copy_from_slice(b"BM");
    map[2..6].copy_from_slice(&len.to_le_bytes());
    map[10..14].copy_from_slice(&54u32.to_le_bytes());
    map[14..18].copy_from_slice(&40u32.to_le_bytes());
    map[18..22].copy_from_slice(&width.to_le_bytes());
    map[22..26].copy_from_slice(&height.to_le_bytes());
    map[26..28].copy_from_slice(&1u16.to_le_bytes());
    map[28..30].copy_from_slice(&32u16.to_le_bytes());
    map[34..38].copy_from_slice(&pixels.to_le_bytes());
    map[len as usize - 4..].copy_from_slice(&[7, 11, 13, 0]);
    Ok(Bytes::from_owner(map.make_read_only()?))
}

#[test]
fn outgoing_streams_a_5k_bitmap_without_copying_or_truncating_it() -> io::Result<()> {
    let bmp = bmp_5k()?;
    let mut outgoing = Outgoing::accept(&[], 7, 8, 9, &bmp).expect("5K BMP should fit");
    let mut sent = 0;
    loop {
        let chunk = outgoing.next_chunk();
        if chunk.is_empty() {
            break;
        }
        assert_eq!(chunk.as_ptr(), bmp[sent..].as_ptr());
        assert!(chunk.len() <= CHUNK);
        sent += chunk.len();
    }
    assert_eq!(sent, bmp.len());
    Ok(())
}

#[test]
fn outgoing_keeps_original_bytes_through_replacement_and_bounds_retention() -> io::Result<()> {
    let mut current = Bytes::from(vec![42; CHUNK + 3]);
    let mut t = Outgoing::accept(&[], 7, 8, 9, &current).unwrap();
    assert_eq!((t.requestor, t.property, t.target), (7, 8, 9));
    assert_eq!(t.next_chunk(), vec![42; CHUNK]);
    current = Bytes::from_owner(memmap2::MmapMut::map_anon(LIMIT / 4)?.make_read_only()?);
    assert_eq!(t.next_chunk(), [42; 3]);
    assert!(t.next_chunk().is_empty());
    let mut active = Vec::new();
    for win in 0..4 {
        active.push(Outgoing::accept(&active, win, 1, 2, &current).unwrap());
    }
    assert!(Outgoing::accept(&active, 5, 1, 2, &current).is_none());
    active.pop();
    assert!(Outgoing::accept(&active, 5, 1, 2, &current).is_some());
    let small = current.slice(..CHUNK + 1);
    for win in 3..8 {
        active.push(Outgoing::accept(&active, win, 1, 2, &small).unwrap());
    }
    assert!(Outgoing::accept(&active, 8, 1, 2, &small).is_none());
    Ok(())
}

/// X11 clients may return UTF8_STRING for a MIME text request. Never
/// reinterpret that response as a different type, e.g. an image or a hint.
pub fn compatible_type(atoms: &[u32; MIME.len()], target: u32, actual: u32) -> bool {
    let name = |id| atoms.iter().position(|&atom| atom == id).map(|i| MIME[i]);
    actual == target
        || (matches!(name(target), Some(TEXT | "text/plain"))
            && name(actual) == Some("UTF8_STRING"))
}

/// A declined conversion can omit an optional format. Missing an advertised
/// password hint would instead make the remaining data look public.
pub fn converted_target(name: &str, result: io::Result<Bytes>) -> io::Result<Option<Bytes>> {
    match result {
        Err(e)
            if e.kind() == io::ErrorKind::Unsupported && !Platform::X11.is_privacy_marker(name) =>
        {
            Ok(None)
        }
        other => other.map(Some),
    }
}

#[test]
fn refused_conversion_is_optional_only_for_non_privacy_targets() {
    use crate::privacy::{KDE_APP_HINT, KDE_HINT};
    let refused = || Err(io::ErrorKind::Unsupported.into());
    for hint in [KDE_HINT, KDE_APP_HINT] {
        assert_eq!(
            converted_target(hint, refused()).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            converted_target(hint, Ok(Bytes::new())).unwrap(),
            Some(Bytes::new())
        );
    }
    assert!(converted_target("text/html", refused()).unwrap().is_none());
    assert!(converted_target(TEXT, Err(io::ErrorKind::TimedOut.into())).is_err());
}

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
fn x11_accepts_plain_text_from_wayland_history() {
    let clip = crate::ClipboardSnapshot {
        native: vec![crate::NativeRepresentation::new(
            crate::Platform::X11,
            0,
            "text/plain",
            Bytes::from_static("剪贴板".as_bytes()),
        )],
    };
    let staged = crate::linux_transfer::stage(&clip, crate::Platform::X11).unwrap();
    assert_eq!(staged.native[0], clip.native[0]);
    assert_eq!(staged.native[1].format, TEXT);
    assert_eq!(staged.native[2].format, "UTF8_STRING");
    assert!(
        staged
            .native
            .iter()
            .all(|r| r.bytes == clip.native[0].bytes)
    );
}

#[test]
fn offered_targets_keep_order_and_skip_duplicates_and_unknown_atoms() {
    use crate::privacy::{KDE_APP_HINT, KDE_HINT};
    let atoms = [11, 12, 13, 14, 15, 16, 17, 18, 19, 20];
    let offered: Vec<_> = [16u32, 90, 12, 16, 11, 13, 18, 14, 15, 17, 19, 20]
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect();
    let supported = targets(&atoms, &offered).unwrap();
    assert_eq!(supported.len(), MIME.len());
    assert_eq!(&supported[8..], &[(19, KDE_HINT), (20, KDE_APP_HINT)]);
    assert_eq!(
        &supported[..4],
        &[
            (16, "image/png"),
            (12, TEXT),
            (11, "UTF8_STRING"),
            (13, "text/plain"),
        ]
    );
    assert!(compatible_type(&atoms, 13, 13));
    assert!(compatible_type(&atoms, 12, 11));
    assert!(compatible_type(&atoms, 13, 11));
    assert!(!compatible_type(&atoms, 11, 13));
    assert!(!compatible_type(&atoms, 16, 11));
    assert!(!compatible_type(&atoms, 19, 11));
    assert!(targets(&atoms, &offered[1..]).is_err());
}
