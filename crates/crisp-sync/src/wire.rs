use std::net::TcpStream;
use std::{
    io::{self, Read, Write},
    time::{Duration, Instant},
};

use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce, aead::AeadInPlace};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{BlobHash, ClipboardSyncItem, Result, SyncError};

/// Includes the little-endian length prefix, sequence number and AEAD tag.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
const HEADER: usize = 4 + 8;
const TAG: usize = 16;

// Keep raw send and receive crate-private. Application callers cannot bypass
// either the privacy gate or the negotiated set of requested hashes.
#[derive(Serialize, Deserialize)]
pub(crate) enum Message {
    HandshakeConfirm,
    ClipboardSyncItem(ClipboardSyncItem),
    HaveBlobs(Vec<BlobHash>),
    NeedBlobs(Vec<BlobHash>),
    BlobChunk {
        hash: BlobHash,
        offset: u64,
        total_len: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Ack,
    Goodbye,
    // Initiator's return port, only after mutual SAS confirmation on a node.
    ListenPort(u16),
    PeerRoutes(#[serde(deserialize_with = "bounded_routes")] Vec<std::net::SocketAddr>),
}

fn bounded_routes<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<std::net::SocketAddr>, D::Error> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Routes;
    impl<'de> Visitor<'de> for Routes {
        type Value = Vec<std::net::SocketAddr>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("one to sixteen endpoints")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut routes = Vec::new();
            while let Some(addr) = seq.next_element()? {
                if routes.len() == crate::MAX_SYNC_ROUTES
                    || routes.contains(&addr)
                    || crate::route::classify_endpoint(addr).is_none()
                {
                    return Err(A::Error::custom("invalid route list"));
                }
                routes.push(addr);
            }
            if routes.is_empty() {
                return Err(A::Error::custom("empty route list"));
            }
            Ok(routes)
        }
    }
    d.deserialize_seq(Routes)
}

pub(crate) fn decode<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    let (value, rest) = postcard::take_from_bytes(data)?;
    if !rest.is_empty() {
        return Err(SyncError::Protocol);
    }
    Ok(value)
}

// A slow peer cannot extend a phase by returning one byte per read.
pub(crate) struct Stream {
    pub socket: TcpStream,
    pub deadline: Option<Instant>,
}

impl Stream {
    fn remaining(deadline: Instant) -> io::Result<Duration> {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(deadline) = self.deadline {
            self.socket
                .set_read_timeout(Some(Self::remaining(deadline)?))?;
        }
        self.socket.read(buf)
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(deadline) = self.deadline {
            self.socket
                .set_write_timeout(Some(Self::remaining(deadline)?))?;
        }
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// The only pre-key records are a fixed-size commitment and a fixed-size
/// hello. Require exactly the local record size before reading either.
pub(crate) fn exchange(stream: &mut Stream, local: &[u8]) -> Result<Vec<u8>> {
    let len = (local.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(local)?;
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix)?;
    if prefix != len {
        return Err(SyncError::FrameSize);
    }
    let mut peer = vec![0; local.len()];
    stream.read_exact(&mut peer)?;
    Ok(peer)
}

struct Direction {
    cipher: ChaCha20Poly1305,
    next: u64,
}

impl Direction {
    fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(key.into()),
            next: 0,
        }
    }

    fn nonce(&mut self) -> Result<Nonce> {
        let mut nonce = Nonce::default();
        nonce[4..].copy_from_slice(&self.next.to_le_bytes());
        self.next = self.next.checked_add(1).ok_or(SyncError::Sequence)?;
        Ok(nonce)
    }
}

pub(crate) struct Channel {
    stream: Stream,
    tx: Direction,
    rx: Direction,
}

impl Channel {
    pub(crate) fn set_deadline(&mut self, deadline: Instant) {
        self.stream.deadline = Some(deadline);
    }

    pub(crate) fn new(stream: Stream, tx: &[u8; 32], rx: &[u8; 32]) -> Self {
        Self {
            stream,
            tx: Direction::new(tx),
            rx: Direction::new(rx),
        }
    }

