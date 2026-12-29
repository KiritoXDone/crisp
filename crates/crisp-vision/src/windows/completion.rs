//! An agile IAsyncOperationCompletedHandler<OcrResult>. The operation can
//! retain the callback after timeout. It never borrows the image or receiver.
use super::runtime::{Com, check};
use crate::windows_abi::*;
use std::{
    io,
    ptr::null_mut,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    time::Duration,
};
use windows_sys::Win32::Foundation::{E_NOINTERFACE, E_POINTER};

#[repr(C)]
struct Completion {
    vtable: &'static Handler,
    refs: AtomicU32,
    signal: mpsc::SyncSender<()>,
}

static VTABLE: Handler = Handler {
    base: Unknown {
        query,
        add_ref,
        release,
    },
    invoke,
};

unsafe extern "system" fn query(this: Ptr, iid: *const Guid, result: *mut Ptr) -> Hr {
    if result.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM supplies a valid IID, a live callback and writable output.
    // The agile marker has only the same IUnknown prefix.
    unsafe {
        *result = null_mut();
        if !matches!(*iid, UNKNOWN | AGILE | Handler::IID) {
            return E_NOINTERFACE;
        }
        add_ref(this);
        *result = this;
    }
    0
}

unsafe extern "system" fn add_ref(this: Ptr) -> u32 {
    // SAFETY: The caller holds a live reference to this heap allocation.
    unsafe { &*this.cast::<Completion>() }
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn release(this: Ptr) -> u32 {
    // SAFETY: The caller is releasing one reference to this live callback.
    let remaining = unsafe { &*this.cast::<Completion>() }
        .refs
        .fetch_sub(1, Ordering::AcqRel)
        - 1;
    if remaining == 0 {
        // SAFETY: Only the final release reclaims the Box created by wait().
        drop(unsafe { Box::from_raw(this.cast::<Completion>()) });
    }
    remaining
}

unsafe extern "system" fn invoke(this: Ptr, _: Raw<Operation>, _: i32) -> Hr {
    // SAFETY: WinRT holds a reference throughout Invoke. A late signal to
    // a dropped receiver returns immediately without touching caller state.
    let completion = unsafe { &*this.cast::<Completion>() };
    let _ = completion.signal.try_send(());
    0
}

pub(super) fn wait(operation: &Com<Operation>) -> io::Result<Com<OcrResult>> {
    let (signal, receiver) = mpsc::sync_channel(1);
    let handler = Box::into_raw(Box::new(Completion {
        vtable: &VTABLE,
        refs: AtomicU32::new(1),
        signal,
    }));
    // SAFETY: The first field is the callback vtable. The setter retains its
    // own reference when needed, even when the operation is already complete.
    unsafe {
        let status = (operation.vt().put_completed)(operation.this(), handler.cast());
        release(handler.cast());
        check(status)?;
    }
    match receiver.recv_timeout(Duration::from_secs(30)) {
        Ok(()) => {
            // SAFETY: Completion was signaled. GetResults also propagates
            // errors and cancellation instead of synthesizing empty text.
            Com::out(|out| unsafe { (operation.vt().results)(operation.this(), out) })
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if let Ok(info) = operation.query::<AsyncInfo>() {
                // SAFETY: The live IAsyncInfo accepts a best-effort cancel.
                unsafe { (info.vt().cancel)(info.this()) };
            }
            Err(io::ErrorKind::TimedOut.into())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agile_callback_outlives_the_waiter_and_releases_once() {
        let (signal, receiver) = mpsc::sync_channel(1);
        let handler = Box::into_raw(Box::new(Completion {
            vtable: &VTABLE,
            refs: AtomicU32::new(1),
            signal,
        }))
        .cast();
        // SAFETY: The initial reference is live. Each successful QI gives
        // us another reference, balanced below before releasing the original.
        unsafe {
            let mut found = null_mut();
            for iid in [UNKNOWN, AGILE, Handler::IID] {
                assert_eq!(query(handler, &iid, &mut found), 0);
                assert_eq!(found, handler);
                assert_eq!(release(found), 1);
            }
            assert_eq!(query(handler, &AsyncInfo::IID, &mut found), E_NOINTERFACE);
            assert!(found.is_null());
            assert_eq!(invoke(handler, null_mut(), 1), 0);
            receiver.try_recv().unwrap();
            drop(receiver);
            assert_eq!(invoke(handler, null_mut(), 2), 0);
            assert_eq!(release(handler), 0);
        }
    }
}
