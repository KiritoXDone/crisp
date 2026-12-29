//! Private, synchronous Wayland capture. The inherited-socket case keeps a
//! single registry and reuses IDs only after wl_display.delete_id.
#![forbid(unsafe_code)]
mod pixels;
#[cfg(test)]
mod tests;
mod wire;

use super::socket::Socket;
use crate::{ColorSpaceRef, DisplayInfo, Rational, RectI32};
use crisp_core::{PointI32, SizeU32};
use pixels::Buffer;
use std::{
    io,
    os::unix::net::UnixStream,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use wire::{Event, Wire};

const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
const EXT: &str = "ext_image_copy_capture_manager_v1";
const SOURCE: &str = "ext_output_image_capture_source_manager_v1";
const WLR: &str = "zwlr_screencopy_manager_v1";
const XDG: &str = "zxdg_output_manager_v1";
const TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn socket_path(display: &Path, runtime: Option<&Path>) -> io::Result<PathBuf> {
    if display.as_os_str().is_empty()
        || display
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(INVALID.into());
    }
    if display.is_absolute() {
        return Ok(display.to_owned());
    }
    let runtime = runtime.filter(|p| p.is_absolute()).ok_or(INVALID)?;
    Ok(runtime.join(display))
}

#[derive(Default, Clone, Copy)]
struct Global {
    name: u32,
    id: u32,
    version: u32,
}

#[derive(Default)]
struct Output {
    global: Global,
    xdg: u32,
    name: String,
    location: PointI32,
    logical_origin: Option<PointI32>,
    logical_size: Option<SizeU32>,
    mode: SizeU32,
    transform: u32,
    scale: u32,
    refresh: i32,
}

impl Output {
    fn update(&mut self, e: Event) -> io::Result<()> {
        let point = || -> io::Result<_> {
            Ok(PointI32 {
                x: e.word(0)? as i32,
                y: e.word(1)? as i32,
            })
        };
        match (e.id == self.xdg, e.op) {
            (false, 0) => {
                self.location = point()?;
                let model = 6 + (e.string(5)?.len() + 1).div_ceil(4);
                let transform = model + 1 + (e.string(model)?.len() + 1).div_ceil(4);
                self.transform = e.word(transform)?;
                if self.transform > 7 {
                    return Err(INVALID.into());
                }
            }
            (false, 1) if e.word(0)? & 1 != 0 => {
                self.mode = SizeU32 {
                    width: e.word(1)?,
                    height: e.word(2)?,
                };
                self.refresh = e.word(3)? as i32;
            }
            (false, 3) => self.scale = e.word(0)?,
            (true, 0) => self.logical_origin = Some(point()?),
            (true, 1) => {
                self.logical_size = Some(SizeU32 {
                    width: e.word(0)?,
                    height: e.word(1)?,
                })
            }
            (false, 4) | (true, 3) => self.name = e.string(0)?.to_owned(),
            _ => (),
        }
        Ok(())
    }

    fn display(&self) -> io::Result<DisplayInfo> {
        let mut size = self.mode;
        if self.transform % 2 == 1 {
            std::mem::swap(&mut size.width, &mut size.height);
        }
        let origin = self.logical_origin.unwrap_or(self.location);
        let scale = if let Some(logical) = self.logical_size {
            if logical.is_empty() {
                return Err(INVALID.into());
            }
            Rational::new(size.width, logical.width)
        } else {
            Rational::new(self.scale.max(1), 1)
        }
        .ok_or(INVALID)?;
        let origin = PointI32 {
            x: scale.scale_floor(origin.x).ok_or(INVALID)?,
            y: scale.scale_floor(origin.y).ok_or(INVALID)?,
        };
        let bounds = RectI32 { origin, size };
        bounds.end().ok_or(INVALID)?;
        pixels::image_len(size, size.width.checked_mul(4).ok_or(INVALID)?)?;
        Ok(DisplayInfo {
            id: self.global.name.into(),
            bounds,
            scale,
            refresh_hz: (self.refresh > 0).then(|| f64::from(self.refresh) / 1000.),
            color_space: ColorSpaceRef::Srgb,
            is_primary: false,
        })
    }
}

