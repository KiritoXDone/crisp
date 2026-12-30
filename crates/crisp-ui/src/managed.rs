//! Spikes 1–2 exercise process lifetime and immutable pixels without starting
//! a window server connection, a renderer, or the CPUI event loop.
use crisp_core::SessionId;
use crisp_ipc::{self as ipc, Frame, Generations, Message, ReadOnlySnapshot, probe};
use std::{io, process, time::Duration};

pub(crate) fn negotiate() -> io::Result<(ipc::Channel, SessionId, Duration)> {
    let mut channel = ipc::inherited()?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    Frame {
        request_id: 0,
        session_id: SessionId(0),
        message: Message::Hello(process::id()),
    }
    .write(&mut channel)?;
    let Frame {
        request_id: 0,
        session_id,
        message: Message::Negotiated(ttl_ms),
    } = Frame::read(&mut channel)?
    else {
        return Err(io::Error::other("expected UI negotiation"));
    };
    if session_id.0 == 0 || ttl_ms == 0 {
        return Err(io::Error::other("invalid UI session or idle timeout"));
    }
    Ok((channel, session_id, Duration::from_millis(ttl_ms.into())))
}

pub fn run() -> io::Result<()> {
    let (mut channel, session_id, ttl) = negotiate()?;
    let mut generations = Generations::default();
    ipc::set_timeout(&channel, Some(ttl))?;
    loop {
        let frame = match Frame::read(&mut channel) {
            Ok(frame) if frame.session_id == session_id => frame,
            Ok(_) => return Err(io::Error::other("wrong UI session")),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        match frame.message {
            Message::SnapshotReady(desc) if frame.request_id == desc.generation.0 => {
                generations.accept(&desc)?;
                let image = ReadOnlySnapshot::receive(&channel, &desc)?;
                probe::check_bounds(&desc, image.pixels())?;
                frame
                    .reply(Message::SnapshotMapped(desc.key()))
                    .write(&mut channel)?;
                probe::verify(&desc, image.pixels())?;
                drop(image);
                frame
                    .reply(Message::SnapshotReleased(desc.key()))
                    .write(&mut channel)?;
            }
            Message::OverlayOpen { .. }
            | Message::CaptureRecall { .. }
            | Message::CaptureSelectScroll
            | Message::CaptureSelectRecord
            | Message::QuickTranslateCapture
            | Message::HistoryOpen
            | Message::PinOpen(_)
            | Message::PinOpenFile(_)
            | Message::LiveRegionFrame(_)
            | Message::RecordPreviewReady(_)
            | Message::RecordPreviewWithAudio(_)
            | Message::RecordPausedState { .. }
            | Message::RecordStatus { .. }
            | Message::ScrollCaptureStatus { .. }
            | Message::CollageOpen(_)
            | Message::FullScreenDrawOpen
            | Message::ShelfOpen
            | Message::ShelfState(_)
            | Message::UiPreferencesState(_)
            | Message::SettingsOpen => {
                return crate::interactive::run(channel, session_id, ttl, generations, Some(frame))
                    .map_err(io::Error::other);
            }
            Message::Activate => continue,
            Message::MemoryPressure | Message::Shutdown => return Ok(()),
            _ => return Err(io::Error::other("unexpected UI message")),
        }
    }
}
