mod window;
use super::*;
use crisp_core::{PointI32, SizeU32};
use std::ffi::CStr;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Display {
    id: u32,
    width: u32,
    height: u32,
    points: u32,
    height_points: u32,
    x: i32,
    y: i32,
    hz: f64,
    primary: bool,
    p3: bool,
}

unsafe extern "C" {
    fn crisp_preflight() -> i32;
    fn crisp_displays(out: *mut Display, capacity: u32) -> i32;
    fn crisp_frontmost(bundle: *mut i8, title: *mut i8, capacity: usize) -> i32;
    fn crisp_capture_focus_target(bundle: *mut i8, title: *mut i8, capacity: usize) -> i32;
    fn crisp_capture(
        id: u32,
        width: u32,
        height: u32,
        p3: bool,
        crop: Crop,
        dst: *mut u8,
        length: usize,
    ) -> i32;
    fn crisp_host_status() -> i32;
    fn pthread_main_np() -> i32;
}

/// AppKit and display state used by the signed bundle probe.
#[derive(Debug, Copy, Clone)]
pub struct HostStatus {
    pub accessory: bool,
    pub panel: bool,
    pub asleep: bool,
    pub encoding: Option<ColorSpaceRef>,
}
pub fn host_status() -> Option<HostStatus> {
    // SAFETY: pthread_main_np has no preconditions. Inspect AppKit windows only on main.
    unsafe {
        if pthread_main_np() == 0 {
            return None;
        }
        let flags = crisp_host_status();
        Some(HostStatus {
            accessory: flags & 1 != 0,
            panel: flags & 2 != 0,
            asleep: flags & 4 != 0,
            encoding: match flags & 24 {
                8 => Some(ColorSpaceRef::DisplayP3),
                16 => Some(ColorSpaceRef::Srgb),
                _ => None,
            },
        })
    }
}

fn preflight() -> Availability {
    // SAFETY: No arguments, and preflight never requests permission.
    match unsafe { crisp_preflight() } {
        1 => Availability::Available,
        0 => Availability::NeedsPermission,
        _ => Availability::Unsupported,
    }
}

fn quartz_displays() -> io::Result<Vec<Display>> {
    let mut displays = vec![Display::default(); 8];
    loop {
        // SAFETY: Exact capacity of exclusive, repr(C) records. Larger results only request a retry.
        let count = unsafe { crisp_displays(displays.as_mut_ptr(), displays.len() as u32) };
        if count <= 0 {
            return Err(io::Error::other("Quartz display enumeration failed"));
        }
        if count as usize <= displays.len() {
            displays.truncate(count as usize);
            break;
        }
        displays.resize(count as usize, Display::default());
    }
    Ok(displays)
}

// Invert the same per-display origin rounding used by displays(). A point
// in overlapping mixed-DPI bounds cannot safely identify a single target.
pub(super) fn quartz_point(point: PointI32) -> io::Result<(f64, f64)> {
    let mut result = None;
    for d in quartz_displays()? {
        let Some(scale) = Rational::new(d.width, d.points) else {
            continue;
        };
        let (Some(x), Some(y)) = (scale.scale_floor(d.x), scale.scale_floor(d.y)) else {
            continue;
        };
        let (dx, dy) = (point.x.abs_diff(x), point.y.abs_diff(y));
        if point.x < x || point.y < y || dx >= d.width || dy >= d.height {
            continue;
        }
        if result.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ambiguous scroll target",
            ));
        }
        result = Some((
            f64::from(d.x) + f64::from(dx) * f64::from(d.points) / f64::from(d.width),
            f64::from(d.y) + f64::from(dy) * f64::from(d.height_points) / f64::from(d.height),
        ));
    }
    result.ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

pub(super) fn frontmost(save_target: bool) -> io::Result<Option<FrontmostApp>> {
    let (mut identity, mut title) = ([0i8; 4096], [0i8; 4096]);
    let read = if save_target {
        crisp_capture_focus_target
    } else {
        crisp_frontmost
    };
    // SAFETY: Both buffers have the supplied capacity and are NUL-terminated on success.
    unsafe {
        let pid = read(identity.as_mut_ptr(), title.as_mut_ptr(), identity.len());
        match pid {
            0 => Ok(None),
            ..0 => Err(io::Error::other("frontmost identity unavailable")),
            _ => Ok(Some(FrontmostApp {
                pid: pid as u32,
                bundle_id_or_exe: CStr::from_ptr(identity.as_ptr())
                    .to_string_lossy()
                    .into_owned(),
                title: CStr::from_ptr(title.as_ptr())
                    .to_string_lossy()
                    .into_owned(),
            })),
        }
    }
}

