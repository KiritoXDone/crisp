//! Page-backed PNG decoding and bounded clipboard thumbnails.
#![forbid(unsafe_code)]

use crisp_core::{PixelFormat, SizeU32};
use memmap2::MmapMut;
use std::{
    fs::File,
    io::{self, BufRead, Read, Seek},
};

const MAX_BYTES: usize = 256 << 20;

pub fn read(mut file: File) -> io::Result<crisp_clipboard::Bytes> {
    let meta = file.metadata()?;
    if !meta.is_file() || !(1..=MAX_BYTES as u64).contains(&meta.len()) {
        return Err(io::Error::other("invalid payload size"));
    }
    let mut bytes = MmapMut::map_anon(meta.len() as usize)?;
    file.read_exact(&mut bytes)?;
    Ok(crisp_clipboard::Bytes::from_owner(bytes.make_read_only()?))
}

pub struct Image {
    pub size: SizeU32,
    pub pixels: MmapMut,
}

/// Sample packed DIBs in place. A BMP adds a file header and an explicit
/// pixel offset. Neither format needs a second full-size pixel buffer.
pub fn bitmap_thumbnail(rep: &crisp_clipboard::NativeRepresentation) -> Option<Vec<u8>> {
    fn dword(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    let bytes = &rep.bytes[..];
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let (dib, offset) = match rep.format.as_str() {
        "CF_DIB" | "CF_DIBV5" => (bytes, None),
        "image/bmp" if bytes.starts_with(b"BM") => {
            let end = dword(bytes, 2)? as usize;
            let offset = (dword(bytes, 10)? as usize).checked_sub(14)?;
            (bytes.get(14..end)?, Some(offset))
        }
        _ => return None,
    };
    let header = dword(dib, 0)? as usize;
    let height = dword(dib, 8)? as i32;
    let size = SizeU32 {
        width: dword(dib, 4)?,
        height: height.unsigned_abs(),
    };
    if !matches!(header, 40 | 52 | 56 | 108 | 124)
        || size.is_empty()
        || size.width.max(size.height) > 65_536
        || size.byte_len(PixelFormat::Bgra8)? > MAX_BYTES
        // Packed DIBs have no explicit offset to disambiguate profile data.
        || (header == 124 && offset.is_none() && dword(dib, 116)? != 0)
    {
        return None;
    }
    // BI_RGB uses BGR or BGRX. Only trust alpha with an explicit BGRA mask.
    let (channels, alpha, mask_end) = match (dib.get(12..16)?, dword(dib, 16)?) {
        ([1, 0, 24, 0], 0) => (3, false, 0),
        ([1, 0, 32, 0], 0) => (4, false, 0),
        ([1, 0, 32, 0], 3)
            if dword(dib, 40)? == 0x00ff0000
                && dword(dib, 44)? == 0x0000ff00
                && dword(dib, 48)? == 0x000000ff =>
        {
            (4, header >= 56 && dword(dib, 52)? == 0xff000000, 52)
        }
        _ => return None,
    };
    // A 40-byte BITMAPINFOHEADER stores masks externally, before any palette.
    let palette = (dword(dib, 32)? as usize).checked_mul(4)?;
    let start = header.max(mask_end).checked_add(palette)?;
    let offset = offset.unwrap_or(start);
    if offset < start {
        return None;
    }
    let stride = (size.width as usize * channels).next_multiple_of(4);
    let length = stride.checked_mul(size.height as usize)?;
    let declared = dword(dib, 20)? as usize;
    if declared != 0 && declared != length {
        return None;
    }
    let pixels = dib.get(offset..)?.get(..length)?;
    Image::sample_thumbnail(size, |x, y| {
        let row = if height < 0 {
            y
        } else {
            size.height as usize - 1 - y
        };
        let i = row * stride + x * channels;
        let a = if alpha { pixels[i + 3] } else { 255 };
        [pixels[i], pixels[i + 1], pixels[i + 2], a]
    })
    .ok()
}

impl Image {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        Self::decode(io::BufReader::new(crisp_ipc::local_file::open_input(path)?))
    }

    pub fn thumbnail(&self) -> io::Result<Vec<u8>> {
        Self::sample_thumbnail(self.size, |x, y| {
            self.pixels.as_chunks::<4>().0[y * self.size.width as usize + x]
        })
    }

    /// Never copy source metadata into previews.
    fn sample_thumbnail(
        size: SizeU32,
        bgra: impl Fn(usize, usize) -> [u8; 4],
    ) -> io::Result<Vec<u8>> {
        let longest = size.width.max(size.height).max(256);
        let scale = |v: u32| (u64::from(v) * 256 / u64::from(longest)).max(1) as u32;
        let (w, h) = (scale(size.width), scale(size.height));
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let row = y as usize * size.height as usize / h as usize;
            for x in 0..w {
                let [b, g, r, a] = bgra(x as usize * size.width as usize / w as usize, row);
                bytes.extend_from_slice(&[r, g, b, a]);
            }
        }
        let mut result = Vec::new();
        let mut encoder = png::Encoder::new(&mut result, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fastest);
        let mut writer = encoder.write_header().map_err(io::Error::other)?;
        writer.write_image_data(&bytes).map_err(io::Error::other)?;
        writer.finish().map_err(io::Error::other)?;
        Ok(result)
    }

    pub fn snapshot(&self, generation: crisp_core::Generation) -> io::Result<crisp_ipc::Snapshot> {
        let desc = crisp_platform::DisplayInfo {
            id: generation.0 | (1 << 63),
            bounds: crisp_core::RectI32 {
                origin: Default::default(),
                size: self.size,
            },
            scale: crisp_core::Rational::ONE,
            color_space: crisp_core::ColorSpaceRef::Srgb,
            refresh_hz: None,
            is_primary: false,
        }
        .descriptor(generation)?;
        crisp_ipc::Snapshot::create(desc, |pixels| {
            for (to, &[b, g, r, a]) in pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(self.pixels.as_chunks::<4>().0)
            {
                let multiply = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
                *to = [multiply(b), multiply(g), multiply(r), a];
            }
        })
    }

    pub fn decode(input: impl BufRead + Seek) -> io::Result<Self> {
        let mut decoder = png::Decoder::new(input);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(io::Error::other)?;
        let info = reader.info();
        let size = SizeU32 {
            width: info.width,
            height: info.height,
        };
        let length = size
            .byte_len(PixelFormat::Bgra8)
            .filter(|&n| n <= MAX_BYTES)
            .ok_or_else(|| io::Error::other("PNG exceeds 256 MiB decoded"))?;
        if info.animation_control.is_some()
            || reader.output_buffer_size().is_none_or(|n| n > length)
        {
            return Err(io::Error::other("expected a static PNG"));
        }
        let mut pixels = MmapMut::map_anon(length)?;
        let output = reader.next_frame(&mut pixels).map_err(io::Error::other)?;
        reader.finish().map_err(io::Error::other)?;
        let channels = output.color_type.samples();
        // Expand backwards so grayscale/RGB rows never overwrite unread samples.
        for index in (0..length / 4).rev() {
            let start = index * channels;
            let bgra = match pixels[start..start + channels] {
                [v] => [v, v, v, 255],
                [v, a] => [v, v, v, a],
                [r, g, b] => [b, g, r, 255],
                [r, g, b, a] => [b, g, r, a],
                _ => return Err(io::Error::other("invalid PNG format")),
            };
            pixels[index * 4..index * 4 + 4].copy_from_slice(&bgra);
        }
        Ok(Self { size, pixels })
    }

    #[cfg(any(windows, test))]
    pub fn dibv5(&self) -> io::Result<crisp_clipboard::Bytes> {
        self.bitmap(false)
    }

    #[cfg(any(target_os = "linux", test))]
    pub fn bmp(&self) -> io::Result<crisp_clipboard::Bytes> {
        self.bitmap(true)
    }

    // A BMP file adds a 14-byte file header to the same packed DIB. Negative
    // height keeps rows top-down. Explicit masks preserve straight alpha.
    #[cfg(any(windows, target_os = "linux", test))]
    fn bitmap(&self, file: bool) -> io::Result<crisp_clipboard::Bytes> {
        let len = self.pixels.len();
        if self.size.is_empty()
            || self.size.byte_len(PixelFormat::Bgra8) != Some(len)
            || len > MAX_BYTES
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let start = if file { 14 } else { 0 };
        let offset = start + 124;
        let mut map = MmapMut::map_anon(offset + len)?;
        if file {
            map[..2].copy_from_slice(b"BM");
            map[2..6].copy_from_slice(&((offset + len) as u32).to_le_bytes());
            map[10..14].copy_from_slice(&(offset as u32).to_le_bytes());
        }
        let header = &mut map[start..offset];
        header[..4].copy_from_slice(&124u32.to_le_bytes());
        header[4..8].copy_from_slice(&self.size.width.to_le_bytes());
        header[8..12].copy_from_slice(&(-(self.size.height as i32)).to_le_bytes());
        header[12..16].copy_from_slice(&[1, 0, 32, 0]); // planes, bits per pixel
        header[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        header[20..24].copy_from_slice(&(len as u32).to_le_bytes());
        header[40..44].copy_from_slice(&0x00ff0000u32.to_le_bytes());
        header[44..48].copy_from_slice(&0x0000ff00u32.to_le_bytes());
        header[48..52].copy_from_slice(&0x000000ffu32.to_le_bytes());
        header[52..56].copy_from_slice(&0xff000000u32.to_le_bytes());
        header[56..60].copy_from_slice(&0x73524742u32.to_le_bytes()); // LCS_sRGB
        header[108..112].copy_from_slice(&4u32.to_le_bytes()); // LCS_GM_IMAGES
        map[offset..].copy_from_slice(&self.pixels);
        Ok(crisp_clipboard::Bytes::from_owner(map.make_read_only()?))
    }

    #[cfg(target_os = "macos")]
    pub fn tiff(&self) -> io::Result<crisp_clipboard::Bytes> {
        // Baseline little-endian TIFF. One uncompressed strip, unassociated alpha.
        const BITS: u32 = 8 + 2 + 11 * 12 + 4;
        const DATA: u32 = BITS + 8;
        let mut map = MmapMut::map_anon(DATA as usize + self.pixels.len())?;
        map[..10].copy_from_slice(b"II*\0\x08\0\0\0\x0b\0");
        for (entry, (tag, ty, count, value)) in map[10..].as_chunks_mut::<12>().0.iter_mut().zip([
            (256u16, 4u16, 1u32, self.size.width),
            (257, 4, 1, self.size.height),
            (258, 3, 4, BITS),
            (259, 3, 1, 1),
            (262, 3, 1, 2),
            (273, 4, 1, DATA),
            (277, 3, 1, 4),
            (278, 4, 1, self.size.height),
            (279, 4, 1, self.pixels.len() as u32),
            (284, 3, 1, 1),
            (338, 3, 1, 2),
        ]) {
            entry[..2].copy_from_slice(&tag.to_le_bytes());
            entry[2..4].copy_from_slice(&ty.to_le_bytes());
            entry[4..8].copy_from_slice(&count.to_le_bytes());
            entry[8..].copy_from_slice(&value.to_le_bytes());
        }
        map[BITS as usize..DATA as usize].copy_from_slice(&[8, 0, 8, 0, 8, 0, 8, 0]);
        for (out, &[b, g, r, a]) in map[DATA as usize..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.pixels.as_chunks::<4>().0)
        {
            *out = [r, g, b, a];
        }
        Ok(crisp_clipboard::Bytes::from_owner(map.make_read_only()?))
    }
}

