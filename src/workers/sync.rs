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

fn describe(
    request: &Request,
    me: DeviceId,
    peers: &[PairedPeer],
    addr: Option<SocketAddr>,
) -> Reply {
    let discovery = sync::discover_tailscale_peers();
    if !matches!(request, Request::ListPeers) {
        return Reply::Status {
            enabled: addr.is_some(),
            device_id_hex: hex(me),
            listen_addr: addr.map(|a| a.to_string()),
            paired_count: peers.len() as u32,
            tailscale_available: discovery.availability == crisp_core::Availability::Available,
        };
    }
    let mut result: Vec<_> = peers
        .iter()
        .map(|p| ipc::SyncPeerDto {
            device_id_hex: hex(p.device_id),
            name: p.name.clone(),
            address: p.last_address.to_string(),
            via_tailscale: p.via_tailscale,
            paired: true,
            online: false,
        })
        .collect();
    for p in discovery.status.into_iter().flat_map(|s| s.peers) {
        let Some(ip) = p
            .tailscale_ips
            .iter()
            .copied()
            .find(|ip| sync::is_tailscale_ip(*ip))
        else {
            continue;
        };
        if let Some(index) = peers
            .iter()
            .position(|e| p.tailscale_ips.contains(&e.last_address.ip()))
        {
            result[index].online = p.online;
            continue;
        }
        if result.len() >= ipc::MAX_SYNC_PEERS {
            break;
        }
        let name = if p.host_name.trim().is_empty()
            || p.host_name.chars().any(char::is_control)
            || p.host_name.len() > ipc::MAX_NAME_BYTES
        {
            ip.to_string()
        } else {
            p.host_name
        };
        // A discovered host has no verified Crisp identity yet.
        result.push(ipc::SyncPeerDto {
            device_id_hex: "0".repeat(64),
            name,
            address: ip.to_string(),
            via_tailscale: true,
            paired: false,
            online: p.online,
        });
    }
    Reply::Peers(result)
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
        Request::Status | Request::ListPeers => Ok(describe(
            request,
            state.identity().id(),
            state.peers(),
            None,
        )),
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
    node: &mut SyncNode,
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
            if addr == node.local_addr()? {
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
    let addr = std::env::var("CRISP_SYNC_BIND")
        .unwrap_or_else(|_| "127.0.0.1:0".into())
        .parse::<SocketAddr>()
        .map_err(io::Error::other)?;
    let Ok(node) = SyncNode::bind(addr, state, Default::default()) else {
        return reply(
            &channel,
            &first,
            Err(io::ErrorKind::PermissionDenied.into()),
        );
    };
    node.set_nonblocking(true)?;
    let mut node = Arc::new(node);
    let addr = node.local_addr()?;
    reply(
        &channel,
        &first,
        Ok(describe(request, node.id(), node.peers(), Some(addr))),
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
    loop {
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(Input::Command(mut frame)) => {
                let Message::SyncControlRequest(request) = frame.message.clone() else {
                    return Ok(());
                };
                let exclusive = || io::Error::from(io::ErrorKind::WouldBlock);
                let result = match &request {
                    Request::Pair { address } => Arc::get_mut(&mut node)
                        .ok_or_else(exclusive)
                        .and_then(|n| pair(n, address, &mut frame, &channel, &rx)),
                    Request::Unpair(id) => find(node.peers(), id).and_then(|id| {
                        Arc::get_mut(&mut node)
                            .ok_or_else(exclusive)?
                            .forget(id)
                            .map_err(io::Error::other)?;
                        Ok(Reply::Ack("unpaired".into()))
                    }),
                    Request::SetEnabled(false) => {
                        return reply(&channel, &frame, Ok(Reply::Ack("disabled".into())));
                    }
                    Request::ConfirmSas { .. } => Err(io::ErrorKind::PermissionDenied.into()),
                    _ => Ok(describe(&request, node.id(), node.peers(), Some(addr))),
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
        if node.peers().is_empty() {
            continue;
        }
        let mut blobs = Blobs::default();
        match node.receive(&mut blobs) {
            Ok((peer, item)) => Transfer {
                item,
                blobs,
                peer: Some(peer),
            }
            .send(&channel, session)?,
            Err(SyncError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => eprintln!("sync receive: {e}"),
        }
    }
}
