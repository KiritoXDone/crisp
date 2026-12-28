use super::*;
use std::ptr::null_mut;

pub(crate) struct Source;

pub(crate) fn source(display: &DisplayInfo) -> Result<Source, CaptureError> {
    let Ok(displays) = Native.displays() else {
        return Err(CaptureError::Unavailable(Availability::Unsupported));
    };
    if displays.is_empty() {
        return Err(CaptureError::Unavailable(Availability::Unsupported));
    }
    if !displays.contains(display) {
        return Err(io::Error::other("display configuration changed").into());
    }
    Ok(Source)
}

impl Source {
    pub(crate) fn read(
        &self,
        region: RectI32,
        dest: &mut [u8],
        stride: u32,
    ) -> Result<(), CaptureError> {
        let row = region.size.width as usize * 4;
        let len = row * region.size.height as usize;
        // BI_RGB emits tightly packed DWORDs. Only padded destinations need
        // scratch pages, which are unmapped as soon as the crop is copied.
        if stride as usize == row {
            with_physical_pixels(|| capture(region, &mut dest[..len]))?;
            make_opaque(&mut dest[..len]);
        } else {
            let mut pixels = memmap2::MmapMut::map_anon(len)?;
            with_physical_pixels(|| capture(region, &mut pixels))?;
            for (from, to) in pixels
                .chunks_exact(row)
                .zip(dest.chunks_exact_mut(stride as usize))
            {
                to[..row].copy_from_slice(from);
                make_opaque(&mut to[..row]);
            }
        }
        Ok(())
    }
}

fn make_opaque(pixels: &mut [u8]) {
    // The high byte of a GDI BI_RGB pixel is reserved, not alpha.
    for alpha in pixels[3..].iter_mut().step_by(4) {
        *alpha = 255;
    }
}

#[derive(Default)]
struct Resources {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
}

impl Drop for Resources {
    fn drop(&mut self) {
        // SAFETY: Only successfully acquired handles are released, on the
        // acquiring thread. Deleting the DC first also deselects its bitmap.
        unsafe {
            if !self.memory.is_null() {
                DeleteDC(self.memory);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.screen.is_null() {
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }
}

fn capture(region: RectI32, pixels: &mut [u8]) -> io::Result<()> {
    let width = i32::try_from(region.size.width).map_err(|_| io::ErrorKind::InvalidInput)?;
    let height = i32::try_from(region.size.height).map_err(|_| io::ErrorKind::InvalidInput)?;
    if region.size.is_empty() || region.size.byte_len(PixelFormat::Bgra8) != Some(pixels.len()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: All GDI handles are checked and thread-local. GetDIBits runs
    // after deselection with a validated width * height * 4 output slice.
    unsafe {
        let mut dc = Resources {
            screen: GetDC(null_mut()),
            ..Resources::default()
        };
        if dc.screen.is_null() {
            return Err(io::Error::last_os_error());
        }
        dc.memory = CreateCompatibleDC(dc.screen);
        if dc.memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        dc.bitmap = CreateCompatibleBitmap(dc.screen, width, height);
        if dc.bitmap.is_null() {
            return Err(io::Error::last_os_error());
        }
        let old = SelectObject(dc.memory, dc.bitmap);
        if old.is_null() {
            return Err(io::Error::last_os_error());
        }
        if BitBlt(
            dc.memory,
            0,
            0,
            width,
            height,
            dc.screen,
            region.origin.x,
            region.origin.y,
            SRCCOPY | CAPTUREBLT,
        ) == 0
            || SelectObject(dc.memory, old).is_null()
        {
            return Err(io::Error::last_os_error());
        }
        if GetDIBits(
            dc.screen,
            dc.bitmap,
            0,
            height as u32,
            pixels.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        ) != height
        {
            return Err(io::Error::other("GetDIBits returned an incomplete frame"));
        }
    }
    Ok(())
}
