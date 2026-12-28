//! The coordinator alone owns the UI, capture state and counters. A separate
//! accept loop keeps status and eviction available while a lease is in flight.
mod ui;

use crisp_core::{Generation, LifecycleConfig, SessionId};
use crisp_ipc::{Channel, ControlListener, ErrorCode, Frame, Message, Snapshot, Status, probe};
use std::{
    io, process,
    sync::mpsc::{self, SyncSender},
    thread,
    time::{Duration, Instant},
};
use ui::Ui;

type Sender = SyncSender<Event>;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

struct Client {
    channel: Channel,
    request: Frame,
}

impl Client {
    fn reply(mut self, message: Message) {
        // A disconnected CLI must never tear down another client's session.
        let _ = self.request.reply(message).write(&mut self.channel);
    }
}

enum Event {
    Request(Client),
    Reply(SessionId, Frame),
    Disconnected(SessionId),
    Pressure,
    ListenFailed(io::Error),
}

fn accept_loop(listener: ControlListener, events: Sender) {
    loop {
        let mut channel = match listener.accept() {
            Ok(channel) => channel,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                ) =>
            {
                continue;
            }
            Err(err) => {
                let _ = events.send(Event::ListenFailed(err));
                return;
            }
        };
        if crisp_ipc::set_timeout(&channel, Some(Duration::from_secs(1))).is_err() {
            continue;
        }
        let Ok(request) = Frame::read(&mut channel) else {
            continue;
        };
        let client = Client { channel, request };
        if client.request.session_id != SessionId(0) || client.request.request_id == 0 {
            client.reply(Message::Error(ErrorCode::InvalidRequest));
            continue;
        }
        let shutdown = client.request.message == Message::Shutdown;
        if events.send(Event::Request(client)).is_err() || shutdown {
            return;
        }
    }
}

struct Pending {
    client: Client,
    start: Instant,
}

struct Agent {
    config: LifecycleConfig,
    events: Sender,
    ui: Option<Ui>,
    pending: Option<Pending>,
    generation: Generation,
    stats: Status,
}

impl Agent {
    fn status(&self) -> Message {
        Message::StatusResponse(Status {
            ui_pid: self.ui.as_ref().map(|ui| ui.child.id()),
            leases: self.ui.as_ref().map_or(0, |ui| ui.leases.count() as u32),
            ..self.stats
        })
    }

    fn stop_ui(&mut self, reason: Option<Message>) {
        let cancelled = reason.is_some();
        if let Some(ui) = self.ui.take() {
            if ui.reap(reason, self.config.pressure_eviction) {
                self.stats.clean_exits += 1;
            } else {
                self.stats.failed_exits += 1;
            }
        }
        if let Some(pending) = self.pending.take() {
            let code = if cancelled {
                ErrorCode::Cancelled
            } else {
                ErrorCode::UiDisconnected
            };
            pending.client.reply(Message::Error(code));
        }
    }

    fn wake(&mut self) -> io::Result<&mut Ui> {
        // Refresh the idle timer before materializing a new frame. A peer
        // can have closed its socket just before try_wait observes its exit.
        if let Some(ui) = &mut self.ui
            && (ui.child.try_wait()?.is_some() || ui.send(0, Message::Activate).is_err())
        {
            self.stop_ui(None);
        }
        if self.ui.is_none() {
            self.ui = Some(Ui::spawn()?);
        }
        Ok(self.ui.as_mut().unwrap())
    }

    fn start_capture(&mut self) -> io::Result<Instant> {
        let generation = self
            .generation
            .next()
            .ok_or_else(|| io::Error::other("generation exhausted"))?;
        self.generation = generation;
        let events = self.events.clone();
        let config = self.config;
        let ui = self.wake()?;
        // Child startup overlaps direct materialization. Include allocation,
        // painting, any remaining negotiation, fd transfer, mmap and first
        // pixel checks in handoff latency. No cached or heap-staged frame.
        let start = Instant::now();
        let desc = probe::descriptor(generation);
        let snapshot = Snapshot::create(desc, |pixels| probe::paint(generation, pixels))?;
        ui.negotiate(config, events)?;
        ui.send(generation.0, Message::SnapshotReady(desc))?;
        ui.leases.issue(snapshot)?.send(&ui.channel, &ui.child)?;
        Ok(start)
    }

