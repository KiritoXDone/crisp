use super::Agent;
use crate::image::Image;
use crisp_clipboard::{Bytes, ClipboardSnapshot, NativeRepresentation, Platform};
use crisp_history::{Origin, Payload, SavedPin};
use crisp_ipc::{
    self as ipc, Message, PinWorkspaceRequest as Request, PinWorkspaceResponse as Response,
};
use std::io;

impl Agent {
    pub(super) fn pin_input(
        &mut self,
        text: Option<String>,
        path: Option<&str>,
    ) -> io::Result<Message> {
        let (format, bytes, image) = if let Some(path) = path {
            let bytes = crate::image::read(std::fs::File::open(path)?)?;
            let image = Image::decode(io::Cursor::new(&bytes))?;
            ("public.png", bytes, Some(image))
        } else {
            (
                "public.utf8-plain-text",
                Bytes::from(text.clone().ok_or(io::ErrorKind::InvalidInput)?),
                None,
            )
        };
        let snapshot = ClipboardSnapshot {
            native: vec![NativeRepresentation::new(Platform::MacOs, 0, format, bytes)],
        };
        let event = self.record(Origin::Pin, &Default::default(), &snapshot, &[])?;
        self.pin_event(text, image.as_ref(), event)
    }

    pub(super) fn workspace(&mut self, request: &Request) -> io::Result<Message> {
        let response = match request {
            Request::Save(name) => {
                let pins = self
                    .desktop
                    .pins
                    .values()
                    .cloned()
                    .collect::<Option<Vec<SavedPin>>>()
                    .ok_or(io::ErrorKind::PermissionDenied)?;
                self.history()?
                    .save_workspace(name, &pins)
                    .map_err(io::Error::other)?;
                Response::Ack(format!("Saved {} pins", pins.len()))
            }
            Request::List => Response::Workspaces(
                self.history()?
                    .list_workspaces()
                    .map_err(io::Error::other)?,
            ),
            Request::Restore(name) => {
                let pins = self
                    .history()?
                    .load_workspace(name)
                    .map_err(io::Error::other)?
                    .ok_or(io::ErrorKind::NotFound)?;
                let count = pins.len();
                for pin in pins {
                    let image = if pin.text_snippet.is_none() {
                        let db = self.history()?;
                        let event = db
                            .get(pin.event_id)
                            .map_err(io::Error::other)?
                            .ok_or(io::ErrorKind::NotFound)?;
                        let png = event
                            .native
                            .into_iter()
                            .find(|n| {
                                matches!(n.format_name.as_str(), "public.png" | "image/png" | "PNG")
                            })
                            .ok_or(io::ErrorKind::Unsupported)?;
                        let bytes = match png.payload {
                            Payload::Inline(bytes) => Bytes::from(bytes),
                            Payload::Blob { hash, .. } => {
                                Bytes::from_owner(db.read_blob(hash).map_err(io::Error::other)?)
                            }
                        };
                        Some(Image::decode(io::Cursor::new(bytes))?)
                    } else {
                        None
                    };
                    self.open_pin(pin.text_snippet.clone(), image.as_ref(), None, Some(pin))?;
                }
                Response::Ack(format!("Restored {count} pins"))
            }
        };
        Ok(Message::PinWorkspaceResponse(response))
    }

    pub(super) fn shelf(&mut self, message: &Message) -> io::Result<Message> {
        let db = self.history()?;
        match message {
            Message::ShelfAdd(id) => {
                let ids = db.shelf_list().map_err(io::Error::other)?;
                if ids.len() >= ipc::MAX_HITS && !ids.contains(id) {
                    return Err(io::Error::other("shelf full"));
                }
                db.shelf_add(*id).map_err(io::Error::other)?;
            }
            Message::ShelfRemove(id) => {
                db.shelf_remove(*id).map_err(io::Error::other)?;
            }
            Message::ShelfClear => db.shelf_clear().map_err(io::Error::other)?,
            Message::ShelfOpen => {}
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        let ids = db.shelf_list().map_err(io::Error::other)?;
        Ok(Message::ShelfState(self.hits(ids)?))
    }

    pub(super) fn open_view(&mut self, message: &Message) -> io::Result<Message> {
        let id = self.next()?.0;
        let command = if matches!(message, Message::ShelfOpen) {
            self.shelf(message)?
        } else {
            message.clone()
        };
        if !matches!(message, Message::FullScreenDrawClose) || self.desktop.host.is_some() {
            self.interactive()?.send(id, command.clone())?;
        }
        Ok(if matches!(command, Message::ShelfState(_)) {
            command
        } else {
            self.status()
        })
    }
}
