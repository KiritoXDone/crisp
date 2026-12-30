//! Native smoke test. Uses only synthetic pixels and an isolated mock agent.
//! Run on a desktop with cargo run -p crisp-ui --example interactive_probe.
use crisp_core::{Generation, SessionId};
use crisp_ipc::{self as ipc, CaptureMode, Frame, Message, PinOpenDto, Snapshot, probe};
use std::{
    env, io,
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn frame(request_id: u64, message: Message) -> Frame {
    Frame {
        session_id: SessionId(9),
        request_id,
        message,
    }
}

// The window server can place or resize a pin between any two replies.
fn pin_reply(channel: &mut ipc::Channel) -> io::Result<Frame> {
    loop {
        let reply = Frame::read(&mut *channel)?;
        if reply.session_id != SessionId(9)
            || reply.request_id != 3
            || !matches!(reply.message, Message::PinLayout(_))
        {
            return Ok(reply);
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Exit {
    Idle,
    PressureWhileEditing,
    PressureWhileWarm,
    Pressure,
    Shutdown,
    Disconnect,
}

fn probe_host(end: Exit) -> io::Result<()> {
    println!("Checking {end:?}");
    let mut command = Command::new(env::current_exe()?);
    command.arg(if !matches!(end, Exit::Idle) {
        "interactive"
    } else {
        "managed"
    });
    let (mut child, mut channel) = ipc::spawn_ui(&mut command)?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    assert_eq!(
        Frame::read(&mut channel)?,
        Frame {
            session_id: SessionId(0),
            request_id: 0,
            message: Message::Hello(child.id())
        }
    );
    let ttl = if matches!(end, Exit::Idle) {
        400
    } else {
        25_000
    };
    frame(0, Message::Negotiated(ttl)).write(&mut channel)?;
    frame(
        1,
        Message::OverlayOpen {
            display_count: 2,
            mode: CaptureMode::FullMonitor,
            windows: vec![],
        },
    )
    .write(&mut channel)?;
    let mut descs = Vec::new();
    for i in 1..=2 {
        let mut desc = probe::descriptor(Generation(i));
        desc.width = 480;
        desc.height = 200;
        desc.stride = desc.width * 4;
        desc.byte_len = u64::from(desc.height * desc.stride);
        desc.physical_origin.x = (i as i32 - 1) * 480;
        let source = Snapshot::create(desc, |data| {
            for pixel in data.as_chunks_mut::<4>().0.iter_mut() {
                *pixel = [68, 43, 17, 255];
            }
        })?;
        let ready = frame(i, Message::SnapshotReady(desc));
        ready.write(&mut channel)?;
        source.send(&channel, &child)?;
        assert_eq!(
            Frame::read(&mut channel)?,
            ready.reply(Message::SnapshotMapped(desc.key()))
        );
        descs.push(desc);
    }
    if matches!(end, Exit::PressureWhileEditing) {
        frame(0, Message::EvictWhenIdle).write(&mut channel)?;
        frame(5, Message::Ping).write(&mut channel)?;
        assert_eq!(Frame::read(&mut channel)?, frame(5, Message::Pong));
    }
    let pin = frame(
        3,
        Message::PinOpen(PinOpenDto {
            pin_id: 7,
            title: "Synthetic pin".into(),
            snapshot_desc: Some(descs[1]),
            text_snippet: None,
            qr_payloads: vec![],
        }),
    );
    pin.write(&mut channel)?;
    frame(1, Message::OverlayCancel).write(&mut channel)?;
    assert_eq!(
        pin_reply(&mut channel)?,
        frame(1, Message::SnapshotReleased(descs[0].key()))
    );
    assert_eq!(pin_reply(&mut channel)?, frame(1, Message::OverlayClosed));
    thread::sleep(Duration::from_millis(550));
    frame(4, Message::Ping).write(&mut channel)?;
    assert_eq!(pin_reply(&mut channel)?, frame(4, Message::Pong));
    let start = Instant::now();
    match end {
        Exit::Disconnect => drop(channel),
        Exit::Shutdown => frame(0, Message::Shutdown).write(&mut channel)?,
        Exit::Pressure => frame(0, Message::MemoryPressure).write(&mut channel)?,
        Exit::Idle | Exit::PressureWhileEditing | Exit::PressureWhileWarm => {
            pin.reply(Message::PinClose(7)).write(&mut channel)?;
            assert_eq!(pin_reply(&mut channel)?, pin.reply(Message::PinClose(7)));
            assert_eq!(
                pin_reply(&mut channel)?,
                frame(2, Message::SnapshotReleased(descs[1].key()))
            );
            if matches!(end, Exit::PressureWhileWarm) {
                frame(0, Message::EvictWhenIdle).write(&mut channel)?;
            }
        }
    }
    let timeout = Duration::from_secs(2);
    loop {
        if let Some(status) = child.try_wait()? {
            assert!(status.success());
            assert!(start.elapsed() <= timeout, "interactive exit exceeded 2 s");
            break;
        }
        if start.elapsed() > timeout {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::other("interactive exit timeout"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    if matches!(end, Exit::Idle) {
        assert!(start.elapsed() >= Duration::from_millis(400));
    }
    Ok(())
}

// Start the child with an auxiliary window as the first message.
// No capture, actual recording, clipboard access or persistent storage.
fn probe_view(messages: Vec<Message>) -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.arg(if matches!(messages.first(), Some(Message::WelcomeOpen)) {
        "interactive"
    } else {
        "managed"
    });
    let (mut child, mut channel) = ipc::spawn_ui(&mut command)?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    assert_eq!(
        Frame::read(&mut channel)?.message,
        Message::Hello(child.id())
    );
    frame(0, Message::Negotiated(250)).write(&mut channel)?;
    for message in messages {
        let history = matches!(message, Message::HistoryOpen);
        frame(10, message).write(&mut channel)?;
        if history {
            // Wait for the first paint (organization queries) while the
            // agent deliberately leaves the history results outstanding.
            assert_eq!(
                Frame::read(&mut channel)?.message,
                Message::ClipboardStatusRequest
            );
            assert!(matches!(
                Frame::read(&mut channel)?.message,
                Message::HistorySearch(_)
            ));
            use ipc::HistoryOrgRequest::{ListFolders, ListTags, QueueStatus};
            for query in [QueueStatus, ListFolders, ListTags] {
                assert_eq!(
                    Frame::read(&mut channel)?.message,
                    Message::HistoryOrgRequest(query)
                );
            }
        }
    }
    frame(0, Message::EvictWhenIdle).write(&mut channel)?;
    thread::sleep(Duration::from_millis(450));
    frame(11, Message::Ping).write(&mut channel)?;
    assert_eq!(Frame::read(&mut channel)?, frame(11, Message::Pong));
    frame(12, Message::MemoryPressure).write(&mut channel)?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(2) {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::other("auxiliary panel eviction timeout"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.wait()?.success());
    Ok(())
}

fn main() -> io::Result<()> {
    match env::args().nth(1).as_deref() {
        Some("interactive") => crisp_ui::run_interactive_host().map_err(io::Error::other),
        Some("managed") => crisp_ui::run_managed(),
        _ => {
            for end in [
                Exit::Idle,
                Exit::PressureWhileEditing,
                Exit::PressureWhileWarm,
                Exit::Pressure,
                Exit::Shutdown,
                Exit::Disconnect,
            ] {
                probe_host(end)?;
            }
            println!("Checking auxiliary panels in isolation");
            for messages in [
                vec![Message::WelcomeOpen],
                vec![Message::HistoryOpen],
                vec![Message::ShelfOpen, Message::ShelfState(vec![])],
                vec![Message::FullScreenDrawOpen],
                vec![Message::CollageOpen(vec![])],
                vec![Message::RecordStatus {
                    frames: 20,
                    duration_ms: 333,
                    active: true,
                    output_path: None,
                }],
                vec![Message::ScrollCaptureStatus {
                    frames: 3,
                    height: 1200,
                    active: true,
                    output_path: None,
                }],
                vec![
                    Message::SettingsOpen,
                    Message::SettingsResponse(ipc::SettingsResponse::ActionRules(vec![])),
                    Message::SyncControlResponse(ipc::SyncControlResponse::Peers(vec![])),
                ],
            ] {
                println!("Checking {:?}", messages[0]);
                probe_view(messages)?;
            }
            println!(
                "Interactive panels, lease sharing, warm idle, pressure, shutdown and EOF passed"
            );
            Ok(())
        }
    }
}
