//! Byte-mode local pipes. Use a protected DACL with the actual token user
//! (not the Administrators group or the potentially different token owner).
use crate::{invalid, nonce};
use std::{
    cell::{Cell, RefCell},
    env,
    fs::OpenOptions,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::{self, Child, Command},
    ptr::{null, null_mut},
    sync::Arc,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
        LocalFree, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES,
            WaitNamedPipeW,
        },
        Threading::{
            CreateEventW, GetCurrentProcess, INFINITE, OpenProcess, OpenProcessToken,
            PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn user_sid(process: HANDLE) -> io::Result<String> {
    let mut token = null_mut();
    let mut buf = [0usize; 32]; // aligned TOKEN_USER and trailing variable-length SID
    let mut used = 0;
    let mut text = null_mut();
    // SAFETY: process is live. The aligned output storage outlives the SID
    // conversion. ConvertSidToStringSidW returns a LocalAlloc UTF-16 string.
    unsafe {
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut used,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// SID of the process token's user, for resources private to this account.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: Pseudo-handle refers to this process and is never closed.
    user_sid(unsafe { GetCurrentProcess() })
}

fn endpoint() -> io::Result<String> {
    let mut namespace = DefaultHasher::new();
    env::var_os("CRISP_RUNTIME_DIR").hash(&mut namespace);
    Ok(format!(
        r"\\.\pipe\crisp-{}-{:016x}",
        current_user_sid()?,
        namespace.finish()
    ))
}

pub struct Channel {
    handle: OwnedHandle,
    timeout: Cell<Option<Duration>>,
    pub(super) producer: Option<(u32, OwnedHandle)>,
    pub(super) outgoing: Arc<super::PendingSections>,
    pub(super) child_pid: Option<u32>,
}

impl Channel {
    fn new(handle: OwnedHandle) -> Self {
        Self {
            handle,
            timeout: Cell::new(None),
            producer: None,
            outgoing: Arc::default(),
            child_pid: None,
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            handle: self.handle.try_clone()?,
            timeout: self.timeout.clone(),
            outgoing: self.outgoing.clone(),
            child_pid: self.child_pid,
            producer: self
                .producer
                .as_ref()
                .map(|(pid, handle)| handle.try_clone().map(|h| (*pid, h)))
                .transpose()?,
        })
    }

    fn server(name: &str, first: bool) -> io::Result<Self> {
        let name = wide(name);
        let sddl = wide(&format!("D:P(A;;GA;;;{})", current_user_sid()?));
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE
        }
        // SAFETY: The two strings are terminated. The descriptor remains
        // live through CreateNamedPipeW, which copies its security attributes.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut attrs.lpSecurityDescriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let h = CreateNamedPipeW(
                name.as_ptr(),
                mode,
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &attrs,
            );
            let result = if h == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self::new(OwnedHandle::from_raw_handle(h)))
            };
            LocalFree(attrs.lpSecurityDescriptor);
            result
        }
    }

    fn client(name: &str, expected: Option<u32>) -> io::Result<Self> {
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                )
                .open(name)
        };
        let file = match open() {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                // SAFETY: The terminated pipe name lives until the wait returns.
                if unsafe { WaitNamedPipeW(wide(name).as_ptr(), 1000) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                open()?
            }
            result => result?,
        };
        let mut channel = Self::new(file.into());
        let mut pid = 0;
        // SAFETY: The client handle and PID output are valid. OpenProcess
        // returns a new owned handle on success.
        let server = unsafe {
            if GetNamedPipeServerProcessId(channel.handle.as_raw_handle(), &mut pid) == 0 {
                return Err(io::Error::last_os_error());
            }
            if expected.is_some_and(|id| id != pid || id == process::id()) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let access = PROCESS_QUERY_LIMITED_INFORMATION
                | if expected.is_some() {
                    PROCESS_DUP_HANDLE
                } else {
                    0
                };
            let h = OpenProcess(access, 0, pid);
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(h)
        };
        if user_sid(server.as_raw_handle())? != current_user_sid()? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // Pin the authenticated process object, even across PID reuse.
        // Ordinary control connections never acquire duplication rights.
        channel.producer = expected.map(|_| (pid, server));
        Ok(channel)
    }

    // Each read/write has its own event. A blocked reply reader must not
    // serialize writes on the same duplex pipe. Always drain cancelled I/O
    // before either the OVERLAPPED or the borrowed buffer leaves its scope.
    fn transfer(&self, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> io::Result<usize> {
        let pipe = self.handle.as_raw_handle();
        // SAFETY: Create a new unnamed, manual-reset event owned by this call.
        let event = unsafe {
            let raw = CreateEventW(null(), 1, 0, null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(raw)
        };
        let mut op = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        let timeout = self.timeout.get().map_or(INFINITE, |d| {
            d.as_millis().min((INFINITE - 1) as u128) as u32
        });
        if start(pipe, &mut op) == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(err);
            }
        }
        let mut count = 0;
        // SAFETY: The pipe, event, op and caller's buffer are all live until
        // completion, including any completion racing CancelIoEx.
        unsafe {
            if GetOverlappedResultEx(pipe, &op, &mut count, timeout, 0) == 0 {
                let err = io::Error::last_os_error();
                CancelIoEx(pipe, &op);
                GetOverlappedResult(pipe, &op, &mut count, 1);
                if err.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                return Err(err);
            }
        }
        Ok(count as usize)
    }

    fn accept(&self) -> io::Result<()> {
        // SAFETY: transfer keeps the pipe and OVERLAPPED alive until completion.
        match self.transfer(|pipe, op| unsafe { ConnectNamedPipe(pipe, op) }) {
            Ok(_) => Ok(()),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

impl Read for &Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: transfer waits synchronously before the borrowed slice expires.
        self.transfer(|pipe, op| unsafe {
            ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, null_mut(), op)
        })
    }
}
impl Write for &Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: transfer waits synchronously before the borrowed slice expires.
        self.transfer(|pipe, op| unsafe {
            WriteFile(pipe, buf.as_ptr(), buf.len() as u32, null_mut(), op)
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}
impl Write for Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn reply_reader(channel: &Channel) -> io::Result<Channel> {
    let reader = channel.try_clone()?;
    reader.timeout.set(None);
    channel.timeout.set(Some(Duration::from_millis(250)));
    Ok(reader)
}

pub fn set_timeout(channel: &Channel, timeout: Option<Duration>) -> io::Result<()> {
    channel.timeout.set(timeout);
    Ok(())
}

pub struct ControlListener {
    name: String,
    next: RefCell<Channel>,
}

impl ControlListener {
    pub fn bind() -> io::Result<Self> {
        let name = endpoint()?;
        let first = Channel::server(&name, true).map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                io::ErrorKind::AddrInUse.into()
            } else {
                err
            }
        })?;
        Ok(Self {
            name,
            next: RefCell::new(first),
        })
    }
    pub fn accept(&self) -> io::Result<Channel> {
        let result = self.next.borrow().accept();
        let connected = self.next.replace(Channel::server(&self.name, false)?);
        result?;
        Ok(connected)
    }
}

