//! Native platform adapters. Pressure notification is process-scoped.
pub mod autostart;
mod drag;
#[cfg(any(target_os = "macos", windows))]
pub use drag::{DragOutHandler, set_drag_out_handler};
pub use drag::{DragOutRequest, drag_out_availability, start_drag_out};
mod elements;
pub use elements::{ui_elements_at_point, ui_elements_in_window};
mod focus;
pub use focus::{
    PermissionPane, accessibility_availability, capture_focus_target, open_permission_settings,
    restore_focus, send_paste_keystroke, send_paste_keystroke as paste_to_frontmost,
};
mod frame;
pub use frame::RegionFrameCapturer;

/// Check permission without requesting access or starting a capture. On
/// macOS a settings timer needs only TCC, not a full display enumeration.
pub fn screen_capture_availability() -> Availability {
    #[cfg(target_os = "macos")]
    return macos::preflight();
    #[cfg(not(target_os = "macos"))]
    return Native.capabilities().screen_capture;
}

#[cfg(target_os = "macos")]
pub use macos::audio::SystemAudioCapture;
#[cfg(any(
    all(windows, feature = "system-audio"),
    all(target_os = "linux", feature = "linux-pulse")
))]
mod audio_worker;
#[cfg(any(
    all(windows, feature = "system-audio"),
    all(target_os = "linux", feature = "linux-pulse")
))]
pub use audio_worker::SystemAudioCapture;

/// Probe macOS screen authorization, WASAPI loopback, or the local PulseAudio
/// default playback monitor. Never start a stream or access microphone input.
pub fn system_audio_availability() -> Availability {
    #[cfg(target_os = "macos")]
    return macos::preflight();
    #[cfg(all(windows, feature = "system-audio"))]
    return windows::audio::availability();
    #[cfg(crisp_has_pulse)]
    return linux::audio::availability();
    #[cfg(not(any(
        target_os = "macos",
        all(windows, feature = "system-audio"),
        crisp_has_pulse
    )))]
    return Availability::Unsupported;
}
mod foreground;
pub use foreground::{ForegroundWatcher, watch_foreground};
mod hotkey;
pub use hotkey::{
    HotkeyAction, HotkeyEvent, HotkeyHandle, HotkeyKey, HotkeySpec, Modifiers, format_hotkey,
    parse_hotkey, register_hotkeys,
};
mod pressure;
pub use pressure::watch_pressure;
mod tray;
pub use tray::{
    TrayAction, TrayController, TrayEvent, TrayHandle, TrayMenuState, TraySpec, start_tray_loop,
};
pub mod hdr;
mod linux_session;
pub use linux_session::LinuxSession;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{
    HostStatus, host_status,
    hotkeys::{on_hotkey_thread, run_hotkey_loop},
    quartz_point,
};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{
    can_composite_viewfinder, is_wayland,
    portal::{portal_screenshot, watch_window_button_layout},
};
#[cfg(all(test, target_os = "macos"))]
mod linux {
    mod portal;
    mod socket;
    mod wayland_capture;
}
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{clipboard_exclusion_flags, clipboard_sequence_number};

#[cfg(target_os = "linux")]
pub use linux::preview::PreviewSnapshot;
#[cfg(target_os = "macos")]
pub use macos::preview::PreviewSnapshot;
#[cfg(windows)]
pub use windows::preview::{PreviewSnapshot, receive_preview};

/// Import a worker's read-only frame into a fresh agent-owned UI lease.
/// Unix rights are received with the regular IPC size/seal/ownership checks.
#[cfg(unix)]
pub fn receive_preview(
    channel: &crisp_ipc::Channel,
    _worker: &std::process::Child,
    desc: SnapshotDesc,
) -> io::Result<Snapshot> {
    let view = crisp_ipc::ReadOnlySnapshot::receive(channel, &desc)?;
    Snapshot::create(desc, |out| out.copy_from_slice(view.pixels()))
}

