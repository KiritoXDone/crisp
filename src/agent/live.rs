//! The agent owns the session. The one-shot child owns acquisition, spool
//! and encoders. Only one job can compete for the display at a time.
use super::{Agent, Client, Peer, failure};
use crisp_ipc::{ErrorCode, Frame, Message};
use std::{io, time::Duration};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Sequence,
    Recording,
    Scroll,
}
pub(super) struct Job {
    pub peer: Peer,
    id: u64,
    kind: Kind,
    client: Option<Client>,
    stopping: bool,
    hud: Option<crisp_core::SessionId>,
}

impl Agent {
    pub(super) fn start_media(&mut self, client: Client) {
        if self.media.is_some() {
            return client.reply(Message::Error(ErrorCode::Busy));
        }
        let kind = match client.request.message {
            Message::ScrollCaptureStart { .. } => Kind::Scroll,
            _ if !cfg!(feature = "media") => {
                return client.reply(Message::Error(ErrorCode::Unsupported));
            }
            Message::RecordStart { .. } => Kind::Recording,
            _ => Kind::Sequence,
        };
        let start = (|| -> io::Result<_> {
            let id = self.next()?.0;
            let mut peer = if kind == Kind::Scroll {
                let dir = self.data.join("captures");
                let mut builder = std::fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.recursive(true).create(&dir)?;
                Peer::spawn_with(["worker", "scroll"], Some(("CRISP_SCROLL_DIR", &dir)))?
            } else {
                Peer::spawn(["worker", "media"])?
            };
            if let Err(e) = peer
                .negotiate(self.config, self.events.clone())
                .and_then(|_| peer.send(id, client.request.message.clone()))
            {
                peer.reap(Some(Message::Shutdown), self.config.pressure_eviction);
                return Err(e);
            }
            Ok((peer, id))
        })();
        match start {
            Ok((peer, id)) => {
                self.media = Some(Job {
                    peer,
                    id,
                    kind,
                    client: Some(client),
                    stopping: false,
                    hud: None,
                })
            }
            Err(e) => client.reply(failure(e)),
        }
    }

    pub(super) fn finish_media(&mut self, client: Option<Client>, ui: Option<(u64, Message)>) {
        let (owner, request) = match (&client, &ui) {
            (Some(c), _) => (None, &c.request.message),
            (_, Some((id, m))) => (Some(*id), m),
            _ => return,
        };
        let result = (|| -> io::Result<()> {
            let job = self.media.as_mut().ok_or(io::ErrorKind::NotFound)?;
            if owner.is_some_and(|id| id != job.id || job.hud != self.desktop.session())
                || !matches!(
                    (job.kind, request),
                    (Kind::Recording, Message::RecordStop { .. })
                        | (Kind::Scroll, Message::ScrollCaptureStop)
                )
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if job.stopping || job.client.is_some() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            job.peer.send(job.id, request.clone())?;
            job.stopping = true;
            Ok(())
        })();
        match result {
            Ok(()) => self.media.as_mut().unwrap().client = client,
            Err(e) => {
                let reply = failure(e);
                if let Some(c) = client {
                    c.reply(reply)
                } else if let Some(id) = owner {
                    let _ = self.desktop.send(id, reply);
                }
            }
        }
    }

    pub(super) fn stop_media(&mut self, reason: Option<Message>) {
        if let Some(mut job) = self.media.take() {
            let code = if reason.is_some() {
                ErrorCode::Cancelled
            } else {
                ErrorCode::CaptureFailed
            };
            job.peer.reap(reason, Duration::from_millis(100));
            if let Some(c) = job.client.take() {
                c.reply(Message::Error(code));
            }
            self.reset_live(job.kind);
        }
    }

    fn reset_live(&mut self, kind: Kind) {
        match kind {
            Kind::Scroll => self.scrolling = None,
            Kind::Recording => self.recording = None,
            Kind::Sequence => {}
        }
    }

    pub(super) fn media_reply(&mut self, frame: Frame) {
        let Some(mut job) = self.media.take() else {
            return;
        };
        let message = frame.message;
        let active = match (job.kind, &message) {
            (Kind::Sequence, Message::Pong) | (_, Message::Error(_)) => Some(false),
            (Kind::Recording, Message::RecordStatus { active, .. })
            | (Kind::Scroll, Message::ScrollCaptureStatus { active, .. }) => Some(*active),
            _ => None,
        };
        if active.is_none() || frame.session_id != job.peer.session || frame.request_id != job.id {
            self.media = Some(job);
            return self.stop_media(None);
        }
        let active = active.unwrap();
        if active && !job.stopping && job.client.is_some() {
            match self.interactive() {
                Ok(peer) => job.hud = Some(peer.session),
                Err(e) => eprintln!("capture HUD unavailable, use CLI stop: {e}"),
            }
        }
        if job.hud.is_some() && job.hud == self.desktop.session() {
            let _ = self.desktop.send(job.id, message.clone());
        }
        match message {
            Message::RecordStatus { .. } => self.recording = Some(message.clone()),
            Message::ScrollCaptureStatus { .. } => self.scrolling = Some(message.clone()),
            Message::Error(_) => self.reset_live(job.kind),
            _ => {}
        }
        if active {
            if !job.stopping
                && let Some(client) = job.client.take()
            {
                client.reply(message)
            }
            self.media = Some(job);
        } else {
            let clean = job.peer.reap(None, self.config.pressure_eviction);
            if let Some(client) = job.client {
                client.reply(if clean {
                    message
                } else {
                    Message::Error(ErrorCode::CaptureFailed)
                })
            }
        }
    }
}
