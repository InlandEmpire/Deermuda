//! Quest3D "Network Manage" channel messages (channel DLL 11737E4A-A69C-4946-9D48-E560F3F29A7B, classes
//! `Aco_DX8_NetWorkManage` / `DX8_Server` / `DX8_Client`). These ride as DirectPlay application data.
//!
//! Framing: one DirectPlay message holds one or more `[u32 len][u8 type][data; len]`.
//! The type numbers mean different things per direction, so there is a `ClientMsg` (client -> server) and a
//! `ServerMsg` (server -> client) enum. Layouts come from the disassembly of the DLL's sender/receiver code and were
//! checked against the game capture.

use crate::wire::{err, hex, Put, Reader, Result};
use crate::Guid;

pub mod ty {
    /// C->S: register an item GUID, ask for its numeric id.
    pub const REQUEST_ITEM_ID: u8 = 0;
    /// S->C: GUID -> id.
    pub const ITEM_ID: u8 = 2;
    /// S->C: current value of one item (sent to late joiners).
    pub const ITEM_DATA: u8 = 3;
    /// S->C: your player slot index and DPNID.
    pub const PLAYER_NUMBER: u8 = 4;
    /// both: item control/ownership (u32 player slot, u16 item).
    pub const ITEM_CONTROL: u8 = 5;
    /// S->C: number of player slots.
    pub const PLAYER_COUNT: u8 = 6;
    /// S->C: player slot active flag.
    pub const PLAYER_STATE: u8 = 7;
    /// both: batched item values for one group.
    pub const GROUP_DATA: u8 = 9;
    /// C->S: name -> group id request; S->C: the answer.
    pub const GROUP_ID: u8 = 10;
    /// C->S: set a group's "guaranteed" (reliable send) flag.
    pub const GROUP_GUARANTEED: u8 = 11;
    /// C->S: latency probe, empty, sent with DPNSEND_COMPLETEONPROCESS. The server ignores it.
    pub const PING: u8 = 12;
    /// both: one chunk of a large package.
    pub const LARGE_CHUNK: u8 = 13;
    /// C->S: begin a large package (guid, item, server-only); S->C: confirmation (item, guid).
    pub const LARGE_BEGIN: u8 = 14;
    /// S->C: a player left; carries the slot count.
    pub const PLAYER_LEFT: u8 = 15;
    /// S->C: server clock (f64 seconds), broadcast every 0.5 s.
    pub const TIME: u8 = 16;
}

/// Split a DirectPlay message into Quest3D messages. Stops with an error on the first truncated one.
pub fn split(buf: &[u8]) -> Vec<Result<(u8, &[u8])>> {
    let mut out = Vec::new();
    let mut r = Reader::new(buf);
    while !r.is_empty() {
        let at = r.pos();
        let item = (|| {
            let len = r.u32("q3d length")? as usize;
            let t = r.u8("q3d type")?;
            let d = r.bytes(len, "q3d data truncated")?;
            Ok((t, d))
        })();
        let stop = item.is_err();
        out.push(item.map_err(|mut e: crate::DecodeError| {
            e.at = e.at.max(at);
            e
        }));
        if stop {
            break;
        }
    }
    out
}

/// Frame one Quest3D message.
pub fn frame(t: u8, data: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(5 + data.len());
    o.put_u32(data.len() as u32);
    o.put_u8(t);
    o.extend_from_slice(data);
    o
}

/// One batch of item values for a group (type 9, both directions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupData {
    pub group: u16,
    /// (item id, value bytes)
    pub entries: Vec<(u16, Vec<u8>)>,
}

impl GroupData {
    pub fn decode(d: &[u8]) -> Result<GroupData> {
        let mut r = Reader::new(d);
        let group = r.u16("group")?;
        let count = r.u16("entry count")?;
        let mut entries = Vec::new();
        for _ in 0..count {
            let size = r.u32("entry size")? as usize;
            if size < 2 {
                return err("entry smaller than its item id", r.pos());
            }
            let body = r.bytes(size, "entry truncated")?;
            entries.push((u16::from_le_bytes([body[0], body[1]]), body[2..].to_vec()));
        }
        Ok(GroupData { group, entries })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        o.put_u16(self.group);
        o.put_u16(self.entries.len() as u16);
        for (id, v) in &self.entries {
            o.put_u32(v.len() as u32 + 2);
            o.put_u16(*id);
            o.extend_from_slice(v);
        }
        o
    }
}