    fn request(&mut self, client: Client) -> bool {
        let message = &client.request.message;
        let shutdown = *message == Message::Shutdown;
        let response = match message {
            Message::StatusRequest => self.status(),
            Message::Ping => Message::Pong,
            Message::MemoryPressure | Message::Shutdown => {
                self.stop_ui(Some(message.clone()));
                self.status()
            }
            Message::Activate => {
                let config = self.config;
                let events = self.events.clone();
                match self.wake().and_then(|ui| ui.negotiate(config, events)) {
                    Ok(()) => self.status(),
                    Err(_) => {
                        self.stop_ui(None);
                        Message::Error(ErrorCode::UiDisconnected)
                    }
                }
            }
            Message::CaptureRequest if self.pending.is_some() => Message::Error(ErrorCode::Busy),
            Message::CaptureRequest => match self.start_capture() {
                Ok(start) => {
                    self.pending = Some(Pending { client, start });
                    return true;
                }
                Err(err) => {
                    eprintln!("capture failed: {err}");
                    self.stop_ui(Some(Message::Shutdown));
                    Message::Error(ErrorCode::CaptureFailed)
                }
            },
            Message::Clip => Message::Error(ErrorCode::Unsupported),
            Message::Mcp => Message::Error(ErrorCode::PermissionDenied),
            _ => Message::Error(ErrorCode::InvalidRequest),
        };
        client.reply(response);
        !shutdown
    }

    fn acknowledge(&mut self, frame: Frame) -> io::Result<()> {
        let ui = self.ui.as_mut().unwrap();
        let Some(pending) = &self.pending else {
            return Err(io::Error::other("no active capture"));
        };
        if frame.session_id != ui.session || frame.request_id != self.generation.0 {
            return Err(io::Error::other("unexpected reply id"));
        }
        let elapsed_ns = pending.start.elapsed().as_nanos() as u64;
        match frame.message {
            Message::SnapshotMapped(key) => {
                ui.leases.mapped(key)?;
                self.stats.mapped += 1;
                self.stats.last_handoff_ns = elapsed_ns;
            }
            Message::SnapshotReleased(key) => {
                ui.leases.release(key)?;
                self.stats.released += 1;
                self.stats.last_release_ns = elapsed_ns;
                self.pending.take().unwrap().client.reply(self.status());
            }
            _ => return Err(io::Error::other("unexpected reply")),
        }
        Ok(())
    }

    fn serve(&mut self, receiver: mpsc::Receiver<Event>) -> io::Result<()> {
        loop {
            let event = if let Some(pending) = &self.pending {
                let remaining = CAPTURE_TIMEOUT.saturating_sub(pending.start.elapsed());
                if remaining.is_zero() {
                    self.stop_ui(None);
                    continue;
                }
                match receiver.recv_timeout(remaining) {
                    Ok(event) => event,
                    Err(_) => {
                        self.stop_ui(None);
                        continue;
                    }
                }
            } else {
                receiver.recv().map_err(io::Error::other)?
            };
            let current = self.ui.as_ref().map(|ui| ui.session);
            match event {
                Event::Request(client) => {
                    if !self.request(client) {
                        return Ok(());
                    }
                }
                Event::Pressure => self.stop_ui(Some(Message::MemoryPressure)),
                Event::Disconnected(session) if Some(session) == current => self.stop_ui(None),
                Event::Reply(session, frame) if Some(session) == current => {
                    if self.acknowledge(frame).is_err() {
                        self.stop_ui(Some(Message::Shutdown));
                    }
                }
                Event::ListenFailed(err) => return Err(err),
                // A previous child's reader may have queued EOF during eviction.
                _ => {}
            }
        }
    }
}

pub fn run(listener: ControlListener, config: LifecycleConfig) -> io::Result<()> {
    let (events, receiver) = mpsc::sync_channel(32);
    let requests = events.clone();
    thread::Builder::new()
        .name("control".into())
        .spawn(move || accept_loop(listener, requests))?;
    let pressure = events.clone();
    let _monitor = crisp_platform::watch_pressure(move || {
        let _ = pressure.send(Event::Pressure);
    })
    .map_err(|err| eprintln!("native memory pressure unavailable: {err}"))
    .ok();
    let mut agent = Agent {
        config,
        events,
        ui: None,
        pending: None,
        generation: Generation(0),
        stats: Status {
            agent_pid: process::id(),
            ..Status::default()
        },
    };
    let result = agent.serve(receiver);
    agent.stop_ui(Some(Message::Shutdown));
    result
}