#[test]
fn bitmap_thumbnails_bound_pixels_and_reject_invalid_layouts() -> io::Result<()> {
    use crisp_clipboard::{Bytes, NativeRepresentation, Platform};

    let thumbnail = |format: &str, bytes: &[u8]| {
        bitmap_thumbnail(&NativeRepresentation::new(
            Platform::Windows,
            0,
            format,
            Bytes::copy_from_slice(bytes),
        ))
    };
    let mut dib = vec![0; 40 + 512 * 4];
    dib[..16].copy_from_slice(&[40, 0, 0, 0, 0, 2, 0, 0, 1, 0, 0, 0, 1, 0, 32, 0]);
    dib[40..52].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0]);
    let png = thumbnail("CF_DIB", &dib).unwrap();
    let preview = Image::decode(io::Cursor::new(png))?;
    assert_eq!((preview.size.width, preview.size.height), (256, 1));
    assert_eq!(&preview.pixels[..8], &[1, 2, 3, 255, 7, 8, 9, 255]);

    for len in [0, 3, 15, 39, dib.len() - 1] {
        assert!(thumbnail("CF_DIB", &dib[..len]).is_none());
    }
    for (at, value) in [
        (0, 12),
        (4, 0),
        (4, u32::MAX),
        (8, 1 << 31),
        (8, 65_537),
        (12, 0),
        (16, 3),
        (20, 1),
        (32, u32::MAX),
    ] {
        let mut invalid = dib.clone();
        invalid[at..at + 4].copy_from_slice(&value.to_le_bytes());
        assert!(thumbnail("CF_DIB", &invalid).is_none());
    }
    let mut bmp = vec![0; 14];
    bmp.extend_from_slice(&dib);
    bmp[..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    for offset in [0u32, 53, 55, u32::MAX] {
        bmp[10..14].copy_from_slice(&offset.to_le_bytes());
        assert!(thumbnail("image/bmp", &bmp).is_none());
    }
    Ok(())
}

