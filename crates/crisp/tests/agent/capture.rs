//! Real private IPC, shared snapshots, editor PNGs and isolated history. The
//! synthetic child never opens a desktop window or reads the system clipboard.
use super::*;
use crate::agent::{Event, history::private_tempdir};
use crisp_core::{AspectPreset, PointI32};
use crisp_document::BeautifyPreset;
use crisp_ui::editor::{EditorOverlay, Tool};
use crisp_ui::pin::PinWindowState;
use std::{sync::mpsc, time::Duration};

fn sample() -> io::Result<ClipboardSnapshot> {
    let mut image = Image {
        size: SizeU32 {
            width: 200,
            height: 100,
        },
        pixels: memmap2::MmapMut::map_anon(80_000)?,
    };
    image.pixels.fill(255);
    Ok(png_clipboard(Bytes::from(image.thumbnail()?)))
}

#[test]
fn derived_capture_keeps_parent_restrictions_when_sync_is_enabled() -> io::Result<()> {
    let data = private_tempdir()?;
    let (events, _replies) = mpsc::sync_channel(16);
    let mut agent = Agent::new(Default::default(), events, data.path().to_owned());
    #[cfg(feature = "sync")]
    {
        agent.sync.enabled = true;
    }
    let png = sample()?;
    let app = ForegroundAppIdentity::default();
    let mut original = crisp_history::NewEvent::new(1, crisp_history::Origin::Capture);
    original.source_app.bundle_id = Some("test.editor".into());
    original.source_app.exe = Some("editor".into());
    original.source_app.title = Some("private document".into());
    for (allowed, copied) in [(false, true), (true, false), (true, true)] {
        original.privacy_policy.allow_sync = allowed;
        let parent = agent.history()?.insert(&original).unwrap();
        let id = agent
            .record_capture(&app, &png, &[], Some(parent), copied)?
            .unwrap();
        let event = agent.history()?.get(id).unwrap().unwrap();
        assert_eq!(
            event.privacy_policy.allow_sync,
            allowed && copied && cfg!(feature = "sync")
        );
        assert_eq!(event.provenance_parent_id, Some(parent));
        assert_eq!(event.source_app.bundle_id, original.source_app.bundle_id);
        assert_eq!(event.source_app.exe, original.source_app.exe);
        assert_eq!(event.source_app.title, None);
        let private = ForegroundAppIdentity {
            executable: "KeePassXC".into(),
            ..Default::default()
        };
        assert_eq!(
            agent.record_capture(&private, &png, &[], Some(parent), copied)?,
            None
        );
    }
    // A normal file pin can lack both a source app and a history entry.
    let direct = agent.record_capture(&app, &png, &[], None, true)?.unwrap();
    let event = agent.history()?.get(direct).unwrap().unwrap();
    assert_eq!(event.provenance_parent_id, None);
    assert_eq!(event.privacy_policy.allow_sync, cfg!(feature = "sync"));
    // An OCR result arriving after expiry cannot resurrect the pixels or text.
    original.expiry_ms = Some(2);
    let expired = agent.history()?.insert(&original).unwrap();
    let span = ipc::OcrHighlightDto {
        text: "late OCR".into(),
        x: 0.,
        y: 0.,
        w: 10.,
        h: 10.,
        confidence: 1.,
    };
    assert_eq!(
        agent.record_capture(&app, &png, &[span], Some(expired), false)?,
        None
    );
    // The same copy was syncable above. A failed parent lookup must never
    // fall through to a fresh copy policy or create a transfer.
    agent.db = None;
    agent.vault = true;
    assert!(
        agent
            .prepare_capture(&app, &png, Some(direct), true)
            .is_err()
    );
    assert!(
        agent
            .record_capture(&app, &png, &[], Some(direct), true)
            .is_err()
    );
    #[cfg(feature = "sync")]
    assert!(agent.sync.session().is_none());
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    PasswordManager,
    Recall,
    ExternalFile,
}
const CASES: [Case; 3] = [Case::PasswordManager, Case::Recall, Case::ExternalFile];

