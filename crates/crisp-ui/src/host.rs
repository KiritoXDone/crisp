//! Standalone Phase 0 capture path. The agent's managed synthetic probe stays independent.
//! The coordinator owns acquisition. Only the receiver creates overlay windows.
use crate::overlay::Overlay;
use cpui::{App, AppControl, Frame, Options, Rect, Ui, Window};
use crisp_core::{Availability, Generation, SessionId};
use crisp_ipc::{
    self as ipc, Channel, Frame as Control, Generations, Leases, Message, ReadOnlySnapshot,
};
use crisp_platform::{DisplayInfo, Native, Platform};
use std::{
    cell::RefCell,
    io,
    process::{self, Command},
    rc::Rc,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn capture(verify: bool) -> io::Result<()> {
    let access = Native.capabilities().screen_capture;
    if access != Availability::Available {
        return Err(io::Error::other(format!("screen capture: {access:?}")));
    }
    let _prior = Native.frontmost()?;
    transfer(&Native.displays()?, verify, |display, generation| {
        Native
            .capture(display, generation)
            .map_err(|e| io::Error::other(format!("screen acquisition: {e:?}")))
    })
}

/// Explicit, noninteractive transport and window smoke test. Never reached
/// from the real capture path, including when permission is denied.
pub(super) fn verify_fixture() -> io::Result<()> {
    println!("source=synthetic");
    transfer(&Native.displays()?, true, |display, generation| {
        let desc = display.descriptor(generation)?;
        ipc::Snapshot::create(desc, |pixels| Overlay::paint_fixture(pixels, desc.stride))
    })
}

fn transfer(
    displays: &[DisplayInfo],
    verify: bool,
    acquire: impl Fn(&DisplayInfo, Generation) -> io::Result<ipc::Snapshot>,
) -> io::Result<()> {
    if displays.is_empty() {
        return Err(io::Error::other("no active monitors"));
    }
    let session_id = ipc::new_session()?;
    let start = Instant::now();
    let (mut child, mut channel) =
        ipc::spawn_ui(Command::new(std::env::current_exe()?).arg("ui").env(
            "CRISP_OVERLAY",
            if verify { "verify-receive" } else { "receive" },
        ))?;
    let result = (|| -> io::Result<()> {
        ipc::set_timeout(&channel, Some(TIMEOUT))?;
        let mut leases = Leases::default();
        let mut replies = Vec::new();
        for (i, display) in displays.iter().enumerate() {
            let generation = Generation(i as u64 + 1);
            // Start acquiring before waiting for the child's CPUI startup.
            let snapshot = acquire(display, generation)?;
            if i == 0 {
                let hello = Control::read(&mut channel)?;
                if hello
                    != (Control {
                        request_id: 0,
                        session_id: SessionId(0),
                        message: Message::Hello(child.id()),
                    })
                {
                    return Err(io::Error::other("unexpected overlay peer"));
                }
                Control {
                    request_id: 0,
                    session_id,
                    message: Message::Negotiated(25_000),
                }
                .write(&mut channel)?;
            }
            let image = leases.issue(snapshot)?;
            let desc = image.desc();
            let request = Control {
                session_id,
                request_id: generation.0,
                message: Message::SnapshotReady(desc),
            };
            request.write(&mut channel)?;
            image.send(&channel, &child)?;
            if Control::read(&mut channel)? != request.reply(Message::SnapshotMapped(desc.key())) {
                return Err(io::Error::other("invalid overlay acknowledgment"));
            }
            leases.mapped(desc.key())?;
            replies.push((
                request.reply(Message::SnapshotReleased(desc.key())),
                desc.key(),
            ));
        }
        if verify {
            println!(
                "mapped_displays={} spawn_through_mapping_ms={:.3}",
                displays.len(),
                start.elapsed().as_secs_f64() * 1000.
            );
        }
        // Do not show any panel until the last monitor is frozen.
        Control {
            request_id: 0,
            session_id,
            message: Message::Activate,
        }
        .write(&mut channel)?;
        if !verify {
            ipc::set_timeout(&channel, None)?;
        }
        for (expected, key) in replies {
            if Control::read(&mut channel)? != expected {
                return Err(io::Error::other("invalid overlay release"));
            }
            leases.release(key)?;
        }
        Ok(())
    })();
    drop(channel);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other("overlay exited unsuccessfully"));
    }
    Ok(())
}

