//! Immediate Win32 clipboard data. Each write uses a message-only HWND, since
//! EmptyClipboard with a null owner can prevent a subsequent SetClipboardData.
use crate::{
    Bytes, ClipboardBackend, ClipboardSnapshot, NativeRepresentation, Platform, Transfer, payload,
    win_formats,
};
use std::{io, ptr, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HGLOBAL, HWND, SetLastError},
    System::{DataExchange::*, Memory::*},
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
};

const LIMIT: usize = 256 << 20;

#[derive(Clone, Copy, Default)]
pub struct WinClipboard;

struct Owner(HWND);

impl Owner {
    fn new() -> io::Result<Self> {
        // SAFETY: STATIC is a system class. No user data or callbacks are
        // supplied and the message-only window stays on the calling thread.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(hwnd))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: This thread created the window. All data is immediate so
        // Windows can retain it without a delayed-rendering message pump.
        unsafe { DestroyWindow(self.0) };
    }
}

struct Open;

impl Open {
    fn acquire(hwnd: HWND) -> io::Result<Self> {
        for delay in 1..=8 {
            // SAFETY: A live thread-local owner for writes or null for reads.
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return Ok(Self);
            }
            if delay == 8 {
                return Err(io::Error::last_os_error());
            }
            thread::sleep(Duration::from_millis(delay * 2));
        }
        unreachable!()
    }

    fn close(self) -> io::Result<()> {
        // SAFETY: This guard owns one successful open on the current thread.
        if unsafe { CloseClipboard() } == 0 {
            return Err(io::Error::last_os_error());
        }
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: Early return while the current thread still owns the open.
        unsafe { CloseClipboard() };
    }
}

fn format_name(id: u32) -> io::Result<Option<String>> {
    if !(0xc000..=0xffff).contains(&id) {
        return Ok(win_formats::name(id).map(str::to_owned));
    }
    let mut buffer = [0u16; 256];
    // SAFETY: The buffer has space for the maximum atom name and terminator.
    let len = unsafe { GetClipboardFormatNameW(id, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let name = String::from_utf16(&buffer[..len as usize]).map_err(io::Error::other)?;
    // A registered name masquerading as a predefined ID cannot round-trip.
    Ok((win_formats::registered(&name) && win_formats::id(&name).is_none()).then_some(name))
}

fn format_id(name: &str) -> io::Result<u32> {
    if let Some(id) = win_formats::id(name) {
        return Ok(id);
    }
    if !win_formats::registered(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: Valid NUL-terminated UTF-16 lives through the call.
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    if id == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id)
}

fn read_data(id: u32, remaining: &mut usize) -> io::Result<Bytes> {
    // SAFETY: The clipboard is open, and only transferable data formats reach
    // this function. Windows owns the handle for the duration of the copy.
    let handle = unsafe { GetClipboardData(id) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Distinguish a zero-length marker from a non-memory handle.
    let size = unsafe {
        SetLastError(0);
        GlobalSize(handle)
    };
    if size == 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(0) {
            Ok(Bytes::new())
        } else {
            Err(error)
        };
    }
    *remaining = remaining
        .checked_sub(size)
        .ok_or(io::ErrorKind::InvalidData)?;
    // SAFETY: A non-null lock covers GlobalSize bytes. Copy before releasing
    // it, including on allocation failure. No borrowed memory escapes.
    unsafe {
        let data = GlobalLock(handle);
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let bytes = payload(std::slice::from_raw_parts(data.cast(), size));
        GlobalUnlock(handle);
        bytes
    }
}

struct Staged(HGLOBAL);

impl Staged {
    fn new(bytes: &[u8]) -> io::Result<Self> {
        // SAFETY: Allocate movable, zero-padded clipboard memory. Zero bytes
        // produces a discarded handle for a presence-only marker.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owned = Self(handle);
        if !bytes.is_empty() {
            // SAFETY: The new allocation is disjoint from bytes and holds at
            // least bytes.len() writable bytes until the matching unlock.
            unsafe {
                let dst = GlobalLock(handle);
                if dst.is_null() {
                    return Err(io::Error::last_os_error());
                }
                ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
                GlobalUnlock(handle);
            }
        }
        Ok(owned)
    }

    fn publish(self, id: u32) -> io::Result<()> {
        // SAFETY: The clipboard is open and empty, and the handle is unlocked.
        if unsafe { SetClipboardData(id, self.0) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::mem::forget(self); // ownership passed to Windows
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // SAFETY: Only allocations that were never transferred reach Drop.
        unsafe { GlobalFree(self.0) };
    }
}

impl ClipboardBackend for WinClipboard {
    fn platform(&self) -> Platform {
        Platform::Windows
    }

    fn change_count(&self) -> io::Result<u64> {
        // SAFETY: Read-only query with no arguments.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        if sequence == 0 {
            return Err(io::Error::other("clipboard sequence unavailable"));
        }
        Ok(u64::from(sequence))
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        let before = self.change_count()?;
        let open = Open::acquire(ptr::null_mut())?;
        let mut remaining = LIMIT;
        let mut snapshot = ClipboardSnapshot::default();
        let mut id = 0;
        loop {
            // SAFETY: Enumerate the open clipboard from zero or the last ID.
            // A zero return with a nonzero error is an incomplete enumeration.
            unsafe {
                SetLastError(0);
                id = EnumClipboardFormats(id);
                if id == 0 {
                    if GetLastError() != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    break;
                }
            }
            if let Some(name) = format_name(id)? {
                let bytes = read_data(id, &mut remaining)?;
                snapshot
                    .native
                    .push(NativeRepresentation::new(self.platform(), 0, name, bytes));
            }
        }
        open.close()?;
        if self.change_count()? != before {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(snapshot)
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        let mut staged = Vec::new();
        let mut remaining = LIMIT;
        for rep in &snapshot.native {
            if rep.platform != self.platform()
                || rep.transfer != Transfer::Immediate
                || rep.item_index != 0
                || rep.format.is_empty()
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            remaining = remaining
                .checked_sub(rep.bytes.len())
                .ok_or(io::ErrorKind::InvalidInput)?;
            let id = format_id(&rep.format)?;
            if staged.iter().any(|(other, _)| *other == id) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            staged.push((id, Staged::new(&rep.bytes)?));
        }
        let owner = Owner::new()?;
        let before = self.change_count()?;
        if expected.is_some_and(|seq| seq != before) {
            return Ok(None);
        }
        let open = Open::acquire(owner.0)?;
        if self.change_count()? != before {
            return Ok(None);
        }
        // SAFETY: We have exclusive access and a live non-null owner.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error());
        }
        for (id, data) in staged {
            if let Err(error) = data.publish(id) {
                // SAFETY: We still have exclusive access. Discard any partial
                // write so payloads cannot survive without their privacy markers.
                unsafe { EmptyClipboard() };
                return Err(error);
            }
        }
        open.close()?;
        let seq = self.change_count()?;
        // SAFETY: Compare handles only. Never adopt a competing generation
        // published between CloseClipboard and the sequence query.
        Ok((unsafe { GetClipboardOwner() } == owner.0).then_some(seq))
    }
}