pub fn connect() -> io::Result<Channel> {
    Channel::client(&endpoint()?, None)
}

pub fn spawn_ui(command: &mut Command) -> io::Result<(Child, Channel)> {
    let name = format!(r"\\.\pipe\crisp-ui-{:016x}", nonce()?);
    let mut pipe = Channel::server(&name, true)?;
    let mut child = command
        .env("CRISP_UI_PIPE", &name)
        .env("CRISP_AGENT_PID", process::id().to_string())
        .spawn()?;
    pipe.timeout.set(Some(Duration::from_secs(1)));
    let result = pipe.accept().and_then(|_| {
        let mut pid = 0;
        // SAFETY: Query the connected server end into a live PID output.
        if unsafe { GetNamedPipeClientProcessId(pipe.handle.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid != child.id() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    });
    if let Err(err) = result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    pipe.child_pid = Some(child.id());
    Ok((child, pipe))
}

pub fn inherited() -> io::Result<Channel> {
    let name = env::var("CRISP_UI_PIPE").map_err(|_| invalid("missing UI pipe"))?;
    let suffix = name
        .strip_prefix(r"\\.\pipe\crisp-ui-")
        .ok_or_else(|| invalid("invalid UI pipe"))?;
    if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("invalid UI pipe"));
    }
    let pid = env::var("CRISP_AGENT_PID")
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("missing agent PID"))?;
    Channel::client(&name, Some(pid))
}
