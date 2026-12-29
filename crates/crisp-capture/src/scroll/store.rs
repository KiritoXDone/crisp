//! The first viewport stays at offset zero. Later strips are appended in capture
//! order, including prepends. Two on-disk indexes grow outwards from viewport
//! zero. Each caches just one strip for sequential export.
use std::{
    fs::File,
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    ops::Range,
};

use super::{BgraFrame, Chrome};

fn private_file() -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        // Do not write a single pixel until unlink has succeeded and the
        // handle confirms that no other name still refers to the file.
        let (file, path) = tempfile::NamedTempFile::new()?.into_parts();
        path.close()?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 0 || metadata.mode() & 0o777 != 0o600 {
            return Err(io::Error::other("scroll scratch file is not private"));
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        // Windows opens the file with exclusive sharing and delete-on-close.
        tempfile::tempfile()
    }
}

#[derive(Default, Clone, Copy)]
struct Strip {
    start: u32,
    end: u32,
    offset: u64,
}

struct Index {
    file: File,
    count: u32,
    rows: u32,
    cache: Strip,
}

impl Index {
    fn new() -> io::Result<Self> {
        Ok(Self {
            file: private_file()?,
            count: 0,
            rows: 0,
            cache: Strip::default(),
        })
    }

    fn append(&mut self, len: u32, offset: u64) -> io::Result<()> {
        let end = self.rows + len;
        self.file
            .seek(SeekFrom::Start(u64::from(self.count) * 16))?;
        self.file.write_all(&self.rows.to_le_bytes())?;
        self.file.write_all(&end.to_le_bytes())?;
        self.file.write_all(&offset.to_le_bytes())?;
        // Only publish the strip after all pixels and the index record exist.
        self.count += 1;
        self.rows = end;
        Ok(())
    }

    fn find(&mut self, row: u32) -> io::Result<Strip> {
        let (mut lo, mut hi) = (0, self.count);
        while !(self.cache.start..self.cache.end).contains(&row) {
            if lo == hi {
                return Err(io::Error::other("missing strip"));
            }
            let mid = lo + (hi - lo) / 2;
            self.file.seek(SeekFrom::Start(u64::from(mid) * 16))?;
            let mut buf = [0; 16];
            self.file.read_exact(&mut buf)?;
            self.cache = Strip {
                start: u32::from_le_bytes(buf[..4].try_into().unwrap()),
                end: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
                offset: u64::from_le_bytes(buf[8..].try_into().unwrap()),
            };
            if row < self.cache.start {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        Ok(self.cache)
    }
}

pub(super) struct Store {
    pixels: File,
    above: Index,
    below: Index,
    tail: u64,
}

impl Store {
    pub fn new(first: &[u8]) -> io::Result<Self> {
        let mut pixels = private_file()?;
        pixels.write_all(first)?;
        Ok(Self {
            pixels,
            above: Index::new()?,
            below: Index::new()?,
            tail: first.len() as u64,
        })
    }

    pub fn above(&self) -> u32 {
        self.above.rows
    }

    pub fn below(&self) -> u32 {
        self.below.rows
    }

    pub fn append(
        &mut self,
        frame: BgraFrame<'_>,
        crop: Chrome,
        rows: Range<u32>,
        prepend: bool,
    ) -> io::Result<()> {
        let count = rows.end - rows.start;
        self.pixels.seek(SeekFrom::Start(self.tail))?;
        let mut writer = BufWriter::with_capacity(256 * 1024, &mut self.pixels);
        for y in rows {
            writer.write_all(crop.row(frame, y))?;
        }
        writer.flush()?;
        let index = if prepend {
            &mut self.above
        } else {
            &mut self.below
        };
        index.append(count, self.tail)?;
        self.tail += u64::from(count) * u64::from(crop.width(frame.size())) * 4;
        Ok(())
    }

    /// y is in output coordinates. Only the original viewport has uncropped
    /// sides and contains the two stationary bands.
    pub fn read(
        &mut self,
        viewport: crisp_core::SizeU32,
        crop: Chrome,
        y: u32,
        row: &mut [u8],
    ) -> io::Result<()> {
        let first = crop.top + self.above();
        let last = self.above() + viewport.height - crop.bottom;
        let stride = row.len() as u64;
        let initial =
            |y: u32| (u64::from(y) * u64::from(viewport.width) + u64::from(crop.left)) * 4;
        let offset = if y < crop.top {
            initial(y)
        } else if y < first {
            let distance = first - 1 - y;
            let strip = self.above.find(distance)?;
            // Strip order reverses on prepend, pixel rows within a strip don't.
            strip.offset + u64::from(strip.end - 1 - distance) * stride
        } else if y < last {
            initial(y - self.above())
        } else if y < last + self.below() {
            let distance = y - last;
            let strip = self.below.find(distance)?;
            strip.offset + u64::from(distance - strip.start) * stride
        } else {
            initial(y - self.above() - self.below())
        };
        self.pixels.seek(SeekFrom::Start(offset))?;
        self.pixels.read_exact(row)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn scratch_files_are_private_and_unlinked() {
        let metadata = private_file().unwrap().metadata().unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        assert_eq!(metadata.nlink(), 0);
    }
}
