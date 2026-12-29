//! WinRT ABI prefixes from the Windows SDK. Unused slots are pointer-sized.
//! Only the Windows bridge dereferences these pointers. Keeping the layouts
//! separate lets all targets check them without linking any Windows library.
#![forbid(unsafe_code)]
use crate::layout::Bounds;
use std::ffi::c_void;

pub type Ptr = *mut c_void;
pub type Raw<T> = *mut *const T;
pub type Out<T> = *mut Raw<T>;
pub type Hr = i32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct Guid(u32, u16, u16, [u8; 8]);

impl Guid {
    const fn new(n: u128) -> Self {
        Self(
            (n >> 96) as u32,
            (n >> 80) as u16,
            (n >> 64) as u16,
            (n as u64).to_be_bytes(),
        )
    }
}

pub trait Interface {
    const IID: Guid;
}

pub trait Factory: Interface {
    const CLASS: &'static str;
}

// unknwn.h, objidlbase.h, inspectable.h
pub const UNKNOWN: Guid = Guid::new(0x00000000_0000_0000_c000_000000000046);
pub const AGILE: Guid = Guid::new(0x94ea2b94_e9cc_49e0_c0ff_ee64ca8f5b90);

#[repr(C)]
pub struct Unknown {
    pub query: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> Hr,
    pub add_ref: unsafe extern "system" fn(Ptr) -> u32,
    pub release: unsafe extern "system" fn(Ptr) -> u32,
}

#[repr(C)]
struct Inspectable {
    base: Unknown,
    metadata: [usize; 3],
}

// windows.media.ocr.h
#[repr(C)]
pub struct EngineStatics {
    base: Inspectable,
    pub max_dimension: unsafe extern "system" fn(Ptr, *mut u32) -> Hr,
    available_languages: usize,
    is_supported: usize,
    pub for_language: unsafe extern "system" fn(Ptr, Raw<Language>, Out<Engine>) -> Hr,
    pub for_profile: unsafe extern "system" fn(Ptr, Out<Engine>) -> Hr,
}
impl Interface for EngineStatics {
    const IID: Guid = Guid::new(0x5bffa85a_3384_3540_9940_699120d428a8);
}
impl Factory for EngineStatics {
    const CLASS: &'static str = "Windows.Media.Ocr.OcrEngine";
}

#[repr(C)]
pub struct Engine {
    base: Inspectable,
    pub recognize: unsafe extern "system" fn(Ptr, Raw<Bitmap>, Out<Operation>) -> Hr,
}

#[repr(C)]
pub struct Operation {
    base: Inspectable,
    pub put_completed: unsafe extern "system" fn(Ptr, Raw<Handler>) -> Hr,
    get_completed: usize,
    pub results: unsafe extern "system" fn(Ptr, Out<OcrResult>) -> Hr,
}

#[repr(C)]
pub struct Handler {
    pub base: Unknown,
    pub invoke: unsafe extern "system" fn(Ptr, Raw<Operation>, i32) -> Hr,
}
impl Interface for Handler {
    const IID: Guid = Guid::new(0x989c1371_444a_5e7e_b197_9eaaf9d2829a);
}

// asyncinfo.h
#[repr(C)]
pub struct AsyncInfo {
    base: Inspectable,
    id_status_error: [usize; 3],
    pub cancel: unsafe extern "system" fn(Ptr) -> Hr,
}
impl Interface for AsyncInfo {
    const IID: Guid = Guid::new(0x00000036_0000_0000_c000_000000000046);
}

// windows.foundation.collections.h and its two specializations in windows.media.ocr.h
#[repr(C)]
pub struct VectorView<T> {
    base: Inspectable,
    pub get_at: unsafe extern "system" fn(Ptr, u32, Out<T>) -> Hr,
    pub size: unsafe extern "system" fn(Ptr, *mut u32) -> Hr,
}

#[repr(C)]
pub struct OcrResult {
    base: Inspectable,
    pub lines: unsafe extern "system" fn(Ptr, Out<VectorView<Line>>) -> Hr,
}

#[repr(C)]
pub struct Line {
    base: Inspectable,
    pub words: unsafe extern "system" fn(Ptr, Out<VectorView<Word>>) -> Hr,
}

#[repr(C)]
pub struct Word {
    base: Inspectable,
    pub bounds: unsafe extern "system" fn(Ptr, *mut Rect) -> Hr,
    pub text: unsafe extern "system" fn(Ptr, *mut Ptr) -> Hr,
}

#[repr(C)]
#[derive(Default)]
pub struct Rect(f32, f32, f32, f32);

impl Rect {
    pub fn normalized(self, width: u32, height: u32) -> Option<Bounds> {
        let (w, h) = (f64::from(width), f64::from(height));
        Bounds::normalized(
            f64::from(self.0) / w,
            f64::from(self.1) / h,
            f64::from(self.2) / w,
            f64::from(self.3) / h,
        )
    }
}

// windows.globalization.h
#[repr(C)]
pub struct Language(Inspectable);
#[repr(C)]
pub struct LanguageFactory {
    base: Inspectable,
    pub create: unsafe extern "system" fn(Ptr, Ptr, Out<Language>) -> Hr,
}
impl Interface for LanguageFactory {
    const IID: Guid = Guid::new(0x9b0252ac_0c27_44f8_b792_9793fb66c63e);
}
impl Factory for LanguageFactory {
    const CLASS: &'static str = "Windows.Globalization.Language";
}