#[derive(Default)]
struct Panels {
    scenes: Vec<Overlay>,
    releases: Vec<Control>,
}

impl Panels {
    fn read(&mut self, channel: &mut Channel) -> io::Result<()> {
        Control {
            request_id: 0,
            session_id: SessionId(0),
            message: Message::Hello(process::id()),
        }
        .write(&mut *channel)?;
        let Control {
            request_id: 0,
            session_id,
            message: Message::Negotiated(1..),
        } = Control::read(&mut *channel)?
        else {
            return Err(io::Error::other("overlay negotiation failed"));
        };
        let mut generations = Generations::default();
        loop {
            let control = Control::read(&mut *channel)?;
            if session_id.0 == 0 || control.session_id != session_id {
                return Err(io::Error::other("wrong overlay session"));
            }
            match control.message {
                Message::SnapshotReady(desc) if control.request_id == desc.generation.0 => {
                    generations.accept(&desc)?;
                    let source = ReadOnlySnapshot::receive(channel, &desc)?;
                    self.scenes.push(Overlay::new(desc, source)?);
                    self.releases
                        .push(control.reply(Message::SnapshotReleased(desc.key())));
                    control
                        .reply(Message::SnapshotMapped(desc.key()))
                        .write(&mut *channel)?;
                }
                Message::Activate if control.request_id == 0 && !self.scenes.is_empty() => {
                    return Ok(());
                }
                _ => return Err(io::Error::other("invalid overlay control frame")),
            }
        }
    }
}

struct Host {
    channel: Rc<RefCell<Channel>>,
    panels: Rc<RefCell<Panels>>,
    error: Rc<RefCell<Option<io::Error>>>,
    verify: bool,
    opened: bool,
    painted: Vec<bool>,
    waker: Option<cpui::Waker>,
}

impl App for Host {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.opened {
            self.opened = true;
            let mut panels = self.panels.borrow_mut();
            if let Err(err) = panels.read(&mut self.channel.borrow_mut()) {
                self.error.replace(Some(err));
                app.quit();
                return;
            }
            self.waker = Some(app.waker());
            self.painted = vec![false; panels.scenes.len()];
            for (i, scene) in panels.scenes.iter().enumerate() {
                app.open_window(Window::named(i), scene.options());
            }
            app.waker().wake();
        } else if app.windows().len() != self.painted.len() {
            if self.painted.iter().any(|v| !*v) {
                self.error
                    .replace(Some(io::Error::other("overlay window creation failed")));
            }
            app.quit();
        } else if self.verify && self.painted.iter().all(|v| *v) && self.waker.take().is_some() {
            println!("painted_monitors={}", self.painted.len());
            app.quit();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let Some(i) = (0..self.painted.len()).find(|i| Window::named(*i) == ui.window()) else {
            return;
        };
        self.panels.borrow_mut().scenes[i].declare(ui, i as u32, !self.verify);
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.panels.borrow_mut().scenes[tag as usize].draw(frame, rect);
        if !std::mem::replace(&mut self.painted[tag as usize], true)
            && self.verify
            && let Some(waker) = &self.waker
        {
            waker.wake();
        }
    }
}

pub(super) fn receive(verify: bool) -> Result<(), cpui::Error> {
    let channel = Rc::new(RefCell::new(ipc::inherited()?));
    ipc::set_timeout(&channel.borrow(), Some(TIMEOUT))?;
    let panels = Rc::new(RefCell::new(Panels::default()));
    let error = Rc::new(RefCell::new(None));
    cpui::run_in_background(
        Options::default().nonactivating(),
        Host {
            channel: channel.clone(),
            panels: panels.clone(),
            error: error.clone(),
            opened: false,
            verify,
            painted: Vec::new(),
            waker: None,
        },
    )?;
    if let Some(err) = error.take() {
        return Err(err.into());
    }
    let mut panels = panels.borrow_mut();
    panels.scenes.clear();
    for release in &panels.releases {
        release.write(&mut *channel.borrow_mut())?;
    }
    Ok(())
}