/// Header of a large-package chunk (type 13). The server stores and relays chunks verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargeChunk {
    pub item: u16,
    pub total_len: u32,
    pub offset: u32,
    pub guid: Guid,
    pub chunk_len: u32,
    pub chunk_count: u32,
    pub data: Vec<u8>,
}

impl LargeChunk {
    pub const HEADER: usize = 2 + 4 + 4 + 16 + 4 + 4;
    pub fn decode(d: &[u8]) -> Result<LargeChunk> {
        let mut r = Reader::new(d);
        Ok(LargeChunk {
            item: r.u16("item")?,
            total_len: r.u32("total")?,
            offset: r.u32("offset")?,
            guid: r.guid("guid")?,
            chunk_len: r.u32("chunk len")?,
            chunk_count: r.u32("chunk count")?,
            data: r.rest().to_vec(),
        })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        o.put_u16(self.item);
        o.put_u32(self.total_len);
        o.put_u32(self.offset);
        o.put_guid(&self.guid);
        o.put_u32(self.chunk_len);
        o.put_u32(self.chunk_count);
        o.extend_from_slice(&self.data);
        o
    }
}

/// Client -> server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMsg {
    RequestItemId { guid: Guid },
    ItemControl { owner: u32, item: u16, raw: Vec<u8> },
    GroupData(GroupData),
    /// Name bytes as sent (the original server treats them as a C string).
    GroupIdRequest { name: Vec<u8> },
    GroupGuaranteed { group: u32, guaranteed: bool },
    Ping,
    LargeChunk(LargeChunk, Vec<u8>),
    LargeBegin { guid: Guid, item: u16, server_only: bool },
    Unknown { ty: u8, data: Vec<u8> },
}

