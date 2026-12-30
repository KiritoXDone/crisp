//! WASAPI shared-mode loopback. All COM objects stay on the creating thread.
//! The worker opens a playback endpoint and never selects a recording device.
use ::windows::Win32::{
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole, eRender,
    },
    System::{
        Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    },
};
use crisp_core::Availability;
use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    sync::mpsc,
    time::Duration,
};

fn audio_error(e: ::windows::core::Error) -> io::Error {
    if e.code().0 == 0x80070005u32 as i32 {
        return io::ErrorKind::PermissionDenied.into();
    }
    io::Error::other(format!("WASAPI HRESULT {:#010x}", e.code().0))
}

struct Apartment(bool);
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balance success (including S_FALSE) on the opening thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct Device {
    reader: IAudioCaptureClient,
    client: IAudioClient,
    capacity: u32,
    _apartment: Apartment,
}

impl Device {
    fn open() -> ::windows::core::Result<Self> {
        // SAFETY: COM is initialized on this thread before activation. The
        // format is packed stereo PCM. Every output interface is kept alive
        // through its final call and dropped before CoUninitialize.
        unsafe {
            let status = CoInitializeEx(None, COINIT_MULTITHREADED);
            if status.0 != 0x80010106u32 as i32 {
                // RPC_E_CHANGED_MODE (existing STA)
                status.ok()?;
            }
            let apartment = Apartment(status.is_ok());
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoint = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                2_000_000,
                0,
                &WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_PCM as u16,
                    nChannels: 2,
                    nSamplesPerSec: 48_000,
                    nAvgBytesPerSec: 192_000,
                    nBlockAlign: 4,
                    wBitsPerSample: 16,
                    cbSize: 0,
                },
                None,
            )?;
            Ok(Self {
                reader: client.GetService()?,
                capacity: client.GetBufferSize()?,
                client,
                _apartment: apartment,
            })
        }
    }

    fn drain(&self, output: &mut File, start: u64, origin: u64) -> io::Result<()> {
        // SAFETY: This is the only consumer. A nonempty packet remains valid
        // until its matching ReleaseBuffer, including on I/O errors.
        unsafe {
            while self.reader.GetNextPacketSize().map_err(audio_error)? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut count, mut flags, mut stamp) = (0, 0, 0);
                self.reader
                    .GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut stamp))
                    .map_err(audio_error)?;
                if count == 0 {
                    break;
                }
                let result = (|| {
                    if count > self.capacity || count > 48_000 || stamp > now()? + 10_000_000 {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                        return Err(io::Error::other("invalid system audio clock"));
                    }
                    // WASAPI reports QPC in 100 ns units. Ignore any pre-roll
                    // and preserve gaps when no application produced samples.
                    let relative = (i128::from(stamp) - i128::from(origin)) * 48_000 / 10_000_000;
                    if relative <= -i128::from(count) {
                        return Ok(());
                    }
                    let skip = (-relative).max(0) as usize;
                    let offset = (start + relative.max(0) as u64) * 4;
                    let bytes = (count as usize - skip) * 4;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                        let end = offset + bytes as u64;
                        if output.metadata()?.len() < end {
                            output.set_len(end)?;
                        }
                        return Ok(());
                    }
                    if data.is_null() {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let samples = std::slice::from_raw_parts(data.add(skip * 4), bytes);
                    output.seek(SeekFrom::Start(offset))?;
                    output.write_all(samples)
                })();
                let release = self.reader.ReleaseBuffer(count).map_err(audio_error);
                result.and(release)?;
            }
        }
        Ok(())
    }
}

fn now() -> io::Result<u64> {
    let (mut ticks, mut frequency) = (0, 0);
    // SAFETY: Both pointers are writable i64 values for the duration of the calls.
    unsafe {
        QueryPerformanceFrequency(&mut frequency).map_err(audio_error)?;
        QueryPerformanceCounter(&mut ticks).map_err(audio_error)?;
    }
    if frequency <= 0 || ticks < 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    u64::try_from(i128::from(ticks) * 10_000_000 / i128::from(frequency))
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(crate) fn availability() -> Availability {
    match Device::open() {
        Ok(device) if device.capacity > 0 => Availability::Available,
        Err(e) if e.code().0 == 0x80070005u32 as i32 => Availability::NeedsPermission,
        _ => Availability::Unsupported,
    }
}

pub(crate) fn run(
    mut output: File,
    first_frame: u64,
    ready: mpsc::SyncSender<()>,
    commands: mpsc::Receiver<()>,
) -> io::Result<()> {
    let device = Device::open().map_err(audio_error)?;
    // SAFETY: The dedicated thread owns this initialized loopback client.
    unsafe { device.client.Start() }.map_err(audio_error)?;
    let origin = now()?;
    ready.send(()).map_err(|_| io::ErrorKind::Interrupted)?;
    while let Err(mpsc::RecvTimeoutError::Timeout) = commands.recv_timeout(Duration::from_millis(5))
    {
        device.drain(&mut output, first_frame, origin)?;
    }
    // SAFETY: Stop on the same thread before draining the trailing packet.
    unsafe { device.client.Stop() }.map_err(audio_error)?;
    device.drain(&mut output, first_frame, origin)
}
