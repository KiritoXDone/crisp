//! Synchronous WinHTTP with normal system certificate validation.
use crate::http_translate::{Endpoint, LIMIT};
use std::{
    ffi::c_void,
    io,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);
impl Handle {
    fn new(p: *mut c_void) -> io::Result<Self> {
        if p.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(p))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: A non-null WinHTTP handle is owned exclusively by this wrapper.
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn https(
    url: &Endpoint<'_>,
    extra: &[(&str, String)],
    body: Option<&str>,
    timeout: Duration,
) -> io::Result<(u16, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let ms = timeout.as_millis().max(1) as i32;
    let mut headers = if body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        "Accept: application/json\r\n"
    }
    .to_owned();
    for (name, value) in extra {
        headers.push_str(&format!("{name}: {value}\r\n"));
    }
    let len = u32::try_from(body.map_or(0, str::len)).map_err(|_| io::ErrorKind::InvalidInput)?;
    let disable = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES;
    let mut status = 0u32;
    let mut size = 4;
    let mut data = Vec::new();
    let mut buf = [0u8; 8192];
    // SAFETY: Synchronous WinHTTP calls consume NUL-terminated strings and
    // valid handles in dependency order. Body stays live through response,
    // DWORD sizes are four bytes and the read count is bounded by buf.len().
    unsafe {
        let session = Handle::new(WinHttpOpen(
            wide("Crisp").as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(session.0, ms, ms.min(4000), ms, ms))?;
        let connection = Handle::new(WinHttpConnect(
            session.0,
            wide(url.host).as_ptr(),
            url.port,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            wide(if body.is_some() { "POST" } else { "GET" }).as_ptr(),
            wide(url.path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        check(WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const disable).cast(),
            4,
        ))?;
        check(WinHttpSendRequest(
            request.0,
            wide(&headers).as_ptr(),
            u32::MAX,
            body.map_or(null(), |s| s.as_ptr().cast()),
            len,
            len,
            0,
        ))?;
        check(WinHttpReceiveResponse(request.0, null_mut()))?;
        check(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut size,
            null_mut(),
        ))?;
        loop {
            let time = deadline
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            check(WinHttpSetTimeouts(
                request.0,
                ms,
                ms,
                ms,
                time.as_millis().max(1) as i32,
            ))?;
            let mut read = 0;
            check(WinHttpReadData(
                request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut read,
            ))?;
            if read == 0 {
                break;
            }
            if data.len() + read as usize > LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            data.extend_from_slice(&buf[..read as usize]);
        }
    }
    Ok((status as u16, data))
}
