//! One-shot requests on the authenticated agent endpoint. A PNG import can
//! itself open a new editor on the private channel, so never wait on the UI thread.
use crisp_core::SessionId;
use crisp_ipc::{self as ipc, Frame, Message};
use std::{io, time::Duration};

pub(crate) fn request(message: Message) -> io::Result<Message> {
    let mut channel = ipc::connect()?;
    ipc::set_timeout(&channel, Some(Duration::from_secs(30)))?;
    let frame = Frame {
        request_id: 1,
        session_id: SessionId(0),
        message,
    };
    frame.write(&mut channel)?;
    let reply = Frame::read(&mut channel)?;
    if reply.request_id != frame.request_id || reply.session_id != frame.session_id {
        return Err(io::Error::other("mismatched agent reply"));
    }
    Ok(reply.message)
}
