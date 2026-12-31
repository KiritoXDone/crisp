//! UI Automation lives entirely on the disposable MTA probe thread.
use super::{PointI32, RectI32, SizeU32, window, with_physical_pixels};
use std::{
    ffi::c_void,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        UI::{Accessibility::CUIAutomation, WindowsAndMessaging::*},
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
    root: HWND,
    pid: u32,
    bounds: RectI32,
    point: PointI32,
    start: Instant,
    timeout: Duration,
}

impl Hit {
    fn current(&self) -> bool {
        window::owner(self.root) == Some(self.pid) && window::frame(self.root) == Some(self.bounds)
    }

    fn accepts(&self, bounds: RectI32) -> bool {
        bounds.contains(self.point) && self.bounds.intersection(bounds) == Some(bounds)
    }
}

struct Children<'a> {
    hit: &'a Hit,
    parent: HWND,
    remaining: usize,
    path: Vec<RectI32>,
}

unsafe extern "system" fn child(hwnd: HWND, arg: LPARAM) -> i32 {
    // SAFETY: The synchronous enumeration below passes an exclusive Children.
    let state = unsafe { &mut *(arg as *mut Children<'_>) };
    let hit = state.hit;
    if hit.start.elapsed() >= hit.timeout || state.remaining == 0 || state.path.len() >= 16 {
        return 0;
    }
    state.remaining -= 1;
    // SAFETY: Win32 validates the opaque window handles.
    if unsafe { IsChild(state.parent, hwnd) } != 0
        && window::owner(hwnd) == Some(hit.pid)
        && let Some(bounds) = window_rect(hwnd)
        && hit.accepts(bounds)
    {
        state.parent = hwnd;
        state.path.push(bounds);
    }
    1
}

pub(crate) fn elements(
    point: PointI32,
    start: Instant,
    timeout: Duration,
    target: Option<(u64, RectI32)>,
    send: &std::sync::mpsc::SyncSender<Vec<RectI32>>,
) -> Vec<RectI32> {
    with_physical_pixels(|| {
        // SAFETY: Only the legacy point probe needs a global lookup. Window
        // handles are borrowed and validated before querying any provider.
        let root = unsafe {
            if let Some((id, _)) = target {
                let Ok(handle) = usize::try_from(id) else {
                    return Ok(Vec::new());
                };
                handle as HWND
            } else {
                GetAncestor(
                    WindowFromPoint(POINT {
                        x: point.x,
                        y: point.y,
                    }),
                    GA_ROOT,
                )
            }
        };
        // SAFETY: GetAncestor validates the supplied handle.
        if root.is_null() || unsafe { GetAncestor(root, GA_ROOT) } != root {
            return Ok(Vec::new());
        }
        let Some(pid) = window::owner(root) else {
            return Ok(Vec::new());
        };
        let Some(bounds) = window::frame(root) else {
            return Ok(Vec::new());
        };
        if pid == std::process::id()
            || !bounds.contains(point)
            || target.is_some_and(|(_, frozen)| frozen != bounds)
        {
            return Ok(Vec::new());
        }
        let hit = Hit {
            root,
            pid,
            bounds,
            point,
            start,
            timeout,
        };
        let mut children = Children {
            hit: &hit,
            parent: root,
            remaining: 512,
            path: Vec::new(),
        };
        // SAFETY: The callback borrows children only until EnumChildWindows returns.
        unsafe { EnumChildWindows(root, Some(child), (&raw mut children) as LPARAM) };
        if !hit.current() || start.elapsed() >= timeout {
            return Ok(Vec::new());
        }
        let mut result = children.path;
        if !result.is_empty() {
            let _ = send.send(result.clone());
        }
        result.extend(automation(&hit));
        Ok(if hit.current() { result } else { Vec::new() })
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
    unused: [usize; 3],
    element_from_handle: unsafe extern "system" fn(Raw, HWND, Out) -> i32,
    cache_and_walkers: [usize; 9],
    raw_view_walker: unsafe extern "system" fn(Raw, Out) -> i32,
}
#[repr(C)]
struct Walker {
    base: Unknown,
    parent: usize,
    first_child: unsafe extern "system" fn(Raw, Raw, Out) -> i32,
    last_child: usize,
    next_sibling: unsafe extern "system" fn(Raw, Raw, Out) -> i32,
}
#[repr(C)]
struct Element {
    base: Unknown,
    unused: [usize; 17],
    process_id: unsafe extern "system" fn(Raw, *mut i32) -> i32,
    properties: [usize; 17],
    offscreen: unsafe extern "system" fn(Raw, *mut i32) -> i32,
    more_properties: [usize; 4],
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

const IID_AUTOMATION: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);

fn automation(hit: &Hit) -> Vec<RectI32> {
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
        let Some(api) = Com::<Automation>::get(|out| {
            CoCreateInstance(&CUIAutomation, null_mut(), 1, &IID_AUTOMATION, out)
        }) else {
            return result;
        };
        if hit.start.elapsed() >= hit.timeout {
            return result;
        }
        let Some(mut parent) =
            Com::<Element>::get(|out| (api.table().element_from_handle)(api.raw(), hit.root, out))
        else {
            return result;
        };
        if hit.start.elapsed() >= hit.timeout {
            return result;
        }
        let Some(walker) = Com::<Walker>::get(|out| (api.table().raw_view_walker)(api.raw(), out))
        else {
            return result;
        };
        let mut pid = 0;
        if hit.start.elapsed() >= hit.timeout
            || (parent.table().process_id)(parent.raw(), &mut pid) < 0
            || pid as u32 != hit.pid
        {
            return result;
        }
        // Follow only one containing branch, bounding sibling scans as well
        // as depth. UIA calls may still hang, hence the outer worker deadline.
        let mut remaining = 96;
        for _ in 0..16 {
            if hit.start.elapsed() >= hit.timeout || remaining == 0 {
                break;
            }
            let mut node = Com::<Element>::get(|out| {
                (walker.table().first_child)(walker.raw(), parent.raw(), out)
            });
            loop {
                let Some(current) = node else { return result };
                if hit.start.elapsed() >= hit.timeout || remaining == 0 {
                    return result;
                }
                remaining -= 1;
                let mut r = RECT::default();
                let mut offscreen = 0;
                if (current.table().bounds)(current.raw(), &mut r) >= 0
                    && let Some(bounds) = rect(r)
                    && hit.accepts(bounds)
                    && hit.start.elapsed() < hit.timeout
                    && (current.table().process_id)(current.raw(), &mut pid) >= 0
                    && pid as u32 == hit.pid
                    && hit.start.elapsed() < hit.timeout
                    && (current.table().offscreen)(current.raw(), &mut offscreen) >= 0
                    && offscreen == 0
                {
                    result.push(bounds);
                    parent = current;
                    break;
                }
                if hit.start.elapsed() >= hit.timeout || remaining == 0 {
                    return result;
                }
                node =
                    Com::get(|out| (walker.table().next_sibling)(walker.raw(), current.raw(), out));
            }
        }
    }
    result
}

#[test]
fn automation_iid_and_raw_walker_match_the_system_interfaces() {
    // SAFETY: A fresh MTA owns the interfaces and releases both before
    // uninitializing COM. No window is created and no control is queried.
    unsafe {
        assert!(CoInitializeEx(null_mut(), 0) >= 0);
        let _apartment = Apartment;
        let api = Com::<Automation>::get(|out| {
            CoCreateInstance(&CUIAutomation, null_mut(), 1, &IID_AUTOMATION, out)
        })
        .expect("IUIAutomation");
        let _walker = Com::<Walker>::get(|out| (api.table().raw_view_walker)(api.raw(), out))
            .expect("RawViewWalker");
    }
}
