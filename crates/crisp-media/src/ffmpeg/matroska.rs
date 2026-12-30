//! A single, forward-only input for FFmpeg. Matroska carries the original
//! variable frame durations and optional PCM on the same millisecond clock.
//! No raw images on disk, inherited audio paths or frame-sized allocations.
use crate::{AudioSpool, Error, Frame, Result};
use crisp_core::SizeU32;
use std::io::{Read, Seek, SeekFrom, Write};

const SEGMENT: &[u8] = &[0x18, 0x53, 0x80, 0x67, 1, 255, 255, 255, 255, 255, 255, 255];

// EBML element IDs already include their marker bit. An eight-byte VINT
// length keeps the block headers independent of the frame dimensions.
fn header(id: u32, len: u64) -> Vec<u8> {
    let mut bytes = id.to_be_bytes()[(id.leading_zeros() / 8) as usize..].to_vec();
    bytes.extend_from_slice(&(len | (1 << 56)).to_be_bytes());
    bytes
}

fn element(id: u32, bytes: &[u8]) -> Vec<u8> {
    let mut data = header(id, bytes.len() as u64);
    data.extend_from_slice(bytes);
    data
}

pub(super) fn start(
    out: &mut impl Write,
    size: SizeU32,
    duration_ms: u64,
    audio: bool,
) -> Result<()> {
    out.write_all(&element(0x1a45dfa3, &element(0x4282, b"matroska")))?;
    out.write_all(SEGMENT)?;
    let info = [
        element(0x2ad7b1, &1_000_000u32.to_be_bytes()),
        element(0x4d80, b"Crisp"),
        element(0x5741, b"Crisp"),
        element(0x4489, &(duration_ms as f64).to_be_bytes()),
    ]
    .concat();
    out.write_all(&element(0x1549a966, &info))?;
    // BI_RGB with negative height gives raw top-down BGRA, matching the
    // borrowed timeline frame. An ordinary positive height flips the video.
    let mut bitmap = [0u8; 40];
    bitmap[0] = 40;
    bitmap[4..8].copy_from_slice(&size.width.to_le_bytes());
    bitmap[8..12].copy_from_slice(&(-(size.height as i32)).to_le_bytes());
    bitmap[12] = 1;
    bitmap[14] = 32;
    let dimensions = [
        element(0xb0, &size.width.to_be_bytes()),
        element(0xba, &size.height.to_be_bytes()),
    ]
    .concat();
    let video = [
        element(0xd7, &[1]),
        element(0x73c5, &[1]),
        element(0x83, &[1]),
        element(0x86, b"V_MS/VFW/FOURCC"),
        element(0x63a2, &bitmap),
        element(0xe0, &dimensions),
    ]
    .concat();
    let mut tracks = element(0xae, &video);
    if audio {
        let pcm = [
            element(0xb5, &48_000f64.to_be_bytes()),
            element(0x9f, &[2]),
            element(0x6264, &[16]),
        ]
        .concat();
        let track = [
            element(0xd7, &[2]),
            element(0x73c5, &[2]),
            element(0x83, &[2]),
            element(0x86, b"A_PCM/INT/LIT"),
            element(0xe1, &pcm),
        ]
        .concat();
        tracks.extend(element(0xae, &track));
    }
    out.write_all(&element(0x1654ae6b, &tracks))?;
    Ok(())
}

// One timestamped cluster per block, zero relative offset. Sizes include
// only the small headers and the borrowed payload streamed by the caller.
fn block(out: &mut impl Write, track: u8, ms: u64, duration: u64, bytes: u64) -> Result<()> {
    let time = element(0xe7, &ms.to_be_bytes());
    let duration = element(0x9b, &duration.to_be_bytes());
    let mut block = header(0xa1, bytes + 4);
    block.extend([0x80 | track, 0, 0, 0]);
    let group_size = bytes + (block.len() + duration.len()) as u64;
    let group = header(0xa0, group_size);
    let cluster_size = group_size + (time.len() + group.len()) as u64;
    out.write_all(&header(0x1f43b675, cluster_size))?;
    out.write_all(&time)?;
    out.write_all(&group)?;
    out.write_all(&duration)?;
    out.write_all(&block)?;
    Ok(())
}

pub(super) fn frame(
    out: &mut impl Write,
    frame: &Frame<'_>,
    audio: Option<&mut AudioSpool>,
) -> Result<()> {
    block(
        out,
        1,
        frame.timestamp_ms,
        frame.duration_ms,
        frame.bgra.len() as u64,
    )?;
    out.write_all(frame.bgra)?;
    if let Some(audio) = audio {
        let mut input = audio.file();
        input.seek(SeekFrom::Start(AudioSpool::byte_offset(
            frame.source_timestamp_ms,
        )?))?;
        let mut ms = 0;
        while ms < frame.duration_ms {
            // Keep audio packets small even for a multi-second still frame.
            let duration = (frame.duration_ms - ms).min(100);
            let len = AudioSpool::byte_offset(duration)?;
            block(out, 2, frame.timestamp_ms + ms, duration, len)?;
            if std::io::copy(&mut Read::by_ref(&mut input).take(len), out)? != len {
                return Err(Error::Video("truncated system audio".into()));
            }
            ms += duration;
        }
    }
    Ok(())
}
