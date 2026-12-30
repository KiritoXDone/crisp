//! AVFoundation and VideoToolbox interop, confined to the media worker.
use std::{
    path::Path,
    ptr::{self, NonNull},
    sync::mpsc,
    time::{Duration, Instant},
};

use block2::RcBlock;
use crisp_core::SizeU32;
use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor as Adaptor,
    AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo, AVVideoCodecKey,
    AVVideoCodecTypeH264, AVVideoCodecTypeHEVC, AVVideoEncoderSpecificationKey, AVVideoHeightKey,
    AVVideoWidthKey,
};
use objc2_core_foundation::{CFDictionary, CFRetained};
use objc2_core_media::{
    CMAudioFormatDescription, CMAudioFormatDescriptionCreate,
    CMAudioSampleBufferCreateReadyWithPacketDescriptions, CMBlockBuffer, CMSampleBuffer, CMTime,
    kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetDataSize, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_video_toolbox::{
    VTCopySupportedPropertyDictionaryForEncoder,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};

use crate::{AudioFormat, AudioSamples, Error, HardwareVideoEncoder, Result};

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioFormatGetPropertyInfo(
        property: u32,
        specifier_size: u32,
        specifier: *const u32,
        size: *mut u32,
    ) -> i32;
}

pub(super) fn audio_supported() -> bool {
    let aac = u32::from_be_bytes(*b"aac ");
    let mut bytes = 0;
    // SAFETY: kAudioFormatProperty_Encoders reads one AudioFormatID and
    // returns the size of the matching AudioClassDescription array.
    unsafe {
        AudioFormatGetPropertyInfo(u32::from_be_bytes(*b"aven"), 4, &aac, &mut bytes) == 0
            && bytes > 0
    }
}

type Settings = NSDictionary<NSString, AnyObject>;

fn hardware_only() -> Retained<Settings> {
    // SAFETY: This immutable VideoToolbox key is available on macOS 10.9+.
    let key: &NSString =
        unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder.as_ref() };
    Settings::from_slices(&[key], &[&NSNumber::new_bool(true)])
}

pub(super) fn supported(codec: HardwareVideoEncoder, size: SizeU32) -> bool {
    let (Ok(w), Ok(h)) = (size.width.try_into(), size.height.try_into()) else {
        return false;
    };
    let kind = match codec {
        HardwareVideoEncoder::H264 => kCMVideoCodecType_H264,
        HardwareVideoEncoder::Hevc => kCMVideoCodecType_HEVC,
    };
    autoreleasepool(|_| {
        let specification = hardware_only();
        let cf: &CFDictionary<NSString, AnyObject> = (*specification).as_ref();
        // SAFETY: The specification holds a CFString and CFBoolean, and both out parameters are optional.
        unsafe {
            VTCopySupportedPropertyDictionaryForEncoder(
                w,
                h,
                kind,
                Some(cf.as_opaque()),
                ptr::null_mut(),
                ptr::null_mut(),
            ) == 0
        }
    })
}

fn failure(writer: &AVAssetWriter) -> Error {
    // SAFETY: The retained writer supports querying its error in any state.
    let err = unsafe { writer.error() };
    Error::Video(err.map_or_else(
        || "writer rejected frame or settings".into(),
        |e| e.to_string(),
    ))
}

fn pixel_buffer(
    pool: &CVPixelBufferPool,
    size: SizeU32,
    bgra: &[u8],
    source_stride: u32,
) -> Result<CFRetained<CVPixelBuffer>> {
    crate::validate_frame(size.width, size.height, source_stride, bgra.len())?;
    let mut raw = ptr::null_mut();
    // SAFETY: The out pointer is valid and a successful create transfers a +1 reference.
    let buffer = unsafe {
        if CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut raw)) != 0 {
            return Err(Error::Video("pixel buffer allocation failed".into()));
        }
        CFRetained::from_raw(NonNull::new(raw).ok_or(Error::Geometry)?)
    };
    let row = size.width as usize * 4;
    let stride = CVPixelBufferGetBytesPerRow(&buffer);
    let height = size.height as usize;
    if CVPixelBufferGetWidth(&buffer) != size.width as usize
        || CVPixelBufferGetHeight(&buffer) != height
        || CVPixelBufferGetPixelFormatType(&buffer) != kCVPixelFormatType_32BGRA
        || stride < row
        || stride
            .checked_mul(height)
            .is_none_or(|n| n > CVPixelBufferGetDataSize(&buffer))
    {
        return Err(Error::Geometry);
    }
    let flags = CVPixelBufferLockFlags::empty();
    // SAFETY: The new buffer is exclusively held. Copy only validated BGRA
    // rows during the writable lock and unlock before handing it to AVFoundation.
    unsafe {
        if CVPixelBufferLockBaseAddress(&buffer, flags) != 0 {
            return Err(Error::Video("pixel buffer lock failed".into()));
        }
        let dst = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
        if !dst.is_null() {
            for (y, line) in bgra.chunks(source_stride as usize).take(height).enumerate() {
                ptr::copy_nonoverlapping(line.as_ptr(), dst.add(y * stride), row);
            }
        }
        if CVPixelBufferUnlockBaseAddress(&buffer, flags) != 0 || dst.is_null() {
            return Err(Error::Video("pixel buffer copy failed".into()));
        }
    }
    Ok(buffer)
}

