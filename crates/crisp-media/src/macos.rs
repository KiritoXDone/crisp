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
    AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeVideo, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCodecTypeHEVC, AVVideoEncoderSpecificationKey, AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_foundation::{CFDictionary, CFRetained};
use objc2_core_media::{CMTime, kCMVideoCodecType_H264, kCMVideoCodecType_HEVC};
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

use crate::{Error, ExportOptions, HardwareVideoEncoder, Result, Timeline};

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
) -> Result<CFRetained<CVPixelBuffer>> {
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
        || bgra.len() != row * height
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
            for (y, line) in bgra.chunks_exact(row).enumerate() {
                ptr::copy_nonoverlapping(line.as_ptr(), dst.add(y * stride), row);
            }
        }
        if CVPixelBufferUnlockBaseAddress(&buffer, flags) != 0 || dst.is_null() {
            return Err(Error::Video("pixel buffer copy failed".into()));
        }
    }
    Ok(buffer)
}

pub(super) fn encode(
    clip: &mut Timeline<'_>,
    path: &Path,
    codec: HardwareVideoEncoder,
    options: ExportOptions<'_>,
) -> Result<()> {
    let size = clip.size();
    let duration = i64::try_from(clip.duration_ms()).map_err(|_| Error::FormatLimit)?;
    autoreleasepool(|_| {
        let url =
            NSURL::from_file_path(path).ok_or_else(|| Error::Video("invalid file path".into()))?;
        let width = NSNumber::new_u32(size.width);
        let height = NSNumber::new_u32(size.height);
        // SAFETY: Framework constants are checked for nil. The dictionaries
        // contain the required video keys with their documented object types.
        // Add a single fresh input and adaptor before starting the session.
        let (writer, input, adaptor) = unsafe {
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
            writer.addInput(&input);
            if !writer.startWriting() {
                return Err(failure(&writer));
            }
            writer.startSessionAtSourceTime(CMTime::new(0, 1000));
            (writer, input, adaptor)
        };
        let result = clip.for_each(|mut frame| {
            options.render(&mut frame, size)?;
            autoreleasepool(|_| {
                // SAFETY: A single producer submits increasing, in-range
                // timestamps to the active writer while the input is ready.
                unsafe {
                    let start = Instant::now();
                    while !input.isReadyForMoreMediaData() {
                        if writer.status() != AVAssetWriterStatus::Writing {
                            return Err(failure(&writer));
                        }
                        if start.elapsed() > Duration::from_secs(30) {
                            return Err(Error::Video("encoder stalled".into()));
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let pool = adaptor.pixelBufferPool().ok_or_else(|| failure(&writer))?;
                    let buffer = pixel_buffer(&pool, size, frame.bgra)?;
                    let time = CMTime::new(frame.timestamp_ms as i64, 1000);
                    if !adaptor.appendPixelBuffer_withPresentationTime(&buffer, time) {
                        return Err(failure(&writer));
                    }
                    Ok(())
                }
            })
        });
        let (tx, rx) = mpsc::channel();
        let completed = RcBlock::new(move || {
            let _ = tx.send(());
        });
        // SAFETY: No append is in flight. The completion block owns only a
        // sendable channel, and the writer is retained until completion.
        unsafe {
            if let Err(error) = result {
                writer.cancelWriting();
                return Err(error);
            }
            writer.endSessionAtSourceTime(CMTime::new(duration, 1000));
            input.markAsFinished();
            writer.finishWritingWithCompletionHandler(&completed);
        }
        drop(completed);
        rx.recv().map_err(|_| failure(&writer))?;
        // SAFETY: The completion handler has signaled the writer's terminal state.
        if unsafe { writer.status() } != AVAssetWriterStatus::Completed {
            return Err(failure(&writer));
        }
        Ok(())
    })
}
