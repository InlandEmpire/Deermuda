//! DirectPlay 8 *core* messages: carried in DFRAMEs with the USER_1 bit, they start with a u32 packet type.
//! Offsets inside these structures are relative to the byte after the packet type.
//! Field names follow what the bytes hold in the game capture and the real-DirectPlay oracle runs.

use crate::wire::{err, to_utf16le_z, utf16le, Put, Reader, Result};
use crate::Guid;

pub const PLAYER_CONNECT_INFO: u32 = 0xC1;
pub const SEND_CONNECT_INFO: u32 = 0xC2;
pub const ACK_CONNECT_INFO: u32 = 0xC3;
/// Sent by a client for DPNSEND_COMPLETEONPROCESS sends: handle + application data. Must be answered with E1.
pub const REQ_PROCESS_COMPLETION: u32 = 0xE0;
pub const PROCESS_COMPLETION: u32 = 0xE1;

/// Name table entry flags (as seen in SEND_CONNECT_INFO).
pub const ENTRY_HOST: u32 = 0x0002;
pub const ENTRY_CLIENT: u32 = 0x0200;
pub const ENTRY_SERVER: u32 = 0x0400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerConnectInfo {
    pub flags: u32,
    pub dnet_version: u32,
    pub name: String,
    pub password: Option<String>,
    pub instance_guid: Guid,
    pub app_guid: Guid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameTableEntry {
    pub dpnid: u32,
    pub owner: u32,
    pub flags: u32,
    pub version: u32,
    pub dnet_version: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendConnectInfo {
    pub app_flags: u32,
    pub max_players: u32,
    pub current_players: u32,
    pub session_name: String,
    pub instance_guid: Guid,
    pub app_guid: Guid,
    /// DPNID assigned to the connecting player.
    pub dpnid: u32,
    pub nametable_version: u32,
    pub entries: Vec<NameTableEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreMsg {
    PlayerConnectInfo(PlayerConnectInfo),
    SendConnectInfo(SendConnectInfo),
    AckConnectInfo,
    ReqProcessCompletion { handle: u32, data: Vec<u8> },
    ProcessCompletion { handle: u32 },
    Other { kind: u32, body: Vec<u8> },
}

fn field<'a>(body: &'a [u8], off: u32, size: u32, what: &'static str) -> Result<&'a [u8]> {
    if size == 0 {
        return Ok(&[]);
    }
    match (off as usize).checked_add(size as usize) {
        Some(e) if e <= body.len() => Ok(&body[off as usize..e]),
        _ => err(what, off as usize),
    }
}

impl CoreMsg {
    pub fn decode(b: &[u8]) -> Result<CoreMsg> {
        let mut r = Reader::new(b);
        let kind = r.u32("core packet type")?;
        let body = &b[4..];
        match kind {
            PLAYER_CONNECT_INFO => {
                let flags = r.u32("flags")?;
                let dnet_version = r.u32("dnet version")?;
                let name_off = r.u32("name off")?;
                let name_size = r.u32("name size")?;
                let _data_off = r.u32("data off")?;
                let _data_size = r.u32("data size")?;
                let pw_off = r.u32("pw off")?;
                let pw_size = r.u32("pw size")?;
                for _ in 0..4 {
                    r.u32("connect data/url")?;
                }
                let instance_guid = r.guid("instance guid")?;
                let app_guid = r.guid("app guid")?;
                let name = utf16le(field(body, name_off, name_size, "player name out of bounds")?);
                let pw = field(body, pw_off, pw_size, "password out of bounds")?;
                Ok(CoreMsg::PlayerConnectInfo(PlayerConnectInfo {
                    flags,
                    dnet_version,
                    name,
                    password: if pw.is_empty() { None } else { Some(utf16le(pw)) },
                    instance_guid,
                    app_guid,
                }))
            }
            SEND_CONNECT_INFO => {
                let _reply_off = r.u32("reply off")?;
                let _reply_size = r.u32("reply size")?;
                let _desc_size = r.u32("desc size")?;
                let app_flags = r.u32("flags")?;
                let max_players = r.u32("max")?;
                let current_players = r.u32("cur")?;
                let name_off = r.u32("name off")?;
                let name_size = r.u32("name size")?;
                for _ in 0..6 {
                    r.u32("reserved")?;
                }
                let instance_guid = r.guid("instance guid")?;
                let app_guid = r.guid("app guid")?;
                let dpnid = r.u32("dpnid")?;
                let nametable_version = r.u32("nt version")?;
                let _not_used = r.u32("nt version not used")?;
                let count = r.u32("entry count")?;
                let _membership = r.u32("membership count")?;
                if count > 4096 {
                    return err("absurd entry count", r.pos());
                }
                let mut entries = Vec::new();
                for _ in 0..count {
                    let dpnid = r.u32("entry dpnid")?;
                    let owner = r.u32("entry owner")?;
                    let flags = r.u32("entry flags")?;
                    let version = r.u32("entry version")?;
                    let _vnu = r.u32("entry version not used")?;
                    let dnet_version = r.u32("entry dnet version")?;
                    let n_off = r.u32("entry name off")?;
                    let n_size = r.u32("entry name size")?;
                    for _ in 0..4 {
                        r.u32("entry data/url")?;
                    }
                    let name = utf16le(field(body, n_off, n_size, "entry name out of bounds")?);
                    entries.push(NameTableEntry { dpnid, owner, flags, version, dnet_version, name });
                }
                Ok(CoreMsg::SendConnectInfo(SendConnectInfo {
                    app_flags,
                    max_players,
                    current_players,
                    session_name: utf16le(field(body, name_off, name_size, "session name out of bounds")?),
                    instance_guid,
                    app_guid,
                    dpnid,
                    nametable_version,
                    entries,
                }))
            }
            ACK_CONNECT_INFO => Ok(CoreMsg::AckConnectInfo),
            REQ_PROCESS_COMPLETION => {
                let handle = r.u32("handle")?;
                Ok(CoreMsg::ReqProcessCompletion { handle, data: r.rest().to_vec() })
            }
            PROCESS_COMPLETION => Ok(CoreMsg::ProcessCompletion { handle: r.u32("handle")? }),
            _ => Ok(CoreMsg::Other { kind, body: body.to_vec() }),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        match self {
            CoreMsg::PlayerConnectInfo(p) => {
                // fixed part: 16 dwords after the type (13 + 2 guids + 2 alt-address dwords) = 88 bytes
                let name = to_utf16le_z(&p.name);
                let pw = p.password.as_deref().map(to_utf16le_z).unwrap_or_default();
                let fixed = 88u32;
                o.put_u32(PLAYER_CONNECT_INFO);
                o.put_u32(p.flags);
                o.put_u32(p.dnet_version);
                o.put_u32(fixed);
                o.put_u32(name.len() as u32);
                o.put_u32(0);
                o.put_u32(0);
                o.put_u32(if pw.is_empty() { 0 } else { fixed + name.len() as u32 });
                o.put_u32(pw.len() as u32);
                for _ in 0..4 {
                    o.put_u32(0);
                }
                o.put_guid(&p.instance_guid);
                o.put_guid(&p.app_guid);
                o.put_u32(0);
                o.put_u32(0);
                o.extend_from_slice(&name);
                o.extend_from_slice(&pw);
            }
            CoreMsg::SendConnectInfo(s) => {
                // Strings are laid out after the fixed part + entries, in the order the real server uses:
                // entries' names in reverse entry order (last entry first), then the session name.
                let fixed = 4 * 14 + 32 + 4 * 5;
                let entries_len = 48 * s.entries.len();
                let mut strings: Vec<u8> = Vec::new();
                let mut name_offs = vec![(0u32, 0u32); s.entries.len()];
                for (i, e) in s.entries.iter().enumerate().rev() {
                    let n = to_utf16le_z(&e.name);
                    name_offs[i] = ((fixed + entries_len + strings.len()) as u32, n.len() as u32);
                    strings.extend_from_slice(&n);
                }
                let sess = to_utf16le_z(&s.session_name);
                let sess_off = (fixed + entries_len + strings.len()) as u32;
                strings.extend_from_slice(&sess);
                o.put_u32(SEND_CONNECT_INFO);
                o.put_u32(0);
                o.put_u32(0);
                o.put_u32(0x50);
                o.put_u32(s.app_flags);
                o.put_u32(s.max_players);
                o.put_u32(s.current_players);
                o.put_u32(sess_off);
                o.put_u32(sess.len() as u32);
                for _ in 0..6 {
                    o.put_u32(0);
                }
                o.put_guid(&s.instance_guid);
                o.put_guid(&s.app_guid);
                o.put_u32(s.dpnid);
                o.put_u32(s.nametable_version);
                o.put_u32(0);
                o.put_u32(s.entries.len() as u32);
                o.put_u32(0);
                for (e, (no, ns)) in s.entries.iter().zip(&name_offs) {
                    o.put_u32(e.dpnid);
                    o.put_u32(e.owner);
                    o.put_u32(e.flags);
                    o.put_u32(e.version);
                    o.put_u32(0);
                    o.put_u32(e.dnet_version);
                    o.put_u32(*no);
                    o.put_u32(*ns);
                    for _ in 0..4 {
                        o.put_u32(0);
                    }
                }
                o.extend_from_slice(&strings);
            }
            CoreMsg::AckConnectInfo => o.put_u32(ACK_CONNECT_INFO),
            CoreMsg::ReqProcessCompletion { handle, data } => {
                o.put_u32(REQ_PROCESS_COMPLETION);
                o.put_u32(*handle);
                o.extend_from_slice(data);
            }
            CoreMsg::ProcessCompletion { handle } => {
                o.put_u32(PROCESS_COMPLETION);
                o.put_u32(*handle);
            }
            CoreMsg::Other { kind, body } => {
                o.put_u32(*kind);
                o.extend_from_slice(body);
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

    /// SEND_CONNECT_INFO produced by the real DirectPlay server in an oracle run (payload of the DFRAME).
    const ORACLE_C2: &str = concat!(
        "c2000000000000000000000050000000410000000000000002000000",
        "fa0000000e000000000000000000000000000000000000000000000000000000",
        "00202fc3deae0848b425e6b7247440452142498e59d92f4bbedd8812f8d0b05e",
        "03201fc30300000000000000020000000000000002200fc30000000002040000",
        "020000000000000007000000de0000001c000000000000000000000000000000",
        "0000000003201fc30000000000020000030000000000000007000000cc000000",
        "12000000000000000000000000000000000000006800610072006e0065007300",
        "7300310000006400700074006500730074002d00730065007200760065007200",
        "00006400700074006500730074000000"
    );

    #[test]
    fn oracle_send_connect_info_roundtrip() {
        let b = unhex(ORACLE_C2).unwrap();
        let m = CoreMsg::decode(&b).unwrap();
        match &m {
            CoreMsg::SendConnectInfo(s) => {
                assert_eq!(s.session_name, "dptest");
                assert_eq!(s.app_guid, APP_GUID);
                assert_eq!(s.dpnid, 0xc31f2003);
                assert_eq!(s.entries.len(), 2);
                assert_eq!((s.entries[0].flags, s.entries[0].name.as_str()), (ENTRY_SERVER | ENTRY_HOST, "dptest-server"));
                assert_eq!((s.entries[1].flags, s.entries[1].name.as_str()), (ENTRY_CLIENT, "harness1"));
            }
            m => panic!("{m:?}"),
        }
        // our encoder must reproduce the real server's byte layout exactly
        assert_eq!(m.encode(), b);
    }

    #[test]
    fn player_connect_info_roundtrip() {
        // oracle C1 (real DirectPlay client, player name "harness1")
        let b = unhex(concat!(
            "c1000000020000000700000058000000120000000000000000000000",
            "00000000000000000000000000000000000000000000000000202fc3deae0848",
            "b425e6b7247440452142498e59d92f4bbedd8812f8d0b05e0000000000000000",
            "6800610072006e0065007300730031000000"
        ))
        .unwrap();
        let m = CoreMsg::decode(&b).unwrap();
        match &m {
            CoreMsg::PlayerConnectInfo(p) => {
                assert_eq!((p.name.as_str(), p.flags, p.dnet_version, p.app_guid), ("harness1", 2, 7, APP_GUID));
                assert!(p.password.is_none());
            }
            m => panic!("{m:?}"),
        }
        assert_eq!(m.encode(), b);
    }

    #[test]
    fn small_messages() {
        for h in ["c3000000", "e000000003000001000000000c", "e100000003000001"] {
            let b = unhex(h).unwrap();
            assert_eq!(CoreMsg::decode(&b).unwrap().encode(), b);
        }
    }

    #[test]
    fn truncation_total() {
        let b = unhex(ORACLE_C2).unwrap();
        for n in 0..b.len() {
            let _ = CoreMsg::decode(&b[..n]);
        }
        // hostile offsets
        let mut bad = b.clone();
        bad[28..32].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
        assert!(CoreMsg::decode(&bad).is_err());
    }
}