use crisp_core::{
    Availability, ColorSpaceRef, Generation, PixelFormat, PlatformCapabilities, Rational, RectI32,
    SnapshotId,
};
use crisp_ipc::{Snapshot, SnapshotDesc};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: u64,
    pub bounds: RectI32,
    pub scale: Rational,
    /// Color space requested from the acquisition backend (SDR).
    pub color_space: ColorSpaceRef,
    /// Variable-rate and unknown timings have no fixed refresh.
    pub refresh_hz: Option<f64>,
    pub is_primary: bool,
}

impl DisplayInfo {
    pub fn descriptor(&self, generation: Generation) -> io::Result<SnapshotDesc> {
        let width = self.bounds.size.width;
        let height = self.bounds.size.height;
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| io::Error::other("stride overflow"))?;
        let desc = SnapshotDesc {
            id: SnapshotId(self.id),
            generation,
            width,
            height,
            stride,
            byte_len: u64::from(stride) * u64::from(height),
            format: PixelFormat::Bgra8,
            color_space: self.color_space,
            physical_origin: self.bounds.origin,
            scale: self.scale,
            handle_slot: 0,
        };
        desc.validate()?;
        Ok(desc)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmostApp {
    pub pid: u32,
    pub bundle_id_or_exe: String,
    pub title: String,
}

/// A visible candidate for smart selection, in physical desktop pixels.
/// Window titles may be absent by OS policy, even when bounds are available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u32,
    pub owner_name: String,
    pub title: String,
    pub bounds: RectI32,
    pub layer: i32,
    pub is_on_screen: bool,
}

/// Availability describes the current session. Never request access in a probe.
pub trait Platform {
    fn capabilities(&self) -> PlatformCapabilities;
    fn displays(&self) -> io::Result<Vec<DisplayInfo>>;
    /// Passively query the foreground without replacing a saved focus target.
    fn frontmost(&self) -> io::Result<Option<FrontmostApp>>;
    /// Front to back, without requesting screen recording permission.
    fn windows(&self) -> io::Result<Vec<WindowInfo>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn capture(
        &self,
        display: &DisplayInfo,
        generation: Generation,
    ) -> Result<Snapshot, CaptureError> {
        let _ = (display, generation);
        Err(CaptureError::Unavailable(
            self.capabilities().screen_capture,
        ))
    }
}

#[derive(Debug)]
pub enum CaptureError {
    Unavailable(Availability),
    Acquisition(io::Error),
}

impl From<io::Error> for CaptureError {
    fn from(value: io::Error) -> Self {
        Self::Acquisition(value)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Native;

#[cfg(test)]
mod tests {
    use super::*;
    use crisp_core::{PointI32, SizeU32};

    #[test]
    fn mixed_scale_descriptors_keep_negative_origins() {
        let mut display = DisplayInfo {
            id: 9,
            bounds: RectI32 {
                origin: PointI32 { x: -5120, y: -180 },
                size: SizeU32 {
                    width: 5120,
                    height: 2880,
                },
            },
            scale: Rational::new(2, 1).unwrap(),
            color_space: ColorSpaceRef::DisplayP3,
            refresh_hz: Some(120.),
            is_primary: false,
        };
        for scale in [Rational::ONE, Rational::new(3, 2).unwrap(), display.scale] {
            display.scale = scale;
            let d = display.descriptor(Generation(1)).unwrap();
            assert_eq!(d.physical_origin, display.bounds.origin);
            assert_eq!(d.scale, scale);
            assert_eq!((d.stride, d.byte_len), (20480, 58982400));
            assert_eq!(d.color_space, ColorSpaceRef::DisplayP3);
        }
        display.bounds.size.width = u32::MAX;
        assert!(display.descriptor(Generation(1)).is_err());
    }

    #[test]
    fn unavailable_capture_never_falls_back_to_synthetic_pixels() {
        if Native.capabilities().screen_capture != Availability::Available {
            let display = DisplayInfo {
                id: 0,
                bounds: RectI32::default(),
                scale: Rational::ONE,
                color_space: ColorSpaceRef::Srgb,
                refresh_hz: None,
                is_primary: false,
            };
            assert!(matches!(
                Native.capture(&display, Generation(1)),
                Err(CaptureError::Unavailable(_))
            ));
        }
    }
}
