//! One explicit sync session, or a single offline discovery/control job.
//! No listener is opened during status, discovery or offline unpair.
use crate::sync_data::{Blobs, Transfer};
use crisp_ipc::{
    self as ipc, ErrorCode, Frame, Message, SyncControlRequest as Request,
    SyncControlResponse as Reply,
};
use crisp_sync::{self as sync, DeviceId, PairedPeer, SyncError, SyncNode, SyncStateDir};
use std::{
    io,
    net::SocketAddr,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

fn hex(id: DeviceId) -> String {
    id.0.iter().map(|v| format!("{v:02x}")).collect()
}

mod routes;
use routes::Discovery;

fn edit_route(
    request: &Request,
    edit: impl FnOnce(&str, SocketAddr, bool) -> io::Result<()>,
) -> io::Result<Reply> {
    let (id, address, add) = match request {
        Request::AddRoute {
            device_id_hex,
            address,
        } => (device_id_hex, address, true),
        Request::RemoveRoute {
            device_id_hex,
            address,
        } => (device_id_hex, address, false),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    edit(id, address.parse().map_err(io::Error::other)?, add)?;
    Ok(Reply::Ack(
        if add { "route added" } else { "route removed" }.into(),
    ))
}

fn find(peers: &[PairedPeer], id: &str) -> io::Result<DeviceId> {
    peers
        .iter()
        .find(|p| hex(p.device_id).eq_ignore_ascii_case(id))
        .map(|p| p.device_id)
        .ok_or(io::ErrorKind::NotFound.into())
}

fn offline(request: &Request, state: &mut SyncStateDir) -> io::Result<Reply> {
    match request {
        Request::Status | Request::ListPeers => {
            Ok(Discovery::new().describe(request, state.identity().id(), state.peers(), None))
        }
        Request::AddRoute { .. } | Request::RemoveRoute { .. } => {
            edit_route(request, |id, addr, add| {
                let id = find(state.peers(), id)?;
                if add {
                    state.add_peer_route(id, addr)
                } else {
                    state.remove_peer_route(id, addr)
                }
                .map_err(io::Error::other)
            })
        }
        Request::Unpair(id) => {
            state
                .forget(find(state.peers(), id)?)
                .map_err(io::Error::other)?;
            Ok(Reply::Ack("unpaired".into()))
        }
        Request::SetEnabled(false) => Ok(Reply::Ack("disabled".into())),
        _ => Err(io::ErrorKind::PermissionDenied.into()),
    }
}

enum Input {
    Command(Frame),
    Push(Transfer),
}

fn pair(
    node: &SyncNode,
    address: &str,
    frame: &mut Frame,
    channel: &ipc::Channel,
    rx: &mpsc::Receiver<Input>,
) -> io::Result<Reply> {
    let mut prompted = false;
    let mut confirmed = false;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let verify = |id, sas: &str| {
            prompted = true;
            let peer_id_hex = hex(id);
            let challenge = crate::sync_data::challenge_id(frame, &peer_id_hex, sas);
            let prompt = Reply::SasPrompt {
                peer_id_hex,
                sas: sas.into(),
            };
            if frame
                .reply(Message::SyncControlResponse(prompt))
                .write(channel)
                .is_err()
            {
                return false;
            }
            let due = Instant::now() + Duration::from_secs(25);
            let Ok(Input::Command(next)) =
                rx.recv_timeout(due.saturating_duration_since(Instant::now()))
            else {
                return false;
            };
            *frame = next;
            confirmed = Instant::now() < due
                && matches!(&frame.message,
                Message::SyncControlRequest(Request::ConfirmSas{address:token,accepted:true})
                if token == &format!("{challenge:016x}"));
            confirmed
        };
        let result = if address == "listen" {
            node.accept_pair("Crisp peer", verify)
        } else {
            let addr = address.parse::<SocketAddr>().map_err(io::Error::other)?;
            if node.listen_addrs().contains(&addr) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            node.pair_with(addr, address, verify)
        };
        match result {
            Ok(id) if confirmed => return Ok(Reply::Ack(hex(id))),
            Err(SyncError::Io(e))
                if !prompted
                    && address == "listen"
                    && e.kind() == io::ErrorKind::WouldBlock
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        }
    }
}

fn reply(channel: &ipc::Channel, frame: &Frame, result: io::Result<Reply>) -> io::Result<()> {
    let message = match result {
        Ok(r) => Message::SyncControlResponse(r),
        Err(e) => Message::Error(match e.kind() {
            io::ErrorKind::WouldBlock => ErrorCode::Busy,
            io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            _ => ErrorCode::InvalidRequest,
        }),
    };
    frame.reply(message).write(channel)
}

pub fn run() -> io::Result<()> {
    let Some((mut channel, session, _)) = super::negotiate()? else {
        return Ok(());
    };
    let first = Frame::read(&mut channel)?;
    if first.session_id != session {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let Message::SyncControlRequest(request) = &first.message else {
        return Ok(());
    };
    let dir = std::path::PathBuf::from(
        std::env::var_os("CRISP_SYNC_STATE").ok_or(io::ErrorKind::InvalidInput)?,
    );
    let mut state = SyncStateDir::open(&dir).map_err(io::Error::other)?;
    if request != &Request::SetEnabled(true) {
        return reply(&channel, &first, offline(request, &mut state));
    }
    let mut discovery = Discovery::new();
    let node = match routes::bind(state, &discovery) {
        Ok(node) => Arc::new(node),
        Err(e) => return reply(&channel, &first, Err(e)),
    };
    node.set_nonblocking(true)?;
    if let Err(e) = discovery.enable(&node) {
        eprintln!("sync discovery: {e}");
    }
    reply(
        &channel,
        &first,
        Ok(discovery.describe(request, node.id(), &node.peers(), Some(&node))),
    )?;
    let mut reader = ipc::reply_reader(&channel)?;
    let (tx, rx) = mpsc::sync_channel(4);
    thread::Builder::new()
        .name("sync-control".into())
        .spawn(move || {
            while let Ok(f) = Frame::read(&mut reader) {
                if f.session_id != session {
                    break;
                }
                let input = match &f.message {
                    Message::SyncManifest(manifest) if f.request_id == 0 => {
                        let Ok(item) = Transfer::read(manifest, &reader) else {
                            break;
                        };
                        Input::Push(item)
                    }
                    _ => Input::Command(f),
                };
                if tx.send(input).is_err() {
                    break;
                }
            }
        })?;
    // A sender must never prevent this listener accepting a simultaneous
    // push from the other endpoint. Bound in-flight and queued manifests.
    let (push, pending) = mpsc::sync_channel::<(Arc<SyncNode>, Transfer)>(2);
    thread::Builder::new()
        .name("sync-push".into())
        .spawn(move || {
            for (node, transfer) in pending {
                for peer in node.peers() {
                    if let Err(e) = node.push(peer.device_id, &transfer.item, |blob| {
                        let data = transfer
                            .blobs
                            .data
                            .get(&blob.hash)
                            .ok_or(io::ErrorKind::NotFound)?;
                        Ok(io::Cursor::new(data.clone()))
                    }) {
                        eprintln!("sync push: {e}");
                    }
                }
            }
        })?;
    // Only this thread accepts sockets, so explicit pairing never competes
    // with a background accept. No inbound transfer owns an Arc<SyncNode>.
    let (incoming, jobs) = mpsc::sync_channel::<sync::node::Incoming>(1);
    let (completed, results) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("sync-receive".into())
        .spawn(move || {
            for connection in jobs {
                let mut blobs = Blobs::default();
                let result = connection.receive(&mut blobs).map(|(peer, item)| Transfer {
                    peer: Some(peer),
                    item,
                    blobs,
                });
                if completed.send(result).is_err() {
                    break;
                }
            }
        })?;
    let (probe_tx, probe_rx) = mpsc::sync_channel::<(Frame, io::Result<Reply>)>(1);
    let mut probing = false;
    let mut receiving = false;
    let mut revoked = false;
    loop {
        discovery.poll(&node);
        if let Ok((frame, result)) = probe_rx.try_recv() {
            probing = false;
            reply(&channel, &frame, result)?;
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Input::Command(mut frame)) => {
                let Message::SyncControlRequest(request) = frame.message.clone() else {
                    return Ok(());
                };
                let result = match &request {
                    Request::Pair { address } => pair(&node, address, &mut frame, &channel, &rx),
                    Request::AddRoute { .. } | Request::RemoveRoute { .. } => {
                        edit_route(&request, |id, addr, add| {
                            let id = find(&node.peers(), id)?;
                            if add {
                                node.add_peer_route(id, addr)
                            } else {
                                node.remove_peer_route(id, addr)
                            }
                            .map_err(io::Error::other)
                        })
                    }
                    Request::ProbePeer(_) if probing => Err(io::ErrorKind::WouldBlock.into()),
                    Request::ProbePeer(id) => {
                        let peer = find(&node.peers(), id);
                        let node = node.clone();
                        let tx = probe_tx.clone();
                        thread::Builder::new()
                            .name("sync-probe".into())
                            .spawn(move || {
                                let result = peer.and_then(|id| routes::probe(&node, id));
                                let _ = tx.send((frame, result));
                            })?;
                        probing = true;
                        continue;
                    }
                    Request::Unpair(id) => find(&node.peers(), id).and_then(|id| {
                        node.forget(id).map_err(io::Error::other)?;
                        // Discard any transfer authenticated against the old pins,
                        // even if the same device is immediately paired again.
                        revoked = receiving;
                        Ok(Reply::Ack("unpaired".into()))
                    }),
                    Request::SetEnabled(false) => {
                        return reply(&channel, &frame, Ok(Reply::Ack("disabled".into())));
                    }
                    Request::ConfirmSas { .. } => Err(io::ErrorKind::PermissionDenied.into()),
                    _ => Ok(discovery.describe(&request, node.id(), &node.peers(), Some(&node))),
                };
                reply(&channel, &frame, result)?;
            }
            Ok(Input::Push(data)) => {
                if push.try_send((node.clone(), data)).is_err() {
                    eprintln!("sync send queue full")
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if receiving {
            match results.try_recv() {
                Ok(result) => {
                    receiving = false;
                    if !revoked {
                        match result {
                            Ok(transfer)
                                if node
                                    .peers()
                                    .iter()
                                    .any(|p| Some(p.device_id) == transfer.peer) =>
                            {
                                transfer.send(&channel, session)?
                            }
                            Ok(_) => {}
                            Err(SyncError::Closed) => {} // authenticated probe
                            Err(e) => eprintln!("sync receive: {e}"),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Err(mpsc::TryRecvError::Empty) => continue,
            }
        }
        if node.has_peers() {
            match node.accept_incoming() {
                Ok(connection) => {
                    incoming
                        .try_send(connection)
                        .map_err(|_| io::ErrorKind::BrokenPipe)?;
                    receiving = true;
                    revoked = false;
                }
                Err(SyncError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => eprintln!("sync accept: {e}"),
            }
        }
    }
}
