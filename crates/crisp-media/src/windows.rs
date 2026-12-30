//! Synchronous Media Foundation sink writer. Load MF only in the worker,
//! including on Windows N installations where the media pack may be absent.
use std::{
    ffi::{CStr, c_void},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{self, NonNull},
};

use crisp_core::SizeU32;

use crate::{AudioFormat, AudioSamples, Error, HardwareVideoEncoder, Result};

type Raw = *mut c_void;
type Out = *mut Raw;
type Hr = i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid(u32, u16, u16, [u8; 8]);

const fn guid(value: u128) -> Guid {
    Guid(
        (value >> 96) as u32,
        (value >> 80) as u16,
        (value >> 64) as u16,
        (value as u64).to_be_bytes(),
    )
}

// GUIDs from mfapi.h, mfreadwrite.h and mftransform.h. No mfuuid import.
const VIDEO: Guid = guid(0x73646976_0000_0010_8000_00aa00389b71);
const H264: Guid = guid(0x34363248_0000_0010_8000_00aa00389b71);
const HEVC: Guid = guid(0x43564548_0000_0010_8000_00aa00389b71);
const RGB32: Guid = guid(0x00000016_0000_0010_8000_00aa00389b71);
const MAJOR_TYPE: Guid = guid(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const SUBTYPE: Guid = guid(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const FRAME_SIZE: Guid = guid(0x1652c33d_d6b2_4012_b834_72030849a37d);
const FRAME_RATE: Guid = guid(0xc459a2e8_3d2c_4e44_b132_fee5156c7bb0);
const INTERLACE_MODE: Guid = guid(0xe2724bb8_e676_4806_b4b2_a8d6efb44ccd);
const PIXEL_ASPECT_RATIO: Guid = guid(0xc6376a1e_8d0a_4027_be45_6d9a0ad39bb6);
const AVG_BITRATE: Guid = guid(0x20332624_fb0d_4d9e_bd0d_cbf6786c102e);
const DEFAULT_STRIDE: Guid = guid(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);
const MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS: Guid = guid(0xa634a91c_822b_41b9_a494_4de4643612b0);
const VIDEO_ENCODER: Guid = guid(0xf79eac7d_e545_4387_bdee_d647d7bde42a);
const HARDWARE_URL: Guid = guid(0x2fb866ac_b078_4942_ab6c_003d05cda674);
const SINK_WRITER_EX: Guid = guid(0x588d72ab_5bc1_496a_8714_b70617141b25);
const AUDIO_ENCODER: Guid = guid(0x91c64bd0_f91e_4d8c_9276_db248279d975);
const AUDIO: Guid = guid(0x73647561_0000_0010_8000_00aa00389b71);
const PCM: Guid = guid(0x00000001_0000_0010_8000_00aa00389b71);
const AAC: Guid = guid(0x00001610_0000_0010_8000_00aa00389b71);
const AUDIO_BYTES_PER_SECOND: Guid = guid(0x1aab75c8_cfef_451c_ab95_ac034b8e1731);
const AUDIO_BITS_PER_SAMPLE: Guid = guid(0xf2deb57f_40fa_4764_aa33_ed4f2d1ff669);
const AUDIO_BLOCK_ALIGNMENT: Guid = guid(0x322de230_9eeb_43bd_ab7a_ff412251541d);
const AUDIO_CHANNELS: Guid = guid(0x37e48bf5_645e_4c5b_89de_ada9e29b696a);
const AUDIO_SAMPLE_RATE: Guid = guid(0x5faeeae7_0290_4c31_9e8a_c534f68d9dba);

fn subtype(codec: HardwareVideoEncoder) -> Guid {
    match codec {
        HardwareVideoEncoder::H264 => H264,
        HardwareVideoEncoder::Hevc => HEVC,
    }
}

fn check(hr: Hr) -> Result<()> {
    if hr < 0 {
        return Err(Error::Video(format!("Media Foundation HRESULT {hr:#010x}")));
    }
    Ok(())
}

// SAFETY: These declarations match the Kernel32 library loader ABI.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, length: u32) -> u32;
    fn LoadLibraryW(name: *const u16) -> Raw;
    fn GetProcAddress(module: Raw, name: *const u8) -> Raw;
    fn FreeLibrary(module: Raw) -> i32;
}

// SAFETY: These declarations match the Ole32 COM initialization and allocator ABI.
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: Raw, flags: u32) -> Hr;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: Raw);
}

