use crate::{Availability, CaptureError};
use std::io;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn crisp_restore_focus(pid: i32) -> i32;
    fn crisp_ax_trusted() -> bool;
    fn crisp_send_paste(pid: i32) -> i32;
}

/// Request activation of the last app explicitly observed by
/// [`Platform::frontmost`](crate::Platform::frontmost). The PID and original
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
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        Err(io::ErrorKind::Unsupported.into())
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
    #[cfg(not(target_os = "macos"))]
    {
        Availability::Unsupported
    }
}

/// Post one explicit paste command to the expected foreground process.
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
    #[cfg(not(target_os = "macos"))]
    {
        let _ = expected_pid;
        Err(CaptureError::Unavailable(Availability::Unsupported))
    }
}
