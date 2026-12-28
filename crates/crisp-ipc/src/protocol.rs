use crate::invalid;
use crisp_core::{
    ColorSpaceRef, Generation, PixelFormat, PointI32, Rational, RectI32, SessionId, SizeU32,
    SnapshotId,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 24;
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, PartialEq, Eq)]
pub struct Envelope {
    pub version: u16,
    pub kind: u16,
    pub request_id: u64,
    pub session_id: u64,
    pub payload_len: u32,
}

impl Envelope {
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut header = [0; HEADER_LEN];
        header[0..2].copy_from_slice(&self.version.to_le_bytes());
        header[2..4].copy_from_slice(&self.kind.to_le_bytes());
        header[4..12].copy_from_slice(&self.request_id.to_le_bytes());
        header[12..20].copy_from_slice(&self.session_id.to_le_bytes());
        header[20..24].copy_from_slice(&self.payload_len.to_le_bytes());
        header
    }

    pub fn decode(bytes: [u8; HEADER_LEN]) -> io::Result<Self> {
        let header = Self {
            version: u16::from_le_bytes(bytes[0..2].try_into().unwrap()),
            kind: u16::from_le_bytes(bytes[2..4].try_into().unwrap()),
            request_id: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            session_id: u64::from_le_bytes(bytes[12..20].try_into().unwrap()),
            payload_len: u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
        };
        if !Message::known_kind(header.kind) {
            return Err(invalid("unknown message kind"));
        }
        if header.version != VERSION || header.payload_len as usize > MAX_FRAME - HEADER_LEN {
            return Err(invalid("unsupported version or oversized control frame"));
        }
        Ok(header)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDesc {
    pub id: SnapshotId,
    pub generation: Generation,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub byte_len: u64,
    pub format: PixelFormat,
    pub color_space: ColorSpaceRef,
    pub physical_origin: PointI32,
    pub scale: Rational,
    pub handle_slot: u16,
}

impl SnapshotDesc {
    pub fn validate(&self) -> io::Result<usize> {
        let rect = RectI32 {
            origin: self.physical_origin,
            size: SizeU32 {
                width: self.width,
                height: self.height,
            },
        };
        let bpp = self.format.bytes_per_pixel();
        let min_stride = self
            .width
            .checked_mul(bpp)
            .ok_or_else(|| invalid("stride overflow"))?;
        let length = u64::from(self.stride)
            .checked_mul(u64::from(self.height))
            .ok_or_else(|| invalid("size overflow"))?;
        if self.id.0 == 0
            || self.generation.0 == 0
            || self.handle_slot != 0
            || rect.size.is_empty()
            || rect.end().is_none()
            || self.stride < min_stride
            || !self.stride.is_multiple_of(bpp)
            || length != self.byte_len
            || length > isize::MAX as u64
        {
            return Err(invalid("invalid snapshot metadata"));
        }
        Ok(length as usize)
    }

    pub fn key(&self) -> LeaseKey {
        LeaseKey {
            id: self.id,
            generation: self.generation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseKey {
    pub id: SnapshotId,
    pub generation: Generation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub agent_pid: u32,
    pub ui_pid: Option<u32>,
    pub leases: u32,
    pub mapped: u64,
    pub released: u64,
    pub clean_exits: u64,
    pub failed_exits: u64,
    pub last_handoff_ns: u64,
    pub last_release_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    Busy,
    PermissionDenied,
    Unsupported,
    UiDisconnected,
    InvalidRequest,
    CaptureFailed,
    Cancelled,
}

// Keep wire tags independent of Rust enum order. Each payload is a standalone
// postcard value; unit messages have no payload and pixels have no wire type.
macro_rules! messages {
    ($($tag:literal => $name:ident $(($ty:ty))?),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Message { $($name $(($ty))?),* }

        impl Message {
            fn known_kind(kind: u16) -> bool { [$($tag),*].contains(&kind) }

            fn encode(&self) -> io::Result<(u16, Vec<u8>)> {
                match self {
                    $(Self::$name $((messages!(@bind $ty, value)))? => {
                        let bytes = messages!(@payload $($ty, value)?);
                        Ok(($tag, bytes))
                    }),*
                }
            }

            fn decode(tag: u16, payload: &[u8]) -> io::Result<Self> {
                let message = match tag {
                    $($tag => {
                        let expected: messages!(@type $($ty)?) = decode_payload(payload)?;
                        messages!(@make $name, expected $(, $ty)?)
                    }),*
                    _ => return Err(invalid("unknown message kind")),
                };
                if let Self::SnapshotReady(desc) = message {
                    desc.validate()?;
                }
                Ok(message)
            }
        }
    };
    (@bind $ty:ty, $value:ident) => { $value };
    (@payload $ty:ty, $value:ident) => { postcard::to_stdvec($value).map_err(|_| invalid("encoding failed"))? };
    (@payload) => { Vec::new() };
    (@type $ty:ty) => { $ty };
    (@type) => { () };
    (@make $name:ident, $value:ident, $ty:ty) => { Self::$name($value) };
    (@make $name:ident, $value:ident) => { { let () = $value; Self::$name } };
}

fn decode_payload<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> io::Result<T> {
    let (value, rest) =
        postcard::take_from_bytes(payload).map_err(|_| invalid("invalid postcard payload"))?;
    if !rest.is_empty() {
        return Err(invalid("unexpected trailing payload"));
    }
    Ok(value)
}

messages! {
    1 => Hello(u32),
    2 => Negotiated(u32),
    3 => CaptureRequest,
    4 => SnapshotReady(SnapshotDesc),
    5 => SnapshotMapped(LeaseKey),
    6 => SnapshotReleased(LeaseKey),
    7 => Cancel,
    8 => Error(ErrorCode),
    9 => WorkerExited(u32),
    10 => Ping,
    11 => Pong,
    12 => StatusRequest,
    13 => StatusResponse(Status),
    14 => Shutdown,
    15 => Activate,
    16 => Clip,
    17 => Mcp,
    18 => MemoryPressure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub request_id: u64,
    pub session_id: SessionId,
    pub message: Message,
}

impl Frame {
    pub fn reply(self, message: Message) -> Self {
        Self { message, ..self }
    }

    pub fn write(&self, mut writer: impl Write) -> io::Result<()> {
        if let Message::SnapshotReady(desc) = self.message {
            desc.validate()?;
        }
        let (kind, payload) = self.message.encode()?;
        if payload.len() > MAX_FRAME - HEADER_LEN {
            return Err(invalid("oversized frame"));
        }
        writer.write_all(
            &Envelope {
                version: VERSION,
                kind,
                request_id: self.request_id,
                session_id: self.session_id.0,
                payload_len: payload.len() as u32,
            }
            .encode(),
        )?;
        writer.write_all(&payload)
    }

    pub fn read(mut reader: impl Read) -> io::Result<Self> {
        let mut bytes = [0; HEADER_LEN];
        reader.read_exact(&mut bytes)?;
        let header = Envelope::decode(bytes)?;
        let mut payload = vec![0; header.payload_len as usize];
        reader.read_exact(&mut payload)?;
        Ok(Self {
            request_id: header.request_id,
            session_id: SessionId(header.session_id),
            message: Message::decode(header.kind, &payload)?,
        })
    }
}