struct Library(NonNull<c_void>);

impl Library {
    fn load(name: &str) -> Result<Self> {
        let mut path = [0u16; 260];
        // SAFETY: The array is writable for the supplied character count.
        let len = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
        if len == 0 || len >= path.len() {
            return Err(Error::Unsupported);
        }
        // Always load by absolute path, never search the current directory.
        let name: Vec<u16> = path[..len]
            .iter()
            .copied()
            .chain("\\".encode_utf16())
            .chain(name.encode_utf16())
            .chain([0])
            .collect();
        // SAFETY: The NUL-terminated path lives through LoadLibraryW.
        let module = unsafe { LoadLibraryW(name.as_ptr()) };
        Ok(Self(NonNull::new(module).ok_or(Error::Unsupported)?))
    }

    fn symbol(&self, name: &CStr) -> Result<Raw> {
        // SAFETY: The module is loaded and the export name is NUL-terminated.
        let address = unsafe { GetProcAddress(self.0.as_ptr(), name.as_ptr().cast()) };
        NonNull::new(address)
            .map(NonNull::as_ptr)
            .ok_or(Error::Unsupported)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: One successful load, all dependent objects released.
        unsafe {
            FreeLibrary(self.0.as_ptr());
        }
    }
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: Null reserved argument, COINIT_MULTITHREADED on this thread.
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), 0) };
        if hr == 0x80010106u32 as i32 {
            // RPC_E_CHANGED_MODE, already initialized as STA
            return Ok(Self(false));
        }
        check(hr)?;
        Ok(Self(true))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: The non-Send session balances S_OK and S_FALSE on this thread.
            unsafe { CoUninitialize() }
        }
    }
}

// SDK vtable prefixes. Unused slots still occupy one pointer each. All MF
// interfaces inherit IUnknown, IMFMediaType and IMFSample extend IMFAttributes.
#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(Raw, *const Guid, Out) -> Hr,
    add_ref: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
}

#[repr(C)]
struct Attributes {
    base: Unknown,
    get_item_to_guid: [usize; 8],
    string_len: unsafe extern "system" fn(Raw, *const Guid, *mut u32) -> Hr,
    get_string_to_delete_all: [usize; 9],
    set_u32: unsafe extern "system" fn(Raw, *const Guid, u32) -> Hr,
    set_u64: unsafe extern "system" fn(Raw, *const Guid, u64) -> Hr,
    set_double: usize,
    set_guid: unsafe extern "system" fn(Raw, *const Guid, *const Guid) -> Hr,
    set_string_to_copy_all: [usize; 8],
}

#[repr(C)]
struct Sample {
    base: Attributes,
    flags_and_get_time: [usize; 3],
    set_time: unsafe extern "system" fn(Raw, i64) -> Hr,
    get_duration: usize,
    set_duration: unsafe extern "system" fn(Raw, i64) -> Hr,
    get_buffers: [usize; 3],
    add_buffer: unsafe extern "system" fn(Raw, Raw) -> Hr,
}

#[repr(C)]
struct Buffer {
    base: Unknown,
    lock: unsafe extern "system" fn(Raw, *mut *mut u8, *mut u32, *mut u32) -> Hr,
    unlock: unsafe extern "system" fn(Raw) -> Hr,
    get_length: usize,
    set_length: unsafe extern "system" fn(Raw, u32) -> Hr,
}

#[repr(C)]
struct Sink {
    base: Unknown,
    add_stream: unsafe extern "system" fn(Raw, Raw, *mut u32) -> Hr,
    set_input: unsafe extern "system" fn(Raw, u32, Raw, Raw) -> Hr,
    begin: unsafe extern "system" fn(Raw) -> Hr,
    write: unsafe extern "system" fn(Raw, u32, Raw) -> Hr,
    tick_to_flush: [usize; 4],
    finalize: unsafe extern "system" fn(Raw) -> Hr,
    service_and_stats: [usize; 2],
}

