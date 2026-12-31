//! Single-flight worker. Reply only after release, even on recognition errors.
//! Completion runs back on the coordinator, never on the socket reader.
use super::{Agent, Peer, failure};
use crisp_core::SessionId;
use crisp_ipc::{ErrorCode, Frame, Message, Snapshot, VisionJobKind};
use std::{
    io,
    time::{Duration, Instant},
};

pub(super) type Completion = Box<dyn FnOnce(&mut Agent, Message)>;

struct Job {
    id: u64,
    deadline: Instant,
    reply: Option<Message>,
    complete: Completion,
    evict_when_idle: bool,
}

#[derive(Default)]
pub(super) struct Supervisor {
    peer: Option<Peer>,
    job: Option<Job>,
}

impl Supervisor {
    pub fn session(&self) -> Option<SessionId> {
        self.peer.as_ref().map(|p| p.session)
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.job.as_ref().map(|job| job.deadline)
    }

    pub fn leases(&self) -> u32 {
        self.peer.as_ref().map_or(0, |p| p.leases.count() as u32)
    }
}

impl Agent {
    pub(super) fn reclaim_idle_vision(&mut self) {
        if let Some(job) = &mut self.vision.job {
            job.evict_when_idle = true;
        } else {
            self.stop_vision(Some(Message::MemoryPressure));
        }
    }

    fn complete_vision(&mut self, reply: Message) {
        let job = self.vision.job.take().unwrap();
        if job.evict_when_idle {
            self.stop_vision(Some(Message::MemoryPressure));
        }
        (job.complete)(self, reply);
    }

    pub fn stop_vision(&mut self, reason: Option<Message>) {
        let error = if reason.is_some() {
            ErrorCode::Cancelled
        } else {
            ErrorCode::CaptureFailed
        };
        if let Some(peer) = self.vision.peer.take() {
            peer.reap(reason, self.config.pressure_eviction);
        }
        if let Some(job) = self.vision.job.take() {
            (job.complete)(self, Message::Error(error));
        }
    }

    pub fn analyze_file(
        &mut self,
        file: io::Result<std::fs::File>,
        kind: VisionJobKind,
        complete: Completion,
    ) {
        if !cfg!(feature = "vision") {
            return complete(self, Message::Error(ErrorCode::Unsupported));
        }
        if self.vision.job.is_some() {
            return complete(self, Message::Error(ErrorCode::Busy));
        }
        let result = file
            .and_then(|file| crate::image::Image::decode(io::BufReader::new(file)))
            .and_then(|image| image.snapshot(self.next()?));
        match result {
            Ok(snapshot) => self.recognize(snapshot, kind, vec![], complete),
            Err(e) => complete(self, failure(e)),
        }
    }

    pub fn recognize(
        &mut self,
        snapshot: Snapshot,
        kind: VisionJobKind,
        languages: Vec<String>,
        complete: Completion,
    ) {
        let id = snapshot.desc().generation.0;
        self.vision_job(
            id,
            Message::VisionRequest {
                job_id: id,
                kind,
                languages,
            },
            Some(snapshot),
            complete,
        );
    }

    pub fn vision_text(&mut self, request: Message, complete: Completion) {
        match self.next() {
            Ok(id) => self.vision_job(id.0, request, None, complete),
            Err(e) => complete(self, failure(e)),
        }
    }

    fn vision_job(
        &mut self,
        id: u64,
        request: Message,
        snapshot: Option<Snapshot>,
        complete: Completion,
    ) {
        if !cfg!(feature = "vision") {
            return complete(self, Message::Error(ErrorCode::Unsupported));
        }
        if self.vision.job.is_some() {
            return complete(self, Message::Error(ErrorCode::Busy));
        }
        let result = (|| -> io::Result<()> {
            if let Some(peer) = &mut self.vision.peer
                && peer.child.try_wait()?.is_some()
            {
                self.stop_vision(None);
            }
            if self.vision.peer.is_none() {
                self.vision.peer = Some(Peer::spawn_with(
                    ["worker", "vision"],
                    Some(("CRISP_DATA_DIR", &self.data)),
                )?);
            }
            let peer = self.vision.peer.as_mut().unwrap();
            peer.negotiate(self.config, self.events.clone())?;
            peer.send(id, request)?;
            if let Some(snapshot) = snapshot {
                peer.snapshot(snapshot)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.stop_vision(Some(Message::Shutdown));
            return complete(self, failure(e));
        }
        self.vision.job = Some(Job {
            id,
            deadline: Instant::now() + Duration::from_secs(55),
            reply: None,
            complete,
            evict_when_idle: false,
        });
    }

    pub fn vision_reply(&mut self, frame: Frame) -> io::Result<()> {
        let invalid = || io::Error::other("unexpected vision reply");
        let peer = self.vision.peer.as_mut().ok_or_else(invalid)?;
        let job = self.vision.job.as_mut().ok_or_else(invalid)?;
        if frame.session_id != peer.session || frame.request_id != job.id {
            return Err(invalid());
        }
        match frame.message {
            Message::TranslationInfo(_)
            | Message::TranslationModels(_)
            | Message::TranslationError(_)
            | Message::TranslationChoiceRequired(_)
            | Message::TranslationPackRequired(_)
            | Message::TranslateResponse { .. }
            | Message::MathResponse { .. }
            | Message::MathSvgResponse(_)
            | Message::Error(_)
                if peer.leases.count() == 0 =>
            {
                self.complete_vision(frame.message);
            }
            Message::SnapshotMapped(key) => {
                peer.leases.mapped(key)?;
                self.stats.mapped += 1;
            }
            Message::VisionResponse(response)
                if response.job_id == job.id && job.reply.is_none() =>
            {
                job.reply = Some(Message::VisionResponse(response))
            }
            Message::VisionError { job_id, code } if job_id == job.id && job.reply.is_none() => {
                job.reply = Some(Message::Error(code))
            }
            Message::SnapshotReleased(key) => {
                peer.leases.release(key)?;
                self.stats.released += 1;
                let reply = job.reply.take().ok_or_else(invalid)?;
                self.complete_vision(reply);
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/agent/settings.rs"]
mod settings;