// AVFoundation's generated AVAudioSettings module does not expose these
// AVFAudio constants. They are exported on all supported macOS versions.
#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
}

struct AudioInput {
    input: Retained<AVAssetWriterInput>,
    format: AudioFormat,
    description: CFRetained<CMAudioFormatDescription>,
}

impl AudioInput {
    fn new(writer: &AVAssetWriter, format: AudioFormat, live: bool) -> Result<Self> {
        let channels = u32::from(format.channels);
        let rate = format.sample_rate;
        // SAFETY: All keys are immutable framework strings, the writer hasn't
        // started yet, and mono/stereo AAC needs no explicit channel layout.
        let input = unsafe {
            let media = AVMediaTypeAudio.ok_or(Error::Unsupported)?;
            let settings = Settings::from_slices(
                &[AVFormatIDKey, AVSampleRateKey, AVNumberOfChannelsKey],
                &[
                    &NSNumber::new_u32(u32::from_be_bytes(*b"aac ")), // kAudioFormatMPEG4AAC
                    &NSNumber::new_u32(rate),
                    &NSNumber::new_u32(channels),
                ],
            );
            if !writer.canApplyOutputSettings_forMediaType(Some(&settings), media) {
                return Err(Error::Unsupported);
            }
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                media,
                Some(&settings),
            );
            if !writer.canAddInput(&input) {
                return Err(Error::Unsupported);
            }
            input.setExpectsMediaDataInRealTime(live);
            writer.addInput(&input);
            input
        };
        // CoreAudioTypes' AudioStreamBasicDescription (not re-exported by CoreMedia).
        #[repr(C)]
        struct PcmDescription {
            sample_rate: f64,
            format_id: u32,
            flags: u32,
            bytes_per_packet: u32,
            frames_per_packet: u32,
            bytes_per_frame: u32,
            channels: u32,
            bits_per_channel: u32,
            reserved: u32,
        }
        let pcm = PcmDescription {
            sample_rate: f64::from(rate),
            format_id: u32::from_be_bytes(*b"lpcm"),
            flags: (1 << 2) | (1 << 3), // Signed integer, packed
            bytes_per_packet: channels * 2,
            frames_per_packet: 1,
            bytes_per_frame: channels * 2,
            channels,
            bits_per_channel: 16,
            reserved: 0,
        };
        // SAFETY: The repr(C) fields match the ASBD layout. CoreMedia copies
        // the PCM description and transfers a +1 reference on success.
        let description = unsafe {
            let mut raw = ptr::null();
            let status = CMAudioFormatDescriptionCreate(
                None,
                NonNull::from(&pcm).cast(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                None,
                NonNull::from(&mut raw),
            );
            if status != 0 {
                return Err(Error::Unsupported);
            }
            CFRetained::from_raw(NonNull::new(raw.cast_mut()).ok_or(Error::Unsupported)?)
        };
        Ok(Self {
            input,
            format,
            description,
        })
    }