#[repr(C)]
struct SinkEx {
    base: Sink,
    transform: unsafe extern "system" fn(Raw, u32, u32, *mut Guid, Out) -> Hr,
}

#[repr(C)]
struct Transform {
    base: Unknown,
    stream_info: [usize; 5],
    attributes: unsafe extern "system" fn(Raw, Out) -> Hr,
}

const _: () = {
    assert!(size_of::<Guid>() == 16);
    // Keep inherited and skipped slots aligned with the SDK on both ABIs.
    const SLOT: usize = size_of::<Raw>();
    assert!(std::mem::offset_of!(Attributes, string_len) == 11 * SLOT);
    assert!(std::mem::offset_of!(Attributes, set_u32) == 21 * SLOT);
    assert!(std::mem::offset_of!(Attributes, set_guid) == 24 * SLOT);
    assert!(std::mem::offset_of!(Sample, set_time) == 36 * SLOT);
    assert!(std::mem::offset_of!(Sample, add_buffer) == 42 * SLOT);
    assert!(std::mem::offset_of!(Sink, finalize) == 11 * SLOT);
    assert!(std::mem::offset_of!(SinkEx, transform) == 14 * SLOT);
    assert!(std::mem::offset_of!(Transform, attributes) == 8 * SLOT);
};

struct Com<V>(NonNull<*const V>);

impl<V> Com<V> {
    // The caller must return an owned interface with a vtable prefix V.
    unsafe fn create(call: impl FnOnce(Out) -> Hr) -> Result<Self> {
        let mut raw = ptr::null_mut();
        check(call(&mut raw))?;
        Ok(Self(NonNull::new(raw.cast()).ok_or(Error::Unsupported)?))
    }

    fn raw(&self) -> Raw {
        self.0.as_ptr().cast()
    }

    fn table(&self) -> &V {
        // SAFETY: create requires a live COM reference of this interface type.
        unsafe { &**self.0.as_ptr() }
    }
}

impl<V> Drop for Com<V> {
    fn drop(&mut self) {
        // SAFETY: Every acquired interface owns one IUnknown reference.
        unsafe { release(self.raw()) }
    }
}

unsafe fn release(object: Raw) {
    // SAFETY: The caller passes a live COM interface with an IUnknown prefix.
    unsafe {
        ((**object.cast::<*const Unknown>()).release)(object);
    }
}

#[repr(C)]
struct RegisterType {
    major: Guid,
    subtype: Guid,
}

type Startup = unsafe extern "system" fn(u32, u32) -> Hr;
type Shutdown = unsafe extern "system" fn() -> Hr;
type EnumTransforms = unsafe extern "system" fn(
    Guid,
    u32,
    *const RegisterType,
    *const RegisterType,
    *mut Out,
    *mut u32,
) -> Hr;
type CreateAttributes = unsafe extern "system" fn(Out, u32) -> Hr;
type Create = unsafe extern "system" fn(Out) -> Hr;
type CreateBuffer = unsafe extern "system" fn(u32, Out) -> Hr;
type CreateSink = unsafe extern "system" fn(*const u16, Raw, Raw, Out) -> Hr;

struct Mf {
    shutdown: Shutdown,
    enumerate: EnumTransforms,
    attributes: CreateAttributes,
    media_type: Create,
    buffer: CreateBuffer,
    sample: Create,
    sink: CreateSink,
    _readwrite: Library,
    _platform: Library,
    _apartment: Apartment,
}