impl ClientMsg {
    pub fn decode(t: u8, d: &[u8]) -> Result<ClientMsg> {
        let mut r = Reader::new(d);
        Ok(match t {
            ty::REQUEST_ITEM_ID => ClientMsg::RequestItemId { guid: r.guid("item guid")? },
            ty::ITEM_CONTROL => ClientMsg::ItemControl { owner: r.u32("owner")?, item: r.u16("item")?, raw: d.to_vec() },
            ty::GROUP_DATA => ClientMsg::GroupData(GroupData::decode(d)?),
            ty::GROUP_ID => {
                let n = r.u16("name length")? as usize;
                ClientMsg::GroupIdRequest { name: r.bytes(n, "name truncated")?.to_vec() }
            }
            ty::GROUP_GUARANTEED => ClientMsg::GroupGuaranteed { group: r.u32("group")?, guaranteed: r.u8("flag")? != 0 },
            ty::PING => ClientMsg::Ping,
            ty::LARGE_CHUNK => ClientMsg::LargeChunk(LargeChunk::decode(d)?, d.to_vec()),
            ty::LARGE_BEGIN => ClientMsg::LargeBegin { guid: r.guid("guid")?, item: r.u16("item")?, server_only: r.u8("server only")? != 0 },
            _ => ClientMsg::Unknown { ty: t, data: d.to_vec() },
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let (t, d) = match self {
            ClientMsg::RequestItemId { guid } => (ty::REQUEST_ITEM_ID, guid.0.to_vec()),
            ClientMsg::ItemControl { raw, .. } => (ty::ITEM_CONTROL, raw.clone()),
            ClientMsg::GroupData(g) => (ty::GROUP_DATA, g.encode()),
            ClientMsg::GroupIdRequest { name } => {
                let mut d = Vec::new();
                d.put_u16(name.len() as u16);
                d.extend_from_slice(name);
                (ty::GROUP_ID, d)
            }
            ClientMsg::GroupGuaranteed { group, guaranteed } => {
                let mut d = Vec::new();
                d.put_u32(*group);
                d.put_u8(*guaranteed as u8);
                (ty::GROUP_GUARANTEED, d)
            }
            ClientMsg::Ping => (ty::PING, vec![]),
            ClientMsg::LargeChunk(_, raw) => (ty::LARGE_CHUNK, raw.clone()),
            ClientMsg::LargeBegin { guid, item, server_only } => {
                let mut d = guid.0.to_vec();
                d.put_u16(*item);
                d.put_u8(*server_only as u8);
                (ty::LARGE_BEGIN, d)
            }
            ClientMsg::Unknown { ty, data } => (*ty, data.clone()),
        };
        frame(t, &d)
    }

    pub fn summary(&self) -> String {
        match self {
            ClientMsg::RequestItemId { guid } => format!("RequestItemId {guid}"),
            ClientMsg::ItemControl { owner, item, .. } => format!("ItemControl item={item} owner={owner}"),
            ClientMsg::GroupData(g) => format!("GroupData group={} {}", g.group, entries_summary(&g.entries)),
            ClientMsg::GroupIdRequest { name } => format!("GroupIdRequest {:?}", String::from_utf8_lossy(name)),
            ClientMsg::GroupGuaranteed { group, guaranteed } => format!("GroupGuaranteed group={group} {guaranteed}"),
            ClientMsg::Ping => "Ping".into(),
            ClientMsg::LargeChunk(c, _) => format!("LargeChunk item={} off={}/{} len={}", c.item, c.offset, c.total_len, c.data.len()),
            ClientMsg::LargeBegin { guid, item, server_only } => format!("LargeBegin item={item} {guid} server_only={server_only}"),
            ClientMsg::Unknown { ty, data } => format!("Unknown type={ty} {}", hex(data)),
        }
    }
}

/// Server -> client.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMsg {
    ItemId { guid: Guid, item: u16 },
    ItemData { item: u16, data: Vec<u8> },
    PlayerNumber { index: u32, dpnid: u32 },
    ItemControl { owner: u32, item: u16 },
    PlayerCount(u32),
    PlayerState { index: u32, active: bool },
    GroupData(GroupData),
    GroupId { index: u32, name: Vec<u8> },
    LargeChunk(Vec<u8>),
    LargeBegin { item: u16, guid: Guid },
    PlayerLeft(u32),
    Time(f64),
    Unknown { ty: u8, data: Vec<u8> },
}

impl ServerMsg {
    pub fn decode(t: u8, d: &[u8]) -> Result<ServerMsg> {
        let mut r = Reader::new(d);
        Ok(match t {
            ty::ITEM_ID => ServerMsg::ItemId { guid: r.guid("guid")?, item: r.u16("item")? },
            ty::ITEM_DATA => ServerMsg::ItemData { item: r.u16("item")?, data: r.rest().to_vec() },
            ty::PLAYER_NUMBER => ServerMsg::PlayerNumber { index: r.u32("index")?, dpnid: r.u32("dpnid")? },
            ty::ITEM_CONTROL => ServerMsg::ItemControl { owner: r.u32("owner")?, item: r.u16("item")? },
            ty::PLAYER_COUNT => ServerMsg::PlayerCount(r.u32("count")?),
            ty::PLAYER_STATE => ServerMsg::PlayerState { index: r.u32("index")?, active: r.u8("state")? != 0 },
            ty::GROUP_DATA => ServerMsg::GroupData(GroupData::decode(d)?),
            ty::GROUP_ID => {
                let index = r.u32("index")?;
                let n = r.u16("len")? as usize;
                ServerMsg::GroupId { index, name: r.bytes(n, "name")?.to_vec() }
            }
            ty::LARGE_CHUNK => ServerMsg::LargeChunk(d.to_vec()),
            ty::LARGE_BEGIN => ServerMsg::LargeBegin { item: r.u16("item")?, guid: r.guid("guid")? },
            ty::PLAYER_LEFT => ServerMsg::PlayerLeft(r.u32("count")?),
            ty::TIME => ServerMsg::Time(r.f64("time")?),
            _ => ServerMsg::Unknown { ty: t, data: d.to_vec() },
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut d = Vec::new();
        let t = match self {
            ServerMsg::ItemId { guid, item } => {
                d.put_guid(guid);
                d.put_u16(*item);
                ty::ITEM_ID
            }
            ServerMsg::ItemData { item, data } => {
                d.put_u16(*item);
                d.extend_from_slice(data);
                ty::ITEM_DATA
            }
            ServerMsg::PlayerNumber { index, dpnid } => {
                d.put_u32(*index);
                d.put_u32(*dpnid);
                ty::PLAYER_NUMBER
            }
            ServerMsg::ItemControl { owner, item } => {
                d.put_u32(*owner);
                d.put_u16(*item);
                ty::ITEM_CONTROL
            }
            ServerMsg::PlayerCount(c) => {
                d.put_u32(*c);
                ty::PLAYER_COUNT
            }
            ServerMsg::PlayerState { index, active } => {
                d.put_u32(*index);
                d.put_u8(*active as u8);
                ty::PLAYER_STATE
            }
            ServerMsg::GroupData(g) => {
                d = g.encode();
                ty::GROUP_DATA
            }
            ServerMsg::GroupId { index, name } => {
                d.put_u32(*index);
                d.put_u16(name.len() as u16);
                d.extend_from_slice(name);
                ty::GROUP_ID
            }
            ServerMsg::LargeChunk(raw) => {
                d = raw.clone();
                ty::LARGE_CHUNK
            }
            ServerMsg::LargeBegin { item, guid } => {
                d.put_u16(*item);
                d.put_guid(guid);
                ty::LARGE_BEGIN
            }
            ServerMsg::PlayerLeft(c) => {
                d.put_u32(*c);
                ty::PLAYER_LEFT
            }
            ServerMsg::Time(t) => {
                d.put_f64(*t);
                ty::TIME
            }
            ServerMsg::Unknown { ty, data } => {
                d = data.clone();
                *ty
            }
        };
        frame(t, &d)
    }

    pub fn summary(&self) -> String {
        match self {
            ServerMsg::ItemId { guid, item } => format!("ItemId {guid} -> {item}"),
            ServerMsg::ItemData { item, data } => format!("ItemData item={item} {}", short_hex(data)),
            ServerMsg::PlayerNumber { index, dpnid } => format!("PlayerNumber index={index} dpnid={dpnid:08x}"),
            ServerMsg::ItemControl { owner, item } => format!("ItemControl item={item} owner={owner}"),
            ServerMsg::PlayerCount(c) => format!("PlayerCount {c}"),
            ServerMsg::PlayerState { index, active } => format!("PlayerState index={index} active={active}"),
            ServerMsg::GroupData(g) => format!("GroupData group={} {}", g.group, entries_summary(&g.entries)),
            ServerMsg::GroupId { index, name } => format!("GroupId {index} = {:?}", String::from_utf8_lossy(name)),
            ServerMsg::LargeChunk(raw) => format!("LargeChunk len={}", raw.len()),
            ServerMsg::LargeBegin { item, guid } => format!("LargeBegin item={item} {guid}"),
            ServerMsg::PlayerLeft(c) => format!("PlayerLeft count={c}"),
            ServerMsg::Time(t) => format!("Time {t:.3}"),
            ServerMsg::Unknown { ty, data } => format!("Unknown type={ty} {}", short_hex(data)),
        }
    }
}

fn short_hex(d: &[u8]) -> String {
    if d.len() <= 24 {
        hex(d)
    } else {
        format!("{}...({}B)", hex(&d[..24]), d.len())
    }
}

fn entries_summary(e: &[(u16, Vec<u8>)]) -> String {
    let parts: Vec<String> = e.iter().take(6).map(|(id, v)| format!("{id}:{}", short_hex(v))).collect();
    let more = if e.len() > 6 { format!(" +{} more", e.len() - 6) } else { String::new() };
    format!("[{}]{more}", parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::unhex;

    fn server(h: &str) -> ServerMsg {
        let b = unhex(h).unwrap();
        let v = split(&b);
        assert_eq!(v.len(), 1);
        let (t, d) = v[0].clone().unwrap();
        let m = ServerMsg::decode(t, d).unwrap();
        assert_eq!(m.encode(), b, "{h}");
        m
    }

    #[test]
    fn game_capture_server_messages() {
        assert_eq!(server("080000000404000000a3aeb44b"), ServerMsg::PlayerNumber { index: 4, dpnid: 0x4bb4aea3 });
        assert_eq!(server("04000000063f000000"), ServerMsg::PlayerCount(63));
        assert_eq!(server("05000000070e00000001"), ServerMsg::PlayerState { index: 14, active: true });
        match server("1200000002ad7b6e7a090e064e853aa604b4bf07e90100") {
            ServerMsg::ItemId { item, .. } => assert_eq!(item, 1),
            m => panic!("{m:?}"),
        }
        assert_eq!(server("06000000031300c2f55840"), ServerMsg::ItemData { item: 0x13, data: unhex("c2f55840").unwrap() });
        match server("120000000e01005a6472be86247442a7f959bf72d67c6a") {
            ServerMsg::LargeBegin { item, .. } => assert_eq!(item, 1),
            m => panic!("{m:?}"),
        }
        match server("0800000010000000a0e95e0d41") {
            ServerMsg::Time(t) => assert!((t - 240605.2).abs() < 1.0, "{t}"),
            m => panic!("{m:?}"),
        }
        // 4x4 transform matrix item (other players' avatars)
        match server("42000000030700f94a2abf0000000013253fbf00000000000000000000803f000000000000000013253f3f00000000f94a2abf00000000d238eac200000000c037fa420000803f") {
            ServerMsg::ItemData { item, data } => assert_eq!((item, data.len()), (7, 64)),
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn game_capture_client_messages() {
        let b = unhex("1000000000ad7b6e7a090e064e853aa604b4bf07e9").unwrap();
        let (t, d) = split(&b)[0].clone().unwrap();
        let m = ClientMsg::decode(t, d).unwrap();
        assert!(matches!(m, ClientMsg::RequestItemId { .. }));
        assert_eq!(m.encode(), b);
        // ping carried inside REQ_PROCESS_COMPLETION
        let ping = unhex("000000000c").unwrap();
        let (t, d) = split(&ping)[0].clone().unwrap();
        assert_eq!(ClientMsg::decode(t, d).unwrap(), ClientMsg::Ping);
    }

    #[test]
    fn group_data_roundtrip_and_multi() {
        let g = GroupData { group: 3, entries: vec![(7, vec![1, 2, 3, 4]), (9, vec![])] };
        let m = ClientMsg::GroupData(g.clone());
        let mut two = m.encode();
        two.extend(ClientMsg::Ping.encode());
        let v = split(&two);
        assert_eq!(v.len(), 2);
        let (t, d) = v[0].clone().unwrap();
        assert_eq!(ClientMsg::decode(t, d).unwrap(), m);
        assert_eq!(ServerMsg::GroupData(g.clone()).encode(), m.encode());
    }

    #[test]
    fn decoders_are_total() {
        let mut samples: Vec<Vec<u8>> = vec![
            ClientMsg::GroupData(GroupData { group: 1, entries: vec![(1, vec![9; 10])] }).encode(),
            ClientMsg::LargeBegin { guid: Guid([7; 16]), item: 4, server_only: true }.encode(),
            ClientMsg::GroupIdRequest { name: b"players\0".to_vec() }.encode(),
            ServerMsg::GroupId { index: 2, name: b"x\0".to_vec() }.encode(),
            unhex("0800000010000000a0e95e0d41").unwrap(),
        ];
        // a hostile group: count says 50 entries but only one is present; size field huge
        let mut bad = vec![];
        bad.put_u16(1);
        bad.put_u16(50);
        bad.put_u32(0xffff_ffff);
        samples.push(frame(9, &bad));
        for s in &samples {
            for n in 0..=s.len() {
                for r in split(&s[..n]).into_iter().flatten() {
                    for t in 0..=255u8 {
                        let _ = ClientMsg::decode(t, r.1);
                        let _ = ServerMsg::decode(t, r.1);
                    }
                }
            }
        }
        // pseudo-random fuzz
        let mut x: u32 = 0x1234_5678;
        for _ in 0..20_000 {
            let len = (x % 64) as usize;
            let mut b = Vec::with_capacity(len);
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                b.push(x as u8);
            }
            for r in split(&b).into_iter().flatten() {
                let _ = ClientMsg::decode(r.0, r.1);
                let _ = ServerMsg::decode(r.0, r.1);
            }
        }
    }
}
