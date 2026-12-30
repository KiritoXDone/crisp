#![forbid(unsafe_code)]
//! Fixed-width disk index and LZ4 blocks. Every delta references its group's
//! keyframe directly. A seek never has to replay the intervening frames.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};

use crisp_core::{PixelFormat, SizeU32};
use lz4_flex::block;
use memmap2::MmapMut;

use crate::{Error, Result, validate_frame};

const KEY_INTERVAL: u64 = 30;
const RECORD_BYTES: usize = 20;

pub(super) fn scratch_file() -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        // Fail closed if unlink fails. tempfile's anonymous fallback can ignore
        // unlink errors, and O_TMPFILE permissions depend on the umask.
        let (file, path) = tempfile::NamedTempFile::new()?.into_parts();
        path.close()?;
        let metadata = file.metadata()?;
        if metadata.nlink() != 0 || metadata.mode() & 0o077 != 0 {
            return Err(std::io::Error::other("spool file is not private").into());
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        // Windows uses exclusive sharing and FILE_FLAG_DELETE_ON_CLOSE.
        Ok(tempfile::tempfile()?)
    }
}

/// Half-open interval of frame start times, on the original recording clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrimRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Dimensions are invariant across the spool and need no per-entry storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub lz4_len: u32,
    pub file_offset: u64,
    pub keyframe: bool,
}

/// Borrowed, tightly packed scratch pixels. Edits never modify the recording.
pub struct Frame<'a> {
    pub bgra: &'a mut [u8],
    pub timestamp_ms: u64,
    pub duration_ms: u64,
    pub source_timestamp_ms: u64,
}

/// Append-only recording. Only three anonymous mappings and a fixed-size
/// compression table are kept in memory, independent of recording length.
pub struct FrameSpool {
    size: SizeU32,
    index: File,
    data: File,
    count: u64,
    tail: u64,
    first_ms: u64,
    last_ms: u64,
    end_ms: u64,
    key_index: Option<u64>,
    key: MmapMut,
    pixels: MmapMut,
    compressed: MmapMut,
    table: block::CompressTable,
}