impl Mf {
    fn start() -> Result<Self> {
        let apartment = Apartment::enter()?;
        let platform = Library::load("mfplat.dll")?;
        let readwrite = Library::load("mfreadwrite.dll")?;
        // SAFETY: Each export uses its Windows SDK system ABI signature.
        // Resolve all symbols before startup and hold both DLLs until shutdown.
        unsafe {
            let startup = std::mem::transmute::<Raw, Startup>(platform.symbol(c"MFStartup")?);
            let shutdown = std::mem::transmute::<Raw, Shutdown>(platform.symbol(c"MFShutdown")?);
            let enumerate =
                std::mem::transmute::<Raw, EnumTransforms>(platform.symbol(c"MFTEnumEx")?);
            let attributes = std::mem::transmute::<Raw, CreateAttributes>(
                platform.symbol(c"MFCreateAttributes")?,
            );
            let media_type =
                std::mem::transmute::<Raw, Create>(platform.symbol(c"MFCreateMediaType")?);
            let buffer =
                std::mem::transmute::<Raw, CreateBuffer>(platform.symbol(c"MFCreateMemoryBuffer")?);
            let sample = std::mem::transmute::<Raw, Create>(platform.symbol(c"MFCreateSample")?);
            let sink = std::mem::transmute::<Raw, CreateSink>(
                readwrite.symbol(c"MFCreateSinkWriterFromURL")?,
            );
            check(startup(0x0002_0070, 0))?; // MF_VERSION, MFSTARTUP_FULL
            Ok(Self {
                shutdown,
                enumerate,
                attributes,
                media_type,
                buffer,
                sample,
                sink,
                _readwrite: readwrite,
                _platform: platform,
                _apartment: apartment,
            })
        }
    }

    fn has_encoder(
        &self,
        category: Guid,
        flags: u32,
        input: Option<RegisterType>,
        output: RegisterType,
    ) -> bool {
        let mut list = ptr::null_mut();
        let mut count = 0;
        // SAFETY: MFTEnumEx returns a CoTaskMem array of count owned IMFActivate
        // pointers. Release every entry before freeing the array, even on a match.
        unsafe {
            let hr = (self.enumerate)(
                category,
                flags,
                input.as_ref().map_or(ptr::null(), ptr::from_ref),
                &output,
                &mut list,
                &mut count,
            );
            if hr < 0 || list.is_null() {
                return false;
            }
            for i in 0..count as usize {
                release(*list.add(i));
            }
            CoTaskMemFree(list.cast());
        }
        count > 0
    }
}

impl Drop for Mf {
    fn drop(&mut self) {
        // SAFETY: All COM objects have been released and MFStartup succeeded.
        unsafe {
            (self.shutdown)();
        }
    }
}

fn frame_bytes(size: SizeU32) -> Option<u32> {
    let row = size.width.checked_mul(4)?;
    let bytes = row.checked_mul(size.height)?;
    (row <= i32::MAX as u32 && bytes as u64 <= isize::MAX as u64).then_some(bytes)
}

pub(super) fn supported(codec: HardwareVideoEncoder, size: SizeU32) -> bool {
    const HARDWARE: u32 = 4;
    frame_bytes(size).is_some()
        && Mf::start().is_ok_and(|mf| {
            mf.has_encoder(
                VIDEO_ENCODER,
                HARDWARE,
                None,
                RegisterType {
                    major: VIDEO,
                    subtype: subtype(codec),
                },
            )
        })
}

pub(super) fn audio_supported() -> bool {
    // The Windows AAC encoder is normally a synchronous software MFT.
    const SYNC_ASYNC_HARDWARE_SORTED: u32 = 1 | 2 | 4 | 64;
    Mf::start().is_ok_and(|mf| {
        mf.has_encoder(
            AUDIO_ENCODER,
            SYNC_ASYNC_HARDWARE_SORTED,
            Some(RegisterType {
                major: AUDIO,
                subtype: PCM,
            }),
            RegisterType {
                major: AUDIO,
                subtype: AAC,
            },
        )
    })
}

