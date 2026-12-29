use crate::{Bytes, transform::plain_text};
use memmap2::MmapMut;
use percent_encoding::percent_decode_str;
use std::{collections::BTreeMap, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdeFocus {
    Accessibility,
    Extension,
}

#[derive(Debug, Default)]
pub struct ForegroundAppIdentity {
    pub bundle_id: Option<String>,
    pub executable: String,
    /// Untrusted, for display only. A web page can set its own window title.
    pub window_title: String,
    /// Fresh positive confirmation for this window and event only. Clear on blur.
    pub terminal_focus: Option<IdeFocus>,
}

impl ForegroundAppIdentity {
    pub(crate) fn executable_stem(&self) -> String {
        let name = self
            .executable
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        name.strip_suffix(".exe")
            .or_else(|| name.strip_suffix(".app"))
            .unwrap_or(&name)
            .to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    X11,
    Wayland,
}

/// The bytes are materialized data, never process-local handles or pointers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Immediate,
    Promised,
    Stream,
    VirtualFile { descriptor_index: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeRepresentation {
    pub platform: Platform,
    pub item_index: usize,
    /// Registered name, UTI, or MIME type. Preserve spelling and order verbatim.
    pub format: String,
    pub transfer: Transfer,
    pub bytes: Bytes,
}

impl NativeRepresentation {
    /// Compatibility constructor. Windows text containing NUL has no valid
    /// format and will fail staging. Use `try_plain_text` for untrusted input.
    pub fn plain_text(platform: Platform, text: &str) -> Self {
        Self::try_plain_text(platform, text)
            .unwrap_or_else(|_| Self::new(platform, 0, "", Bytes::new()))
    }

    /// Validate before encoding so Win32 cannot truncate a transformed value.
    pub fn try_plain_text(platform: Platform, text: &str) -> io::Result<Self> {
        let format = match platform {
            Platform::MacOs => "public.utf8-plain-text",
            Platform::Windows => "CF_UNICODETEXT",
            Platform::X11 | Platform::Wayland => "text/plain;charset=utf-8",
        };
        let bytes = if platform == Platform::Windows {
            if text.contains('\0') {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            text.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            Bytes::copy_from_slice(text.as_bytes())
        };
        Ok(Self::new(platform, 0, format, bytes))
    }

    pub fn new(
        platform: Platform,
        item_index: usize,
        format: impl Into<String>,
        bytes: Bytes,
    ) -> Self {
        Self {
            platform,
            item_index,
            format: format.into(),
            transfer: Transfer::Immediate,
            bytes,
        }
    }
}

/// Share immutable encoded data across projections. Release large allocations to
/// the OS with their final reference, even when the agent stays alive.
pub fn payload(bytes: &[u8]) -> io::Result<Bytes> {
    if bytes.len() < 1024 * 1024 {
        return Ok(Bytes::copy_from_slice(bytes));
    }
    let mut mapping = MmapMut::map_anon(bytes.len())?;
    mapping.copy_from_slice(bytes);
    Ok(Bytes::from_owner(mapping.make_read_only()?))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub native: Vec<NativeRepresentation>,
}

/// Untrusted header information for display. Decoders must still validate the image.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageMetadata {
    pub format: String,
    pub byte_len: usize,
    pub dimensions: Option<(u32, u32)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DerivedRepresentation {
    pub item_index: usize,
    pub searchable_text: String,
    pub plain_text: Option<String>,
    pub html_fragment: Option<String>,
    pub rtf: Option<Bytes>,
    pub file_paths: Vec<String>,
    pub images: Vec<ImageMetadata>,
}

impl ClipboardSnapshot {
    /// Derive only after the caller has applied the source's privacy policy.
    /// A malformed representation never discards its native bytes or sibling formats.
    pub fn derive(&self) -> Vec<DerivedRepresentation> {
        let mut items = BTreeMap::new();
        for rep in &self.native {
            let item = items
                .entry(rep.item_index)
                .or_insert_with(|| DerivedRepresentation {
                    item_index: rep.item_index,
                    ..Default::default()
                });
            let bytes = &rep.bytes;
            let utf8 = || {
                std::str::from_utf8(bytes)
                    .ok()
                    .map(|s| s.trim_end_matches('\0'))
            };
            match rep.format.as_str() {
                "public.utf8-plain-text"
                | "text/plain"
                | "text/plain;charset=utf-8"
                | "UTF8_STRING" => {
                    if let Some(s) = utf8() {
                        item.plain_text = Some(s.to_owned());
                    }
                }
                "CF_UNICODETEXT" => {
                    // GlobalSize may include allocator padding after the NUL.
                    let end = bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .position(|p| *p == [0, 0])
                        .map_or(bytes.len(), |n| n * 2);
                    if let Some(s) = utf16le(&bytes[..end]) {
                        item.plain_text = Some(s);
                    }
                }
                "HTML Format" | "public.html" | "text/html" => {
                    if let Some(html) = utf8().and_then(html_fragment) {
                        item.html_fragment = Some(html.to_owned());
                    }
                }
                "public.rtf" | "Rich Text Format" | "text/rtf" => item.rtf = Some(bytes.clone()),
                "public.file-url" | "text/uri-list" => {
                    if let Some(s) = utf8() {
                        item.file_paths.extend(s.lines().filter_map(file_url));
                    }
                }
                "CF_HDROP" => {
                    if let Some(paths) = drop_files(bytes) {
                        item.file_paths.extend(paths);
                    }
                }
                "public.png" | "PNG" | "image/png" | "public.tiff" | "image/tiff" | "CF_DIB"
                | "CF_DIBV5" | "image/bmp" | "public.jpeg" | "image/jpeg" => {
                    item.images.push(ImageMetadata {
                        format: rep.format.clone(),
                        byte_len: bytes.len(),
                        dimensions: dimensions(&rep.format, bytes),
                    });
                }
                _ => {}
            }
        }
        items
            .into_values()
            .map(|mut item| {
                if item.plain_text.is_none() {
                    item.plain_text = item.html_fragment.as_deref().map(plain_text);
                }
                item.searchable_text = item
                    .plain_text
                    .iter()
                    .chain(&item.file_paths)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                item
            })
            .collect()
    }
}

fn utf16le(bytes: &[u8]) -> Option<String> {
    let (pairs, tail) = bytes.as_chunks::<2>();
    if !tail.is_empty() {
        return None;
    }
    char::decode_utf16(pairs.iter().copied().map(u16::from_le_bytes))
        .collect::<Result<String, _>>()
        .ok()
}

fn drop_files(bytes: &[u8]) -> Option<Vec<String>> {
    // DROPFILES.pFiles is a byte offset. Only fWide lists have a portable encoding.
    let offset = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    if offset < 20 || offset % 2 != 0 || bytes.get(16..20)? == [0; 4] {
        return None;
    }
    // GlobalSize includes allocator slack, even an odd byte or invalid UTF-16.
    // Decode complete paths only, leaving the original native payload intact.
    const MAX_PATHS: usize = 4096;
    let list = bytes.get(offset..)?;
    let mut paths = Vec::new();
    let mut start = 0;
    for (i, &unit) in list.as_chunks::<2>().0.iter().enumerate() {
        if unit != [0, 0] {
            continue;
        }
        let end = 2 * i;
        if end == start {
            return (!paths.is_empty()).then_some(paths);
        }
        if paths.len() == MAX_PATHS {
            return None;
        }
        paths.push(utf16le(&list[start..end])?);
        start = end + 2;
    }
    None
}

#[test]
fn wide_drop_lists_stop_at_aligned_double_nul_and_bound_path_count() {
    let mut data = vec![0u8; 20];
    data[0] = 20;
    data[16] = 1;
    data.extend("a\0📷\0".encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(drop_files(&data), None);
    data.extend([0, 0, 0, 216, 1]);
    let snapshot = ClipboardSnapshot {
        native: vec![NativeRepresentation::new(
            Platform::Windows,
            0,
            "CF_HDROP",
            Bytes::copy_from_slice(&data),
        )],
    };
    assert_eq!(snapshot.derive()[0].file_paths, ["a", "📷"]);
    assert_eq!(snapshot.native[0].bytes, data);
    data[0] = 21;
    assert_eq!(drop_files(&data), None);
    data[0] = 20;
    data.truncate(20);
    data.extend([b'x', 0, 0, 0].repeat(4097));
    data.extend([0, 0]);
    assert_eq!(drop_files(&data), None);
}

fn file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let decoded = percent_decode_str(path).decode_utf8().ok()?;
    (!decoded.contains('\0')).then(|| decoded.into_owned())
}

fn html_fragment(html: &str) -> Option<&str> {
    // CF_HTML offsets are UTF-8 byte indices relative to the full payload.
    if html.starts_with("Version:") {
        let offset = |key: &str| {
            html.lines()
                .take(16)
                .find_map(|line| line.strip_prefix(key))
                .map(str::trim)
        };
        match (offset("StartFragment:"), offset("EndFragment:")) {
            (Some("-1"), Some("-1")) | (None, None) => {}
            (Some(start), Some(end)) => {
                return html.get(start.parse::<usize>().ok()?..end.parse().ok()?);
            }
            _ => return None,
        }
    }
    if let Some((_, rest)) = html.split_once("<!--StartFragment-->") {
        return rest.split_once("<!--EndFragment-->").map(|(body, _)| body);
    }
    (!html.starts_with("Version:")).then_some(html)
}

fn dimensions(format: &str, b: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = match format {
        "public.png" | "PNG" | "image/png" if b.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") => (
            u32::from_be_bytes(b.get(16..20)?.try_into().ok()?),
            u32::from_be_bytes(b.get(20..24)?.try_into().ok()?),
        ),
        "CF_DIB" | "CF_DIBV5" if u32::from_le_bytes(b.get(..4)?.try_into().ok()?) >= 40 => (
            i32::from_le_bytes(b.get(4..8)?.try_into().ok()?)
                .try_into()
                .ok()?,
            i32::from_le_bytes(b.get(8..12)?.try_into().ok()?).unsigned_abs(),
        ),
        _ => return None,
    };
    (w != 0 && h != 0).then_some((w, h))
}
