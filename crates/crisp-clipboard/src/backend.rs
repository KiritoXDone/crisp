use crate::{ClipboardSnapshot, Platform};
use std::{cell::RefCell, io, rc::Rc};

/// The agent is the sole writer for its local coordinator. Other processes may
/// change the OS sequence at any time, including while a projection is prepared.
pub trait ClipboardBackend {
    fn platform(&self) -> Platform;
    fn change_count(&self) -> io::Result<u64>;
    fn read(&self) -> io::Result<ClipboardSnapshot>;

    /// Stage data before the last sequence check. Return None on drift, never
    /// retry or adopt an observed foreign sequence as our own. Only a direct
    /// user copy may omit the expected sequence.
    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>>;
}

/// Clone to simulate another client of the same clipboard.
#[derive(Clone)]
pub struct MemoryClipboard {
    platform: Platform,
    state: Rc<RefCell<(u64, ClipboardSnapshot)>>,
}

impl MemoryClipboard {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            state: Rc::default(),
        }
    }
}

impl ClipboardBackend for MemoryClipboard {
    fn platform(&self) -> Platform {
        self.platform
    }

    fn change_count(&self) -> io::Result<u64> {
        Ok(self.state.borrow().0)
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        Ok(self.state.borrow().1.clone())
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        if snapshot.native.iter().any(|rep| rep.format.is_empty()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = self.state.borrow_mut();
        if expected.is_some_and(|n| n != state.0) {
            return Ok(None);
        }
        state.0 = state
            .0
            .checked_add(1)
            .ok_or_else(|| io::Error::other("clipboard sequence exhausted"))?;
        state.1 = snapshot.clone();
        Ok(Some(state.0))
    }
}