impl FrameSpool {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let size = SizeU32 { width, height };
        // LZ4 block lengths and match positions must fit their format.
        let len = size
            .byte_len(PixelFormat::Bgra8)
            .filter(|&n| (1..=0x7e00_0000).contains(&n))
            .ok_or(Error::Geometry)?;
        Ok(Self {
            size,
            index: scratch_file()?,
            data: scratch_file()?,
            count: 0,
            tail: 0,
            first_ms: 0,
            last_ms: 0,
            end_ms: 0,
            key_index: None,
            key: MmapMut::map_anon(len)?,
            pixels: MmapMut::map_anon(len)?,
            compressed: MmapMut::map_anon(block::get_maximum_output_size(len))?,
            table: block::CompressTable::default(),
        })
    }

    pub fn size(&self) -> SizeU32 {
        self.size
    }

    pub fn frame_count(&self) -> u64 {
        self.count
    }

    pub fn duration_ms(&self) -> u64 {
        self.end_ms - self.first_ms
    }

    /// Including the disk index.
    pub fn storage_bytes(&self) -> u64 {
        self.tail + self.count * RECORD_BYTES as u64
    }

    /// Timestamps must increase strictly. Row padding is never recorded.
    /// The final frame defaults to the previous interval (100 ms for a still).
    pub fn push(&mut self, timestamp_ms: u64, bgra: &[u8], stride: u32) -> Result<()> {
        validate_frame(self.size.width, self.size.height, stride, bgra.len())?;
        let delay = if self.count == 0 {
            100
        } else {
            timestamp_ms
                .checked_sub(self.last_ms)
                .filter(|&d| d != 0)
                .ok_or(Error::Timeline)?
        };
        let end_ms = timestamp_ms.checked_add(delay).ok_or(Error::Timeline)?;
        let row = self.size.width as usize * 4;
        let keyframe = self.count.is_multiple_of(KEY_INTERVAL);
        if !keyframe {
            self.load_key(self.count - self.count % KEY_INTERVAL)?;
        }
        for (src, dst) in bgra
            .chunks(stride as usize)
            .zip(self.pixels.chunks_exact_mut(row))
        {
            dst.copy_from_slice(&src[..row]);
        }
        if !keyframe {
            xor(&mut self.pixels, &self.key);
        }
        let n =
            block::compress_into_with_table(&self.pixels, &mut self.compressed, &mut self.table)
                .map_err(|_| Error::Corrupt)?;
        let tail = self.tail.checked_add(n as u64).ok_or(Error::FormatLimit)?;
        let mut record = [0; RECORD_BYTES];
        record[..8].copy_from_slice(&timestamp_ms.to_le_bytes());
        record[8..16].copy_from_slice(&self.tail.to_le_bytes());
        record[16..].copy_from_slice(&(n as u32).to_le_bytes());
        self.data.seek(SeekFrom::Start(self.tail))?;
        self.data.write_all(&self.compressed[..n])?;
        self.index
            .seek(SeekFrom::Start(self.count * RECORD_BYTES as u64))?;
        self.index.write_all(&record)?;
        // Publish only after both writes succeed. A retry overwrites any partial tail.
        if keyframe {
            std::mem::swap(&mut self.pixels, &mut self.key);
            self.key_index = Some(self.count);
        }
        if self.count == 0 {
            self.first_ms = timestamp_ms;
        }
        self.count += 1;
        self.last_ms = timestamp_ms;
        self.end_ms = end_ms;
        self.tail = tail;
        Ok(())
    }

    /// Set the precise end of the last frame when the stop time is known.
    pub fn set_end_ms(&mut self, end_ms: u64) -> Result<()> {
        if self.count == 0 || end_ms <= self.last_ms {
            return Err(Error::Timeline);
        }
        self.end_ms = end_ms;
        Ok(())
    }

    pub fn frame_info(&mut self, index: u64) -> Result<FrameInfo> {
        if index >= self.count {
            return Err(Error::Timeline);
        }
        self.index
            .seek(SeekFrom::Start(index * RECORD_BYTES as u64))?;
        let mut record = [0; RECORD_BYTES];
        self.index.read_exact(&mut record)?;
        let info = FrameInfo {
            timestamp_ms: u64::from_le_bytes(record[..8].try_into().unwrap()),
            file_offset: u64::from_le_bytes(record[8..16].try_into().unwrap()),
            lz4_len: u32::from_le_bytes(record[16..].try_into().unwrap()),
            width: self.size.width,
            height: self.size.height,
            keyframe: index.is_multiple_of(KEY_INTERVAL),
        };
        if info.lz4_len == 0
            || info.lz4_len as usize > self.compressed.len()
            || info
                .file_offset
                .checked_add(u64::from(info.lz4_len))
                .is_none_or(|end| end > self.tail)
            || !(self.first_ms..self.end_ms).contains(&info.timestamp_ms)
        {
            return Err(Error::Corrupt);
        }
        Ok(info)
    }

    fn decode(&mut self, info: FrameInfo) -> Result<()> {
        let compressed = &mut self.compressed[..info.lz4_len as usize];
        self.data.seek(SeekFrom::Start(info.file_offset))?;
        self.data.read_exact(compressed)?;
        let n = block::decompress_into(compressed, &mut self.pixels).map_err(|_| Error::Corrupt)?;
        if n != self.pixels.len() {
            return Err(Error::Corrupt);
        }
        Ok(())
    }

    fn load_key(&mut self, index: u64) -> Result<()> {
        if self.key_index != Some(index) {
            let info = self.frame_info(index)?;
            self.decode(info)?;
            std::mem::swap(&mut self.pixels, &mut self.key);
            self.key_index = Some(index);
        }
        Ok(())
    }

    /// Seek by index. The returned timestamp is on the recording clock.
    pub fn read(&mut self, index: u64) -> Result<Frame<'_>> {
        let info = self.frame_info(index)?;
        let end = if index + 1 == self.count {
            self.end_ms
        } else {
            self.frame_info(index + 1)?.timestamp_ms
        };
        self.load_key(index - index % KEY_INTERVAL)?;
        if info.keyframe {
            self.pixels.copy_from_slice(&self.key);
        } else {
            self.decode(info)?;
            xor(&mut self.pixels, &self.key);
        }
        Ok(Frame {
            bgra: &mut self.pixels,
            timestamp_ms: info.timestamp_ms,
            source_timestamp_ms: info.timestamp_ms,
            duration_ms: end
                .checked_sub(info.timestamp_ms)
                .filter(|&d| d != 0)
                .ok_or(Error::Corrupt)?,
        })
    }

    fn lower_bound(&mut self, timestamp_ms: u64) -> Result<u64> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.frame_info(mid)?.timestamp_ms < timestamp_ms {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok(lo)
    }

    pub fn timeline(&mut self) -> Result<Timeline<'_>> {
        self.trim(TrimRange {
            start_ms: self.first_ms,
            end_ms: self.end_ms,
        })
    }

    /// Slice in O(log n) index reads without touching compressed pixels. Snap
    /// the start forward to the first retained frame and clip the final delay.
    pub fn trim(&mut self, range: TrimRange) -> Result<Timeline<'_>> {
        let first = self.lower_bound(range.start_ms)?;
        let end_ms = range.end_ms.min(self.end_ms);
        let after = self.lower_bound(end_ms)?;
        if first >= after {
            return Err(Error::Timeline);
        }
        let origin_ms = self.frame_info(first)?.timestamp_ms;
        Ok(Timeline {
            spool: self,
            first,
            count: after - first,
            origin_ms,
            end_ms,
        })
    }
}

