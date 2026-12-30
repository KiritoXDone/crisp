use std::io;

#[cfg(target_os = "macos")]
pub fn watch_pressure(notify: impl Fn() + Send + Sync + 'static) -> io::Result<impl Drop> {
    use block2::RcBlock;
    use dispatch2::{
        DispatchObject, DispatchSource, dispatch_source_memorypressure_flags_t as Flags,
    };
    let mask = Flags::DISPATCH_MEMORYPRESSURE_WARN.0 | Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0;
    let block = RcBlock::new(notify);
    // SAFETY: This process-wide source takes no handle. libdispatch copies
    // the owned, thread-safe block before activation on its global queue.
    let source = unsafe {
        let source = DispatchSource::new(
            (&raw const dispatch2::_dispatch_source_type_memorypressure).cast_mut(),
            0,
            mask as usize,
            None,
        );
        source.set_event_handler_with_block(std::ptr::from_ref(&*block).cast_mut());
        source
    };
    source.activate();
    Ok(source)
}

#[cfg(target_os = "linux")]
pub fn watch_pressure(
    notify: impl Fn() + Send + Sync + 'static,
) -> io::Result<std::thread::JoinHandle<()>> {
    use rustix::event::{PollFd, PollFlags, poll};
    use std::{fs::File, io::Write};
    let mut psi = File::options()
        .read(true)
        .write(true)
        .open("/proc/pressure/memory")?;
    // The 2 s window supports unprivileged PSI triggers. Treat notifications
    // as hints to reclaim idle memory even if the stall was transient.
    psi.write_all(b"full 200000 2000000\0")?;
    std::thread::Builder::new()
        .name("memory-psi".into())
        .spawn(move || {
            let mut fds = [PollFd::new(&psi, PollFlags::PRI)];
            loop {
                match poll(&mut fds, None) {
                    Ok(_) if fds[0].revents().contains(PollFlags::PRI) => notify(),
                    Err(rustix::io::Errno::INTR) => continue,
                    _ => break,
                }
            }
        })
}

#[cfg(windows)]
pub fn watch_pressure(
    notify: impl Fn() + Send + Sync + 'static,
) -> io::Result<std::thread::JoinHandle<()>> {
    use std::{
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        thread,
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::{
            Memory::{CreateMemoryResourceNotification, LowMemoryResourceNotification},
            Threading::{INFINITE, WaitForSingleObject},
        },
    };
    // SAFETY: The successful call returns one newly owned notification handle.
    let event = unsafe {
        let raw = CreateMemoryResourceNotification(LowMemoryResourceNotification);
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(raw)
    };
    thread::Builder::new()
        .name("memory-pressure".into())
        .spawn(move || {
            // SAFETY: The monitor thread owns the handle throughout the wait.
            while unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
                notify();
                // The notification remains signalled while memory is low.
                thread::sleep(Duration::from_millis(500));
            }
        })
}