    fn buffer(&self, samples: AudioSamples<'_>) -> Result<CFRetained<CMSampleBuffer>> {
        let bytes = std::mem::size_of_val(samples.interleaved);
        let frames = samples.interleaved.len() / usize::from(self.format.channels);
        let mut block = ptr::null_mut();
        let mut raw = ptr::null_mut();
        // SAFETY: CoreMedia owns the block and copies exactly the validated
        // PCM slice before it can escape. Constant-size PCM needs no packet
        // descriptions. Both Create calls transfer a +1 reference on success.
        unsafe {
            let time = CMTime::new(samples.start_frame as i64, self.format.sample_rate as i32);
            let status = CMBlockBuffer::create_with_memory_block(
                None,
                ptr::null_mut(),
                bytes,
                None,
                ptr::null(),
                0,
                bytes,
                0,
                NonNull::from(&mut block),
            );
            if status != 0 {
                return Err(Error::Video(format!("audio allocation failed ({status})")));
            }
            let block = CFRetained::from_raw(NonNull::new(block).ok_or(Error::Geometry)?);
            let status = CMBlockBuffer::replace_data_bytes(
                NonNull::from(samples.interleaved).cast(),
                &block,
                0,
                bytes,
            );
            if status != 0 {
                return Err(Error::Video(format!("PCM copy failed ({status})")));
            }
            let status = CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                None,
                &block,
                &self.description,
                frames as isize,
                time,
                ptr::null(),
                NonNull::from(&mut raw),
            );
            if status != 0 {
                return Err(Error::Video(format!(
                    "PCM sample creation failed ({status})"
                )));
            }
            Ok(CFRetained::from_raw(
                NonNull::new(raw).ok_or(Error::Geometry)?,
            ))
        }
    }
}

pub(super) struct Stream {
    writer: Retained<AVAssetWriter>,
    video: Retained<AVAssetWriterInput>,
    adaptor: Retained<Adaptor>,
    size: SizeU32,
    audio: Option<AudioInput>,
}

