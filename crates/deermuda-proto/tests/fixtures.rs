//! Decode/encode round trips over every datagram of a real game session (sanitized capture).

use std::collections::BTreeMap;
use deermuda_proto::dpl8::frame::{cmd, ctl};
use deermuda_proto::dpl8::{CoreMsg, Frame, Packet};
use deermuda_proto::q3d::{self, ClientMsg, ServerMsg};
use deermuda_proto::wire::unhex;

fn load() -> Vec<(bool, Vec<u8>)> {
    include_str!("fixtures/game_session.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let (d, h) = l.split_once(' ').unwrap();
            (d == "C>S", unhex(h).unwrap())
        })
        .collect()
}

#[test]
fn every_datagram_roundtrips() {
    let pkts = load();
    assert!(pkts.len() > 2000);
    for (_, b) in &pkts {
        // the capture has one truncated 6-byte SACK at the very end (client crash); everything else must decode
        if b.len() == 6 {
            continue;
        }
        let p = Packet::decode(b).unwrap_or_else(|e| panic!("{e}: {}", deermuda_proto::wire::hex(b)));
        assert_eq!(&p.encode(), b);
    }
}

#[test]
fn every_message_decodes() {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut last_seq: [Option<u8>; 2] = [None, None];
    for (c2s, b) in load() {
        let Ok(Packet::Frame(Frame::Data(d))) = Packet::decode(&b) else { continue };
        if d.ctl(ctl::KEEPALIVE) || d.payload.is_empty() {
            continue;
        }
        // skip retransmissions of a frame we already saw
        let dir = c2s as usize;
        if last_seq[dir] == Some(d.seq) {
            continue;
        }
        last_seq[dir] = Some(d.seq);
        assert!(d.has(cmd::NEW_MSG) && d.has(cmd::END_MSG), "the game session has no fragmented messages");
        if d.has(cmd::USER_1) {
            let m = CoreMsg::decode(&d.payload).unwrap();
            let name = match &m {
                CoreMsg::PlayerConnectInfo(p) => {
                    assert_eq!(p.app_guid, deermuda_proto::Guid(deermuda_interop::session::APP_GUID));
                    "PLAYER_CONNECT_INFO"
                }
                CoreMsg::SendConnectInfo(s) => {
                    assert_eq!(s.entries.len(), 2);
                    "SEND_CONNECT_INFO"
                }
                CoreMsg::AckConnectInfo => "ACK_CONNECT_INFO",
                CoreMsg::ReqProcessCompletion { data, .. } => {
                    for r in q3d::split(data) {
                        let (t, x) = r.unwrap();
                        assert_eq!(ClientMsg::decode(t, x).unwrap(), ClientMsg::Ping);
                    }
                    "REQ_PROCESS_COMPLETION"
                }
                CoreMsg::ProcessCompletion { .. } => "PROCESS_COMPLETION",
                CoreMsg::Other { .. } => panic!("unexpected core message"),
            };
            assert_eq!(m.encode(), d.payload);
            *counts.entry(format!("core {name}")).or_default() += 1;
        } else {
            for r in q3d::split(&d.payload) {
                let (t, x) = r.unwrap();
                let s = if c2s {
                    let m = ClientMsg::decode(t, x).unwrap();
                    assert!(!matches!(m, ClientMsg::Unknown { .. }));
                    assert_eq!(m.encode(), q3d::frame(t, x));
                    format!("C>S {}", m.summary().split(' ').next().unwrap())
                } else {
                    let m = ServerMsg::decode(t, x).unwrap();
                    assert!(!matches!(m, ServerMsg::Unknown { .. }));
                    assert_eq!(m.encode(), q3d::frame(t, x));
                    format!("S>C {}", m.summary().split(' ').next().unwrap())
                };
                *counts.entry(s).or_default() += 1;
            }
        }
    }
    println!("{counts:#?}");
    for k in ["core PLAYER_CONNECT_INFO", "core SEND_CONNECT_INFO", "core ACK_CONNECT_INFO", "S>C PlayerNumber", "S>C ItemId", "S>C ItemData", "S>C Time", "C>S RequestItemId"] {
        assert!(counts.contains_key(k), "missing {k}");
    }
}