impl Mf {
    fn audio_type(&self, format: AudioFormat, subtype: Guid) -> Result<Com<Attributes>> {
        if !matches!(format.sample_rate, 44_100 | 48_000) || !matches!(format.channels, 1 | 2) {
            return Err(Error::Unsupported);
        }
        let channels = u32::from(format.channels);
        // SAFETY: IMFMediaType has the IMFAttributes prefix. All data passed
        // into the setters is copied before the calls return.
        unsafe {
            let media = Com::<Attributes>::create(|out| (self.media_type)(out))?;
            let raw = media.raw();
            let table = media.table();
            check((table.set_guid)(raw, &MAJOR_TYPE, &AUDIO))?;
            check((table.set_guid)(raw, &SUBTYPE, &subtype))?;
            check((table.set_u32)(raw, &AUDIO_BITS_PER_SAMPLE, 16))?;
            check((table.set_u32)(raw, &AUDIO_SAMPLE_RATE, format.sample_rate))?;
            check((table.set_u32)(raw, &AUDIO_CHANNELS, channels))?;
            let rate = if subtype == PCM {
                check((table.set_u32)(raw, &AUDIO_BLOCK_ALIGNMENT, channels * 2))?;
                format.sample_rate * channels * 2
            } else {
                16_000 // AAC-LC, 128 kbit/s. MP4 uses raw AAC access units.
            };
            check((table.set_u32)(raw, &AUDIO_BYTES_PER_SECOND, rate))?;
            Ok(media)
        }
    }

    fn video_type(&self, size: SizeU32, format: Guid) -> Result<Com<Attributes>> {
        let pair = |a: u32, b: u32| (u64::from(a) << 32) | u64::from(b);
        // SAFETY: IMFMediaType starts with IMFAttributes. The local GUIDs and
        // packed MF ratios live through their respective synchronous setters.
        unsafe {
            let media = Com::<Attributes>::create(|out| (self.media_type)(out))?;
            let table = media.table();
            let raw = media.raw();
            check((table.set_guid)(raw, &MAJOR_TYPE, &VIDEO))?;
            check((table.set_guid)(raw, &SUBTYPE, &format))?;
            check((table.set_u64)(
                raw,
                &FRAME_SIZE,
                pair(size.width, size.height),
            ))?;
            // Nominal rate only. Per-sample timestamps retain variable timing.
            check((table.set_u64)(raw, &FRAME_RATE, pair(30, 1)))?;
            check((table.set_u64)(raw, &PIXEL_ASPECT_RATIO, pair(1, 1)))?;
            check((table.set_u32)(raw, &INTERLACE_MODE, 2))?; // Progressive
            if format == RGB32 {
                // MFVideoFormat_RGB32 is B,G,R,X in memory. A positive
                // MF_MT_DEFAULT_STRIDE explicitly requests top-down rows.
                check((table.set_u32)(raw, &DEFAULT_STRIDE, size.width * 4))?;
            } else {
                let bits = frame_bytes(size)
                    .ok_or(Error::Geometry)?
                    .clamp(1_000_000, 80_000_000);
                check((table.set_u32)(raw, &AVG_BITRATE, bits))?;
            }
            Ok(media)
        }
    }

    fn writer(
        &self,
        path: &Path,
        size: SizeU32,
        codec: HardwareVideoEncoder,
        audio: Option<AudioFormat>,
    ) -> Result<(Com<Sink>, u32, Option<AudioStream>)> {
        let mut url: Vec<_> = path.as_os_str().encode_wide().collect();
        if url.contains(&0) {
            return Err(Error::Video("invalid MP4 path".into()));
        }
        url.push(0);
        let input = self.video_type(size, RGB32)?;
        let output = self.video_type(size, subtype(codec))?;
        // SAFETY: URL and all inputs are retained through configuration.
        // The factories transfer IMFAttributes and IMFSinkWriter references.
        unsafe {
            let attrs = Com::<Attributes>::create(|out| (self.attributes)(out, 1))?;
            check((attrs.table().set_u32)(
                attrs.raw(),
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                1,
            ))?;
            let writer = Com::<Sink>::create(|out| {
                (self.sink)(url.as_ptr(), ptr::null_mut(), attrs.raw(), out)
            })?;
            let index = writer.add_track(input, output)?;
            let audio = if let Some(format) = audio {
                let input = self.audio_type(format, PCM)?;
                let output = self.audio_type(format, AAC)?;
                Some(AudioStream {
                    index: writer.add_track(input, output)?,
                    format,
                })
            } else {
                None
            };
            writer.require_hardware(index)?;
            check((writer.table().begin)(writer.raw()))?;
            Ok((writer, index, audio))
        }
    }

