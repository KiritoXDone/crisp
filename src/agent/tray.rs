use super::{Event, Sender};
use crisp_ipc::{CaptureMode, HistoryActionDto, Message};
use crisp_platform::{
    HotkeyAction, HotkeyKey, Modifiers, TrayAction, TrayController, TrayEvent, TrayHandle,
    register_hotkeys,
};
use std::{io, thread};

fn action(event: TrayEvent) -> Message {
    match event.action {
        TrayAction::CaptureRegion => Message::CaptureWithMode(CaptureMode::Region),
        TrayAction::CaptureFullDisplay => Message::CaptureWithMode(CaptureMode::FullMonitor),
        TrayAction::ClipboardHistory => Message::HistoryOpen,
        TrayAction::ToggleHistory => {
            Message::HistoryAction(HistoryActionDto::SetPaused(event.state.history_paused))
        }
        TrayAction::Quit => Message::Shutdown,
    }
}

pub(super) fn run(
    events: Sender,
    serve: impl FnOnce(TrayHandle) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let menu = events.clone();
    let tray = TrayController::new(Default::default(), move |event| {
        let _ = menu.try_send(Event::Tray(action(event)));
    })?;
    let modifiers = Modifiers {
        cmd_or_ctrl: true,
        alt: true,
        ..Default::default()
    };
    let specs = [
        HotkeyAction::CaptureRegion.spec(modifiers, HotkeyKey::Letter('A')),
        HotkeyAction::CaptureFullDisplay.spec(modifiers, HotkeyKey::Letter('S')),
        HotkeyAction::ClipboardHistory.spec(modifiers, HotkeyKey::Letter('V')),
    ];
    let _keys = register_hotkeys(&specs, move |key| {
        let message = match key.id {
            1 => Message::CaptureWithMode(CaptureMode::Region),
            2 => Message::CaptureWithMode(CaptureMode::FullMonitor),
            3 => Message::HistoryOpen,
            _ => return,
        };
        let _ = events.try_send(Event::Tray(message));
    })
    .map_err(|e| eprintln!("global hotkeys unavailable, use the menu: {e}"))
    .ok();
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
