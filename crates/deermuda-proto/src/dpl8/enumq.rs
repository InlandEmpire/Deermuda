//! DirectPlay 8 host enumeration (first byte 0x00). Query `00 02`, response `00 03`.
//! Offsets inside the response are relative to the byte after the 4-byte header.

use crate::wire::{err, to_utf16le_z, utf16le, Put, Reader, Result};
use crate::Guid;

pub const LEAD: u8 = 0x00;
pub const QUERY: u8 = 0x02;
pub const RESPONSE: u8 = 0x03;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumQuery {
    /// Echoed back in the response.
    pub enum_payload: u16,
    pub app_guid: Option<Guid>,
    pub app_data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumResponse {
    pub enum_payload: u16,
    pub reply_data: Vec<u8>,
    /// `DPN_APPLICATION_DESC.dwFlags` (1 = client/server; the original server sent 1).
    pub flags: u32,
    pub max_players: u32,
    pub current_players: u32,
    pub session_name: String,
    pub instance_guid: Guid,
    pub app_guid: Guid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumPacket {
    Query(EnumQuery),
    Response(EnumResponse),
}

const APP_DESC_SIZE: u32 = 0x50;

fn slice_at<'a>(body: &'a [u8], off: u32, size: u32) -> Result<&'a [u8]> {
    if size == 0 {
        return Ok(&[]);
    }
    let (o, s) = (off as usize, size as usize);
    match o.checked_add(s) {
        Some(e) if e <= body.len() => Ok(&body[o..e]),
        _ => err("enum field out of bounds", o),
    }
}

impl EnumPacket {
    pub fn decode(b: &[u8]) -> Result<EnumPacket> {
        let mut r = Reader::new(b);
        if r.u8("lead")? != LEAD {
            return err("not an enum packet", 0);
        }
        let kind = r.u8("enum command")?;
        let enum_payload = r.u16("enum payload")?;
        match kind {
            QUERY => {
                let ty = r.u8("query type")?;
                let app_guid = if ty == 1 { Some(r.guid("app guid")?) } else { None };
                Ok(EnumPacket::Query(EnumQuery { enum_payload, app_guid, app_data: r.rest().to_vec() }))
            }
            RESPONSE => {
                let body = &b[4..];
                let reply_off = r.u32("reply off")?;
                let reply_size = r.u32("reply size")?;
                let _desc_size = r.u32("desc size")?;
                let flags = r.u32("flags")?;
                let max_players = r.u32("max players")?;
                let current_players = r.u32("cur players")?;
                let name_off = r.u32("name off")?;
                let name_size = r.u32("name size")?;
                for _ in 0..6 {
                    r.u32("reserved offsets")?;
                }
                let instance_guid = r.guid("instance guid")?;
                let app_guid = r.guid("app guid")?;
                Ok(EnumPacket::Response(EnumResponse {
                    enum_payload,
                    reply_data: slice_at(body, reply_off, reply_size)?.to_vec(),
                    flags,
                    max_players,
                    current_players,
                    session_name: utf16le(slice_at(body, name_off, name_size)?),
                    instance_guid,
                    app_guid,
                }))
            }
            _ => err("unknown enum command", 1),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut o = vec![LEAD];
        match self {
            EnumPacket::Query(q) => {
                o.put_u8(QUERY);
                o.put_u16(q.enum_payload);
                match &q.app_guid {
                    Some(g) => {
                        o.put_u8(1);
                        o.put_guid(g);
                    }
                    None => o.put_u8(2),
                }
                o.extend_from_slice(&q.app_data);
            }
            EnumPacket::Response(e) => {
                o.put_u8(RESPONSE);
                o.put_u16(e.enum_payload);
                let fixed = 4 * 14 + 32; // body bytes before variable data
                let name = to_utf16le_z(&e.session_name);
                let reply_off = if e.reply_data.is_empty() { 0 } else { fixed + name.len() };
                o.put_u32(reply_off as u32);
                o.put_u32(e.reply_data.len() as u32);
                o.put_u32(APP_DESC_SIZE);
                o.put_u32(e.flags);
                o.put_u32(e.max_players);
                o.put_u32(e.current_players);
                o.put_u32(fixed as u32);
                o.put_u32(name.len() as u32);
                for _ in 0..6 {
                    o.put_u32(0);
                }
                o.put_guid(&e.instance_guid);
                o.put_guid(&e.app_guid);
                o.extend_from_slice(&name);
                o.extend_from_slice(&e.reply_data);
            }
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::unhex;
    const APP_GUID: crate::Guid = crate::Guid(deermuda_interop::session::APP_GUID);

    #[test]
    fn game_query() {
        let b = unhex("000201ae012142498e59d92f4bbedd8812f8d0b05e").unwrap();
        let p = EnumPacket::decode(&b).unwrap();
        assert_eq!(p, EnumPacket::Query(EnumQuery { enum_payload: 0xae01, app_guid: Some(APP_GUID), app_data: vec![] }));
        assert_eq!(p.encode(), b);
    }

    #[test]
    fn oracle_response_roundtrip() {
        // real DirectPlay server response (oracle run, session "dptest")
        let b = unhex(concat!(
            "0003219400000000000000005000000041000000000000000100000058000000",
            "0e00000000000000000000000000000000000000000000000000000000202fc3",
            "deae0848b425e6b7247440452142498e59d92f4bbedd8812f8d0b05e64007000",
            "74006500730074000000"
        ))
        .unwrap();
        match EnumPacket::decode(&b).unwrap() {
            EnumPacket::Response(r) => {
                assert_eq!(r.session_name, "dptest");
                assert_eq!(r.app_guid, APP_GUID);
                assert_eq!((r.flags, r.current_players), (0x41, 1));
                assert_eq!(EnumPacket::Response(r).encode(), b);
            }
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn truncation_total() {
        let r = EnumPacket::Response(EnumResponse {
            enum_payload: 7,
            reply_data: vec![1, 2, 3],
            flags: 1,
            max_players: 0,
            current_players: 2,
            session_name: "x".into(),
            instance_guid: Guid::ZERO,
            app_guid: APP_GUID,
        });
        let b = r.encode();
        assert_eq!(EnumPacket::decode(&b).unwrap(), r);
        for n in 0..b.len() {
            let _ = EnumPacket::decode(&b[..n]);
        }
    }
}
