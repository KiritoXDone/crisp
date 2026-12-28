use crate::{LeaseKey, Snapshot, SnapshotDesc, invalid};
use crisp_core::{Generation, SnapshotId};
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
        let desc = snapshot.desc();
        if self.active.contains_key(&desc.id) {
            return Err(invalid("duplicate lease"));
        }
        self.generations.accept(&desc)?;
        Ok(&self
            .active
            .entry(desc.id)
            .or_insert(Lease {
                snapshot,
                mapped: false,
            })
            .snapshot)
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

    pub fn count(&self) -> usize {
        self.active.len()
    }
}