#[test]
fn native_bitmaps_preserve_top_down_bgra_and_alpha() -> io::Result<()> {
    let mut image = Image {
        size: SizeU32 {
            width: 1,
            height: 2,
        },
        pixels: MmapMut::map_anon(8)?,
    };
    image
        .pixels
        .copy_from_slice(&[3, 2, 1, 128, 31, 47, 255, 0]);
    let dib = image.dibv5()?;
    let bmp = image.bmp()?;
    assert_eq!(&bmp[..2], b"BM");
    assert_eq!(&bmp[2..6], &146u32.to_le_bytes());
    assert_eq!(&bmp[6..10], &[0; 4]);
    assert_eq!(&bmp[10..14], &138u32.to_le_bytes());
    assert_eq!(&bmp[14..], &dib[..]);
    let field = |i| u32::from_le_bytes(dib[i..i + 4].try_into().unwrap());
    assert_eq!((field(0), field(4), field(8) as i32), (124, 1, -2));
    assert_eq!(&dib[12..16], &[1, 0, 32, 0]);
    assert_eq!((field(16), field(20)), (3, 8));
    assert_eq!(field(56), 0x73524742);
    assert_eq!(field(108), 4);
    assert_eq!(&dib[124..], &image.pixels[..]);
    for (pixel, offset) in [[1, 2, 3, 128], [255, 47, 31, 0]]
        .into_iter()
        .zip([124, 128])
    {
        let rgba = [40, 44, 48, 52].map(|i| {
            let mask = field(i);
            (field(offset) & mask) >> mask.trailing_zeros()
        });
        assert_eq!(rgba, pixel);
    }
    image.size.width = u32::MAX;
    assert!(image.bmp().is_err());
    Ok(())
}
