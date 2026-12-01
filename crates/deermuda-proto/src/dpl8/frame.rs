//! DirectPlay 8 reliable-protocol frames (the UDP transport under the game), as used by protocol version
//! 0x00010006. Layouts were observed on the wire (game capture + real-DirectPlay oracle runs, see docs/PROTOCOL.md).
//!
//! A datagram whose first byte is 0 is an enumeration packet (see `enumq`); otherwise it is a frame:
//! * DFRAME (bit 0x01 set): `bCommand bControl bSeq bNRcv [SACK mask1][SACK mask2][send mask1][send mask2] payload`
//! * CFRAME (bit 0x80 set, 0x01 clear): `bCommand bExtOpcode ...` (connect handshake, SACK, hard disconnect)

use crate::wire::{err, Put, Reader, Result};

/// `bCommand` bits of a DFRAME (and the CFRAME marker).
pub mod cmd {
    pub const DATA: u8 = 0x01;
    pub const RELIABLE: u8 = 0x02;
    pub const SEQUENTIAL: u8 = 0x04;
    pub const POLL: u8 = 0x08;
    pub const NEW_MSG: u8 = 0x10;
    pub const END_MSG: u8 = 0x20;
    /// Set on DirectPlay *core* messages (connect info, process completion, ...). Clear on application data.
    pub const USER_1: u8 = 0x40;
    pub const USER_2: u8 = 0x80;
    pub const CFRAME: u8 = 0x80;
}

/// `bControl` bits of a DFRAME.
pub mod ctl {
    pub const RETRY: u8 = 0x01;
    /// Keep-alive frame; payload is the 4-byte session id.
    pub const KEEPALIVE: u8 = 0x02;
    pub const COALESCE: u8 = 0x04;
    /// Graceful disconnect; empty payload.
    pub const END_STREAM: u8 = 0x08;
    pub const SACK_MASK1: u8 = 0x10;
    pub const SACK_MASK2: u8 = 0x20;
    pub const SEND_MASK1: u8 = 0x40;
    pub const SEND_MASK2: u8 = 0x80;
}

/// `bFlags` of a SACK CFRAME.
pub mod sackf {
    /// Set on every SACK the real stack sends (both the game capture and the oracle runs).
    pub const RESPONSE: u8 = 0x01;
    pub const SACK_MASK1: u8 = 0x02;
    pub const SACK_MASK2: u8 = 0x04;
    pub const SEND_MASK1: u8 = 0x08;
    pub const SEND_MASK2: u8 = 0x10;
}

/// CFRAME `bExtOpcode` values.
pub mod op {
    pub const CONNECT: u8 = 0x01;
    pub const CONNECTED: u8 = 0x02;
    pub const CONNECTED_SIGNED: u8 = 0x03;
    pub const HARD_DISCONNECT: u8 = 0x04;
    pub const SACK: u8 = 0x06;
}

/// Masks carried in a DFRAME or SACK. Semantics (confirmed with the oracle):
/// * SACK mask bit `i` (mask1 then mask2): frame `nrcv + 1 + i` was received out of order.
/// * send mask bit `i`: the sender gave up on (will not retransmit) frame `base - 1 - i`, where base is the
///   frame's `bSeq` (DFRAME) or `bNSeq` (SACK).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Masks {
    pub sack: [Option<u32>; 2],
    pub send: [Option<u32>; 2],
}

impl Masks {
    pub fn is_empty(&self) -> bool {
        self.sack == [None, None] && self.send == [None, None]
    }
    /// Sequence numbers selectively acknowledged, given the frame's nrcv.
    pub fn sacked(&self, nrcv: u8) -> Vec<u8> {
        bits64(self.sack).map(|i| nrcv.wrapping_add(1).wrapping_add(i)).collect()
    }
    /// Sequence numbers the peer abandoned, given the frame's bSeq/bNSeq.
    pub fn abandoned(&self, base: u8) -> Vec<u8> {
        bits64(self.send).map(|i| base.wrapping_sub(1).wrapping_sub(i)).collect()
    }
    /// Build SACK masks from a list of out-of-order sequence numbers received beyond `nrcv`.
    pub fn from_sacked(nrcv: u8, seqs: impl IntoIterator<Item = u8>) -> Masks {
        let mut m = 0u64;
        for s in seqs {
            let d = s.wrapping_sub(nrcv).wrapping_sub(1);
            if d < 64 {
                m |= 1 << d;
            }
        }
        let lo = m as u32;
        let hi = (m >> 32) as u32;
        Masks { sack: [if m != 0 { Some(lo) } else { None }, if hi != 0 { Some(hi) } else { None }], send: [None, None] }
    }
}

