use std::collections::BTreeSet;
use std::net::TcpStream;

use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::wire::{Channel, Message, Stream, decode, exchange};
use crate::{Result, SyncError, SyncSession};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub [u8; 32]);

impl DeviceId {
    pub fn from_public_key(key: &[u8; 32]) -> Self {
        Self(*blake3::hash(key).as_bytes())
    }
}

pub struct DeviceIdentity(StaticSecret);

impl DeviceIdentity {
    pub fn generate() -> Result<Self> {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *bytes).map_err(|_| SyncError::Randomness)?;
        Ok(Self::from_secret(*bytes))
    }

    /// Restore the device's long-lived random secret from secure local storage.
    pub fn from_secret(bytes: [u8; 32]) -> Self {
        Self(StaticSecret::from(bytes))
    }

    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    pub fn public_key(&self) -> [u8; 32] {
        PublicKey::from(&self.0).to_bytes()
    }

    pub fn id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.public_key())
    }
}

/// Only restore this set from trusted local agent storage. No network message
/// can insert a pin. A successful interactive pairing pins the exact key.
#[derive(Default, Serialize, Deserialize)]
pub struct TrustStore {
    pins: BTreeSet<[u8; 32]>,
}

impl TrustStore {
    pub(crate) fn from_keys(keys: impl Iterator<Item = [u8; 32]>) -> Self {
        Self {
            pins: keys.collect(),
        }
    }

    pub fn is_trusted(&self, key: &[u8; 32]) -> bool {
        self.pins.contains(key)
    }