#[test]
fn decorated_retry_preserves_capture_privacy_and_provenance() -> io::Result<()> {
    const HOST: &str = "agent::interactive::capture_tests::decorated_retry_preserves_capture_privacy_and_provenance";
    if let Some(root) = std::env::var_os("CRISP_EXPORT_ROOT") {
        return editor(Path::new(&root));
    }

    let data = private_tempdir()?;
    let (events, replies) = mpsc::sync_channel(16);
    let mut agent = Agent::new(Default::default(), events, data.path().to_owned());
    let mut source = ForegroundAppIdentity {
        bundle_id: Some("test.editor".into()),
        ..Default::default()
    };
    let parent = agent
        .record_capture(&source, &sample()?, &[], None, false)?
        .unwrap();
    source.bundle_id = Some("com.1password.1password".into());
    let exports = private_tempdir()?;
    let mut ui = Peer::spawn_with(
        ["--exact", HOST],
        Some(("CRISP_EXPORT_ROOT", exports.path())),
    )?;
    ui.exports = Some(exports);
    ui.negotiate(agent.config, agent.events.clone())?;
    let session = ui.session;
    agent.desktop.host = Some(ui);

    for case in CASES {
        match case {
            Case::PasswordManager => {
                let mut desc = ipc::probe::descriptor(agent.next()?);
                desc.physical_origin = PointI32 { x: -220, y: 43 };
                (desc.width, desc.height, desc.stride, desc.byte_len) = (200, 100, 800, 80_000);
                let snapshot = Snapshot::create(desc, |bytes| bytes.fill(255))?;
                agent.open_overlay(
                    std::mem::take(&mut source),
                    CaptureMode::FullMonitor,
                    vec![],
                    vec![snapshot],
                    OverlayIntent::Select,
                )?;
            }
            Case::Recall => {
                agent.recall(0)?;
            }
            Case::ExternalFile => {
                // A pin created with history paused has no persistent source.
                let path = data.path().join("input.png");
                fs::write(&path, &sample()?.native[0].bytes)?;
                agent.paused = true;
                agent.pin_input(None, path.to_str())?;
                agent.paused = false;
            }
        }
        while agent.desktop.overlay.is_some() || !agent.desktop.pin_sources.is_empty() {
            let Event::Reply(id, frame) = replies.recv_timeout(Duration::from_secs(10)).unwrap()
            else {
                panic!("capture editor disconnected before close");
            };
            assert_eq!(id, session);
            if matches!(frame.message, Message::SnapshotCommit { .. }) {
                assert_eq!(
                    agent.desktop_request(&frame.message),
                    Message::Error(ErrorCode::InvalidRequest)
                );
            }
            if let Message::PinClose(id) = frame.message
                && case == Case::Recall
            {
                // Delete the pin's original event while its editor still holds
                // the lease. A further explicit save must not restore history.
                let pinned = agent.desktop.pins[&id].as_ref().unwrap().event_id;
                let history = agent.history()?;
                let saved = history.capture_at(0).unwrap().unwrap();
                for (id, original) in [(pinned, parent), (saved, pinned)] {
                    let event = history.get(id).unwrap().unwrap();
                    assert_eq!(event.provenance_parent_id, Some(original));
                    assert_eq!(event.source_app.bundle_id.as_deref(), Some("test.editor"));
                }
                assert!(history.delete(pinned).unwrap());
            }
            if matches!(frame.message, Message::PinClose(_)) && case == Case::ExternalFile {
                // Simulate a vault writer lost to maintenance. The last PNG
                // will already be durable by the time the history write fails.
                agent.db = None;
                agent.vault = true;
            }
            if frame.message == Message::OverlayClosed {
                // An encoder can hold the mapping past the close. Late OCR
                // completions must lose the right to record immediately.
                let key = agent.desktop.overlay.as_ref().unwrap().displays[0].key();
                let request = frame.request_id;
                assert!(agent.desktop.commit_active(session, request, key));
                agent.desktop_reply(frame)?;
                assert!(!agent.desktop.commit_active(session, request, key));
            } else {
                agent.desktop_reply(frame)?;
            }
        }
        assert_eq!(agent.desktop.host.as_ref().unwrap().leases.count(), 0);
        agent.vault = false;
        let history = agent.history()?;
        let count = match case {
            Case::PasswordManager => 1,
            Case::Recall => 3,
            Case::ExternalFile => 5,
        };
        assert_eq!(history.count().unwrap(), count);
        assert!(agent.desktop.pins.is_empty());
    }
    agent.stop_desktop(None);
    assert_eq!(agent.stats.clean_exits, 1);
    Ok(())
}

fn receive_pin(channel: &ipc::Channel) -> io::Result<(Frame, Frame, PinWindowState)> {
    let opened = Frame::read(channel)?;
    let Message::PinOpen(ref pin) = opened.message else {
        panic!("missing pin");
    };
    let ready = Frame::read(channel)?;
    let Message::SnapshotReady(pinned) = ready.message else {
        panic!("missing pin snapshot");
    };
    assert_eq!(ready.request_id, pinned.generation.0);
    let mapping = ipc::ReadOnlySnapshot::receive(channel, &pinned)?;
    let pin = PinWindowState::new(pin.clone(), Some(mapping))?;
    ready
        .reply(Message::SnapshotMapped(pinned.key()))
        .write(channel)?;
    Ok((opened, ready, pin))
}

