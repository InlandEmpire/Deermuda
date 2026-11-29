//! DirectPlay 8 wire format (protocol version 0x00010006, as used by the game via the system dpnet.dll).

pub mod core;
pub mod enumq;
pub mod frame;

pub use self::core::CoreMsg;
pub use enumq::{EnumPacket, EnumQuery, EnumResponse};
pub use frame::{ConnectFrame, DataFrame, Frame, Masks, SackFrame};

/// Protocol version the game's DirectPlay speaks (CONNECT/CONNECTED `dwCurrentProtocolVersion`).
pub const PROTOCOL_VERSION: u32 = 0x0001_0006;

/// Largest DFRAME payload the real stack puts in one datagram (1360-byte frames, observed in oracle runs).
pub const MAX_FRAME_PAYLOAD: usize = 1356;

/// A UDP datagram on the DirectPlay port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    Enum(EnumPacket),
    Frame(Frame),
}

impl Packet {
    pub fn decode(b: &[u8]) -> crate::wire::Result<Packet> {
        match b.first() {
            None => crate::wire::err("empty datagram", 0),
            Some(0) => Ok(Packet::Enum(EnumPacket::decode(b)?)),
            Some(_) => Ok(Packet::Frame(Frame::decode(b)?)),
        }
    }
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Packet::Enum(e) => e.encode(),
            Packet::Frame(f) => f.encode(),
        }
    }
}