    pub(crate) fn send(&mut self, message: &Message) -> Result<()> {
        let size = postcard::experimental::serialized_size(message)?;
        if size > MAX_FRAME_BYTES - HEADER - TAG {
            return Err(SyncError::FrameSize);
        }
        let mut frame = vec![0; HEADER + size + TAG];
        let (header, body) = frame.split_at_mut(HEADER);
        header[..4].copy_from_slice(&((8 + size + TAG) as u32).to_le_bytes());
        header[4..].copy_from_slice(&self.tx.next.to_le_bytes());
        let (payload, tag) = body.split_at_mut(size);
        postcard::to_slice(message, payload)?;
        let nonce = self.tx.nonce()?;
        let mac = self
            .tx
            .cipher
            .encrypt_in_place_detached(&nonce, header, payload)
            .map_err(|_| SyncError::Authentication)?;
        tag.copy_from_slice(&mac);
        self.stream.write_all(&frame)?;
        Ok(())
    }

    pub(crate) fn receive(&mut self) -> Result<Message> {
        let mut header = [0; HEADER];
        self.stream.read_exact(&mut header[..4])?;
        let len = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        if !(8 + TAG + 1..=MAX_FRAME_BYTES - 4).contains(&len) {
            return Err(SyncError::FrameSize);
        }
        self.stream.read_exact(&mut header[4..])?;
        if header[4..] != self.rx.next.to_le_bytes() {
            return Err(SyncError::Sequence);
        }
        let mut body = vec![0; len - 8];
        self.stream.read_exact(&mut body)?;
        let nonce = self.rx.nonce()?;
        self.rx
            .cipher
            .decrypt_in_place(&nonce, &header, &mut body)
            .map_err(|_| SyncError::Authentication)?;
        decode(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn reject_invalid_peer_routes_before_learning() {
        let local = std::net::SocketAddr::from(([127, 0, 0, 1], 41738));
        let oversized = (1..=17).map(|port| ([10, 0, 0, 1], port).into()).collect();
        for routes in [
            vec![],
            vec![local, local],
            oversized,
            vec![([10, 0, 0, 1], 0).into()],
            vec![([8, 8, 8, 8], 41738).into()],
        ] {
            let encoded = postcard::to_stdvec(&Message::PeerRoutes(routes)).unwrap();
            assert!(decode::<Message>(&encoded).is_err());
        }
    }

    #[test]
    fn counter_never_wraps() {
        let mut tx = Direction::new(&[1; 32]);
        tx.next = u64::MAX - 1;
        assert_eq!(tx.nonce().unwrap()[4..], (u64::MAX - 1).to_le_bytes());
        assert!(matches!(tx.nonce(), Err(SyncError::Sequence)));
        assert_eq!(tx.next, u64::MAX);
    }

    #[test]
    fn authenticates_exact_header_and_bounds_outbound_records() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut peer = TcpStream::connect(listener.local_addr()?)?;
        let (stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let key = [2; 32];
        let mut channel = Channel::new(
            Stream {
                socket: stream,
                deadline: None,
            },
            &[1; 32],
            &key,
        );
        let oversized = Message::BlobChunk {
            hash: [0; 32],
            offset: 0,
            total_len: MAX_FRAME_BYTES as u64,
            bytes: vec![0; MAX_FRAME_BYTES],
        };
        assert!(matches!(
            channel.send(&oversized),
            Err(SyncError::FrameSize)
        ));
        assert_eq!(channel.tx.next, 0);

        // Keep the body, nonce and framing valid. Change only the associated
        // data used to compute the tag, so a parser-only check cannot pass.
        let mut payload = postcard::to_stdvec(&Message::Ack)?;
        let mut header = [0; HEADER];
        header[..4].copy_from_slice(&((8 + payload.len() + TAG) as u32).to_le_bytes());
        let mut aad = header;
        aad[0] ^= 1;
        ChaCha20Poly1305::new((&key).into())
            .encrypt_in_place(&Nonce::default(), &aad, &mut payload)
            .unwrap();
        peer.write_all(&header)?;
        peer.write_all(&payload)?;
        assert!(matches!(channel.receive(), Err(SyncError::Authentication)));
        Ok(())
    }
}
