//! The child retains an unnamed section until the agent acknowledges
//! mapping it. Only the authenticated child's handle table is consulted.
use crisp_ipc::{Channel, Snapshot, SnapshotDesc};
use std::{
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, INVALID_HANDLE_VALUE},
    System::{
        Memory::*,
        SystemInformation::{GetSystemInfo, SYSTEM_INFO},
        Threading::GetCurrentProcess,
    },
};

pub struct PreviewSnapshot(OwnedHandle);

impl PreviewSnapshot {
    pub fn new(pixels: &[u8]) -> io::Result<Self> {
        let len = u32::try_from(pixels.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: The new section is private, exactly len bytes, with one
        // writable view only for this copy. It is unmapped before publication.
        unsafe {
            let section =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, 0, len, null());
            if section.is_null() {
                return Err(io::Error::last_os_error());
            }
            let owner = OwnedHandle::from_raw_handle(section);
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, pixels.len());
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), view.Value.cast(), pixels.len());
            UnmapViewOfFile(view);
            Ok(Self(owner))
        }
    }

    pub fn send(&self, mut channel: &Channel) -> io::Result<()> {
        channel.write_all(&std::process::id().to_le_bytes())?;
        channel.write_all(&(self.0.as_raw_handle() as usize as u64).to_le_bytes())
    }
}

pub fn receive_preview(
    mut channel: &Channel,
    worker: &Child,
    desc: SnapshotDesc,
) -> io::Result<Snapshot> {
    let len = desc.validate()?;
    let mut pid = [0; 4];
    let mut handle = [0; 8];
    channel.read_exact(&mut pid)?;
    channel.read_exact(&mut handle)?;
    let raw =
        usize::try_from(u64::from_le_bytes(handle)).map_err(|_| io::ErrorKind::InvalidData)?;
    if u32::from_le_bytes(pid) != worker.id() || raw as isize <= 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut local = null_mut();
    // SAFETY: Pin the source by its Child handle, duplicate read access only,
    // and verify the whole mapping before copying it into an agent-owned
    // lease. The view and handle stay live for the synchronous copy.
    unsafe {
        if DuplicateHandle(
            worker.as_raw_handle(),
            raw as *mut _,
            GetCurrentProcess(),
            &mut local,
            SECTION_MAP_READ,
            0,
            0,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _owner = OwnedHandle::from_raw_handle(local);
        let view = MapViewOfFile(local, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut region = MEMORY_BASIC_INFORMATION::default();
        let mut system = SYSTEM_INFO::default();
        GetSystemInfo(&mut system);
        let result = if VirtualQuery(view.Value, &mut region, size_of_val(&region)) == 0
            || region.Protect != PAGE_READONLY
            || region.BaseAddress != view.Value
            || Some(region.RegionSize) != len.checked_next_multiple_of(system.dwPageSize as usize)
        {
            Err(io::ErrorKind::InvalidData.into())
        } else {
            Snapshot::create(desc, |out| {
                std::ptr::copy_nonoverlapping(view.Value.cast(), out.as_mut_ptr(), len)
            })
        };
        UnmapViewOfFile(view);
        result
    }
}