    pub fn forget(&mut self, key: &[u8; 32]) -> bool {
        self.pins.remove(key)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Initiator,
    Responder,
}

impl Role {
    fn ordered<T>(self, local: T, peer: T) -> [T; 2] {
        match self {
            Self::Initiator => [local, peer],
            Self::Responder => [peer, local],
        }
    }
}

#[derive(Serialize, Deserialize)]
struct HandshakeHello {
    version: u8,
    role: Role,
    pairing: bool,
    identity: [u8; 32],
    ephemeral: [u8; 32],
}

struct SessionKeys {
    tx: Zeroizing<[u8; 32]>,
    rx: Zeroizing<[u8; 32]>,
    sas: String,
}

fn derive_keys(
    identity: &DeviceIdentity,
    ephemeral: &DeviceIdentity,
    local: &HandshakeHello,
    peer: &HandshakeHello,
) -> Result<SessionKeys> {
    let their_e = PublicKey::from(peer.ephemeral);
    let their_s = PublicKey::from(peer.identity);
    // Fixed transcript order on both ends: initiator hello, responder hello,
    // then ee, es, se (first letter denotes the initiator's key).
    let mut kdf = Zeroizing::new(blake3::Hasher::new_derive_key(
        "Crisp LAN sync v1 handshake",
    ));
    for hello in local.role.ordered(local, peer) {
        kdf.update(&postcard::to_stdvec(hello)?);
    }
    let ee = ephemeral.0.diffie_hellman(&their_e);
    let [es, se] = local.role.ordered(
        ephemeral.0.diffie_hellman(&their_s),
        identity.0.diffie_hellman(&their_e),
    );
    for shared in [ee, es, se] {
        if !shared.was_contributory() {
            return Err(SyncError::Authentication);
        }
        kdf.update(shared.as_bytes());
    }
    let root = Zeroizing::new(kdf.finalize());
    let derive = |context| Zeroizing::new(blake3::derive_key(context, root.as_bytes()));
    let [tx, rx] = local.role.ordered(
        derive("Crisp LAN sync v1 initiator to responder"),
        derive("Crisp LAN sync v1 responder to initiator"),
    );
    let code = derive("Crisp LAN sync v1 out-of-band SAS");
    let number = u64::from_le_bytes(code[..8].try_into().unwrap()) % 1_000_000;
    Ok(SessionKeys {
        tx,
        rx,
        sas: format!("{number:06}"),
    })
}

impl SyncSession {
    /// Both users must compare all six digits over an independent channel.
    /// Return true only on explicit approval. Never send the SAS via this stream.
    pub fn pair(
        stream: TcpStream,
        role: Role,
        identity: &DeviceIdentity,
        trust: &mut TrustStore,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<Self> {
        let session = Self::pair_confirmed(stream, role, identity, verify)?;
        trust.pins.insert(session.peer_key);
        Ok(session)
    }

    pub(crate) fn pair_confirmed(
        stream: TcpStream,
        role: Role,
        identity: &DeviceIdentity,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<Self> {
        let pending = handshake(stream, role, identity, Mode::Pair, None)?;
        if !verify(pending.peer, &pending.sas) {
            return Err(SyncError::PairingRejected);
        }
        pending.confirm()
    }

    /// Reconnect to one specific pinned device. No fallback to pairing.
    pub fn authenticate(
        stream: TcpStream,
        role: Role,
        identity: &DeviceIdentity,
        trust: &TrustStore,
        expected: DeviceId,
    ) -> Result<Self> {
        Self::authenticate_until(stream, role, identity, trust, expected, None)
    }

    pub(crate) fn authenticate_until(
        stream: TcpStream,
        role: Role,
        identity: &DeviceIdentity,
        trust: &TrustStore,
        expected: DeviceId,
        deadline: Option<Instant>,
    ) -> Result<Self> {
        handshake(
            stream,
            role,
            identity,
            Mode::Pinned(trust, Some(expected)),
            deadline,
        )?
        .confirm()
    }

    /// Inbound connections may be from any pinned device. The authenticated
    /// key determines the sender even when multiple peers share a LAN address.
    pub(crate) fn accept_pinned(
        stream: TcpStream,
        identity: &DeviceIdentity,
        trust: &TrustStore,
        deadline: Instant,
    ) -> Result<Self> {
        handshake(
            stream,
            Role::Responder,
            identity,
            Mode::Pinned(trust, None),
            Some(deadline),
        )?
        .confirm()
    }
}

enum Mode<'a> {
    Pair,
    Pinned(&'a TrustStore, Option<DeviceId>),
}

struct Pending {
    local_id: DeviceId,
    peer: DeviceId,
    key: [u8; 32],
    sas: String,
    channel: Channel,
}

impl Pending {
    fn confirm(mut self) -> Result<SyncSession> {
        // Nonce zero proves possession of the session keys. Only then may
        // we publish a new pin or accept application records.
        self.channel.send(&Message::HandshakeConfirm)?;
        if !matches!(self.channel.receive()?, Message::HandshakeConfirm) {
            return Err(SyncError::Protocol);
        }
        Ok(SyncSession {
            local_id: self.local_id,
            peer_key: self.key,
            channel: Some(self.channel),
        })
    }
}

fn handshake(
    stream: TcpStream,
    role: Role,
    identity: &DeviceIdentity,
    mode: Mode<'_>,
    deadline: Option<Instant>,
) -> Result<Pending> {
    stream.set_nodelay(true)?;
    let mut stream = Stream {
        socket: stream,
        deadline,
    };
    let ephemeral = DeviceIdentity::generate()?;
    let hello = HandshakeHello {
        version: 1,
        role,
        pairing: matches!(mode, Mode::Pair),
        identity: identity.public_key(),
        ephemeral: ephemeral.public_key(),
    };
    // Both sides commit before either reveals its fresh contribution to the
    // short code. Include the role, pairing mode, version and both keys.
    let bytes = postcard::to_stdvec(&hello)?;
    let commit = |bytes: &[u8]| blake3::derive_key("Crisp LAN sync v1 hello commitment", bytes);
    let commitment = exchange(&mut stream, &commit(&bytes))?;
    let remote = exchange(&mut stream, &bytes)?;
    if commitment != commit(&remote) {
        return Err(SyncError::Authentication);
    }
    let peer: HandshakeHello = decode(&remote)?;
    let id = DeviceId::from_public_key(&peer.identity);
    if let Mode::Pinned(trust, expected) = mode
        && (expected.is_some_and(|target| target != id) || !trust.is_trusted(&peer.identity))
    {
        return Err(SyncError::UntrustedPeer);
    }
    if peer.version != hello.version
        || peer.role == role
        || peer.pairing != hello.pairing
        || peer.identity == hello.identity
        || peer.ephemeral == peer.identity
        || peer.ephemeral == hello.ephemeral
    {
        return Err(SyncError::Protocol);
    }

    let keys = derive_keys(identity, &ephemeral, &hello, &peer)?;
    Ok(Pending {
        local_id: DeviceId::from_public_key(&hello.identity),
        peer: id,
        key: peer.identity,
        sas: keys.sas,
        channel: Channel::new(stream, &keys.tx, &keys.rx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_keys_match_only_the_opposite_direction() -> Result<()> {
        let a = DeviceIdentity::from_secret([1; 32]);
        let b = DeviceIdentity::from_secret([2; 32]);
        let ea = DeviceIdentity::from_secret([3; 32]);
        let eb = DeviceIdentity::from_secret([4; 32]);
        let left = HandshakeHello {
            version: 1,
            role: Role::Initiator,
            pairing: true,
            identity: a.public_key(),
            ephemeral: ea.public_key(),
        };
        let mut right = HandshakeHello {
            role: Role::Responder,
            identity: b.public_key(),
            ephemeral: eb.public_key(),
            ..left
        };
        let first = derive_keys(&a, &ea, &left, &right)?;
        let second = derive_keys(&b, &eb, &right, &left)?;
        assert_eq!(first.sas, second.sas);
        assert!(first.tx == second.rx && first.rx == second.tx);
        assert!(first.tx != first.rx);

        let changed = DeviceIdentity::from_secret([5; 32]);
        right.ephemeral = changed.public_key();
        let fresh = derive_keys(&a, &ea, &left, &right)?;
        assert!(first.tx != fresh.tx && first.rx != fresh.rx);

        right.identity = [0; 32];
        assert!(matches!(
            derive_keys(&a, &ea, &left, &right),
            Err(SyncError::Authentication)
        ));
        Ok(())
    }
}
