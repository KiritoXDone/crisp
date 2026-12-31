use std::{io, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::*,
    },
    core::w,
};

const KEY: *const u16 = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: *const u16 = w!("Crisp");

fn read() -> io::Result<Option<Vec<u16>>> {
    let mut buf = [0u16; 261];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // SAFETY: Both strings are terminated. The supplied size is the exact
    // byte capacity of this writable UTF-16 buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS if bytes >= 2 && bytes % 2 == 0 => {
            Ok(Some(buf[..bytes as usize / 2 - 1].to_vec()))
        }
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

pub(super) fn registration(exe: &Path, change: Option<bool>) -> io::Result<bool> {
    let mut command = vec![b'"' as u16];
    command.extend(exe.as_os_str().encode_wide());
    command.push(b'"' as u16);
    let legacy = command.len();
    command.extend(" --autostart".encode_utf16());
    let current = read()?;
    // Older Inno Setup releases registered just the quoted executable.
    if let Some(value) = &current
        && value != &command
        && value != &command[..legacy]
    {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let Some(enable) = change else {
        return Ok(current.is_some());
    };
    if !enable && current.is_none() {
        return Ok(false);
    }
    let code = if enable {
        if command.len() > 260 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        command.push(0);
        // SAFETY: The fixed subkey/value and command are NUL-terminated, and
        // the size includes the terminator in bytes as REG_SZ requires.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        };
        command.pop();
        status
    } else {
        // SAFETY: Delete only the current user's matching Crisp value.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }
    };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(read()?.as_ref() == Some(&command))
}
