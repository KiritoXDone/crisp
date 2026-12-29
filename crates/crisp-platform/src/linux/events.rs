//! A private connection per subscription. Closing the only pipe writer
//! interrupts an idle poll without a timer or an X11 round trip.
use super::RustConnection;
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    io::{self, PipeReader, PipeWriter},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use x11rb::{connection::Connection as _, protocol::Event};

pub(crate) struct EventThread {
    wake: Option<PipeWriter>,
    stopping: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

pub(super) struct Listener {
    wake: PipeReader,
    stopping: Arc<AtomicBool>,
}

impl EventThread {
    pub(super) fn start(
        name: &str,
        run: impl FnOnce(Listener) + Send + 'static,
    ) -> io::Result<Self> {
        let (reader, writer) = io::pipe()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            wake: reader,
            stopping: stopping.clone(),
        };
        let worker = thread::Builder::new()
            .name(name.into())
            .spawn(move || run(listener))?;
        Ok(Self {
            wake: Some(writer),
            stopping,
            worker: Some(worker),
        })
    }
}

impl Listener {
    pub(super) fn listen(
        &self,
        conn: &RustConnection,
        mut dispatch: impl FnMut(Event),
    ) -> io::Result<()> {
        let mut fds = [
            PollFd::new(conn.stream(), PollFlags::IN),
            PollFd::new(&self.wake, PollFlags::IN),
        ];
        while !self.stopping.load(Ordering::Acquire) {
            // A synchronous reply can also buffer events inside x11rb. Drain
            // those before waiting and check cancellation even under a flood.
            if let Some(event) = conn.poll_for_event().map_err(io::Error::other)? {
                dispatch(event);
                continue;
            }
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(_) if !fds[1].revents().is_empty() => break,
                Ok(_)
                    if fds[0]
                        .revents()
                        .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) =>
                {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                Ok(_) => {}
            }
        }
        Ok(())
    }
}

impl Drop for EventThread {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        drop(self.wake.take());
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}
