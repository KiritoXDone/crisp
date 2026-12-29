use crate::FrontmostApp;
use std::io;

#[cfg(target_os = "macos")]
use {
    block2::{Block, RcBlock},
    std::{
        ffi::{CStr, c_char, c_void},
        ptr::NonNull,
        sync::Arc,
    },
};

/// Drops the native subscription. macOS delivers notifications on the
/// workspace run loop. Windows and X11 use dedicated event threads.
#[must_use]
pub struct ForegroundWatcher {
    #[cfg(target_os = "macos")]
    token: NonNull<c_void>,
    #[cfg(target_os = "macos")]
    _notify: Arc<dyn Fn(FrontmostApp) + Send + Sync>,
    #[cfg(windows)]
    _thread: crate::windows::events::MessageThread,
    #[cfg(target_os = "linux")]
    _thread: crate::linux::events::EventThread,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn crisp_watch_foreground(
        notify: &Block<dyn Fn(u32, *const c_char, *const c_char)>,
    ) -> *mut c_void;
    fn crisp_unwatch_foreground(token: *mut c_void);
}

impl Drop for ForegroundWatcher {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        // SAFETY: Consume exactly the retained observer returned at registration.
        unsafe {
            crisp_unwatch_foreground(self.token.as_ptr())
        }
    }
}

/// Subscribe to application changes without observing keyboard input. Keep
/// callbacks short. An unknown application (empty identity) must clear paths.
pub fn watch_foreground(
    notify: impl Fn(FrontmostApp) + Send + Sync + 'static,
) -> io::Result<ForegroundWatcher> {
    #[cfg(target_os = "macos")]
    {
        let notify = Arc::new(notify);
        let weak = Arc::downgrade(&notify);
        let block = RcBlock::new(move |pid, identity, title| {
            if let Some(notify) = weak.upgrade() {
                // SAFETY: The workspace block supplies two non-null C strings
                // valid until the callback returns, including for unknown apps.
                let copy = |s| unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
                let app = FrontmostApp {
                    pid,
                    bundle_id_or_exe: copy(identity),
                    title: copy(title),
                };
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| notify(app)));
            }
        });
        // SAFETY: ARC copies this 'static, thread-safe block into the observer.
        let token = NonNull::new(unsafe { crisp_watch_foreground(&block) })
            .ok_or_else(|| io::Error::other("could not observe workspace activation"))?;
        Ok(ForegroundWatcher {
            token,
            _notify: notify,
        })
    }
    #[cfg(windows)]
    {
        Ok(ForegroundWatcher {
            _thread: crate::windows::events::foreground(notify)?,
        })
    }
    #[cfg(target_os = "linux")]
    {
        Ok(ForegroundWatcher {
            _thread: crate::linux::window::watch(notify)?,
        })
    }
}