// windows.storage.streams.h
#[repr(C)]
pub struct BufferFactory {
    base: Inspectable,
    pub create: unsafe extern "system" fn(Ptr, u32, Out<Buffer>) -> Hr,
}
impl Interface for BufferFactory {
    const IID: Guid = Guid::new(0x71af914d_c10f_484b_bc50_14bc623b3a27);
}
impl Factory for BufferFactory {
    const CLASS: &'static str = "Windows.Storage.Streams.Buffer";
}

#[repr(C)]
pub struct Buffer {
    base: Inspectable,
    capacity_length: [usize; 2],
    pub set_length: unsafe extern "system" fn(Ptr, u32) -> Hr,
}

// robuffer.h. IBufferByteAccess derives from IUnknown, not IInspectable.
#[repr(C)]
pub struct ByteAccess {
    base: Unknown,
    pub buffer: unsafe extern "system" fn(Ptr, *mut *mut u8) -> Hr,
}
impl Interface for ByteAccess {
    const IID: Guid = Guid::new(0x905a0fef_bc53_11df_8c49_001e4fc686da);
}

// windows.graphics.imaging.h
#[repr(C)]
pub struct Bitmap(Inspectable);
pub const BGRA8: i32 = 87;
#[repr(C)]
pub struct BitmapStatics {
    base: Inspectable,
    copy_convert_convert_with_alpha: [usize; 3],
    pub copy_from_buffer:
        unsafe extern "system" fn(Ptr, Raw<Buffer>, i32, i32, i32, Out<Bitmap>) -> Hr,
}
impl Interface for BitmapStatics {
    const IID: Guid = Guid::new(0xdf0385db_672f_4a9d_806e_c2442f343e86);
}
impl Factory for BitmapStatics {
    const CLASS: &'static str = "Windows.Graphics.Imaging.SoftwareBitmap";
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn sdk_guids_and_activation_names() {
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(align_of::<Guid>(), 4);
        let sdk = [
            (UNKNOWN, "00000000-0000-0000-c000-000000000046"),
            (AGILE, "94ea2b94-e9cc-49e0-c0ff-ee64ca8f5b90"),
            (Handler::IID, "989c1371-444a-5e7e-b197-9eaaf9d2829a"),
            (AsyncInfo::IID, "00000036-0000-0000-c000-000000000046"),
            (EngineStatics::IID, "5bffa85a-3384-3540-9940-699120d428a8"),
            (LanguageFactory::IID, "9b0252ac-0c27-44f8-b792-9793fb66c63e"),
            (BitmapStatics::IID, "df0385db-672f-4a9d-806e-c2442f343e86"),
            (BufferFactory::IID, "71af914d-c10f-484b-bc50-14bc623b3a27"),
            (ByteAccess::IID, "905a0fef-bc53-11df-8c49-001e4fc686da"),
        ];
        for (Guid(a, b, c, [d, e, f, g, h, i, j, k]), expected) in sdk {
            assert_eq!(
                format!(
                    "{a:08x}-{b:04x}-{c:04x}-{d:02x}{e:02x}-{f:02x}{g:02x}{h:02x}{i:02x}{j:02x}{k:02x}"
                ),
                expected
            );
        }
        assert_eq!(EngineStatics::CLASS, "Windows.Media.Ocr.OcrEngine");
        assert_eq!(LanguageFactory::CLASS, "Windows.Globalization.Language");
        assert_eq!(BufferFactory::CLASS, "Windows.Storage.Streams.Buffer");
        assert_eq!(
            BitmapStatics::CLASS,
            "Windows.Graphics.Imaging.SoftwareBitmap"
        );
    }

    #[test]
    fn sdk_vtable_slots() {
        macro_rules! slot {
            ($ty:ty, $field:ident, $slot:literal) => {
                assert_eq!(offset_of!($ty, $field), $slot * size_of::<usize>());
            };
        }
        assert_eq!(size_of::<Inspectable>(), 6 * size_of::<usize>());
        slot!(Unknown, query, 0);
        slot!(Unknown, add_ref, 1);
        slot!(Unknown, release, 2);
        slot!(EngineStatics, max_dimension, 6);
        slot!(EngineStatics, for_language, 9);
        slot!(EngineStatics, for_profile, 10);
        slot!(Engine, recognize, 6);
        slot!(LanguageFactory, create, 6);
        slot!(BufferFactory, create, 6);
        slot!(Buffer, set_length, 8);
        slot!(ByteAccess, buffer, 3);
        slot!(BitmapStatics, copy_from_buffer, 9);
        slot!(Operation, put_completed, 6);
        slot!(Operation, results, 8);
        slot!(Handler, invoke, 3);
        slot!(AsyncInfo, cancel, 9);
        slot!(OcrResult, lines, 6);
        slot!(Line, words, 6);
        slot!(VectorView<Word>, get_at, 6);
        slot!(VectorView<Line>, size, 7);
        slot!(Word, bounds, 6);
        slot!(Word, text, 7);
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(BGRA8, 87);
    }

    #[test]
    fn windows_word_boxes_use_original_pixel_dimensions_and_top_left_origin() {
        let b = Rect(25.5, 40.0, 10.0, 12.5).normalized(100, 200).unwrap();
        assert_eq!((b.x, b.y, b.w, b.h), (0.255, 0.2, 0.1, 0.0625));
        for r in [
            Rect(0., 0., 0., 1.),
            Rect(-1., 0., 1., 1.),
            Rect(10., 15., 1., 6.),
            Rect(f32::NAN, 0., 1., 2.),
        ] {
            assert!(r.normalized(20, 20).is_none());
        }
    }
}