    fn video_sample(
        &self,
        size: SizeU32,
        bgra: &[u8],
        stride: u32,
        time: i64,
    ) -> Result<Com<Sample>> {
        crate::validate_frame(size.width, size.height, stride, bgra.len())?;
        let bytes = frame_bytes(size).ok_or(Error::Geometry)?;
        let row = size.width as usize * 4;
        self.sample(bytes, bgra, row, stride as usize, time)
    }

    fn sample(
        &self,
        bytes: u32,
        src: &[u8],
        row: usize,
        stride: usize,
        time: i64,
    ) -> Result<Com<Sample>> {
        if bytes == 0 || row == 0 || row > stride || !(bytes as usize).is_multiple_of(row) {
            return Err(Error::Geometry);
        }
        let rows = bytes as usize / row;
        if (rows - 1)
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(row))
            .is_none_or(|end| end > src.len())
        {
            return Err(Error::Geometry);
        }
        // SAFETY: Lock a fresh IMFMediaBuffer, bound all writes by its actual
        // capacity and unlock before attaching it to the new IMFSample.
        unsafe {
            let buffer = Com::<Buffer>::create(|out| (self.buffer)(bytes, out))?;
            let table = buffer.table();
            let mut data = ptr::null_mut();
            let mut capacity = 0;
            check((table.lock)(
                buffer.raw(),
                &mut data,
                &mut capacity,
                ptr::null_mut(),
            ))?;
            let valid = !data.is_null() && capacity >= bytes;
            if valid {
                for (y, src) in src.chunks(stride).take(rows).enumerate() {
                    ptr::copy_nonoverlapping(src.as_ptr(), data.add(y * row), row);
                }
            }
            check((table.unlock)(buffer.raw()))?;
            if !valid {
                return Err(Error::Geometry);
            }
            check((table.set_length)(buffer.raw(), bytes))?;
            let sample = Com::<Sample>::create(|out| (self.sample)(out))?;
            check((sample.table().add_buffer)(sample.raw(), buffer.raw()))?;
            check((sample.table().set_time)(sample.raw(), time))?;
            Ok(sample)
        }
    }
}

impl Com<Sink> {
    fn add_track(&self, input: Com<Attributes>, output: Com<Attributes>) -> Result<u32> {
        let mut index = 0;
        // SAFETY: Both attributes were created as IMFMediaType. AddStream
        // initializes the index before SetInputMediaType uses it.
        unsafe {
            check((self.table().add_stream)(
                self.raw(),
                output.raw(),
                &mut index,
            ))?;
            check((self.table().set_input)(
                self.raw(),
                index,
                input.raw(),
                ptr::null_mut(),
            ))?;
        }
        Ok(index)
    }

    // Enabling hardware transforms only permits them. Inspect the selected
    // encoder itself so an inserted color converter or a software fallback
    // cannot be mistaken for a hardware video encoder.
    fn require_hardware(&self, index: u32) -> Result<()> {
        // SAFETY: QueryInterface requests IMFSinkWriterEx. Its transform and
        // the transform's attribute store each return an owned COM reference.
        unsafe {
            let extended = Com::<SinkEx>::create(|out| {
                (self.table().base.query)(self.raw(), &SINK_WRITER_EX, out)
            })
            .map_err(|_| Error::Unsupported)?;
            for n in 0.. {
                let mut category = guid(0);
                let transform = Com::<Transform>::create(|out| {
                    (extended.table().transform)(extended.raw(), index, n, &mut category, out)
                })
                .map_err(|_| Error::Unsupported)?;
                if category == VIDEO_ENCODER {
                    let attrs = Com::<Attributes>::create(|out| {
                        (transform.table().attributes)(transform.raw(), out)
                    })
                    .map_err(|_| Error::Unsupported)?;
                    let mut len = 0;
                    if (attrs.table().string_len)(attrs.raw(), &HARDWARE_URL, &mut len) >= 0
                        && len > 0
                    {
                        return Ok(());
                    }
                    break;
                }
            }
        }
        Err(Error::Unsupported)
    }
}

