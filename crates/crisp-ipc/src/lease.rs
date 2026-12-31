use crate::{LeaseKey, Snapshot, SnapshotDesc, invalid};
use crisp_core::{Generation, RectI32, SizeU32, SnapshotId};
use std::{collections::HashMap, io};

#[derive(Default)]
pub struct Generations(Option<Generation>);

impl Generations {
    pub fn accept(&mut self, desc: &SnapshotDesc) -> io::Result<()> {
        desc.validate()?;
        if self.0.is_some_and(|last| desc.generation <= last) {
            return Err(invalid("stale generation"));
        }
        self.0 = Some(desc.generation);
        Ok(())
    }
}

struct Lease {
    request_id: u64,
    snapshot: Snapshot,
    mapped: bool,
}

/// Owned by one authenticated peer. Dropping this book closes all of that
/// peer's handles, including leases for which no acknowledgement arrived.
#[derive(Default)]
pub struct Leases {
    generations: Generations,
    active: HashMap<SnapshotId, Lease>,
}

impl Leases {
    pub fn issue(&mut self, snapshot: Snapshot) -> io::Result<&Snapshot> {
        self.issue_for(snapshot.desc().generation.0, snapshot)
    }

    /// An overlay request can own multiple displays, each with its own generation.
    pub fn issue_for(&mut self, request_id: u64, snapshot: Snapshot) -> io::Result<&Snapshot> {
        let desc = snapshot.desc();
        if self.active.contains_key(&desc.id) {
            return Err(invalid("duplicate lease"));
        }
        self.generations.accept(&desc)?;
        Ok(&self
            .active
            .entry(desc.id)
            .or_insert(Lease {
                request_id,
                snapshot,
                mapped: false,
            })
            .snapshot)
    }

    pub fn request_id(&self, key: LeaseKey) -> Option<u64> {
        self.active
            .get(&key.id)
            .filter(|lease| lease.snapshot.desc().key() == key)
            .map(|lease| lease.request_id)
    }

    /// Only a live, acknowledged lease may supply a screenshot commit.
    pub fn mapped_snapshot(&self, key: LeaseKey, request_id: u64) -> Option<SnapshotDesc> {
        let lease = self.active.get(&key.id)?;
        let desc = lease.snapshot.desc();
        (lease.mapped && lease.request_id == request_id && desc.key() == key).then_some(desc)
    }

    fn lookup(&mut self, key: LeaseKey) -> io::Result<&mut Lease> {
        self.active
            .get_mut(&key.id)
            .filter(|lease| lease.snapshot.desc().key() == key)
            .ok_or_else(|| invalid("unknown or stale lease"))
    }

    pub fn mapped(&mut self, key: LeaseKey) -> io::Result<()> {
        let lease = self.lookup(key)?;
        if lease.mapped {
            return Err(invalid("duplicate mapping"));
        }
        #[cfg(windows)]
        lease.snapshot.mapped();
        lease.mapped = true;
        Ok(())
    }

    pub fn release(&mut self, key: LeaseKey) -> io::Result<()> {
        if !self.lookup(key)?.mapped {
            return Err(invalid("release before mapping"));
        }
        self.active.remove(&key.id);
        Ok(())
    }

    /// Duplicate a mapped lease for a second authenticated consumer without
    /// recopying its pixels. Each peer acknowledges its own generation.
    pub fn forward(&mut self, key: LeaseKey, generation: Generation) -> io::Result<Snapshot> {
        let lease = self.lookup(key)?;
        if !lease.mapped || generation <= key.generation {
            return Err(invalid("invalid forwarded lease"));
        }
        lease.snapshot.duplicate(generation)
    }

    /// Publish only the requested physical pixels to the next peer. A
    /// descriptor with shorter dimensions alone would still expose the rest
    /// of the underlying file/section (including the source row padding).
    pub fn forward_region(
        &mut self,
        key: LeaseKey,
        generation: Generation,
        region: RectI32,
    ) -> io::Result<Snapshot> {
        let snapshot = self.forward(key, generation)?;
        let desc = snapshot.desc();
        let canvas = RectI32 {
            origin: desc.physical_origin,
            size: SizeU32 {
                width: desc.width,
                height: desc.height,
            },
        };
        if canvas.intersection(region) != Some(region) {
            return Err(invalid("selection outside snapshot"));
        }
        // Validated by Snapshot::create: every row and every byte offset
        // within this rectangle fits in the original mapping.
        let bpp = desc.format.bytes_per_pixel();
        let stride = region.size.width * bpp;
        if region == canvas && stride == desc.stride {
            return Ok(snapshot);
        }
        let input = snapshot.read_only()?;
        let x = region.origin.x.abs_diff(canvas.origin.x) as usize * bpp as usize;
        let y = region.origin.y.abs_diff(canvas.origin.y) as usize;
        let cropped = SnapshotDesc {
            width: region.size.width,
            height: region.size.height,
            physical_origin: region.origin,
            stride,
            byte_len: u64::from(stride) * u64::from(region.size.height),
            ..desc
        };
        Snapshot::create(cropped, |output| {
            let rows = input.pixels().chunks_exact(desc.stride as usize).skip(y);
            for (src, dst) in rows.zip(output.chunks_exact_mut(stride as usize)) {
                dst.copy_from_slice(&src[x..x + stride as usize]);
            }
        })
    }

    pub fn count(&self) -> usize {
        self.active.len()
    }
}