impl Stream {
    pub(super) fn new(
        path: &Path,
        size: SizeU32,
        codec: HardwareVideoEncoder,
        audio: Option<AudioFormat>,
        live: bool,
    ) -> Result<Self> {
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(path)
                .ok_or_else(|| Error::Video("invalid file path".into()))?;
            let width = NSNumber::new_u32(size.width);
            let height = NSNumber::new_u32(size.height);
            // SAFETY: Framework constants are checked for nil. The dictionaries
            // contain the required video keys with their documented object types.
            // Add a single fresh input and adaptor before starting the session.
            unsafe {
                let video = AVMediaTypeVideo.ok_or(Error::Unsupported)?;
                let encoder = match codec {
                    HardwareVideoEncoder::H264 => AVVideoCodecTypeH264,
                    HardwareVideoEncoder::Hevc => AVVideoCodecTypeHEVC,
                }
                .ok_or(Error::Unsupported)?;
                let settings = Settings::from_slices(
                    &[
                        AVVideoCodecKey.ok_or(Error::Unsupported)?,
                        AVVideoWidthKey.ok_or(Error::Unsupported)?,
                        AVVideoHeightKey.ok_or(Error::Unsupported)?,
                        AVVideoEncoderSpecificationKey.ok_or(Error::Unsupported)?,
                    ],
                    &[encoder, &width, &height, &hardware_only()],
                );
                let attrs = Settings::from_slices::<NSString>(
                    &[
                        kCVPixelBufferPixelFormatTypeKey.as_ref(),
                        kCVPixelBufferWidthKey.as_ref(),
                        kCVPixelBufferHeightKey.as_ref(),
                    ],
                    &[
                        &NSNumber::new_u32(kCVPixelFormatType_32BGRA),
                        &width,
                        &height,
                    ],
                );
                let writer = AVAssetWriter::assetWriterWithURL_fileType_error(
                    &url,
                    AVFileTypeMPEG4.ok_or(Error::Unsupported)?,
                )
                .map_err(|e| Error::Video(e.to_string()))?;
                if !writer.canApplyOutputSettings_forMediaType(Some(&settings), video) {
                    return Err(Error::Unsupported);
                }
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                    video,
                    Some(&settings),
                );
                let adaptor = Adaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&input, Some(&attrs));
                if !writer.canAddInput(&input) {
                    return Err(Error::Unsupported);
                }
                writer.setMovieTimeScale(1000);
                input.setMediaTimeScale(1000);
                input.setExpectsMediaDataInRealTime(live);
                writer.addInput(&input);
                let audio = audio
                    .map(|format| AudioInput::new(&writer, format, live))
                    .transpose()?;
                if !writer.startWriting() {
                    return Err(failure(&writer));
                }
                writer.startSessionAtSourceTime(CMTime::new(0, 1000));
                Ok(Self {
                    writer,
                    video: input,
                    adaptor,
                    size,
                    audio,
                })
            }
        })
    }

    // When both tracks have pending data AVFoundation can stop accepting
    // either one until the other has advanced. Wait only if both are full.
    fn wait_ready(
        &self,
        input: &AVAssetWriterInput,
        other: Option<&AVAssetWriterInput>,
    ) -> Result<bool> {
        let start = Instant::now();
        // SAFETY: The writer and its inputs are retained throughout the wait.
        unsafe {
            while !input.isReadyForMoreMediaData() {
                if self.writer.status() != AVAssetWriterStatus::Writing {
                    return Err(failure(&self.writer));
                }
                if other.is_some_and(|track| track.isReadyForMoreMediaData()) {
                    return Ok(false);
                }
                if start.elapsed() > Duration::from_secs(30) {
                    return Err(Error::Video("encoder stalled".into()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(true)
    }

    pub(super) fn audio_first(&self, behind: bool) -> Result<bool> {
        let audio = &self.audio.as_ref().ok_or(Error::Unsupported)?.input;
        if behind {
            self.wait_ready(audio, Some(&self.video))
        } else {
            Ok(!self.wait_ready(&self.video, Some(audio))?)
        }
    }

    pub(super) fn finish_input(&self, audio: bool) {
        // SAFETY: Offline export calls this once when one track runs out.
        // Its last append has returned and no further samples will be sent.
        unsafe {
            if audio {
                if let Some(track) = &self.audio {
                    track.input.markAsFinished();
                }
            } else {
                self.video.markAsFinished();
            }
        }
    }

    pub(super) fn push_video(&mut self, time: i64, bgra: &[u8], stride: u32) -> Result<()> {
        autoreleasepool(|_| {
            self.wait_ready(&self.video, None)?;
            // SAFETY: A single producer submits validated rows at increasing
            // timestamps to the adaptor's own pixel buffer pool.
            unsafe {
                let pool = self
                    .adaptor
                    .pixelBufferPool()
                    .ok_or_else(|| failure(&self.writer))?;
                let buffer = pixel_buffer(&pool, self.size, bgra, stride)?;
                if !self
                    .adaptor
                    .appendPixelBuffer_withPresentationTime(&buffer, CMTime::new(time, 1000))
                {
                    return Err(failure(&self.writer));
                }
            }
            Ok(())
        })
    }

    pub(super) fn push_audio(&mut self, samples: AudioSamples<'_>) -> Result<()> {
        autoreleasepool(|_| {
            let audio = self.audio.as_ref().ok_or(Error::Unsupported)?;
            self.wait_ready(&audio.input, None)?;
            let buffer = audio.buffer(samples)?;
            // SAFETY: A ready, retained sample matches this input's PCM format.
            if !unsafe { audio.input.appendSampleBuffer(&buffer) } {
                return Err(failure(&self.writer));
            }
            Ok(())
        })
    }

    pub(super) fn finish(self, end: i64) -> Result<()> {
        autoreleasepool(|_| {
            let (tx, rx) = mpsc::channel();
            let completed = RcBlock::new(move || {
                let _ = tx.send(());
            });
            // SAFETY: No append is in flight. The block owns only a sendable
            // channel, and the writer is retained through completion.
            unsafe {
                if self.writer.status() != AVAssetWriterStatus::Writing {
                    return Err(failure(&self.writer));
                }
                self.writer.endSessionAtSourceTime(CMTime::new(end, 1000));
                // finishWriting also marks any remaining inputs as finished.
                self.writer.finishWritingWithCompletionHandler(&completed);
            }
            drop(completed);
            rx.recv().map_err(|_| failure(&self.writer))?;
            // SAFETY: Completion has signaled the writer's terminal state.
            if unsafe { self.writer.status() } != AVAssetWriterStatus::Completed {
                return Err(failure(&self.writer));
            }
            Ok(())
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            // SAFETY: Exclusive access, no outstanding appends, cancel only
            // while writing. A successfully finalized writer is left alone.
            unsafe {
                if self.writer.status() == AVAssetWriterStatus::Writing {
                    self.writer.cancelWriting();
                }
            }
        });
    }
}
