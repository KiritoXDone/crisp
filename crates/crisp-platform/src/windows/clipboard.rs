//! Sequence-bound metadata reads. Never request clipboard payloads or
//! hold the clipboard open while waiting for a caller to process an event.
use crisp_core::ClipboardExclusionFlags;
use std::{ffi::CStr, io, ptr::null_mut};
use windows_sys::Win32::System::{
    DataExchange::*,
    Memory::{GlobalLock, GlobalSize, GlobalUnlock},
};

/// The current window station's generation. Zero is not an ownership token.
pub fn clipboard_sequence_number() -> u32 {
    // SAFETY: This read-only query takes no arguments and opens no clipboard.
    unsafe { GetClipboardSequenceNumber() }
}

struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: Created only after OpenClipboard succeeds on this thread.
        unsafe { CloseClipboard() };
    }
}

fn format(name: &CStr) -> io::Result<u32> {
    // SAFETY: Callers supply NUL-terminated ASCII format names.
    let id = unsafe { RegisterClipboardFormatA(name.as_ptr().cast()) };
    if id == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id)
}

fn marker(format: u32) -> Option<u32> {
    // SAFETY: Called only with an open clipboard and a registered DWORD
    // format. The handle stays system-owned. Check size before reading the
    // locked data and unlock before requesting any other format.
    unsafe {
        if IsClipboardFormatAvailable(format) == 0 {
            return None;
        }
        let handle = GetClipboardData(format);
        if handle.is_null() || GlobalSize(handle) < size_of::<u32>() {
            return Some(0);
        }
        let data = GlobalLock(handle);
        if data.is_null() {
            return Some(0);
        }
        let value = data.cast::<u32>().read_unaligned();
        GlobalUnlock(handle);
        Some(value)
    }
}

// A missing marker imposes no restrictions. An unreadable marker is
// represented as zero, restricting that channel alone.
fn restrictions(
    excluded: bool,
    history: Option<u32>,
    cloud: Option<u32>,
) -> ClipboardExclusionFlags {
    ClipboardExclusionFlags {
        exclude_history: excluded || history.is_some_and(|v| v != 1),
        exclude_sync: excluded || cloud.is_some_and(|v| v != 1),
        ..Default::default()
    }
}

/// Read only the three Windows privacy markers for an observed generation.
/// Retry externally on contention. Discard the item on any error, including
/// a sequence change caused by delayed rendering during the read.
pub fn clipboard_exclusion_flags(expected_sequence: u32) -> io::Result<ClipboardExclusionFlags> {
    if expected_sequence == 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let monitor = format(c"ExcludeClipboardContentFromMonitorProcessing")?;
    let history = format(c"CanIncludeInClipboardHistory")?;
    let cloud = format(c"CanUploadToCloudClipboard")?;
    // SAFETY: Null HWND starts a read-only session on the calling thread.
    if unsafe { OpenClipboard(null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _open = Open;
    let check_sequence = || {
        if clipboard_sequence_number() != expected_sequence {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "clipboard generation changed",
            ));
        }
        Ok(())
    };
    check_sequence()?;
    // SAFETY: Presence alone excludes monitoring, even for an empty marker.
    let excluded = unsafe { IsClipboardFormatAvailable(monitor) } != 0;
    let flags = restrictions(excluded, marker(history), marker(cloud));
    check_sequence()?;
    Ok(flags)
}

#[test]
fn global_exclusion_overrides_both_independent_channel_markers() {
    for (excluded, history, cloud, expected) in [
        (true, Some(1), Some(1), (true, true)),
        (true, None, None, (true, true)),
        (false, None, Some(0), (false, true)),
        (false, Some(0), Some(1), (true, false)),
        (false, Some(2), Some(u32::MAX), (true, true)),
        (false, None, None, (false, false)),
    ] {
        let flags = restrictions(excluded, history, cloud);
        assert_eq!((flags.exclude_history, flags.exclude_sync), expected);
    }
}
