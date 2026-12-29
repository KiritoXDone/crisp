//! Apartment-local WinRT and COM ownership. No WinRT import libraries or
//! C++ projection are required on either MSVC or MinGW.
use crate::windows_abi::*;
use std::{
    io,
    ptr::{NonNull, null_mut},
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::{
            E_NOINTERFACE, FreeLibrary, HMODULE, REGDB_E_CLASSNOTREG, RPC_E_CHANGED_MODE,
        },
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::w,
};

pub(super) fn check(hr: Hr) -> io::Result<()> {
    if hr >= 0 {
        return Ok(());
    }
    let kind = match hr {
        E_NOINTERFACE | REGDB_E_CLASSNOTREG => io::ErrorKind::Unsupported,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::new(
        kind,
        format!("Windows OCR HRESULT 0x{hr:08x}"),
    ))
}

// Each pointer owns one reference. All interface pointers, including opaque
// Language and Bitmap inputs, have the same three-slot IUnknown prefix.
pub(super) struct Com<T>(NonNull<*const T>);

impl<T> Com<T> {
    pub fn out(call: impl FnOnce(Out<T>) -> Hr) -> io::Result<Self> {
        let mut raw = null_mut();
        check(call(&mut raw))?;
        // TryCreate* reports a missing language with S_OK and a null result.
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| io::ErrorKind::Unsupported.into())
    }

    pub fn raw(&self) -> Raw<T> {
        self.0.as_ptr()
    }
    pub fn this(&self) -> Ptr {
        self.raw().cast()
    }
    pub fn vt(&self) -> &T {
        // SAFETY: Typed successful out parameters own a live interface whose
        // first field points at the static vtable described by T.
        unsafe { &**self.raw() }
    }
    fn unknown(&self) -> &Unknown {
        // SAFETY: Only access the common IUnknown prefix, even for opaque T.
        unsafe { &**self.raw().cast::<*const Unknown>() }
    }
    pub fn query<U: Interface>(&self) -> io::Result<Com<U>> {
        // SAFETY: U::IID identifies the requested output vtable. The input
        // remains live through QueryInterface, which adds an owned reference.
        Com::<U>::out(|out| unsafe { (self.unknown().query)(self.this(), &U::IID, out.cast()) })
    }
}

impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        // SAFETY: Balance the single reference acquired by the out parameter.
        unsafe { (self.unknown().release)(self.this()) };
    }
}

struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: One successful LoadLibraryExW. All calls finish before drop.
        unsafe { FreeLibrary(self.0) };
    }
}

// HSTRING_HEADER in hstring.h is pointer-aligned and 24/20 bytes on Win64/32.
#[repr(C)]
struct Header(usize, [u8; 16]);

type Initialize = unsafe extern "system" fn(i32) -> Hr;
type Uninitialize = unsafe extern "system" fn();
type Activate = unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hr;
type CreateString = unsafe extern "system" fn(*const u16, u32, *mut Ptr) -> Hr;
type StringReference = unsafe extern "system" fn(*const u16, u32, *mut Header, *mut Ptr) -> Hr;
type DeleteString = unsafe extern "system" fn(Ptr) -> Hr;
type StringBuffer = unsafe extern "system" fn(Ptr, *mut u32) -> *const u16;

pub(super) struct Runtime {
    _module: Module,
    uninitialize: Uninitialize,
    activate: Activate,
    create: CreateString,
    reference: StringReference,
    delete: DeleteString,
    buffer: StringBuffer,
}

