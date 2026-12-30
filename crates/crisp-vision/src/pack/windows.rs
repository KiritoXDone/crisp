use std::{
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    },
    core::w,
};

// A temporary root can be shared. Create the actual staging directory with
// a protected owner-only DACL inherited by both the helper and the image.
pub(crate) fn private_directory(root: &Path) -> io::Result<PathBuf> {
    let path = root.join("private");
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: NUL-terminated SDDL and writable output for the LocalAlloc result.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;OICI;FA;;;OW)"),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: Both the terminated path and the descriptor live through creation.
    let result = unsafe { CreateDirectoryW(name.as_ptr(), &attributes) };
    let error = (result == 0).then(io::Error::last_os_error);
    // SAFETY: The conversion transferred one LocalAlloc allocation.
    unsafe { LocalFree(descriptor) };
    error.map_or(Ok(path), Err)
}
