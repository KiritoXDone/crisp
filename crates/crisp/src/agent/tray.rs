use super::{Event, Sender};
use crisp_ipc::{CaptureMode, HistoryActionDto, Message};
use crisp_platform::{TrayAction, TrayController, TrayEvent, TrayHandle};
use std::{io, sync::mpsc, thread};

fn action(event: TrayEvent) -> Message {
    match event.action {
        TrayAction::CaptureRegion => Message::CaptureWithMode(CaptureMode::Region),
        TrayAction::CaptureFullDisplay => Message::CaptureWithMode(CaptureMode::FullMonitor),
        TrayAction::ScrollCapture => Message::CaptureSelectScroll,
        TrayAction::RecordRegion => Message::CaptureSelectRecord,
        TrayAction::RecallLastCapture => Message::CaptureRecall { offset: 0 },
        TrayAction::QuickTranslate => Message::QuickTranslateCapture,
        TrayAction::OpenDraw => Message::FullScreenDrawOpen,
        TrayAction::OpenHistory => Message::HistoryOpen,
        TrayAction::OpenShelf => Message::ShelfOpen,
        TrayAction::OpenCollage => Message::CollageOpen(vec![]),
        TrayAction::TogglePause => {
            Message::HistoryAction(HistoryActionDto::SetPaused(event.state.history_paused))
        }
        TrayAction::OpenSettings => Message::SettingsOpen,
        TrayAction::Quit => Message::Shutdown,
    }
}

fn dispatch(events: &Sender, controls: &mpsc::Sender<Message>, event: TrayEvent) {
    if matches!(event.action, TrayAction::TogglePause | TrayAction::Quit) {
        // Queue before waking. A full event queue already guarantees a wake.
        if controls.send(action(event)).is_ok() {
            let _ = events.try_send(Event::TrayWake);
        }
    } else {
        let _ = events.try_send(Event::Tray(action(event)));
    }
}

pub(super) fn run(
    events: Sender,
    controls: mpsc::Sender<Message>,
    serve: impl FnOnce(TrayHandle) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let refresh = events.clone();
    let menu = events.clone();
    let tray = TrayController::with_menu_open(
        Default::default(),
        move || {
            let _ = refresh.try_send(Event::TrayOpened);
        },
        move |event| {
            dispatch(&menu, &controls, event);
        },
    )?;
    let handle = tray.handle();
    let worker = thread::Builder::new()
        .name("coordinator".into())
        .spawn(move || {
            let result = serve(handle);
            handle.stop();
            result
        })?;
    tray.run()?;
    worker
        .join()
        .map_err(|_| io::Error::other("coordinator stopped"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crisp_platform::TrayMenuState;

    #[test]
    fn controls_survive_a_saturated_event_queue() {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Event::Foreground).unwrap();
        let (control, pending) = mpsc::channel();
        for action in [TrayAction::TogglePause, TrayAction::Quit] {
            dispatch(
                &tx,
                &control,
                TrayEvent {
                    action,
                    state: TrayMenuState {
                        history_paused: true,
                        capture_disabled: false,
                        history_count: 0,
                    },
                },
            );
        }
        assert!(matches!(rx.try_recv(), Ok(Event::Foreground)));
        assert_eq!(
            pending.try_recv().unwrap(),
            Message::HistoryAction(HistoryActionDto::SetPaused(true))
        );
        assert_eq!(pending.try_recv().unwrap(), Message::Shutdown);
    }

    #[test]
    fn menu_commands_match_their_cli_requests() {
        use TrayAction::*;
        for (item, message) in [
            (CaptureRegion, Message::CaptureWithMode(CaptureMode::Region)),
            (
                CaptureFullDisplay,
                Message::CaptureWithMode(CaptureMode::FullMonitor),
            ),
            (ScrollCapture, Message::CaptureSelectScroll),
            (RecordRegion, Message::CaptureSelectRecord),
            (RecallLastCapture, Message::CaptureRecall { offset: 0 }),
            (QuickTranslate, Message::QuickTranslateCapture),
            (OpenDraw, Message::FullScreenDrawOpen),
            (OpenHistory, Message::HistoryOpen),
            (OpenShelf, Message::ShelfOpen),
            (OpenCollage, Message::CollageOpen(vec![])),
            (OpenSettings, Message::SettingsOpen),
            (Quit, Message::Shutdown),
        ] {
            assert_eq!(
                action(TrayEvent {
                    action: item,
                    state: Default::default()
                }),
                message
            );
        }
        for history_paused in [false, true] {
            let state = TrayMenuState {
                history_paused,
                history_count: 17,
                capture_disabled: false,
            };
            assert_eq!(
                action(TrayEvent {
                    action: TogglePause,
                    state
                }),
                Message::HistoryAction(HistoryActionDto::SetPaused(history_paused))
            );
        }
    }
}