fn xor(pixels: &mut [u8], key: &[u8]) {
    for (a, b) in pixels.iter_mut().zip(key) {
        *a ^= b;
    }
}

/// Zero-copy timeline view. Frame zero starts at zero, including when the
/// first retained frame depends on a keyframe outside the selected interval.
pub struct Timeline<'a> {
    spool: &'a mut FrameSpool,
    first: u64,
    count: u64,
    origin_ms: u64,
    end_ms: u64,
}

impl Timeline<'_> {
    pub fn size(&self) -> SizeU32 {
        self.spool.size
    }

    pub fn frame_count(&self) -> u64 {
        self.count
    }

    pub fn duration_ms(&self) -> u64 {
        self.end_ms - self.origin_ms
    }

    #[cfg(all(target_os = "linux", feature = "linux-ffmpeg"))]
    pub(crate) fn last_frame_duration_ms(&mut self) -> Result<u64> {
        let last = self.spool.frame_info(self.first + self.count - 1)?;
        self.end_ms
            .checked_sub(last.timestamp_ms)
            .filter(|&delay| delay > 0)
            .ok_or(Error::Corrupt)
    }

    pub fn read(&mut self, index: u64) -> Result<Frame<'_>> {
        if index >= self.count {
            return Err(Error::Timeline);
        }
        let mut frame = self.spool.read(self.first + index)?;
        frame.timestamp_ms = frame
            .timestamp_ms
            .checked_sub(self.origin_ms)
            .ok_or(Error::Corrupt)?;
        if index + 1 == self.count {
            frame.duration_ms = self
                .end_ms
                .checked_sub(frame.source_timestamp_ms)
                .filter(|&delay| delay > 0)
                .ok_or(Error::Corrupt)?;
        }
        Ok(frame)
    }

    /// Sequential playback with one reusable output mapping.
    pub fn for_each(&mut self, mut visit: impl FnMut(Frame<'_>) -> Result<()>) -> Result<()> {
        for i in 0..self.count {
            visit(self.read(i)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn private_unlinked_files() {
        use std::os::unix::fs::MetadataExt;
        let spool = FrameSpool::new(2, 2).unwrap();
        for file in [spool.data, spool.index] {
            let metadata = file.metadata().unwrap();
            assert_eq!(metadata.mode() & 0o777, 0o600);
            assert_eq!(metadata.nlink(), 0);
        }
    }

    #[test]
    fn slicing_never_reads_pixels_and_bad_blocks_fail() {
        let mut spool = FrameSpool::new(1, 1).unwrap();
        spool.push(0, &[0; 4], 4).unwrap();
        spool.push(10, &[1; 4], 4).unwrap();
        spool.data.set_len(0).unwrap();
        let mut clip = spool
            .trim(TrimRange {
                start_ms: 10,
                end_ms: 20,
            })
            .unwrap();
        assert_eq!(clip.frame_count(), 1);
        assert!(clip.read(0).is_err());
    }
}
