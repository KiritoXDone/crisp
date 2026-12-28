//! One process, one private channel and one lease book per UI session.
use super::{Event, Sender};
use crisp_core::{LifecycleConfig, SessionId};
use crisp_ipc::{self as ipc, Channel, Frame, Leases, Message};
use std::{
    env, io,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

pub(super) struct Ui {
    pub child: Child,
    pub channel: Channel,
    pub session: SessionId,
    pub leases: Leases,
    ready: bool,
}

impl Ui {
    pub fn spawn() -> io::Result<Self> {
        let session = ipc::new_session()?;
        let (child, channel) =
            ipc::spawn_ui(Command::new(env::current_exe()?).args(["ui", "--managed"]))?;
        Ok(Self {
            child,
            channel,
            session,
            leases: Leases::default(),
            ready: false,
        })
    }

    pub fn send(&self, request_id: u64, message: Message) -> io::Result<()> {
        Frame {
            request_id,
            session_id: self.session,
            message,
        }
        .write(&mut &self.channel)
    }

    pub fn negotiate(&mut self, config: LifecycleConfig, events: Sender) -> io::Result<()> {
        if self.ready {
            return Ok(());
        }
        ipc::set_timeout(&self.channel, Some(Duration::from_secs(1)))?;
        let hello = Frame::read(&mut &self.channel)?;
        if hello.session_id != SessionId(0)
            || hello.request_id != 0
            || hello.message != Message::Hello(self.child.id())
        {
            return Err(io::Error::other("invalid UI hello"));
        }
        self.send(0, Message::Negotiated(config.warm_idle.as_millis() as u32))?;
        let mut reader = ipc::reply_reader(&self.channel)?;
        let session = self.session;
        // EOF wakes the coordinator even when no client is polling status.
        thread::Builder::new()
            .name("ui-replies".into())
            .spawn(move || {
                while let Ok(frame) = Frame::read(&mut reader) {
                    if events.send(Event::Reply(session, frame)).is_err() {
                        return;
                    }
                }
                let _ = events.send(Event::Disconnected(session));
            })?;
        self.ready = true;
        Ok(())
    }

    /// Bound the grace period even if a child is wedged or suspended.
    pub fn reap(mut self, reason: Option<Message>, budget: Duration) -> bool {
        let deadline = Instant::now() + budget.min(Duration::from_millis(500));
        if let Some(reason) = reason {
            let _ = self.send(0, reason);
        }
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return false;
                }
            }
        }
    }
}
