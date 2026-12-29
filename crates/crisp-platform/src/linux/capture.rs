use super::*;
use std::{fs::File, os::unix::fs::FileExt};
use x11rb::protocol::{
    shm::ConnectionExt as _,
    xproto::{ImageFormat, ImageOrder, VisualClass},
};

pub(super) fn supported(conn: &RustConnection, index: usize) -> bool {
    let setup = conn.setup();
    let root = &setup.roots[index];
    setup.image_byte_order == ImageOrder::LSB_FIRST
        && matches!(root.root_depth, 24 | 32)
        && setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == root.root_depth && f.bits_per_pixel == 32)
        && root
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .any(|v| {
                v.visual_id == root.root_visual
                    && v.class == VisualClass::TRUE_COLOR
                    && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
            })
        && conn.shm_query_version().is_ok_and(|query| {
            query
                .reply()
                .is_ok_and(|v| (v.major_version, v.minor_version) >= (1, 2))
        })
}

pub(crate) enum Source {
    X11(Box<RustConnection>, usize),
    Wayland(Wayland, DisplayInfo),
}

pub(crate) fn source(display: &DisplayInfo) -> Result<Source, CaptureError> {
    if is_wayland() {
        let mut link = Wayland::open().map_err(|_| {
            CaptureError::Unavailable(wayland_capabilities((false, false)).screen_capture)
        })?;
        let features = link.client().features();
        if !features.1 {
            return Err(CaptureError::Unavailable(
                wayland_capabilities(features).screen_capture,
            ));
        }
        link.client().validate(display)?;
        return Ok(Source::Wayland(link, *display));
    }
    let unsupported = CaptureError::Unavailable(Availability::Unsupported);
    let Ok((conn, screen, displays)) = x11() else {
        return Err(unsupported);
    };
    if displays.is_empty() || !supported(&conn, screen) {
        return Err(unsupported);
    }
    if !displays.contains(display) {
        return Err(io::Error::other("display configuration changed").into());
    }
    Ok(Source::X11(Box::new(conn), screen))
}

impl Source {
    pub(crate) fn read(
        self,
        region: RectI32,
        dest: &mut [u8],
        stride: u32,
    ) -> Result<(), CaptureError> {
        let (conn, screen) = match self {
            Self::Wayland(mut link, display) => {
                return Ok(link.client().read(&display, region, dest, stride)?);
            }
            Self::X11(conn, screen) => (conn, screen),
        };
        let root = &conn.setup().roots[screen];
        let invalid = |_| io::Error::from(io::ErrorKind::InvalidInput);
        let len = region
            .size
            .byte_len(PixelFormat::Bgra8)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(io::ErrorKind::InvalidInput)
            .map_err(io::Error::from)?;
        // The server allocates one page-backed segment for this exact crop.
        // The dedicated connection releases the segment on every exit path.
        let segment = conn.generate_id().map_err(io::Error::other)?;
        let fd = conn
            .shm_create_segment(segment, len, false)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?
            .shm_fd;
        let file = File::from(fd);
        let image = conn
            .shm_get_image(
                root.root,
                region.origin.x.try_into().map_err(invalid)?,
                region.origin.y.try_into().map_err(invalid)?,
                region.size.width.try_into().map_err(invalid)?,
                region.size.height.try_into().map_err(invalid)?,
                u32::MAX,
                ImageFormat::Z_PIXMAP.into(),
                segment,
                0,
            )
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?;
        if image.depth != root.root_depth || image.visual != root.root_visual || image.size != len {
            return Err(io::Error::other("X11 returned an incompatible SHM image").into());
        }
        // Read only after the reply. Never alias an X server's writable
        // mapping with a Rust slice or send the server our IPC mapping.
        let row = region.size.width as usize * 4;
        if row == stride as usize {
            file.read_exact_at(&mut dest[..len as usize], 0)?;
            frame::make_opaque(&mut dest[..len as usize]);
        } else {
            for (y, out) in dest
                .chunks_exact_mut(stride as usize)
                .take(region.size.height as usize)
                .enumerate()
            {
                file.read_exact_at(&mut out[..row], (y * row) as u64)?;
                frame::make_opaque(&mut out[..row]);
            }
        }
        Ok(())
    }
}