fn bits64(m: [Option<u32>; 2]) -> impl Iterator<Item = u8> {
    let v = m[0].unwrap_or(0) as u64 | (m[1].unwrap_or(0) as u64) << 32;
    (0u8..64).filter(move |i| v >> i & 1 == 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFrame {
    pub command: u8,
    pub control: u8,
    pub seq: u8,
    pub nrcv: u8,
    pub masks: Masks,
    pub payload: Vec<u8>,
}

impl DataFrame {
    pub fn has(&self, bit: u8) -> bool {
        self.command & bit != 0
    }
    pub fn ctl(&self, bit: u8) -> bool {
        self.control & bit != 0
    }
}

/// CONNECT / CONNECTED / HARD_DISCONNECT share this 16-byte layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectFrame {
    pub command: u8,
    pub op: u8,
    pub msg_id: u8,
    pub rsp_id: u8,
    pub version: u32,
    pub session_id: u32,
    pub timestamp: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SackFrame {
    pub command: u8,
    pub flags: u8,
    pub retry: u8,
    pub nseq: u8,
    pub nrcv: u8,
    pub timestamp: u32,
    pub masks: Masks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Data(DataFrame),
    Connect(ConnectFrame),
    Sack(SackFrame),
    /// A CFRAME we don't interpret (e.g. CONNECTED_SIGNED); kept raw for logging.
    OtherControl { command: u8, op: u8, raw: Vec<u8> },
}

fn read_masks(r: &mut Reader, sack1: bool, sack2: bool, send1: bool, send2: bool) -> Result<Masks> {
    let mut m = Masks::default();
    if sack1 {
        m.sack[0] = Some(r.u32("sack mask 1")?);
    }
    if sack2 {
        m.sack[1] = Some(r.u32("sack mask 2")?);
    }
    if send1 {
        m.send[0] = Some(r.u32("send mask 1")?);
    }
    if send2 {
        m.send[1] = Some(r.u32("send mask 2")?);
    }
    Ok(m)
}

fn write_masks(out: &mut Vec<u8>, m: &Masks) {
    for v in m.sack.iter().chain(m.send.iter()).flatten() {
        out.put_u32(*v);
    }
}

impl Frame {
    /// Decode a non-enumeration datagram. Never panics.
    pub fn decode(b: &[u8]) -> Result<Frame> {
        let mut r = Reader::new(b);
        let command = r.u8("frame command")?;
        if command & cmd::DATA != 0 {
            let control = r.u8("dframe control")?;
            let seq = r.u8("dframe seq")?;
            let nrcv = r.u8("dframe nrcv")?;
            let masks = read_masks(
                &mut r,
                control & ctl::SACK_MASK1 != 0,
                control & ctl::SACK_MASK2 != 0,
                control & ctl::SEND_MASK1 != 0,
                control & ctl::SEND_MASK2 != 0,
            )?;
            return Ok(Frame::Data(DataFrame { command, control, seq, nrcv, masks, payload: r.rest().to_vec() }));
        }
        if command & cmd::CFRAME == 0 {
            return err("neither DFRAME nor CFRAME", 0);
        }
        let opc = r.u8("cframe opcode")?;
        match opc {
            op::CONNECT | op::CONNECTED | op::HARD_DISCONNECT if b.len() >= 16 => {
                let msg_id = r.u8("msg id")?;
                let rsp_id = r.u8("rsp id")?;
                let version = r.u32("version")?;
                let session_id = r.u32("session id")?;
                let timestamp = r.u32("timestamp")?;
                Ok(Frame::Connect(ConnectFrame { command, op: opc, msg_id, rsp_id, version, session_id, timestamp }))
            }
            op::SACK => {
                let flags = r.u8("sack flags")?;
                let retry = r.u8("sack retry")?;
                let nseq = r.u8("sack nseq")?;
                let nrcv = r.u8("sack nrcv")?;
                let _pad = r.u16("sack padding")?;
                let timestamp = r.u32("sack timestamp")?;
                let masks = read_masks(
                    &mut r,
                    flags & sackf::SACK_MASK1 != 0,
                    flags & sackf::SACK_MASK2 != 0,
                    flags & sackf::SEND_MASK1 != 0,
                    flags & sackf::SEND_MASK2 != 0,
                )?;
                Ok(Frame::Sack(SackFrame { command, flags, retry, nseq, nrcv, timestamp, masks }))
            }
            _ => Ok(Frame::OtherControl { command, op: opc, raw: b.to_vec() }),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        match self {
            Frame::Data(d) => {
                let mut control = d.control & !(ctl::SACK_MASK1 | ctl::SACK_MASK2 | ctl::SEND_MASK1 | ctl::SEND_MASK2);
                if d.masks.sack[0].is_some() {
                    control |= ctl::SACK_MASK1;
                }
                if d.masks.sack[1].is_some() {
                    control |= ctl::SACK_MASK2;
                }
                if d.masks.send[0].is_some() {
                    control |= ctl::SEND_MASK1;
                }
                if d.masks.send[1].is_some() {
                    control |= ctl::SEND_MASK2;
                }
                o.put_u8(d.command | cmd::DATA);
                o.put_u8(control);
                o.put_u8(d.seq);
                o.put_u8(d.nrcv);
                write_masks(&mut o, &d.masks);
                o.extend_from_slice(&d.payload);
            }
            Frame::Connect(c) => {
                o.put_u8(c.command);
                o.put_u8(c.op);
                o.put_u8(c.msg_id);
                o.put_u8(c.rsp_id);
                o.put_u32(c.version);
                o.put_u32(c.session_id);
                o.put_u32(c.timestamp);
            }
            Frame::Sack(s) => {
                let mut flags = s.flags & !(sackf::SACK_MASK1 | sackf::SACK_MASK2 | sackf::SEND_MASK1 | sackf::SEND_MASK2);
                if s.masks.sack[0].is_some() {
                    flags |= sackf::SACK_MASK1;
                }
                if s.masks.sack[1].is_some() {
                    flags |= sackf::SACK_MASK2;
                }
                if s.masks.send[0].is_some() {
                    flags |= sackf::SEND_MASK1;
                }
                if s.masks.send[1].is_some() {
                    flags |= sackf::SEND_MASK2;
                }
                o.put_u8(s.command);
                o.put_u8(op::SACK);
                o.put_u8(flags);
                o.put_u8(s.retry);
                o.put_u8(s.nseq);
                o.put_u8(s.nrcv);
                o.put_u16(0);
                o.put_u32(s.timestamp);
                write_masks(&mut o, &s.masks);
            }
            Frame::OtherControl { raw, .. } => o.extend_from_slice(raw),
        }
        o
    }

    /// One-line summary for logs.
    pub fn summary(&self) -> String {
        match self {
            Frame::Data(d) => {
                let mut f = String::new();
                for (bit, n) in [(cmd::RELIABLE, 'R'), (cmd::SEQUENTIAL, 'S'), (cmd::POLL, 'P'), (cmd::NEW_MSG, 'N'), (cmd::END_MSG, 'E'), (cmd::USER_1, 'C')] {
                    if d.command & bit != 0 {
                        f.push(n);
                    }
                }
                let mut c = String::new();
                for (bit, n) in [(ctl::RETRY, "retry "), (ctl::KEEPALIVE, "keepalive "), (ctl::COALESCE, "coalesce "), (ctl::END_STREAM, "end-stream ")] {
                    if d.control & bit != 0 {
                        c.push_str(n);
                    }
                }
                let mut s = format!("DFRAME [{f}] {c}seq={} nrcv={} len={}", d.seq, d.nrcv, d.payload.len());
                if !d.masks.is_empty() {
                    s.push_str(&format!(" masks={:?}", d.masks));
                }
                s
            }
            Frame::Connect(c) => {
                let name = match c.op {
                    op::CONNECT => "CONNECT",
                    op::CONNECTED => "CONNECTED",
                    op::HARD_DISCONNECT => "HARD_DISCONNECT",
                    _ => "?",
                };
                format!("{name} cmd={:02x} msg={} rsp={} ver={:08x} sess={:08x}", c.command, c.msg_id, c.rsp_id, c.version, c.session_id)
            }
            Frame::Sack(s) => {
                let mut x = format!("SACK flags={:02x} retry={} nseq={} nrcv={}", s.flags, s.retry, s.nseq, s.nrcv);
                if !s.masks.is_empty() {
                    x.push_str(&format!(" masks={:?}", s.masks));
                }
                x
            }
            Frame::OtherControl { command, op, raw } => format!("CFRAME cmd={command:02x} op={op:02x} len={}", raw.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::unhex;

    fn rt(h: &str) -> Frame {
        let b = unhex(h).unwrap();
        let f = Frame::decode(&b).unwrap();
        assert_eq!(f.encode(), b, "re-encode of {h}");
        f
    }

    #[test]
    fn game_capture_frames() {
        // CONNECT from the game client, CONNECTED from the real server
        match rt("88010000060001008a0e2f09c2f7310b") {
            Frame::Connect(c) => {
                assert_eq!((c.op, c.msg_id, c.rsp_id, c.version, c.session_id), (op::CONNECT, 0, 0, 0x00010006, 0x092f0e8a))
            }
            f => panic!("{f:?}"),
        }
        rt("88020000060001008a0e2f09cdb7760f");
        // keepalive DFRAME carrying the session id
        match rt("3f0200008a0e2f09") {
            Frame::Data(d) => {
                assert!(d.ctl(ctl::KEEPALIVE) && d.has(cmd::RELIABLE) && d.has(cmd::POLL));
                assert_eq!(d.payload, 0x092f0e8au32.to_le_bytes());
            }
            f => panic!("{f:?}"),
        }
        match rt("8006010002010000caf8310b") {
            Frame::Sack(s) => assert_eq!((s.flags, s.retry, s.nseq, s.nrcv), (1, 0, 2, 1)),
            f => panic!("{f:?}"),
        }
        // application data (Quest3D type 16: server time)
        rt("3f0002030800000010000000a0e95e0d41");
    }

    #[test]
    fn oracle_masks() {
        // real server SACK: seq 6 received out of order beyond nrcv=5
        match rt("8006030104050000cff7570b01000000") {
            Frame::Sack(s) => assert_eq!(s.masks.sacked(s.nrcv), vec![6]),
            f => panic!("{f:?}"),
        }
        // real client SACK: abandoned unreliable frame 5 (nseq=7, send mask bit 1)
        match rt("800609010704000065f8570b02000000") {
            Frame::Sack(s) => assert_eq!(s.masks.abandoned(s.nseq), vec![5]),
            f => panic!("{f:?}"),
        }
        // graceful disconnect
        match rt("3f080403") {
            Frame::Data(d) => assert!(d.ctl(ctl::END_STREAM) && d.payload.is_empty()),
            f => panic!("{f:?}"),
        }
    }

    #[test]
    fn from_sacked() {
        let m = Masks::from_sacked(5, [6, 8, 40]);
        assert_eq!(m.sacked(5), vec![6, 8, 40]);
        let m = Masks::from_sacked(250, [251u8, 2]); // wraps
        assert_eq!(m.sacked(250), vec![251, 2]);
    }

    #[test]
    fn truncated_never_panics() {
        let samples = ["88010000060001008a0e2f09c2f7310b", "8006030104050000cff7570b01000000", "3ff0020301020304050607080910111213141516"];
        for h in samples {
            let b = unhex(h).unwrap();
            for n in 0..b.len() {
                let _ = Frame::decode(&b[..n]);
            }
        }
    }
}