#[derive(Default)]
struct Registry {
    outputs: Vec<Output>,
    xdg: Global,
    shm: Global,
    ext: Global,
    source: Global,
    wlr: Global,
    layer: u32,
}

impl Registry {
    fn update(&mut self, wire: &mut Wire, e: Event) -> io::Result<()> {
        let name = e.word(0)?;
        if name == 0 {
            return Err(INVALID.into());
        }
        if e.op == 1 {
            // global_remove
            if name == self.layer {
                self.layer = 0;
            }
            for global in [
                &mut self.xdg,
                &mut self.shm,
                &mut self.ext,
                &mut self.source,
                &mut self.wlr,
            ] {
                if global.name == name {
                    *global = Global::default();
                }
            }
            if let Some(i) = self.outputs.iter().position(|o| o.global.name == name) {
                let o = self.outputs.remove(i);
                if o.xdg != 0 {
                    wire.request(o.xdg, 0, &[])?;
                }
                if o.global.version >= 3 {
                    wire.request(o.global.id, 0, &[])?;
                }
            }
            return Ok(());
        }
        let interface = e.string(1)?;
        let version = e.word(2 + (interface.len() + 1).div_ceil(4))?;
        if version == 0 {
            return Err(INVALID.into());
        }
        let (slot, max) = match interface {
            "wl_output" => {
                if self.outputs.len() >= 64 {
                    return Err(INVALID.into());
                }
                self.outputs.push(Output::default());
                (&mut self.outputs.last_mut().unwrap().global, 4)
            }
            XDG => (&mut self.xdg, 3),
            "wl_shm" => (&mut self.shm, 1),
            EXT => (&mut self.ext, 1),
            SOURCE => (&mut self.source, 1),
            WLR => (&mut self.wlr, 3),
            "zwlr_layer_shell_v1" => {
                self.layer = name;
                return Ok(());
            }
            _ => return Ok(()),
        };
        if slot.id == 0 {
            let version = version.min(max);
            *slot = Global {
                name,
                id: wire.bind(name, interface, version)?,
                version,
            };
        }
        Ok(())
    }

    fn modern(&self) -> bool {
        self.ext.id != 0 && self.source.id != 0
    }
}

pub(crate) struct Client {
    wire: Wire,
    registry: Registry,
}

