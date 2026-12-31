//! One process, one private channel and one lease book per child session.
use super::{Event, Sender};
use crisp_core::{LifecycleConfig, SessionId};
use crisp_ipc::{self as ipc, Channel, Frame, Leases, Message};
use std::{
    env, io,
    process::{Child, Command},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

// Cancellation must reach SQLite while the coordinator is still in the query.
// The channel reader owns this list for one session. Only the bounded event
// queue and the currently running search keep tokens alive.
#[derive(Default)]
struct Searches(Vec<(u64, Weak<AtomicBool>)>);

impl Searches {
    fn start(&mut self, id: u64) -> Arc<AtomicBool> {
        self.0.retain(|(_, token)| token.strong_count() != 0);
        let cancel = Arc::new(AtomicBool::new(false));
        self.0.push((id, Arc::downgrade(&cancel)));
        cancel
    }

    fn cancel(&self, id: u64) {
        for (request, token) in &self.0 {
            if *request == id
                && let Some(cancel) = token.upgrade()
            {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for Searches {
    fn drop(&mut self) {
        for (_, token) in &self.0 {
            if let Some(cancel) = token.upgrade() {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

pub(super) struct Peer {
    pub child: Child,
    pub channel: Channel,
    pub session: SessionId,
    pub leases: Leases,
    ready: bool,
    #[cfg(feature = "sync")]
    sync: bool,
    pub exports: Option<tempfile::TempDir>,
}

impl Peer {
    pub fn spawn(args: [&str; 2]) -> io::Result<Self> {
        Self::spawn_with(args, None)
    }
    pub fn spawn_with(args: [&str; 2], env: Option<(&str, &std::path::Path)>) -> io::Result<Self> {
        let session = ipc::new_session()?;
        let mut cmd = Command::new(env::current_exe()?);
        // Unit tests re-enter the test harness in the child. There is no
        // synthetic capture switch in the shipped executable.
        #[cfg(all(test, feature = "media"))]
        let args = if matches!(args, ["worker", "scroll" | "media"]) {
            cmd.env("CRISP_TEST_LIVE_SOURCE", "1");
            ["--exact", "agent::live::tests::worker"]
        } else {
            args
        };
        cmd.args(args)
            .env_remove("CRISP_VAULT_PASSPHRASE")
            .env_remove("CRISP_VAULT_PASSPHRASE_FILE");
        if args != ["worker", "vision"] {
            cmd.env_remove("CRISP_TRANSLATE_API_KEY")
                .env_remove("CRISP_TRANSLATE_API_KEY_FILE");
        }
        if let Some((key, value)) = env {
            cmd.env(key, value);
        }
        let exports = if args == ["ui", "--interactive"] {
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let dir = builder.prefix("crisp-exports-").tempdir()?;
            cmd.env("CRISP_EXPORT_ROOT", dir.path());
            Some(dir)
        } else {
            None
        };
        let (child, channel) = if args[0] == "worker" {
            ipc::spawn_worker(&mut cmd)?
        } else {
            ipc::spawn_ui(&mut cmd)?
        };
        Ok(Self {
            child,
            channel,
            session,
            leases: Leases::default(),
            ready: false,
            #[cfg(feature = "sync")]
            sync: args == ["worker", "sync"],
            exports,
        })
    }

    pub fn send(&self, request_id: u64, message: Message) -> io::Result<()> {
        let frame = Frame {
            request_id,
            session_id: self.session,
            message,
        };
        match frame.message {
            Message::HistorySearchResults(_)
            | Message::HistoryOrgResponse(_)
            | Message::ShelfState(_) => frame.write_reply(&self.channel),
            _ => frame.write(&self.channel),
        }
    }

    pub fn snapshot(&mut self, snapshot: ipc::Snapshot) -> io::Result<()> {
        self.snapshot_for(snapshot.desc().generation.0, snapshot)
    }

    pub fn snapshot_for(&mut self, request_id: u64, snapshot: ipc::Snapshot) -> io::Result<()> {
        let desc = snapshot.desc();
        let lease = self.leases.issue_for(request_id, snapshot)?;
        Frame {
            request_id,
            session_id: self.session,
            message: Message::SnapshotReady(desc),
        }
        .write(&self.channel)?;
        lease.send(&self.channel, &self.child)
    }

    pub fn negotiate(&mut self, config: LifecycleConfig, events: Sender) -> io::Result<()> {
        if self.ready {
            return Ok(());
        }
        let hello = ipc::read_until(&self.channel, Instant::now() + Duration::from_secs(1))?;
        if hello.session_id != SessionId(0)
            || hello.request_id != 0
            || hello.message != Message::Hello(self.child.id())
        {
            return Err(io::Error::other("invalid child hello"));
        }
        self.send(0, Message::Negotiated(config.warm_idle.as_millis() as u32))?;
        let mut reader = ipc::reply_reader(&self.channel)?;
        let session = self.session;
        #[cfg(feature = "sync")]
        let sync = self.sync;
        // EOF wakes the coordinator even when no client is polling status.
        thread::Builder::new()
            .name("child-replies".into())
            .spawn(move || {
                let mut searches = Searches::default();
                while let Ok(frame) = Frame::read(&mut reader) {
                    if frame.session_id == session {
                        match frame.message {
                            Message::HistorySearch(_)
                            | Message::HistoryBrowse { .. }
                            | Message::HistorySemantic { .. }
                            | Message::HistoryOrgRequest(
                                ipc::HistoryOrgRequest::SemanticSearch { .. },
                            ) => {
                                let token = searches.start(frame.request_id);
                                let event = Event::HistorySearch(frame, token);
                                if events.send(event).is_err() {
                                    return;
                                }
                                continue;
                            }
                            Message::HistorySearchCancel => {
                                searches.cancel(frame.request_id);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    #[cfg(feature = "sync")]
                    if sync
                        && frame.session_id == session
                        && frame.request_id == 0
                        && let Message::SyncManifest(ref manifest) = frame.message
                    {
                        let Ok(data) = crate::sync_data::Transfer::read(manifest, &reader) else {
                            break;
                        };
                        if events.send(Event::Remote(session, Box::new(data))).is_err() {
                            return;
                        }
                        continue;
                    }
                    // Do not consume the SCM_RIGHTS marker (or the Windows
                    // section identity) as the next frame header.
                    if matches!(frame.message, Message::SnapshotReady(_)) {
                        let (resume, wait) = std::sync::mpsc::channel();
                        if events.send(Event::Preview(session, frame, resume)).is_err()
                            || wait.recv().is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    if events.send(Event::Reply(session, frame)).is_err() {
                        return;
                    }
                }
                drop(searches);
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
