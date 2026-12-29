use super::{INVALID, RectI32, SizeU32, Wire};
use std::{fs::File, io, os::unix::fs::FileExt};

const ABGR: u32 = 0x34324241;
const XBGR: u32 = 0x34324258;

pub(super) fn supported(format: u32) -> bool {
    matches!(format, 0 | 1 | ABGR | XBGR)
}

pub(super) fn image_len(size: SizeU32, stride: u32) -> io::Result<u32> {
    let len = stride.checked_mul(size.height).ok_or(INVALID)?;
    if size.is_empty()
        || size.width > 32768
        || size.height > 32768
        || stride < size.width * 4
        || !stride.is_multiple_of(4)
        || len > 512 << 20
    {
        return Err(INVALID.into());
    }
    Ok(len)
}

pub(super) struct Buffer {
    pub size: SizeU32,
    pub stride: u32,
    pub format: u32,
    pub transform: u32,
    pub inverted: bool,
}

impl Buffer {
    pub fn allocate(
        &self,
        wire: &mut Wire,
        shm: u32,
        expected: SizeU32,
    ) -> io::Result<(File, u32)> {
        let SizeU32 { width, height } = self.size;
        if self.size != expected && (width, height) != (expected.height, expected.width) {
            return Err(INVALID.into());
        }
        let len = image_len(self.size, self.stride)?;
        if !supported(self.format) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        #[cfg(target_os = "linux")]
        let file = {
            use rustix::fs::{MemfdFlags, memfd_create};
            File::from(memfd_create(
                c"crisp-wayland",
                MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
            )?)
        };
        #[cfg(not(target_os = "linux"))]
        let file = tempfile::tempfile()?;
        file.set_len(len.into())?;
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{SealFlags, fcntl_add_seals};
            fcntl_add_seals(&file, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
        }
        let pool = wire.id()?;
        let buffer = wire.id()?;
        wire.send(shm, 0, &[pool, len], Some(&file))?;
        wire.request(
            pool,
            0,
            &[buffer, 0, width, height, self.stride, self.format],
        )?;
        wire.request(pool, 1, &[])?;
        Ok((file, buffer))
    }

    fn normalize(&self, pixels: &mut [u8]) {
        if matches!(self.format, ABGR | XBGR) {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
        } else {
            crate::frame::make_opaque(pixels);
        }
    }

    // Only read after ready. pread avoids ever aliasing the compositor's
    // writable mapping with a Rust slice or exposing the IPC buffer to it.
    pub fn read(
        &self,
        file: File,
        bounds: RectI32,
        region: RectI32,
        dest: &mut [u8],
        stride: u32,
    ) -> io::Result<()> {
        let transpose = self.transform & 1 != 0;
        let mut size = self.size;
        if transpose {
            std::mem::swap(&mut size.width, &mut size.height);
        }
        if self.transform > 7
            || size != bounds.size
            || bounds.intersection(region) != Some(region)
            || region.size.width * 4 > stride
            || u64::from(stride) * u64::from(region.size.height) > dest.len() as u64
        {
            return Err(INVALID.into());
        }
        let mut x = region.origin.x.abs_diff(bounds.origin.x);
        let mut y = region.origin.y.abs_diff(bounds.origin.y);
        let SizeU32 {
            mut width,
            mut height,
        } = region.size;
        if transpose {
            std::mem::swap(&mut x, &mut y);
            std::mem::swap(&mut width, &mut height);
        }
        let mirror = matches!(self.transform, 2 | 3 | 4 | 7);
        let flip = matches!(self.transform, 1 | 2 | 6 | 7) ^ self.inverted;
        if mirror {
            x = self.size.width - x - width;
        }
        if flip {
            y = self.size.height - y - height;
        }
        let row = width as usize * 4;
        let stride = stride as usize;
        // Full-width, tightly packed rows can go straight to the destination
        // in one read, including vertically cropped ext frames.
        if !transpose && !mirror && !flip && row == stride && row == self.stride as usize {
            let pixels = &mut dest[..row * height as usize];
            file.read_exact_at(pixels, u64::from(y * self.stride))?;
            self.normalize(pixels);
            return Ok(());
        }
        let mut scratch = if transpose { vec![0; row] } else { Vec::new() };
        for i in 0..height {
            let offset = u64::from((y + i) * self.stride + x * 4);
            let line = if flip { height - 1 - i } else { i } as usize;
            let out = if transpose {
                &mut scratch[..]
            } else {
                &mut dest[line * stride..][..row]
            };
            file.read_exact_at(out, offset)?;
            self.normalize(out);
            if mirror {
                out.as_chunks_mut::<4>().0.reverse();
            }
            if transpose {
                for (pixel, target) in scratch
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dest.chunks_exact_mut(stride))
                {
                    target[line * 4..][..4].copy_from_slice(pixel);
                }
            }
        }
        Ok(())
    }
}