impl Client {
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        let mut wire = Wire::new(Socket::new(stream, TIMEOUT)?);
        wire.request(1, 1, &[2])?; // wl_display.get_registry
        Ok(Self {
            wire,
            registry: Registry::default(),
        })
    }

    fn event(&mut self) -> io::Result<Event> {
        loop {
            let e = self.wire.event()?;
            if e.id == 2 {
                self.registry.update(&mut self.wire, e)?;
            } else if e.id == self.registry.shm.id {
                // wl_shm.format. The capture protocol supplies frame-specific formats.
            } else if let Some(o) = self
                .registry
                .outputs
                .iter_mut()
                .find(|o| e.id == o.global.id || e.id == o.xdg)
            {
                o.update(e)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn sync(&mut self) -> io::Result<()> {
        let callback = self.wire.id()?;
        self.wire.request(1, 0, &[callback])?;
        loop {
            let e = self.event()?;
            if e.id == callback && e.op == 0 {
                e.word(0)?;
                return Ok(());
            }
            // Ignore in-flight events on retired frames and buffers.
        }
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.wire.input.get_mut().deadline = Instant::now() + TIMEOUT;
        self.sync()?;
        // Registry order is arbitrary. Bind xdg-output only after both globals
        // are known, and wait for all initial modes before returning.
        let mut pending = false;
        for o in &mut self.registry.outputs {
            pending |= o.mode.is_empty();
            if self.registry.xdg.id != 0 && o.xdg == 0 {
                o.xdg = self.wire.id()?;
                self.wire
                    .request(self.registry.xdg.id, 1, &[o.xdg, o.global.id])?;
                pending = true;
            }
        }
        if pending {
            self.sync()?;
        }
        Ok(())
    }

    pub fn displays(&self) -> io::Result<Vec<DisplayInfo>> {
        let mut displays = self
            .registry
            .outputs
            .iter()
            .filter(|o| !o.mode.is_empty())
            .map(Output::display)
            .collect::<io::Result<Vec<_>>>()?;
        crate::linux_session::ensure_primary(&mut displays);
        Ok(displays)
    }

    pub fn features(&self) -> (bool, bool) {
        let r = &self.registry;
        let active = self.displays().is_ok_and(|d| !d.is_empty());
        (
            active && r.layer != 0,
            active && r.shm.id != 0 && (r.modern() || r.wlr.id != 0),
        )
    }

    pub fn validate(&self, display: &DisplayInfo) -> io::Result<()> {
        if !self.displays()?.contains(display) {
            return Err(io::Error::other("display configuration changed"));
        }
        Ok(())
    }
}

impl Client {
    pub fn read(
        &mut self,
        display: &DisplayInfo,
        region: RectI32,
        dest: &mut [u8],
        stride: u32,
    ) -> io::Result<()> {
        self.validate(display)?;
        if display.bounds.intersection(region) != Some(region) {
            return Err(INVALID.into());
        }
        self.wire.input.get_mut().deadline = Instant::now() + TIMEOUT;
        let output = self
            .registry
            .outputs
            .iter()
            .find(|o| u64::from(o.global.name) == display.id)
            .ok_or(INVALID)?;
        let (id, transform) = (output.global.id, output.transform);
        let (buffer, file, bounds) = if self.registry.modern() {
            match self.ext_frame(id, display.bounds) {
                Err(e) if e.kind() == io::ErrorKind::Unsupported && self.registry.wlr.id != 0 => {
                    self.wlr_frame(id, transform, display, region)?
                }
                result => result?,
            }
        } else {
            self.wlr_frame(id, transform, display, region)?
        };
        self.validate(display)?;
        buffer.read(file, bounds, region, dest, stride)
    }

    fn ext_frame(
        &mut self,
        output: u32,
        bounds: RectI32,
    ) -> io::Result<(Buffer, std::fs::File, RectI32)> {
        let source = self.wire.id()?;
        self.wire
            .request(self.registry.source.id, 0, &[source, output])?;
        let session = self.wire.id()?;
        self.wire
            .request(self.registry.ext.id, 0, &[session, source, 0])?;
        self.wire.request(source, 0, &[])?;
        let result = self.ext_copy(session, bounds);
        self.wire.request(session, 1, &[])?;
        result
    }

    fn ext_copy(
        &mut self,
        session: u32,
        bounds: RectI32,
    ) -> io::Result<(Buffer, std::fs::File, RectI32)> {
        let mut size = SizeU32::default();
        let mut format = None;
        loop {
            let e = self.event()?;
            if e.id != session {
                continue;
            }
            match e.op {
                0 => {
                    size = SizeU32 {
                        width: e.word(0)?,
                        height: e.word(1)?,
                    }
                }
                1 if pixels::supported(e.word(0)?) => {
                    format.get_or_insert(e.word(0)?);
                }
                1..=3 => (), // other SHM / DMA-BUF constraints
                4 => break,
                5 => return Err(io::Error::other("Wayland capture session stopped")),
                _ => return Err(INVALID.into()),
            }
        }
        let mut buffer = Buffer {
            size,
            stride: size.width.checked_mul(4).ok_or(INVALID)?,
            format: format.ok_or(io::ErrorKind::Unsupported)?,
            transform: 0,
            inverted: false,
        };
        let (file, id) = buffer.allocate(&mut self.wire, self.registry.shm.id, bounds.size)?;
        let frame = self.wire.id()?;
        self.wire.request(session, 0, &[frame])?;
        self.wire.request(frame, 1, &[id])?;
        self.wire
            .request(frame, 2, &[0, 0, size.width, size.height])?;
        self.wire.request(frame, 3, &[])?;
        let result = self.ready(frame, Some(session), &mut buffer);
        self.wire.request(frame, 0, &[])?;
        self.wire.request(id, 0, &[])?;
        result?;
        Ok((buffer, file, bounds))
    }

    fn wlr_frame(
        &mut self,
        output: u32,
        transform: u32,
        display: &DisplayInfo,
        region: RectI32,
    ) -> io::Result<(Buffer, std::fs::File, RectI32)> {
        let wlr = self.registry.wlr;
        if wlr.id == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let frame = self.wire.id()?;
        // capture_output_region takes logical, output-local coordinates. A
        // non-integral scale or edge would round pixels, so crop locally.
        let scale = display.scale;
        let factor = scale.numerator.get() / scale.denominator;
        let rect = [
            region.origin.x.abs_diff(display.bounds.origin.x),
            region.origin.y.abs_diff(display.bounds.origin.y),
            region.size.width,
            region.size.height,
        ];
        let bounds = if region != display.bounds
            && transform == 0
            && factor > 0
            && scale
                .numerator
                .get()
                .is_multiple_of(scale.denominator.get())
            && rect.iter().all(|v| v.is_multiple_of(factor))
        {
            let [x, y, w, h] = rect.map(|v| v / factor);
            self.wire
                .request(wlr.id, 1, &[frame, 0, output, x, y, w, h])?;
            region
        } else {
            self.wire.request(wlr.id, 0, &[frame, 0, output])?;
            display.bounds
        };
        let result = self.wlr_copy(frame, wlr.version, bounds, transform);
        self.wire.request(frame, 1, &[])?;
        result
    }

    fn wlr_copy(
        &mut self,
        frame: u32,
        version: u32,
        bounds: RectI32,
        transform: u32,
    ) -> io::Result<(Buffer, std::fs::File, RectI32)> {
        let mut offer = None;
        loop {
            let e = self.event()?;
            if e.id != frame {
                continue;
            }
            match e.op {
                0 => {
                    offer = Some(Buffer {
                        format: e.word(0)?,
                        size: SizeU32 {
                            width: e.word(1)?,
                            height: e.word(2)?,
                        },
                        stride: e.word(3)?,
                        transform,
                        inverted: false,
                    });
                    if version < 3 {
                        break;
                    }
                }
                3 => return Err(io::Error::other("Wayland screencopy failed")),
                5 => (),    // linux_dmabuf
                6 => break, // buffer_done
                _ => return Err(INVALID.into()),
            }
        }
        let mut buffer = offer.ok_or(io::ErrorKind::Unsupported)?;
        let (file, id) = buffer.allocate(&mut self.wire, self.registry.shm.id, bounds.size)?;
        self.wire.request(frame, 0, &[id])?;
        let result = self.ready(frame, None, &mut buffer);
        self.wire.request(id, 0, &[])?;
        result?;
        Ok((buffer, file, bounds))
    }

    fn ready(&mut self, frame: u32, session: Option<u32>, buffer: &mut Buffer) -> io::Result<()> {
        loop {
            let e = self.event()?;
            if Some(e.id) == session && e.op == 5 {
                return Err(io::Error::other("Wayland capture session stopped"));
            }
            if e.id != frame {
                continue;
            }
            match (session.is_some(), e.op) {
                (true, 0) => buffer.transform = e.word(0)?,
                (true, 1 | 2) => (), // damage, presentation_time
                (false, 1) => buffer.inverted = e.word(0)? & 1 != 0,
                (true, 3) if e.body.is_empty() => return Ok(()),
                (false, 2) if e.body.len() == 12 => return Ok(()),
                (true, 4) | (false, 3) => return Err(io::Error::other("Wayland frame failed")),
                _ => return Err(INVALID.into()),
            }
        }
    }
}