impl Platform for Native {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            screen_capture: preflight(),
            global_hotkeys: Availability::Available,
            smart_terminal_paste: Availability::Available,
            fullscreen_overlay: if self.displays().is_ok() {
                Availability::Available
            } else {
                Availability::Unsupported
            },
            ..Default::default()
        }
    }
    fn displays(&self) -> io::Result<Vec<DisplayInfo>> {
        quartz_displays()?
            .into_iter()
            .map(|d| {
                let scale = Rational::new(d.width, d.points)
                    .ok_or_else(|| io::Error::other("invalid display scale"))?;
                let scale_point = |v| {
                    scale
                        .scale_floor(v)
                        .ok_or_else(|| io::Error::other("display origin overflow"))
                };
                let info = DisplayInfo {
                    id: d.id.into(),
                    bounds: RectI32 {
                        origin: PointI32 {
                            x: scale_point(d.x)?,
                            y: scale_point(d.y)?,
                        },
                        size: SizeU32 {
                            width: d.width,
                            height: d.height,
                        },
                    },
                    scale,
                    color_space: if d.p3 {
                        ColorSpaceRef::DisplayP3
                    } else {
                        ColorSpaceRef::Srgb
                    },
                    refresh_hz: (d.hz > 0.).then_some(d.hz),
                    is_primary: d.primary,
                };
                info.descriptor(Generation(1))?;
                Ok(info)
            })
            .collect()
    }
    fn windows(&self) -> io::Result<Vec<WindowInfo>> {
        window::enumerate(&quartz_displays()?)
    }
    fn frontmost(&self) -> io::Result<Option<FrontmostApp>> {
        frontmost(false)
    }
    fn capture(
        &self,
        display: &DisplayInfo,
        generation: Generation,
    ) -> Result<Snapshot, CaptureError> {
        frame::snapshot(display, generation)
    }
}

#[repr(C)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    stride: u32,
}

pub(super) struct Source<'a>(&'a DisplayInfo);

pub(super) fn source(display: &DisplayInfo) -> Result<Source<'_>, CaptureError> {
    let access = preflight();
    if access != Availability::Available {
        return Err(CaptureError::Unavailable(access));
    }
    if !Native.displays()?.contains(display) {
        return Err(io::Error::other("display configuration changed").into());
    }
    Ok(Source(display))
}

impl Source<'_> {
    pub(super) fn read(
        &self,
        region: RectI32,
        dest: &mut [u8],
        stride: u32,
    ) -> Result<(), CaptureError> {
        let display = self.0;
        let bounds = display.bounds;
        let crop = Crop {
            x: region.origin.x.abs_diff(bounds.origin.x),
            y: region.origin.y.abs_diff(bounds.origin.y),
            width: region.size.width,
            height: region.size.height,
            stride,
        };
        // SAFETY: The synchronous adapter checks both layouts before copying.
        // No asynchronous block captures the exclusively borrowed destination.
        let result = unsafe {
            crisp_capture(
                display.id as u32,
                bounds.size.width,
                bounds.size.height,
                display.color_space == ColorSpaceRef::DisplayP3,
                crop,
                dest.as_mut_ptr(),
                dest.len(),
            )
        };
        match result {
            0 => Ok(()),
            -1 => Err(CaptureError::Unavailable(Availability::NeedsPermission)),
            -2 => Err(io::Error::new(io::ErrorKind::TimedOut, "ScreenCaptureKit timeout").into()),
            _ => Err(io::Error::other("ScreenCaptureKit returned no matching BGRA frame").into()),
        }
    }
}

#[test]
fn probe_reports_current_quartz_authorization() {
    assert_eq!(Native.capabilities().screen_capture, preflight());
    if let Ok(displays) = Native.displays() {
        assert!(displays.iter().any(|d| d.is_primary));
        assert!(displays.iter().all(|d| d.descriptor(Generation(1)).is_ok()));
    }
}

#[test]
fn quartz_copies_only_selected_columns_and_rows() {
    unsafe extern "C" {
        fn crisp_copy_bgra(
            src: *const u8,
            src_len: usize,
            stride: usize,
            width: u32,
            height: u32,
            crop: Crop,
            dest: *mut u8,
            len: usize,
        ) -> bool;
    }
    let src: [u8; 48] = std::array::from_fn(|i| i as u8);
    let mut dest = [0xff; 28];
    for (x, valid) in [(2, false), (1, true)] {
        let crop = Crop {
            x,
            y: 1,
            width: 2,
            height: 2,
            stride: 12,
        };
        // SAFETY: Distinct live arrays with their exact sizes. The helper
        // validates the crop before touching either buffer.
        let copied = unsafe {
            crisp_copy_bgra(
                src.as_ptr(),
                src.len(),
                16,
                3,
                3,
                crop,
                dest.as_mut_ptr(),
                dest.len(),
            )
        };
        assert_eq!(copied, valid);
        if !valid {
            assert_eq!(dest, [0xff; 28]);
        }
    }
    assert_eq!(dest[..8], src[20..28]);
    assert_eq!(dest[8..12], [0xff; 4]);
    assert_eq!(dest[12..20], src[36..44]);
    assert_eq!(dest[20..], [0xff; 8]);
}
