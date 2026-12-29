use super::{Agent, Client, Peer, failure};
use crate::sync_data::Transfer;
use crisp_clipboard::{ClipboardSnapshot, ForegroundAppIdentity};
use crisp_core::{EventId, PrivacyPolicy, SessionId};
use crisp_ipc::{
    ErrorCode, Frame, Message, SyncControlRequest as Request, SyncControlResponse as Reply,
};
use crisp_sync::{EchoFilter, Origin};
use std::{
    io,
    time::{Duration, Instant},
};

enum Target {
    Cli(Box<Client>),
    Ui(SessionId, u64),
}
impl Target {
    fn send(self, agent: &Agent, message: Message) {
        match self {
            Self::Cli(client) => client.reply(message),
            Self::Ui(session, id) if agent.desktop.session() == Some(session) => {
                let _ = agent.desktop.send(id, message);
            }
            _ => {}
        }
    }
}

struct Challenge {
    id: u64,
    request: u64,
    deadline: Instant,
}

#[derive(Default)]
pub(super) struct Supervisor {
    peer: Option<Peer>,
    pending: Option<(u64, Target, Request)>,
    probe: Option<(u64, Target)>,
    challenge: Option<Challenge>,
    pub(super) enabled: bool,
    paired: bool,
    echoes: EchoFilter,
}

impl Supervisor {
    fn approve(&mut self, token: &str) -> bool {
        if self
            .challenge
            .as_ref()
            .is_some_and(|c| c.deadline > Instant::now() && token == format!("{:016x}", c.id))
        {
            self.challenge = None;
            true
        } else {
            false
        }
    }

    pub fn session(&self) -> Option<SessionId> {
        self.peer.as_ref().map(|p| p.session)
    }
}

impl Agent {
    pub fn sync_cli(&mut self, client: Client) {
        let Message::SyncControlRequest(r) = client.request.message.clone() else {
            unreachable!()
        };
        self.sync_request(r, Target::Cli(Box::new(client)));
    }
    pub fn sync_ui(&mut self, session: SessionId, id: u64, r: Request) {
        self.sync_request(r, Target::Ui(session, id));
    }
    pub fn stop_sync(&mut self) {
        if let Some(peer) = self.sync.peer.take() {
            peer.reap(Some(Message::Shutdown), Duration::from_millis(100));
        }
        if let Some((_, target, _)) = self.sync.pending.take() {
            target.send(self, Message::Error(ErrorCode::Cancelled));
        }
        if let Some((_, target)) = self.sync.probe.take() {
            target.send(self, Message::Error(ErrorCode::Cancelled));
        }
        self.sync.enabled = false;
        self.sync.challenge = None;
        self.sync.paired = false;
    }

    fn sync_request(&mut self, r: Request, target: Target) {
        if r == Request::SetEnabled(false) {
            self.stop_sync();
            return target.send(
                self,
                Message::SyncControlResponse(Reply::Ack("disabled".into())),
            );
        }
        if matches!(r, Request::ProbePeer(_)) && !self.sync.enabled {
            return target.send(self, Message::Error(ErrorCode::PermissionDenied));
        }
        if self.sync.pending.is_some()
            || (self.sync.probe.is_some()
                && matches!(r, Request::ProbePeer(_) | Request::Pair { .. }))
        {
            return target.send(self, Message::Error(ErrorCode::Busy));
        }
        if self
            .sync
            .challenge
            .as_ref()
            .is_some_and(|c| c.deadline <= Instant::now())
        {
            self.sync.challenge = None;
        }
        if let Request::ConfirmSas { address, .. } = &r {
            if !self.sync.approve(address) {
                return target.send(self, Message::Error(ErrorCode::PermissionDenied));
            }
        } else if self.sync.challenge.is_some() {
            return target.send(self, Message::Error(ErrorCode::Busy));
        }
        let result = (|| -> io::Result<u64> {
            let id = self.next()?.0;
            if self.sync.peer.is_none() {
                self.sync.peer = Some(Peer::spawn_with(
                    ["worker", "sync"],
                    Some(("CRISP_SYNC_STATE", &self.data.join("sync"))),
                )?);
            }
            let peer = self.sync.peer.as_mut().unwrap();
            peer.negotiate(self.config, self.events.clone())?;
            peer.send(id, Message::SyncControlRequest(r.clone()))?;
            Ok(id)
        })();
        match result {
            Ok(id) if matches!(r, Request::ProbePeer(_)) => self.sync.probe = Some((id, target)),
            Ok(id) => self.sync.pending = Some((id, target, r)),
            Err(e) => {
                self.stop_sync();
                target.send(self, failure(e));
            }
        }
    }