impl Runtime {
    fn initialize() -> io::Result<Option<Self>> {
        // SAFETY: Fixed NUL-terminated system DLL name. Do not search the
        // working directory, PATH, or an external pack directory.
        let module =
            unsafe { LoadLibraryExW(w!("combase.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let module = Module(module);
        macro_rules! resolve {
            ($name:literal, $ty:ty) => {{
                // SAFETY: The export names and system ABI signatures below
                // match roapi.h and winstring.h. Runtime retains the module.
                unsafe {
                    let f = GetProcAddress(module.0, concat!($name, "\0").as_ptr())
                        .ok_or(io::ErrorKind::Unsupported)?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(f)
                }
            }};
        }
        let initialize = resolve!("RoInitialize", Initialize);
        let uninitialize = resolve!("RoUninitialize", Uninitialize);
        let activate = resolve!("RoGetActivationFactory", Activate);
        let create = resolve!("WindowsCreateString", CreateString);
        let reference = resolve!("WindowsCreateStringReference", StringReference);
        let delete = resolve!("WindowsDeleteString", DeleteString);
        let buffer = resolve!("WindowsGetStringRawBuffer", StringBuffer);
        // SAFETY: Initialize this thread for RO_INIT_MULTITHREADED.
        let hr = unsafe { initialize(1) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(None);
        }
        check(hr)?;
        Ok(Some(Self {
            _module: module,
            uninitialize,
            activate,
            create,
            reference,
            delete,
            buffer,
        }))
    }

    pub fn factory<T: Factory>(&self) -> io::Result<Com<T>> {
        let class: Vec<_> = T::CLASS.encode_utf16().chain([0]).collect();
        let mut header = Header(0, [0; 16]);
        let mut name = null_mut();
        // SAFETY: Both the terminated class name and aligned HSTRING_HEADER
        // stay in place until RoGetActivationFactory returns. Reference strings
        // are borrowed and must not outlive their backing storage.
        unsafe {
            check((self.reference)(
                class.as_ptr(),
                (class.len() - 1) as u32,
                &mut header,
                &mut name,
            ))?;
            Com::<T>::out(|out| (self.activate)(name, &T::IID, out.cast()))
                .map_err(|_| io::ErrorKind::Unsupported.into())
        }
    }

    pub fn language(&self, factory: &Com<LanguageFactory>, tag: &str) -> io::Result<Com<Language>> {
        let units: Vec<_> = tag.encode_utf16().collect();
        let mut name = HString(self, null_mut());
        // SAFETY: The bounded UTF-16 input is copied. The owned HSTRING lives
        // through CreateLanguage and both output locations are writable.
        unsafe {
            check((self.create)(
                units.as_ptr(),
                units.len() as u32,
                &mut name.1,
            ))?;
            Com::out(|out| (factory.vt().create)(factory.this(), name.1, out))
        }
    }

    pub fn text(&self, word: &Com<Word>) -> io::Result<String> {
        let mut string = HString(self, null_mut());
        let mut len = 0;
        // SAFETY: get_Text returns an owned HSTRING. Its raw UTF-16 slice
        // remains valid until the guard drops, including on decoding errors.
        unsafe {
            check((word.vt().text)(word.this(), &mut string.1))?;
            let data = (self.buffer)(string.1, &mut len);
            if data.is_null() || len == 0 || len > 1 << 20 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            String::from_utf16(std::slice::from_raw_parts(data, len as usize))
                .map_err(|_| io::ErrorKind::InvalidData.into())
        }
    }
}

struct HString<'a>(&'a Runtime, Ptr);
impl Drop for HString<'_> {
    fn drop(&mut self) {
        // SAFETY: WindowsDeleteString accepts null or a single owned HSTRING.
        unsafe { (self.0.delete)(self.1) };
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: Exactly one successful RoInitialize (S_OK or S_FALSE)
        // on this thread, with no outstanding local COM objects.
        unsafe { (self.uninitialize)() };
    }
}

pub(super) fn with_runtime<T: Send>(
    task: impl FnOnce(&Runtime) -> io::Result<T> + Send,
) -> io::Result<T> {
    if let Some(runtime) = Runtime::initialize()? {
        return task(&runtime);
    }
    // RPC_E_CHANGED_MODE: leave the caller's apartment untouched. No COM
    // pointers cross threads, and the borrowed image outlives the scoped job.
    thread::scope(|scope| {
        thread::Builder::new()
            .spawn_scoped(scope, move || {
                let runtime = Runtime::initialize()?.ok_or(io::ErrorKind::Unsupported)?;
                task(&runtime)
            })?
            .join()
            .map_err(|_| io::Error::other("Windows OCR thread failed"))?
    })
}