fn ticks(ms: i64) -> Result<i64> {
    ms.checked_mul(10_000).ok_or(Error::FormatLimit)
}

struct AudioStream {
    format: AudioFormat,
    index: u32,
}

pub(super) struct Stream {
    // Release samples and sink before shutdown, unloading and CoUninitialize.
    pending: Option<(Com<Sample>, i64)>,
    writer: Com<Sink>,
    index: u32,
    audio: Option<AudioStream>,
    size: SizeU32,
    mf: Mf,
}

impl Stream {
    pub(super) fn new(
        path: &Path,
        size: SizeU32,
        codec: HardwareVideoEncoder,
        audio: Option<AudioFormat>,
        _live: bool,
    ) -> Result<Self> {
        if audio.is_some() && !audio_supported() {
            return Err(Error::Unsupported);
        }
        let mf = Mf::start()?;
        let (writer, index, audio) = mf.writer(path, size, codec, audio)?;
        Ok(Self {
            pending: None,
            writer,
            index,
            audio,
            size,
            mf,
        })
    }

    // One sample of lookahead provides the precise duration of the previous
    // frame, including the clipped tail, in MF's 100-nanosecond units.
    fn write_until(&mut self, end: i64) -> Result<()> {
        if let Some((sample, start)) = &self.pending {
            let duration = end
                .checked_sub(*start)
                .filter(|&n| n > 0)
                .ok_or(Error::Timeline)?;
            // SAFETY: Writer has begun, sample is owned and stream index was
            // returned by AddStream. Both objects outlive synchronous submission.
            unsafe {
                check((sample.table().set_duration)(sample.raw(), duration))?;
                check((self.writer.table().write)(
                    self.writer.raw(),
                    self.index,
                    sample.raw(),
                ))?;
            }
            self.pending = None;
        }
        Ok(())
    }

    pub(super) fn push_video(&mut self, ms: i64, bgra: &[u8], stride: u32) -> Result<()> {
        let time = ticks(ms)?;
        let sample = self.mf.video_sample(self.size, bgra, stride, time)?;
        self.write_until(time)?;
        self.pending = Some((sample, time));
        Ok(())
    }

    pub(super) fn push_audio(&mut self, samples: AudioSamples<'_>) -> Result<()> {
        let audio = self.audio.as_ref().ok_or(Error::Unsupported)?;
        let count = samples.interleaved.len() / usize::from(audio.format.channels);
        let ticks = |frame: u64| {
            i64::try_from(u128::from(frame) * 10_000_000 / u128::from(audio.format.sample_rate))
                .map_err(|_| Error::FormatLimit)
        };
        let start = ticks(samples.start_frame)?;
        let end = ticks(
            samples
                .start_frame
                .checked_add(count as u64)
                .ok_or(Error::FormatLimit)?,
        )?;
        let bytes = u32::try_from(std::mem::size_of_val(samples.interleaved))
            .map_err(|_| Error::FormatLimit)?;
        // SAFETY: A slice of initialized i16 PCM on little-endian Windows is
        // valid as bytes through the synchronous copy into the MF buffer.
        let pcm = unsafe {
            std::slice::from_raw_parts(samples.interleaved.as_ptr().cast(), bytes as usize)
        };
        let sample = self.mf.sample(bytes, pcm, pcm.len(), pcm.len(), start)?;
        // SAFETY: The writer owns an initialized audio track at this index.
        // The sample remains valid for both synchronous calls.
        unsafe {
            check((sample.table().set_duration)(sample.raw(), end - start))?;
            check((self.writer.table().write)(
                self.writer.raw(),
                audio.index,
                sample.raw(),
            ))
        }
    }

    pub(super) fn finish(mut self, end: i64) -> Result<()> {
        self.write_until(ticks(end)?)?;
        // SAFETY: All samples are submitted and no asynchronous callback was
        // registered, so Finalize completes before the writer is released.
        unsafe { check((self.writer.table().finalize)(self.writer.raw())) }
    }
}
