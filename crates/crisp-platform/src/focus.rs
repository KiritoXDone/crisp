use crate::{Availability, CaptureError};
use std::io;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn crisp_restore_focus(pid: i32) -> i32;
    fn crisp_ax_trusted() -> bool;
    fn crisp_open_permission_settings(accessibility: bool) -> bool;
    fn crisp_send_paste(pid: i32) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPane {
    ScreenRecording,
    Accessibility,
}

/// Open the selected privacy pane only in response to an explicit user action.
/// Success means the OS accepted the URL. Permission must still be checked separately.
pub fn open_permission_settings(pane: PermissionPane) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: The adapter uses the flag to select between two fixed system URLs.
        if unsafe { crisp_open_permission_settings(pane == PermissionPane::Accessibility) } {
            Ok(())
        } else {
            Err(io::Error::other("Could not open System Settings"))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pane;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Explicitly remember the current foreground launch for later activation
/// or paste. An unsuccessful capture clears the saved target.
pub fn capture_focus_target() -> io::Result<Option<crate::FrontmostApp>> {
    #[cfg(target_os = "macos")]
    {
        crate::macos::frontmost(true)
    }
    #[cfg(windows)]
    {
        crate::windows::capture_focus_target()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::window::capture_focus_target()
    }
}

/// Request activation of the last app saved by
/// [`capture_focus_target`]. The PID and original
/// application identity must still match. Activation may complete asynchronously.
pub fn restore_focus(pid: u32) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let pid = i32::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: The adapter validates the PID and retained identity before activation.
        match unsafe { crisp_restore_focus(pid) } {
            1 => Ok(()),
            0 => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "focus target missing or changed",
            )),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "activation refused",
            )),
        }
    }
    #[cfg(windows)]
    {
        crate::windows::restore_focus(pid)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::window::restore_focus(pid)
    }
}

/// Check accessibility trust without requesting permission.
pub fn accessibility_availability() -> Availability {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: AXIsProcessTrusted takes no arguments and never prompts.
        if unsafe { crisp_ax_trusted() } {
            Availability::Available
        } else {
            Availability::NeedsPermission
        }
    }
    #[cfg(windows)]
    {
        // No separate accessibility prompt. SendInput still enforces integrity levels.
        Availability::Available
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Availability::Unsupported
    }
}

/// Post one explicit paste command to the foreground launch saved by [`capture_focus_target`].
/// A missing permission or changed target fails closed. There is no retry.
pub fn send_paste_keystroke(expected_pid: u32) -> Result<(), CaptureError> {
    #[cfg(target_os = "macos")]
    {
        let denied = CaptureError::Unavailable(Availability::NeedsPermission);
        let Ok(pid) = i32::try_from(expected_pid) else {
            return Err(denied);
        };
        // SAFETY: The adapter checks trust and the foreground PID immediately
        // before posting the pair of process-targeted keyboard events.
        match unsafe { crisp_send_paste(pid) } {
            1 => Ok(()),
            0 => Err(denied),
            _ => Err(io::Error::other("could not create paste events").into()),
        }
    }
    #[cfg(windows)]
    {
        crate::windows::send_paste_keystroke(expected_pid)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // X11 cannot reliably distinguish Ctrl+V from a terminal's Ctrl+Shift+V.
        let _ = expected_pid;
        Err(CaptureError::Unavailable(Availability::Unsupported))
    }
}