fn editor(root: &Path) -> io::Result<()> {
    let channel = ipc::inherited()?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    Frame {
        request_id: 0,
        session_id: SessionId(0),
        message: Message::Hello(std::process::id()),
    }
    .write(&channel)?;
    let hello = Frame::read(&channel)?;
    for case in CASES {
        let (opened, ready, mut pin) = if case == Case::ExternalFile {
            receive_pin(&channel)?
        } else {
            let private = case == Case::PasswordManager;
            let open = Frame::read(&channel)?;
            assert_eq!(open.session_id, hello.session_id);
            assert!(matches!(open.message, Message::OverlayOpen { .. }));
            if !private {
                assert_eq!(
                    Frame::read(&channel)?,
                    open.reply(Message::CaptureRecall { offset: 0 })
                );
            }
            let Message::SnapshotReady(desc) = Frame::read(&channel)?.message else {
                panic!("missing capture");
            };
            let source = ipc::ReadOnlySnapshot::receive(&channel, &desc)?;
            let send = |message| open.reply(message).write(&channel);
            send(Message::SnapshotMapped(desc.key()))?;
            let mut view = EditorOverlay::new(desc, source, vec![])?;
            view.select_monitor();
            view.set_tool(Tool::RedactBox);
            view.pointer_down(desc.physical_origin);
            view.pointer_up(desc.physical_origin.checked_offset(199, 99).unwrap())
                .unwrap();
            view.beautify.preset = Some(BeautifyPreset::Ocean);
            view.beautify.aspect = AspectPreset::Ratio1x1;
            let out = root.join(format!("capture-{private}.png"));
            let action = Action::SavePng(Some(out.to_str().unwrap().into()));
            let prepared = view.export(action)?;
            let decoration = ipc::SnapshotLayoutDto {
                generation: desc.generation,
                padded: true,
                aspect: AspectPreset::Ratio1x1,
            };
            let commit = |decoration| Message::SnapshotCommit {
                commit: prepared.dto.clone(),
                decoration,
            };
            // Bad geometry, stale frames and a raced save path all leave this
            // same source available. No retry may create an unowned import.
            for bad in [
                Message::OverlayCommit(prepared.dto.clone()),
                commit(ipc::SnapshotLayoutDto {
                    generation: Generation(99),
                    ..decoration
                }),
                commit(ipc::SnapshotLayoutDto {
                    padded: false,
                    ..decoration
                }),
            ] {
                send(bad)?;
                assert!(matches!(Frame::read(&channel)?.message, Message::Error(_)));
                assert!(!out.exists());
            }
            fs::write(&out, b"existing file")?;
            send(commit(decoration))?;
            assert!(matches!(Frame::read(&channel)?.message, Message::Error(_)));
            assert_eq!(fs::read(&out)?, b"existing file");
            fs::remove_file(&out)?;
            // Retry as a pin on the original capture.
            let mut pinned = prepared.dto.clone();
            pinned.action = Action::Pin;
            send(Message::SnapshotCommit {
                commit: pinned,
                decoration,
            })?;
            if !private {
                assert_eq!(Frame::read(&channel)?.message, Message::HistoryChanged);
            }
            let pin = receive_pin(&channel)?;
            let Message::OverlayResult(result) = Frame::read(&channel)?.message else {
                panic!("capture did not commit");
            };
            assert_eq!(result.event_id.is_none(), private);
            drop(view);
            send(Message::OverlayClosed)?;
            send(Message::SnapshotReleased(desc.key()))?;
            pin
        };
        let pinned = pin.descriptor().unwrap();
        let editor = pin.editor()?;
        for attempt in 0..3 {
            let closed = attempt == 2;
            if closed {
                opened.reply(pin.close().unwrap()).write(&channel)?;
            }
            let destination = root.join(format!("pin-{case:?}-{attempt}.png"));
            let result =
                editor.export(Action::SavePng(Some(destination.to_str().unwrap().into())))?;
            let request = Message::SnapshotCommit {
                commit: result.dto.clone(),
                decoration: ipc::SnapshotLayoutDto {
                    generation: pinned.generation,
                    padded: false,
                    aspect: AspectPreset::Auto,
                },
            };
            // A window request cannot assume ownership of its image lease.
            opened.reply(request.clone()).write(&channel)?;
            assert_eq!(
                Frame::read(&channel)?,
                opened.reply(Message::Error(ErrorCode::InvalidRequest))
            );
            assert!(!destination.exists());
            ready.reply(request).write(&channel)?;
            let recorded = case != Case::PasswordManager && !closed;
            if recorded {
                assert_eq!(Frame::read(&channel)?.message, Message::HistoryChanged);
            }
            let Message::OverlayResult(saved) = Frame::read(&channel)?.message else {
                panic!("pin did not save");
            };
            assert_eq!(saved.event_id.is_some(), recorded);
            assert_eq!(saved.saved_path.as_deref(), destination.to_str());
            assert_eq!(
                saved.message == OverlayResultDto::HISTORY_FAILED,
                case == Case::ExternalFile && closed
            );
            let image = Image::open(&destination)?;
            if case == Case::ExternalFile {
                assert_eq!(
                    image.size,
                    SizeU32 {
                        width: 200,
                        height: 100
                    }
                );
            } else {
                assert_eq!(
                    image.size,
                    SizeU32 {
                        width: 296,
                        height: 296
                    }
                );
                assert_eq!(
                    image.pixels.as_chunks::<4>().0[148 * 296 + 148],
                    [0, 0, 0, 255]
                );
            }
        }
        drop(editor);
        ready
            .reply(Message::SnapshotReleased(pinned.key()))
            .write(&channel)?;
    }
    Ok(())
}
