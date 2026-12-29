//! UI Automation lives entirely on the disposable MTA probe thread.
use super::{PointI32, RectI32, SizeU32, with_physical_pixels};
use std::{
    ffi::c_void,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        UI::WindowsAndMessaging::*,
    },
    core::GUID,
};

fn rect(r: RECT) -> Option<RectI32> {
    (r.right > r.left && r.bottom > r.top).then(|| RectI32 {
        origin: PointI32 {
            x: r.left,
            y: r.top,
        },
        size: SizeU32 {
            width: r.right.abs_diff(r.left),
            height: r.bottom.abs_diff(r.top),
        },
    })
}

fn window_rect(hwnd: HWND) -> Option<RectI32> {
    let mut r = RECT::default();
    // SAFETY: Both queries validate the HWND. The output RECT is live.
    (unsafe { IsWindowVisible(hwnd) != 0 && GetWindowRect(hwnd, &mut r) != 0 }).then(|| rect(r))?
}

struct Hit {
    window: HWND,
    point: PointI32,
    start: Instant,
    timeout: Duration,
}

unsafe extern "system" fn child(hwnd: HWND, arg: LPARAM) -> i32 {
    // SAFETY: The synchronous enumeration below passes an exclusive Hit.
    let hit = unsafe { &mut *(arg as *mut Hit) };
    if hit.start.elapsed() >= hit.timeout {
        return 0;
    }
    // SAFETY: Both window handles are opaque identifiers validated by Win32.
    if unsafe { IsChild(hit.window, hwnd) } != 0
        && window_rect(hwnd).is_some_and(|r| r.contains(hit.point))
    {
        hit.window = hwnd;
    }
    1
}

pub(crate) fn windows_at(point: PointI32, start: Instant, timeout: Duration) -> Vec<RectI32> {
    with_physical_pixels(|| {
        // SAFETY: Hit testing takes physical coordinates and returns a borrowed HWND.
        let window = unsafe {
            WindowFromPoint(POINT {
                x: point.x,
                y: point.y,
            })
        };
        let mut hit = Hit {
            window,
            point,
            start,
            timeout,
        };
        if !window.is_null() && start.elapsed() < timeout {
            // SAFETY: The callback borrows hit only until EnumChildWindows returns.
            unsafe { EnumChildWindows(window, Some(child), (&raw mut hit) as LPARAM) };
        }
        let mut result = Vec::new();
        for _ in 0..16 {
            if hit.window.is_null() {
                break;
            }
            if let Some(bounds) = window_rect(hit.window) {
                result.push(bounds);
            }
            // SAFETY: Walk only parents, never owner or sibling windows.
            unsafe {
                if GetWindowLongW(hit.window, GWL_STYLE) as u32 & WS_CHILD == 0 {
                    break;
                }
                hit.window = GetAncestor(hit.window, GA_PARENT);
            }
        }
        Ok(result)
    })
    .unwrap_or_default()
}

type Raw = *mut c_void;
type Out = *mut Raw;
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: Raw, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(class: &GUID, outer: Raw, context: u32, iid: &GUID, result: Out) -> i32;
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Balances one successful CoInitializeEx on this same thread.
        unsafe { CoUninitialize() }
    }
}

// UIAutomationClient.h. Reserved slots preserve the exact IUnknown-derived
// interface layout without importing the automation type library.
#[repr(C)]
struct Unknown {
    unused: [usize; 2],
    release: unsafe extern "system" fn(Raw) -> u32,
}
#[repr(C)]
struct Automation {
    base: Unknown,
    unused: [usize; 4],
    element_from_point: unsafe extern "system" fn(Raw, POINT, Out) -> i32,
    cache_and_walkers: [usize; 8],
    raw_view_walker: unsafe extern "system" fn(Raw, Out) -> i32,
}
#[repr(C)]
struct Walker {
    base: Unknown,
    parent: unsafe extern "system" fn(Raw, Raw, Out) -> i32,
}
#[repr(C)]
struct Element {
    base: Unknown,
    unused: [usize; 40],
    bounds: unsafe extern "system" fn(Raw, *mut RECT) -> i32,
}

struct Com<T>(*mut *const T);
impl<T> Com<T> {
    fn raw(&self) -> Raw {
        self.0.cast()
    }
    fn table(&self) -> &T {
        // SAFETY: The typed constructors below accept only successful, non-null COM results.
        unsafe { &**self.0 }
    }
    fn get(call: impl FnOnce(Out) -> i32) -> Option<Self> {
        let mut ptr = null_mut();
        (call(&mut ptr) >= 0 && !ptr.is_null()).then(|| Self(ptr.cast()))
    }
}
impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        // SAFETY: All three interfaces start with IUnknown and own one reference.
        unsafe { ((**self.0.cast::<*const Unknown>()).release)(self.raw()) };
    }
}

pub(crate) fn automation(point: PointI32, start: Instant, timeout: Duration) -> Vec<RectI32> {
    const CLASS: GUID = GUID::from_u128(0xff48dba4_60ef_4201_aa87_54103eef594e);
    const IID: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7aac482825ee);
    let mut result = Vec::new();
    // SAFETY: Initialize this worker as MTA before requesting IUIAutomation.
    if unsafe { CoInitializeEx(null_mut(), 0) } < 0 {
        return result;
    }
    let _apartment = Apartment;
    // SAFETY: CLSCTX_INPROC_SERVER, no aggregation, output types match the
    // requested IID and the SDK method signatures. All interfaces outlive
    // their synchronous calls and are released before the apartment.
    unsafe {
        let Some(api) =
            Com::<Automation>::get(|out| CoCreateInstance(&CLASS, null_mut(), 1, &IID, out))
        else {
            return result;
        };
        let pt = POINT {
            x: point.x,
            y: point.y,
        };
        let mut node =
            Com::<Element>::get(|out| (api.table().element_from_point)(api.raw(), pt, out));
        let walker = Com::<Walker>::get(|out| (api.table().raw_view_walker)(api.raw(), out));
        for _ in 0..16 {
            let Some(current) = node else { break };
            if start.elapsed() >= timeout {
                break;
            }
            let mut r = RECT::default();
            if (current.table().bounds)(current.raw(), &mut r) >= 0
                && let Some(bounds) = rect(r)
            {
                result.push(bounds);
            }
            let Some(walker) = &walker else { break };
            node = Com::get(|out| (walker.table().parent)(walker.raw(), current.raw(), out));
        }
    }
    result
}
