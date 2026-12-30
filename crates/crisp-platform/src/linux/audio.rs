//! A private, local PulseAudio or PipeWire-Pulse server. Query the playback
//! monitor by identity, never via the default recording source.
use crisp_core::Availability;
use std::{
    ffi::{CString, c_char, c_void},
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt},
    },
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::mpsc,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn crisp_pulse_open(lib: *const c_char, socket: *const c_char, record: bool) -> *mut c_void;
    fn crisp_pulse_close(handle: *mut c_void);
    fn crisp_pulse_read(handle: *mut c_void, data: *mut *const u8, bytes: *mut usize) -> i32;
    fn crisp_pulse_release(handle: *mut c_void) -> i32;
}

fn library() -> Option<CString> {
    [
        #[cfg(target_arch = "x86_64")]
        "/usr/lib/x86_64-linux-gnu/libpulse.so.0",
        #[cfg(target_arch = "aarch64")]
        "/usr/lib/aarch64-linux-gnu/libpulse.so.0",
        "/usr/lib64/libpulse.so.0",
        "/usr/lib/libpulse.so.0",
    ]
    .into_iter()
    .find_map(|name| {
        let path = Path::new(name).canonicalize().ok()?;
        if !path.is_file()
            || !path.ancestors().all(|p| {
                p.symlink_metadata()
                    .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
            })
        {
            return None;
        }
        CString::new(path.as_os_str().as_bytes()).ok()
    })
}

fn local_server() -> Option<CString> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let socket = runtime.join("pulse/native");
    let uid = rustix::process::geteuid().as_raw();
    if !runtime.is_absolute()
        || runtime != runtime.canonicalize().ok()?
        || ![runtime.clone(), runtime.join("pulse")].iter().all(|dir| {
            dir.symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o022 == 0)
        })
        || !socket
            .symlink_metadata()
            .is_ok_and(|m| m.uid() == uid && m.file_type().is_socket())
    {
        return None;
    }
    // Pulse accepts whitespace-separated fallback servers. Forbid that syntax
    // and explicitly reject any user-selected remote or alternative server.
    let name = format!("unix:{}", socket.to_str()?);
    if name.contains(char::is_whitespace)
        || std::env::var_os("PULSE_SERVER").is_some_and(|value| value.as_bytes() != name.as_bytes())
    {
        return None;
    }
    CString::new(name).ok()
}

struct Device(NonNull<c_void>);

impl Device {
    fn open(record: bool) -> Option<Self> {
        let library = library()?;
        let server = local_server()?;
        // SAFETY: Both C strings outlive the synchronous call. The returned
        // context is uniquely owned and stays on the opening thread.
        NonNull::new(unsafe { crisp_pulse_open(library.as_ptr(), server.as_ptr(), record) })
            .map(Self)
    }

    fn drain(
        &self,
        output: &mut File,
        start: u64,
        origin: Instant,
        first: &mut bool,
    ) -> io::Result<()> {
        loop {
            let mut data = std::ptr::null();
            let mut bytes = 0;
            // SAFETY: The context is live. The two writable outputs are local.
            if unsafe { crisp_pulse_read(self.0.as_ptr(), &mut data, &mut bytes) } < 0 {
                return Err(io::Error::other(
                    "playback monitor disconnected or overflowed",
                ));
            }
            if bytes == 0 {
                return Ok(());
            }
            if data.is_null() || bytes > 192_000 || !bytes.is_multiple_of(4) {
                return Err(io::Error::other(
                    "missing or incomplete playback monitor packet",
                ));
            }
            if *first {
                // A suspended sink can take time to produce a first packet.
                // Preserve this initial gap, then follow the sample clock.
                let elapsed = (origin.elapsed().as_micros() * 48 / 1000) as u64;
                let offset = (start + elapsed.saturating_sub(bytes as u64 / 4)) * 4;
                output.seek(SeekFrom::Start(offset))?;
                *first = false;
            }
            // SAFETY: Pulse owns this validated, contiguous packet until
            // stream_drop or disconnection. No slice escapes this operation.
            output.write_all(unsafe { std::slice::from_raw_parts(data, bytes) })?;
            // SAFETY: The above successful, non-empty peek has not been released.
            if unsafe { crisp_pulse_release(self.0.as_ptr()) } < 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: Release the single owned context on its creating thread.
        unsafe { crisp_pulse_close(self.0.as_ptr()) }
    }
}

pub(crate) fn availability() -> Availability {
    if Device::open(false).is_some() {
        Availability::Available
    } else {
        Availability::Unsupported
    }
}

pub(crate) fn run(
    mut output: File,
    first_frame: u64,
    ready: mpsc::SyncSender<()>,
    commands: mpsc::Receiver<()>,
) -> io::Result<()> {
    let device = Device::open(true).ok_or(io::ErrorKind::Unsupported)?;
    let origin = Instant::now();
    ready.send(()).map_err(|_| io::ErrorKind::Interrupted)?;
    let mut first = true;
    while let Err(mpsc::RecvTimeoutError::Timeout) = commands.recv_timeout(Duration::from_millis(5))
    {
        device.drain(&mut output, first_frame, origin, &mut first)?;
    }
    device.drain(&mut output, first_frame, origin, &mut first)?;
    if first {
        return Err(io::Error::other(
            "playback monitor produced no audio packets",
        ));
    }
    Ok(())
}