    pub fn sync_reply(&mut self, mut frame: Frame) {
        if self.sync.session() == Some(frame.session_id)
            && self
                .sync
                .probe
                .as_ref()
                .is_some_and(|(id, _)| *id == frame.request_id)
        {
            let (_, target) = self.sync.probe.take().unwrap();
            return target.send(self, frame.message);
        }
        if self.sync.session() != Some(frame.session_id)
            || !self
                .sync
                .pending
                .as_ref()
                .is_some_and(|(id, _, _)| *id == frame.request_id)
        {
            // Pairing may have timed out since the prompt.
            if matches!(frame.message, Message::Error(_))
                && self.sync.session() == Some(frame.session_id)
                && self
                    .sync
                    .challenge
                    .as_ref()
                    .is_some_and(|c| c.request == frame.request_id)
            {
                self.sync.challenge = None;
            }
            return;
        }
        let (_, mut target, request) = self.sync.pending.take().unwrap();
        match (&request, &frame.message) {
            (
                _,
                Message::SyncControlResponse(
                    Reply::Status {
                        enabled,
                        paired_count,
                        ..
                    }
                    | Reply::RouteStatus {
                        enabled,
                        paired_count,
                        ..
                    },
                ),
            ) => {
                self.sync.enabled = *enabled;
                self.sync.paired = *paired_count > 0;
            }
            (
                Request::Pair { .. },
                Message::SyncControlResponse(Reply::SasPrompt { peer_id_hex, sas }),
            ) => {
                let id = crate::sync_data::challenge_id(&frame, peer_id_hex, sas);
                self.sync.challenge = Some(Challenge {
                    id,
                    request: frame.request_id,
                    deadline: Instant::now() + Duration::from_secs(25),
                });
                // CLI uses a one-shot session ID. Keep the desktop session intact.
                if let Target::Cli(client) = &mut target {
                    client.request.session_id = SessionId(id);
                } else {
                    frame.message = Message::SyncControlResponse(Reply::PairingChallenge {
                        peer_id_hex: peer_id_hex.clone(),
                        sas: sas.clone(),
                        challenge_id: format!("{id:016x}"),
                    });
                }
            }
            (
                Request::ConfirmSas { accepted: true, .. },
                Message::SyncControlResponse(Reply::Ack(_)),
            ) => self.sync.paired = true,
            _ => {}
        }
        if !self.sync.enabled {
            self.stop_sync();
        }
        target.send(self, frame.message);
    }

    pub fn sync_local(
        &mut self,
        snapshot: &ClipboardSnapshot,
        policy: PrivacyPolicy,
        origin: crisp_history::Origin,
        id: Option<EventId>,
        now: i64,
    ) {
        if !policy.allow_sync
            || !self.sync.enabled
            || !self.sync.paired
            || self.paused
            || self.sync.challenge.is_some()
            || self.sync.pending.as_ref().is_some_and(|(_, _, r)| {
                matches!(
                    r,
                    Request::Pair { .. } | Request::ConfirmSas { .. } | Request::Unpair(_)
                )
            })
        {
            return;
        }
        let origin = match origin {
            crisp_history::Origin::Clipboard => Origin::Clipboard,
            crisp_history::Origin::Capture => Origin::Capture,
            _ => return,
        };
        let Some(transfer) = Transfer::from_local(
            snapshot,
            policy,
            id.unwrap_or(EventId(now as u64)),
            now,
            origin,
        ) else {
            return;
        };
        if self.sync.echoes.is_echo(&transfer.item, Instant::now()) {
            return;
        }
        if let Some(peer) = &self.sync.peer
            && let Err(e) = transfer.send(&peer.channel, peer.session)
        {
            eprintln!("sync worker write: {e}");
            self.stop_sync();
        }
    }

    pub fn sync_remote(&mut self, session: SessionId, transfer: Transfer) -> io::Result<()> {
        if !self.sync.enabled
            || self.sync.session() != Some(session)
            || self.paused
            || !transfer.item.policy.allow_sync
        {
            return Ok(());
        }
        let peer = transfer.peer.ok_or(io::ErrorKind::InvalidData)?;
        let source = ForegroundAppIdentity {
            executable: format!(
                "sync/{}",
                peer.0
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ),
            ..Default::default()
        };
        let snapshot = transfer.snapshot()?;
        self.sync
            .echoes
            .record_received(&transfer.item, Instant::now());
        if transfer.item.policy.allow_history {
            self.record(crisp_history::Origin::Remote, &source, &snapshot, &[])?;
        }
        if let Some(board) = &mut self.clipboard {
            board.restore(snapshot, false)?;
        }
        Ok(())
    }
}

#[test]
fn confirmation_only_consumes_the_displayed_challenge() {
    let frame = Frame {
        session_id: SessionId(123),
        request_id: 1,
        message: Message::Pong,
    };
    let prompt =
        |frame: &Frame, peer: &str, sas: &str| crate::sync_data::challenge_id(frame, peer, sas);
    let token = prompt(&frame, "A", "123456");
    let mut state = Supervisor {
        challenge: Some(Challenge {
            id: token,
            request: 1,
            deadline: Instant::now() + Duration::from_secs(1),
        }),
        ..Default::default()
    };
    assert!(!state.approve("listen"));
    for invalid in [
        prompt(&frame, "B", "123456"),
        prompt(&frame, "A", "654321"),
        prompt(
            &Frame {
                request_id: 2,
                ..frame.clone()
            },
            "A",
            "123456",
        ),
        prompt(
            &Frame {
                session_id: SessionId(124),
                ..frame.clone()
            },
            "A",
            "123456",
        ),
    ] {
        assert!(!state.approve(&format!("{invalid:016x}")));
    }
    assert!(state.approve(&format!("{token:016x}")));
    assert!(!state.approve(&format!("{token:016x}")));
}
