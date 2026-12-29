//! Unnamed, paging-file backed sections. The UI receives SECTION_MAP_READ
//! only, on the private pipe whose peer PID matched the spawned child.
mod pipe;
pub use pipe::*;

use crate::{SnapshotDesc, invalid};
use std::{
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, INVALID_HANDLE_VALUE},
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
            MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, PAGE_READWRITE,
            SECTION_MAP_READ, UnmapViewOfFile, VirtualQuery,
        },
        SystemInformation::{GetSystemInfo, SYSTEM_INFO},
        Threading::GetCurrentProcess,
    },
};

struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    fn map(section: &OwnedHandle, access: FILE_MAP) -> io::Result<Self> {
        // SAFETY: The section is live and a zero length maps the whole
        // section. Check the actual size before exposing any slice.
        let address = unsafe { MapViewOfFile(section.as_raw_handle(), access, 0, 0, 0) };
        if address.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(address))
    }

    fn check_size(&self, len: usize) -> io::Result<()> {
        let mut region = MEMORY_BASIC_INFORMATION::default();
        let mut sys = SYSTEM_INFO::default();
        // SAFETY: Both outputs are sized for their respective APIs and
        // this view owns the mapped region until Drop.
        unsafe {
            GetSystemInfo(&mut sys);
            if VirtualQuery(self.0.Value, &mut region, size_of_val(&region)) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if region.Protect != PAGE_READONLY
            || region.BaseAddress != self.0.Value
            || Some(region.RegionSize) != len.checked_next_multiple_of(sys.dwPageSize as usize)
        {
            return Err(invalid("invalid section size or protection"));
        }
        Ok(())
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: This unique view owns exactly one successful mapping.
        unsafe {
            UnmapViewOfFile(self.0);
        }
    }
}

pub struct Snapshot {
    desc: SnapshotDesc,
    section: OwnedHandle,
}

impl Snapshot {
    pub fn create(desc: SnapshotDesc, write: impl FnOnce(&mut [u8])) -> io::Result<Self> {
        let len = desc.validate()?;
        // SAFETY: A fresh unnamed paging-file section has the validated
        // length and returns one owned handle, or NULL on failure.
        let section = unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                (desc.byte_len >> 32) as u32,
                desc.byte_len as u32,
                null(),
            );
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(h)
        };
        let view = View::map(&section, FILE_MAP_WRITE)?;
        // SAFETY: This is the sole view of the new section. The exclusive
        // borrow cannot outlive the callback and the view unmaps before send.
        write(unsafe { std::slice::from_raw_parts_mut(view.0.Value.cast(), len) });
        Ok(Self { desc, section })
    }

    pub(crate) fn duplicate(&self, generation: crisp_core::Generation) -> io::Result<Self> {
        Ok(Self {
            desc: SnapshotDesc {
                generation,
                ..self.desc
            },
            section: self.section.try_clone()?,
        })
    }

    pub fn desc(&self) -> SnapshotDesc {
        self.desc
    }

    pub fn send(&self, mut channel: &Channel, child: &Child) -> io::Result<()> {
        let mut remote = null_mut();
        // SAFETY: Both processes and the section are live. The duplicate is
        // owned by the child. A failed send tears down that entire session.
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.section.as_raw_handle(),
                child.as_raw_handle(),
                &mut remote,
                SECTION_MAP_READ,
                0,
                0,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        channel.write_all(&(remote as usize as u64).to_le_bytes())
    }
}

pub struct ReadOnlySnapshot {
    view: View,
    len: usize,
}

// SAFETY: The mapped section was verified PAGE_READONLY, the producer dropped
// its writable view before sending, and UnmapViewOfFile is safe from any thread.
unsafe impl Send for ReadOnlySnapshot {}
// SAFETY: Shared references only expose an immutable &[u8] slice of read-only memory.
unsafe impl Sync for ReadOnlySnapshot {}

impl ReadOnlySnapshot {
    pub fn receive(mut channel: &Channel, desc: &SnapshotDesc) -> io::Result<Self> {
        let len = desc.validate()?;
        if !channel.from_agent {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut bytes = [0; 8];
        channel.read_exact(&mut bytes)?;
        let raw =
            usize::try_from(u64::from_le_bytes(bytes)).map_err(|_| invalid("handle overflow"))?;
        if raw == 0 || raw == usize::MAX {
            return Err(invalid("invalid section handle"));
        }
        // SAFETY: Only the PID-checked agent pipe transfers ownership of a
        // DuplicateHandle result in this process. CLI pipes cannot enter here.
        let section = unsafe { OwnedHandle::from_raw_handle(raw as *mut _) };
        let view = View::map(&section, FILE_MAP_READ)?;
        view.check_size(len)?;
        Ok(Self { view, len })
    }

    pub fn pixels(&self) -> &[u8] {
        // SAFETY: Size and read-only protection were checked on receipt.
        // The producer has dropped its writer and the view outlives this slice.
        unsafe { std::slice::from_raw_parts(self.view.0.Value.cast(), self.len) }
    }
}
