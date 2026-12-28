use crate::{FrontmostApp, Native, Platform};
use std::{
    io,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Threading::GetCurrentThreadId,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

pub(crate) struct MessageThread {
    id: u32,
    stopping: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MessageThread {
    fn start<G>(
        name: &str,
        install: impl FnOnce() -> io::Result<G> + Send + 'static,
        handle: impl Fn(&MSG) + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let worker = thread::Builder::new().name(name.into()).spawn(move || {
            let mut msg = MSG::default();
            // SAFETY: Create this thread's message queue before publishing its ID.
            let id = unsafe {
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                GetCurrentThreadId()
            };
            let _registration = match install() {
                Ok(guard) => guard,
                Err(error) => {
                    let _ = tx.send(Err(error));
                    return;
                }
            };
            if tx.send(Ok(id)).is_err() {
                return;
            }
            // SAFETY: GetMessage owns the writable record for the duration of
            // each call. WM_QUIT or a retrieval error tears down on this thread.
            while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0
                && !stop.load(Ordering::Acquire)
            {
                handle(&msg);
            }
        })?;
        match rx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("message thread exited")))
        {
            Ok(id) => Ok(Self {
                id,
                stopping,
                worker: Some(worker),
            }),
            Err(error) => {
                let _ = worker.join();
                Err(error)
            }
        }
    }
}

impl Drop for MessageThread {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            // Even if a full queue rejects WM_QUIT, the next message ends the loop.
            self.stopping.store(true, Ordering::Release);
            if !worker.is_finished() {
                // SAFETY: The startup handshake established this thread's queue.
                unsafe { PostThreadMessageW(self.id, WM_QUIT, 0, 0) };
            }
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

struct Hook(HWINEVENTHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: The installing thread owns the hook until this point.
        unsafe { UnhookWinEvent(self.0) };
    }
}

unsafe extern "system" fn activated(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: OUTOFCONTEXT callbacks run on the thread that installed the
    // hook. Dispatch outside the callback to avoid reentrancy into user code.
    unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP, 0, 0) };
}

pub(crate) fn foreground(
    notify: impl Fn(FrontmostApp) + Send + Sync + 'static,
) -> io::Result<MessageThread> {
    MessageThread::start(
        "foreground",
        || {
            // SAFETY: The static callback observes only foreground transitions.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    null_mut(),
                    Some(activated),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Hook(hook))
        },
        move |msg| {
            if msg.message == WM_APP {
                // Re-query instead of projecting a path for a stale notification.
                notify(
                    Native
                        .frontmost()
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| FrontmostApp {
                            pid: 0,
                            bundle_id_or_exe: String::new(),
                            title: String::new(),
                        }),
                );
            }
        },
    )
}
