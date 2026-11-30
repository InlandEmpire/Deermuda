//! Whole sessions against the sans-IO server with simulated DirectPlay clients that speak exactly the frames the
//! real dpnet.dll client sends (see the oracle runs in docs/PROTOCOL.md). Time is simulated.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tef_proto::dpl8::frame::{cmd, ctl, op, sackf};
use tef_proto::dpl8::{ConnectFrame, CoreMsg, DataFrame, EnumPacket, EnumQuery, Frame, Masks, Packet, SackFrame};
use tef_proto::q3d::{self, ClientMsg, GroupData, ServerMsg};
use tef_proto::{Guid, TEF_APP_GUID};
use tef_server::dplay::HostConfig;
use tef_server::q3d_server::Q3dConfig;
use tef_server::server::Server;

struct Sim {
    t0: Instant,
    now: Instant,
    server: Server,
    clients: HashMap<SocketAddr, Client>,
    /// drop(direction_is_to_client, datagram index in that direction) -> bool
    drop: Box<dyn FnMut(bool, usize, &[u8]) -> bool>,
    sent_to_clients: usize,
    sent_to_server: usize,
    wire: VecDeque<(bool, SocketAddr, Vec<u8>)>,
}

struct Client {
    addr: SocketAddr,
    name: String,
    session_id: u32,
    next_seq: u8,
    next_rx: u8,
    connected: bool,
    enum_names: Vec<String>,
    c2: Option<tef_proto::dpl8::core::SendConnectInfo>,
    reasm: Option<(bool, Vec<u8>)>,
    app: Vec<Vec<u8>>,
    core: Vec<CoreMsg>,
    unacked: Vec<(u8, Vec<u8>)>,
    acked_upto: u8,
    got_end_stream: bool,
    ooo: HashMap<u8, DataFrame>,
}

impl Client {
    fn new(port: u16, name: &str) -> Client {
        Client {
            addr: SocketAddr::from(([10, 0, 0, 2], port)),
            name: name.into(),
            session_id: 0x1000_0000 + port as u32,
            next_seq: 0,
            next_rx: 0,
            connected: false,
            enum_names: vec![],
            c2: None,
            reasm: None,
            app: vec![],
            core: vec![],
            unacked: vec![],
            acked_upto: 0,
            got_end_stream: false,
            ooo: HashMap::new(),
        }
    }

    fn data_frame(&mut self, payload: Vec<u8>, extra_cmd: u8, control: u8) -> Vec<u8> {
        let f = Frame::Data(DataFrame {
            command: cmd::DATA | cmd::RELIABLE | cmd::SEQUENTIAL | cmd::POLL | extra_cmd,
            control,
            seq: self.next_seq,
            nrcv: self.next_rx,
            masks: Masks::default(),
            payload,
        })
        .encode();
        self.unacked.push((self.next_seq, f.clone()));
        self.next_seq = self.next_seq.wrapping_add(1);
        f
    }

    /// Like the real stack: fragments of 1356 bytes, NEW on the first, END on the last.
    fn message(&mut self, data: &[u8], core: bool) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = data.chunks(1356).collect();
        let n = chunks.len();
        let mut v = Vec::new();
        for (i, c) in chunks.into_iter().enumerate() {
            let mut x = if core { cmd::USER_1 } else { 0 };
            if i == 0 {
                x |= cmd::NEW_MSG;
            }
            if i + 1 == n {
                x |= cmd::END_MSG;
            }
            v.push(self.data_frame(c.to_vec(), x, 0));
        }
        v
    }

    fn sack(&self) -> Vec<u8> {
        Frame::Sack(SackFrame {
            command: cmd::CFRAME,
            flags: sackf::RESPONSE,
            retry: 0,
            nseq: self.next_seq,
            nrcv: self.next_rx,
            timestamp: 0,
            masks: Masks::from_sacked(self.next_rx, self.ooo.keys().copied()),
        })
        .encode()
    }

    /// Process a datagram from the server; returns datagrams to send back.
    fn on_datagram(&mut self, b: &[u8]) -> Vec<Vec<u8>> {
        let mut reply = vec![];
        match Packet::decode(b).expect("server sent undecodable datagram") {
            Packet::Enum(EnumPacket::Response(r)) => {
                assert_eq!(r.app_guid, TEF_APP_GUID);
                self.enum_names.push(r.session_name);
            }
            Packet::Enum(_) => panic!("server sent an enum query"),
            Packet::Frame(Frame::Connect(c)) => {
                assert_eq!(c.op, op::CONNECTED);
                assert_eq!(c.session_id, self.session_id);
                if !self.connected {
                    self.connected = true;
                    reply.push(Frame::Connect(ConnectFrame { command: cmd::CFRAME, op: op::CONNECTED, msg_id: 1, rsp_id: c.msg_id, version: c.version, session_id: self.session_id, timestamp: 0 }).encode());
                    reply.push(self.data_frame(self.session_id.to_le_bytes().to_vec(), cmd::NEW_MSG | cmd::END_MSG, ctl::KEEPALIVE));
                    let c1 = CoreMsg::PlayerConnectInfo(tef_proto::dpl8::core::PlayerConnectInfo {
                        flags: 2,
                        dnet_version: 7,
                        name: self.name.clone(),
                        password: None,
                        instance_guid: Guid::ZERO,
                        app_guid: TEF_APP_GUID,
                    })
                    .encode();
                    reply.extend(self.message(&c1, true));
                }
            }
            Packet::Frame(Frame::Sack(s)) => self.on_ack(s.nrcv),
            Packet::Frame(Frame::Data(d)) => {
                self.on_ack(d.nrcv);
                let poll = d.has(cmd::POLL);
                let dist = d.seq.wrapping_sub(self.next_rx);
                if dist == 0 {
                    self.accept(d, &mut reply);
                    while let Some(f) = self.ooo.remove(&self.next_rx) {
                        self.accept(f, &mut reply);
                    }
                } else if dist < 64 {
                    self.ooo.insert(d.seq, d);
                }
                if poll || !self.ooo.is_empty() {
                    reply.push(self.sack());
                }
            }
            Packet::Frame(Frame::OtherControl { .. }) => panic!("unexpected control frame"),
        }
        reply
    }

    fn on_ack(&mut self, nrcv: u8) {
        self.acked_upto = nrcv;
        self.unacked.retain(|(s, _)| !(1..=128).contains(&nrcv.wrapping_sub(*s)));
    }

    fn accept(&mut self, d: DataFrame, reply: &mut Vec<Vec<u8>>) {
        self.next_rx = self.next_rx.wrapping_add(1);
        if d.ctl(ctl::KEEPALIVE) {
            assert_eq!(d.payload, self.session_id.to_le_bytes());
            return;
        }
        if d.ctl(ctl::END_STREAM) {
            self.got_end_stream = true;
            return;
        }
        let core = d.has(cmd::USER_1);
        let end = d.has(cmd::END_MSG);
        if d.has(cmd::NEW_MSG) {
            assert!(self.reasm.is_none(), "server started a message inside another");
            self.reasm = Some((core, d.payload));
        } else {
            self.reasm.as_mut().expect("continuation without start").1.extend_from_slice(&d.payload);
        }
        if end {
            let (core, data) = self.reasm.take().unwrap();
            if core {
                let m = CoreMsg::decode(&data).expect("bad core message from server");
                if let CoreMsg::SendConnectInfo(s) = &m {
                    self.c2 = Some(s.clone());
                    let c3 = CoreMsg::AckConnectInfo.encode();
                    reply.extend(self.message(&c3, true));
                }
                self.core.push(m);
            } else {
                self.app.push(data);
            }
        }
    }

    fn server_msgs(&self) -> Vec<ServerMsg> {
        self.app
            .iter()
            .flat_map(|d| q3d::split(d).into_iter().map(|r| r.expect("server sent truncated q3d")).map(|(t, x)| ServerMsg::decode(t, x).unwrap()).collect::<Vec<_>>())
            .collect()
    }
}

impl Sim {
    fn new() -> Sim {
        let t0 = Instant::now();
        Sim {
            t0,
            now: t0,
            server: Server::new(HostConfig { session_name: "sim".into(), ..HostConfig::default() }, Q3dConfig::default(), t0, Guid([3; 16])),
            clients: HashMap::new(),
            drop: Box::new(|_, _, _| false),
            sent_to_clients: 0,
            sent_to_server: 0,
            wire: VecDeque::new(),
        }
    }

    fn add(&mut self, port: u16, name: &str) -> SocketAddr {
        let c = Client::new(port, name);
        let a = c.addr;
        self.clients.insert(a, c);
        a
    }

    fn to_server(&mut self, from: SocketAddr, b: Vec<u8>) {
        self.wire.push_back((false, from, b));
    }

    /// Deliver everything in flight (both directions) until quiet, then advance time by `step`.
    fn run(&mut self, total: Duration, step: Duration) {
        let end = self.now + total;
        loop {
            let mut guard = 0;
            while let Some((to_client, addr, b)) = self.wire.pop_front() {
                guard += 1;
                assert!(guard < 200_000, "livelock");
                if to_client {
                    let i = self.sent_to_clients;
                    self.sent_to_clients += 1;
                    if (self.drop)(true, i, &b) {
                        continue;
                    }
                    let Some(c) = self.clients.get_mut(&addr) else { continue };
                    for r in c.on_datagram(&b) {
                        self.wire.push_back((false, addr, r));
                    }
                } else {
                    let i = self.sent_to_server;
                    self.sent_to_server += 1;
                    if (self.drop)(false, i, &b) {
                        continue;
                    }
                    let mut out = Vec::new();
                    self.server.datagram(self.now, addr, &b, &mut out);
                    for (a, d) in out {
                        self.wire.push_back((true, a, d));
                    }
                }
            }
            if self.now >= end {
                break;
            }
            self.now += step;
            let mut out = Vec::new();
            self.server.tick(self.now, &mut out);
            for (a, d) in out {
                self.wire.push_back((true, a, d));
            }
            // clients retransmit unacked frames every 100 ms of simulated time
            if (self.now - self.t0).as_millis() % 100 < step.as_millis() {
                let resend: Vec<(SocketAddr, Vec<u8>)> =
                    self.clients.values().flat_map(|c| c.unacked.iter().map(move |(_, f)| (c.addr, f.clone()))).collect();
                for (a, f) in resend {
                    let mut f = f;
                    f[1] |= ctl::RETRY;
                    self.wire.push_back((false, a, f));
                }
            }
        }
    }

    fn connect(&mut self, a: SocketAddr) {
        let q = EnumPacket::Query(EnumQuery { enum_payload: 0x1234, app_guid: Some(TEF_APP_GUID), app_data: vec![] }).encode();
        self.to_server(a, q);
        let sid = self.clients[&a].session_id;
        let c = Frame::Connect(ConnectFrame { command: cmd::CFRAME | cmd::POLL, op: op::CONNECT, msg_id: 0, rsp_id: 0, version: 0x0001_0006, session_id: sid, timestamp: 0 }).encode();
        self.to_server(a, c);
        self.run(Duration::from_millis(200), Duration::from_millis(10));
    }

    fn send_app(&mut self, a: SocketAddr, data: &[u8]) {
        let frames = self.clients.get_mut(&a).unwrap().message(data, false);
        for f in frames {
            self.to_server(a, f);
        }
    }

    fn c(&self, a: SocketAddr) -> &Client {
        &self.clients[&a]
    }
}

fn guid(n: u8) -> Guid {
    let mut g = [n; 16];
    g[0] = 0xAA;
    Guid(g)
}

#[test]
fn handshake_and_welcome() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    s.connect(a);
    let c = s.c(a);
    assert_eq!(c.enum_names, vec!["sim".to_string()]);
    let c2 = c.c2.as_ref().expect("no SEND_CONNECT_INFO");
    assert_eq!(c2.app_guid, TEF_APP_GUID);
    assert_eq!(c2.entries.len(), 2);
    assert_eq!(c2.entries[1].name, "alpha");
    assert_eq!(c2.entries[1].dpnid, c2.dpnid);
    let m = c.server_msgs();
    assert!(m.contains(&ServerMsg::PlayerNumber { index: 1, dpnid: c2.dpnid }), "{m:?}");
    assert!(m.contains(&ServerMsg::PlayerCount(63)));
    assert!(m.contains(&ServerMsg::PlayerState { index: 0, active: true }), "slot 0 = server, always active");
    assert!(m.contains(&ServerMsg::PlayerState { index: 1, active: true }));
    assert!(m.iter().any(|x| matches!(x, ServerMsg::Time(_))));
    assert!(c.unacked.is_empty(), "server left client frames unacked");
    assert_eq!(s.server.host.player_count(), 1);
}

#[test]
fn ping_gets_process_completion() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    s.connect(a);
    let e0 = CoreMsg::ReqProcessCompletion { handle: 0x0100_0003, data: ClientMsg::Ping.encode() }.encode();
    let frames = s.clients.get_mut(&a).unwrap().message(&e0, true);
    for f in frames {
        s.to_server(a, f);
    }
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    assert!(s.c(a).core.contains(&CoreMsg::ProcessCompletion { handle: 0x0100_0003 }));
}

#[test]
fn two_players_see_each_other() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b);
    // b's join (slot 2) is announced to a (slot 1)
    assert!(s.c(a).server_msgs().contains(&ServerMsg::PlayerState { index: 2, active: true }));
    // both register the same three item GUIDs, the way the game registers every slot's variables
    for x in [a, b] {
        let mut m = Vec::new();
        for n in 1..=3 {
            m.extend(ClientMsg::RequestItemId { guid: guid(n) }.encode());
        }
        s.send_app(x, &m);
    }
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    for x in [a, b] {
        let ids: Vec<_> = s.c(x).server_msgs().into_iter().filter_map(|m| if let ServerMsg::ItemId { guid, item } = m { Some((guid, item)) } else { None }).collect();
        assert_eq!(ids, vec![(guid(1), 1), (guid(2), 2), (guid(3), 3)]);
    }
    // a moves: publishes a 64-byte transform for item 1, ten times
    for i in 0..10u8 {
        let g = ClientMsg::GroupData(GroupData { group: 0, entries: vec![(1, vec![i; 64])] });
        s.send_app(a, &g.encode());
        s.run(Duration::from_millis(30), Duration::from_millis(10));
    }
    let seen: Vec<Vec<u8>> = s
        .c(b)
        .server_msgs()
        .into_iter()
        .filter_map(|m| if let ServerMsg::GroupData(g) = m { Some(g.entries.into_iter().find(|e| e.0 == 1).unwrap().1) } else { None })
        .collect();
    assert!(!seen.is_empty());
    assert_eq!(seen.last().unwrap(), &vec![9u8; 64], "b must end up with a's latest transform");
    assert!(!s.c(a).server_msgs().iter().any(|m| matches!(m, ServerMsg::GroupData(_))), "a must not get its own updates");
    // a late joiner gets the current value with the id
    let c = s.add(2304, "charlie");
    s.connect(c);
    s.send_app(c, &ClientMsg::RequestItemId { guid: guid(1) }.encode());
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let m = s.c(c).server_msgs();
    let i = m.iter().position(|x| *x == ServerMsg::ItemId { guid: guid(1), item: 1 }).unwrap();
    assert_eq!(m[i + 1], ServerMsg::ItemData { item: 1, data: vec![9; 64] });
}

#[test]
fn fragmentation_both_ways() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b);
    // a 6000-byte group message (5 frames) from a; the server must reassemble it and relay to b (5 frames back)
    let big: Vec<u8> = (0..6000u32).map(|i| (i * 7 + 3) as u8).collect();
    let g = ClientMsg::GroupData(GroupData { group: 1, entries: vec![(5, big.clone())] });
    s.send_app(a, &g.encode());
    s.run(Duration::from_millis(100), Duration::from_millis(10));
    let got: Vec<_> = s.c(b).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupData(g) = m { Some(g) } else { None }).collect();
    assert_eq!(got, vec![GroupData { group: 1, entries: vec![(5, big)] }]);
}

#[test]
fn survives_packet_loss() {
    let mut s = Sim::new();
    // drop every 4th datagram in both directions, except the very first enum/connect exchange
    s.drop = Box::new(|_, i, _| i > 3 && i % 4 == 0);
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b);
    s.run(Duration::from_secs(3), Duration::from_millis(10));
    assert_eq!(s.server.host.player_count(), 2, "both players must get in despite loss");
    for n in 0..20u8 {
        let g = ClientMsg::GroupData(GroupData { group: 0, entries: vec![(1, vec![n; 16])] });
        s.send_app(a, &g.encode());
        s.run(Duration::from_millis(40), Duration::from_millis(10));
    }
    s.run(Duration::from_secs(3), Duration::from_millis(10));
    let last = s.c(b).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupData(g) = m { Some(g.entries[0].1.clone()) } else { None }).last();
    assert_eq!(last, Some(vec![19u8; 16]));
    assert!(s.c(a).unacked.is_empty() && s.c(b).unacked.is_empty());
}

#[test]
fn graceful_disconnect_frees_slot() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b);
    let end = s.clients.get_mut(&b).unwrap().data_frame(vec![], cmd::NEW_MSG | cmd::END_MSG, ctl::END_STREAM);
    s.to_server(b, end);
    s.run(Duration::from_millis(200), Duration::from_millis(10));
    assert!(s.c(b).got_end_stream, "server must answer END_STREAM with its own");
    assert_eq!(s.server.host.player_count(), 1);
    let m = s.c(a).server_msgs();
    assert!(m.contains(&ServerMsg::PlayerState { index: 2, active: false }));
    assert!(m.contains(&ServerMsg::PlayerLeft(63)));
}

#[test]
fn silent_client_times_out() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    s.connect(a);
    s.drop = Box::new(|to_client, _, _| to_client); // the client vanished
    s.run(Duration::from_secs(80), Duration::from_millis(50));
    assert_eq!(s.server.host.player_count(), 0);
}

#[test]
fn client_reconnect_with_new_session_replaces_old() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    s.connect(a);
    // the game crashed and restarted on the same port
    s.clients.insert(a, Client { session_id: 0x5555_0000, ..Client::new(2302, "alpha") });
    s.connect(a);
    assert_eq!(s.server.host.player_count(), 1);
    assert!(s.c(a).c2.is_some());
}

#[test]
fn garbage_never_panics() {
    let mut s = Sim::new();
    let a = s.add(2302, "alpha");
    s.connect(a);
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    for i in 0..30_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let len = (x % 48) as usize;
        let mut b: Vec<u8> = (0..len).map(|k| (x >> (k % 8 * 8)) as u8 ^ k as u8).collect();
        if i % 2 == 0 && !b.is_empty() {
            b[0] = [0x00, 0x3f, 0x7f, 0x80, 0x88, 0x37][i % 6];
        }
        let from = if i % 3 == 0 { a } else { SocketAddr::from(([10, 0, 0, 1], 4000 + (i % 50) as u16)) };
        let mut out = Vec::new();
        s.server.datagram(s.now, from, &b, &mut out);
        if i % 100 == 0 {
            s.now += Duration::from_millis(7);
            s.server.tick(s.now, &mut out);
        }
    }
}

/// The login handshake with the *real* network variable GUIDs from the installed game (skipped if not installed).
#[test]
fn web_login_with_real_game_variables() {
    let dir = std::path::Path::new(r"C:\Program Files (x86)\Tale of Tales\The Endless Forest 3");
    let Ok(lv) = tef_server::run::load_login_vars(dir) else { return };
    let vars = tef_cgr::load_network_vars(dir).unwrap();
    let find = |col: &str, row: u32| vars.iter().find(|v| v.table == "PlayerData" && v.column == col && v.row == row).unwrap().clone();
    let mut s = Sim::new();
    s.server.q3d.set_login_vars(lv);
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b); // bravo = slot 2 (slot 0 is the server's)
    let (pw, sym) = (find("password text", 2), find("symbol text", 2));
    assert_eq!(pw.group, "LoginDetails");
    for x in [a, b] {
        let mut m = ClientMsg::GroupIdRequest { name: b"Default\0".to_vec() }.encode();
        m.extend(ClientMsg::GroupIdRequest { name: b"LoginDetails\0".to_vec() }.encode());
        m.extend(ClientMsg::RequestItemId { guid: pw.guid }.encode());
        m.extend(ClientMsg::RequestItemId { guid: sym.guid }.encode());
        s.send_app(x, &m);
    }
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let ids: Vec<_> = s.c(b).server_msgs().into_iter().filter_map(|m| if let ServerMsg::ItemId { guid, item } = m { Some((guid, item)) } else { None }).collect();
    let pw_id = ids.iter().find(|x| x.0 == pw.guid).unwrap().1;
    let sym_id = ids.iter().find(|x| x.0 == sym.guid).unwrap().1;
    let groups: Vec<_> = s.c(b).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupId { index, name } = m { Some((index, name)) } else { None }).collect();
    let login_group = groups.iter().find(|g| g.1 == b"LoginDetails\0").unwrap().0 as u16;
    // what the client sends after logingetdata.php answered with symbol "FTiy"
    let g = ClientMsg::GroupData(GroupData { group: login_group, entries: vec![(pw_id, b"ClientBasedLogin\r\nFTiy\0".to_vec())] });
    s.send_app(b, &g.encode());
    s.run(Duration::from_millis(100), Duration::from_millis(10));
    for x in [a, b] {
        let got = s.c(x).server_msgs().into_iter().any(|m| matches!(&m, ServerMsg::GroupData(g) if g.entries.contains(&(sym_id, b"FTiy\0".to_vec()))));
        assert!(got, "{} must see bravo's symbol", s.c(x).name);
    }
}

/// The login exactly as the real server is set up (all tables loaded, write checks and the symbol check on):
/// the client's ClientBasedLogin after a web login must publish its symbol.
#[test]
fn web_login_with_production_setup() {
    let dir = std::path::Path::new(r"C:\Program Files (x86)\Tale of Tales\The Endless Forest 3");
    let Ok(lv) = tef_server::run::load_login_vars(dir) else { return };
    let vars = tef_cgr::load_network_vars(dir).unwrap();
    let find = |col: &str, row: u32| vars.iter().find(|v| v.table == "PlayerData" && v.column == col && v.row == row).unwrap().clone();
    let mut s = Sim::new();
    s.server.q3d.set_login_vars(lv);
    s.server.q3d.set_world_vars(tef_server::run::world_vars(&vars));
    s.server.q3d.set_player_vars(vars.iter().filter(|v| v.table == "PlayerData").map(|v| ((v.column.clone(), v.row), v.guid)).collect());
    let tokens = std::sync::Arc::new(tef_server::guard::LoginTokens::default());
    let t2 = tokens.clone();
    s.server.q3d.set_symbol_check(std::sync::Arc::new(move |sym: &[u8]| t2.take(Instant::now(), sym)));
    let a = s.add(2302, "alpha");
    s.connect(a); // slot 1
    let (pw, sym, login, signal) = (find("password text", 1), find("symbol text", 1), find("login text", 1), find("Login Request Signal", 1));
    let mut m = ClientMsg::GroupIdRequest { name: b"Default\0".to_vec() }.encode();
    m.extend(ClientMsg::GroupIdRequest { name: b"LoginDetails\0".to_vec() }.encode());
    for g in [pw.guid, sym.guid, login.guid, signal.guid] {
        m.extend(ClientMsg::RequestItemId { guid: g }.encode());
    }
    s.send_app(a, &m);
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let ids: HashMap<Guid, u16> = s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::ItemId { guid, item } = m { Some((guid, item)) } else { None }).collect();
    let groups: Vec<_> = s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupId { index, name } = m { Some((index, name)) } else { None }).collect();
    let login_group = groups.iter().find(|g| g.1 == b"LoginDetails\0").unwrap().0 as u16;
    // the web login (logingetdata.php) issued the token for "AbCd"
    tokens.issue(Instant::now(), "AbCd");
    // "Finalize Login cc": Login Request Signal 1, password text, login text
    let g = ClientMsg::GroupData(GroupData {
        group: login_group,
        entries: vec![(ids[&signal.guid], 1f32.to_le_bytes().to_vec()), (ids[&pw.guid], b"ClientBasedLogin\r\nAbCd\0".to_vec()), (ids[&login.guid], b"fawn\0".to_vec())],
    });
    s.send_app(a, &g.encode());
    s.run(Duration::from_millis(100), Duration::from_millis(10));
    let got = s.c(a).server_msgs().into_iter().any(|m| matches!(&m, ServerMsg::GroupData(g) if g.entries.contains(&(ids[&sym.guid], b"AbCd\0".to_vec()))));
    assert!(got, "the symbol must be published");
}

/// Internet-facing abuse: floods from spoofed addresses must not amplify, grow memory without bound, or panic.
#[test]
fn floods_from_spoofed_addresses_are_bounded() {
    let mut s = Sim::new();
    let now = s.now;
    let mut out = Vec::new();
    let addr = |i: u32| -> SocketAddr { SocketAddr::from(([10, (i >> 16) as u8, (i >> 8) as u8, i as u8], 2302)) };
    // enum queries: one address gets at most a handful of answers, the whole server at most 50 per second
    let q = EnumPacket::Query(EnumQuery { enum_payload: 1, app_guid: Some(TEF_APP_GUID), app_data: vec![] }).encode();
    for _ in 0..100 {
        s.server.datagram(now, addr(1), &q, &mut out);
    }
    assert_eq!(out.len(), 10, "per-address enum limit");
    out.clear();
    for i in 0..1000 {
        s.server.datagram(now, addr(100 + i), &q, &mut out);
    }
    assert!(out.len() <= 50, "global enum limit: {}", out.len());
    out.clear();
    // CONNECT from thousands of spoofed addresses: only a bounded number of half-open sessions, replies no larger
    // than the request
    let c = Frame::Connect(ConnectFrame { command: cmd::CFRAME | cmd::POLL, op: op::CONNECT, msg_id: 0, rsp_id: 0, version: 0x0001_0006, session_id: 7, timestamp: 0 }).encode();
    for i in 0..5000 {
        s.server.datagram(now, addr(10_000 + i), &c, &mut out);
    }
    assert!(out.len() <= 32, "handshake cap: {}", out.len());
    assert!(out.iter().all(|(_, d)| d.len() <= c.len() + 4), "no amplification");
    // a single address cannot open more than 8 sessions (different ports)
    out.clear();
    let mut s2 = Sim::new();
    for port in 0..50u16 {
        s2.server.datagram(now, SocketAddr::from(([10, 9, 9, 9], 3000 + port)), &c, &mut out);
    }
    assert_eq!(out.len(), 8, "per-address session cap");
    // random garbage from many addresses never panics and leaves no state behind
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut s3 = Sim::new();
    for i in 0..20_000u32 {
        let len = (rnd() % 64) as usize;
        let mut d: Vec<u8> = (0..len).map(|_| rnd() as u8).collect();
        // bias towards valid-looking headers (DFRAME / CFRAME bits) so the deeper parsers get exercised
        if let Some(b) = d.first_mut() {
            *b = [0x88u8, 0x80, 0x3f, 0x00, *b][(i % 5) as usize];
        }
        s3.server.datagram(now, addr(i % 300), &d, &mut out);
        out.clear();
    }
    s3.server.tick(now + Duration::from_secs(20), &mut out);
    s3.server.tick(now + Duration::from_secs(120), &mut out);
}

#[test]
fn god_powers_show_author_deer_at_the_spawn_point() {
    let dir = std::path::Path::new(r"C:\Program Files (x86)\Tale of Tales\The Endless Forest 3");
    let Ok(vars) = tef_cgr::load_network_vars(dir) else { return };
    let mut s = Sim::new();
    s.server.q3d.set_world_vars(tef_server::run::world_vars(&vars));
    s.server.q3d.set_player_vars(vars.iter().filter(|v| v.table == "PlayerData").map(|v| ((v.column.clone(), v.row), v.guid)).collect());
    let (row, partner) = (62usize, 61usize);
    s.server.q3d.reserve_slot(row);
    s.server.q3d.reserve_slot(partner);
    let persona = tef_server::author::Authoring::new(row, partner);
    persona.activate(&mut s.server.q3d);
    s.server.author = Some(persona);
    let live = |s: &mut Sim, cmd: &str| -> String {
        let now = s.now;
        let r = match tef_server::console::live(&mut s.server, None, cmd, now) {
            tef_server::console::Outcome::Reply(r) => r,
            _ => panic!(),
        };
        let mut out = Vec::new();
        s.server.flush(s.now, &mut out);
        for (to, d) in out {
            s.wire.push_back((true, to, d));
        }
        r
    };
    let a = s.add(2302, "alpha");
    s.connect(a);
    // no player has appeared yet: no spawn point
    assert!(live(&mut s, "power godsphere 3").contains("no spawn point"));
    // alpha registers its deer matrix and a few author/player items, then shows up somewhere
    let pd = |col: &str, r: u32| vars.iter().find(|v| v.table == "PlayerData" && v.column == col && v.row == r).unwrap().guid;
    let ad = |col: &str, r: u32| vars.iter().find(|v| v.table == "Author Data" && v.column == col && v.row == r).unwrap().guid;
    let (own_deer, deer62, deer61, req61, req62, val62) =
        (pd("Deer matrix", 1), pd("Deer matrix", 62), pd("Deer matrix", 61), ad("Author Power Request val", 61), ad("Author Power Request val", 62), ad("Author Power  Data val", 62));
    let mut m = ClientMsg::GroupIdRequest { name: b"Default\0".to_vec() }.encode();
    for x in [own_deer, deer62, deer61, req61, req62, val62] {
        m.extend(ClientMsg::RequestItemId { guid: x }.encode());
    }
    s.send_app(a, &m);
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let ids: HashMap<Guid, u16> = s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::ItemId { guid, item } = m { Some((guid, item)) } else { None }).collect();
    let mut spawn = [0f32; 16];
    spawn[0] = 1.0;
    spawn[5] = 1.0;
    spawn[10] = 1.0;
    spawn[15] = 1.0;
    spawn[12] = 150.0;
    spawn[13] = 0.5;
    spawn[14] = -60.0;
    let spawn_bytes: Vec<u8> = spawn.iter().flat_map(|f| f.to_le_bytes()).collect();
    s.send_app(a, &ClientMsg::GroupData(GroupData { group: 0, entries: vec![(ids[&own_deer], spawn_bytes)] }).encode());
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    assert_eq!(s.server.q3d.last_spawn().map(|(slot, _)| slot), Some(1));
    // the god sphere: both author deer appear at the spawn point, slot 61 acts first, then 62 fires power 24
    let r = live(&mut s, "power godsphere 3");
    assert!(r.contains("fires in") && r.contains("150.0"), "{r}");
    s.run(Duration::from_millis(100), Duration::from_millis(10));
    let msgs = s.c(a).server_msgs();
    for slot in [61u32, 62] {
        assert!(msgs.contains(&ServerMsg::PlayerState { index: slot, active: true }), "slot {slot} shown as a player");
    }
    let latest = |s: &Sim, id: u16| -> Option<Vec<u8>> {
        s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupData(g) = m { g.entries.into_iter().find(|e| e.0 == id).map(|e| e.1) } else { None }).last()
    };
    let x_of = |m: &[u8]| f32::from_le_bytes([m[48], m[49], m[50], m[51]]);
    assert_eq!(latest(&s, ids[&deer62]).map(|m| x_of(&m)), Some(150.9), "god 1 deer next to the spawn point");
    assert_eq!(latest(&s, ids[&deer61]).map(|m| x_of(&m)), Some(149.1), "god 2 deer on the other side");
    // nothing fires before the clients had time to load the deer
    let fired = Some(24f32.to_le_bytes().to_vec());
    assert_ne!(latest(&s, ids[&req62]), fired);
    s.run(Duration::from_millis(4200), Duration::from_millis(50));
    assert_eq!(latest(&s, ids[&req61]), Some(0.25f32.to_le_bytes().to_vec()), "partner touched (idle request)");
    assert_ne!(latest(&s, ids[&req62]), fired, "power not yet: partner first");
    s.run(Duration::from_millis(800), Duration::from_millis(50));
    assert_eq!(latest(&s, ids[&req62]), Some(24f32.to_le_bytes().to_vec()), "god sphere through row 62");
    assert_eq!(latest(&s, ids[&val62]), Some(3f32.to_le_bytes().to_vec()));
    // the deer leave about a minute later
    s.run(Duration::from_secs(62), Duration::from_millis(200));
    let msgs = s.c(a).server_msgs();
    assert!(msgs.contains(&ServerMsg::PlayerState { index: 62, active: false }), "author deer hidden again");
    // twin gods stay until switched off, and name both author slots for late joiners
    let r = live(&mut s, "power twingods 1");
    assert!(r.contains("62.61"), "{r}");
    s.run(Duration::from_secs(70), Duration::from_millis(200));
    assert!(s.server.author.as_ref().unwrap().is_embodied(), "twin gods keep the deer");
    live(&mut s, "power twingods 0");
    s.run(Duration::from_secs(16), Duration::from_millis(200));
    assert!(!s.server.author.as_ref().unwrap().is_embodied(), "twin gods off: deer hidden");
}

#[test]
fn console_author_power_reaches_clients() {
    let dir = std::path::Path::new(r"C:\Program Files (x86)\Tale of Tales\The Endless Forest 3");
    let Ok(vars) = tef_cgr::load_network_vars(dir) else { return };
    let mut s = Sim::new();
    s.server.q3d.set_world_vars(tef_server::run::world_vars(&vars));
    s.server.q3d.set_player_vars(vars.iter().filter(|v| v.table == "PlayerData").map(|v| ((v.column.clone(), v.row), v.guid)).collect());
    let row = 2usize; // pretend 3 announced slots: the persona takes the last one
    s.server.q3d.reserve_slot(row);
    let persona = tef_server::author::Authoring::new(row, 1);
    persona.activate(&mut s.server.q3d);
    s.server.author = Some(persona);
    let a = s.add(2302, "alpha");
    let b = s.add(2303, "bravo");
    s.connect(a);
    s.connect(b);
    let slots: Vec<u32> = [a, b]
        .iter()
        .map(|x| s.c(*x).server_msgs().into_iter().find_map(|m| if let ServerMsg::PlayerNumber { index, .. } = m { Some(index) } else { None }).unwrap())
        .collect();
    assert_eq!(slots, vec![1, 3], "slot 0 = server, slot 2 = author persona");
    let g = |col: &str, r: u32| vars.iter().find(|v| v.table == "Author Data" && v.column == col && v.row == r).unwrap().guid;
    let (req, val, mx, st) = (g("Author Power Request val", 2), g("Author Power  Data val", 2), g("Author Power Data matrix", 2), g("Author Power State text", 0));
    let mut m = ClientMsg::GroupIdRequest { name: b"Default\0".to_vec() }.encode();
    for x in [req, val, mx, st] {
        m.extend(ClientMsg::RequestItemId { guid: x }.encode());
    }
    s.send_app(a, &m);
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let ids: HashMap<Guid, u16> = s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::ItemId { guid, item } = m { Some((guid, item)) } else { None }).collect();
    // the persona row is an idle active author from the start (request 0.25 -> "Nothing"), sent on registration
    let first_req = s.c(a).server_msgs().into_iter().find_map(|m| if let ServerMsg::ItemData { item, data } = m { (item == ids[&req]).then_some(data) } else { None });
    assert_eq!(first_req, Some(0.25f32.to_le_bytes().to_vec()), "idle author on registration");
    let now = s.now;
    // diagnostics: alpha registered the persona row's request/value/matrix, bravo nothing
    match tef_server::console::live(&mut s.server, None, "power status", now) {
        tef_server::console::Outcome::Reply(r) => {
            assert!(r.contains("Author Power Request val[2]") && r.contains("registered by [1]"), "{r}");
            assert!(r.contains("slot 1 registered Author Power Request val rows: 2"), "{r}");
            assert!(r.contains("slot 3 registered Author Power Request val rows: none"), "{r}");
        }
        _ => panic!(),
    }
    match tef_server::console::live(&mut s.server, None, "power night 0.8", now) {
        tef_server::console::Outcome::Reply(r) => assert!(r.contains("night"), "{r}"),
        _ => panic!(),
    }
    let mut out = Vec::new();
    s.server.flush(s.now, &mut out);
    for (to, d) in out {
        s.wire.push_back((true, to, d));
    }
    s.run(Duration::from_millis(50), Duration::from_millis(10));
    let latest = |s: &Sim, id: u16| -> Option<Vec<u8>> {
        s.c(a).server_msgs().into_iter().filter_map(|m| if let ServerMsg::GroupData(g) = m { g.entries.into_iter().find(|e| e.0 == id).map(|e| e.1) } else { None }).last()
    };
    assert_eq!(latest(&s, ids[&req]), Some(3f32.to_le_bytes().to_vec()), "request = power number");
    assert_eq!(latest(&s, ids[&val]), Some(0.8f32.to_le_bytes().to_vec()));
    assert_eq!(latest(&s, ids[&mx]).map(|v| v.len()), Some(64));
    let state = latest(&s, ids[&st]).unwrap();
    // night is state 3 = CSV field 4 (the -1 by default)
    assert!(state.starts_with(b",0,0,0,0.8,0"), "{:?}", String::from_utf8_lossy(&state));
    // the pulse ends: request back to idle, the row stays active
    s.run(Duration::from_secs(5), Duration::from_millis(50));
    assert_eq!(latest(&s, ids[&req]), Some(0.25f32.to_le_bytes().to_vec()));
    // the moon (rain 3) does not touch the weather state
    let now = s.now;
    match tef_server::console::live(&mut s.server, None, "power rain 3", now) {
        tef_server::console::Outcome::Reply(r) => assert!(!r.contains("saved"), "{r}"),
        _ => panic!(),
    }
    let st_now = s.server.q3d.value_of(&st).unwrap().to_vec();
    assert!(st_now.starts_with(b",0,0,0,0.8,0,0,0"), "{:?}", String::from_utf8_lossy(&st_now));
    // later powers keep reaching the client, each with its own request and value
    for (cmd, request, value) in [("power sound 4", 19f32, 4f32), ("power rain 1", 6.0, 1.0), ("power rain 0", 6.0, 0.0), ("power night 0.2", 3.0, 0.2)] {
        s.run(Duration::from_secs(5), Duration::from_millis(50));
        let now = s.now;
        let _ = tef_server::console::live(&mut s.server, None, cmd, now);
        let mut out = Vec::new();
        s.server.flush(s.now, &mut out);
        for (to, d) in out {
            s.wire.push_back((true, to, d));
        }
        s.run(Duration::from_millis(200), Duration::from_millis(10));
        assert_eq!(latest(&s, ids[&req]), Some(request.to_le_bytes().to_vec()), "{cmd}: request");
        assert_eq!(latest(&s, ids[&val]), Some(value.to_le_bytes().to_vec()), "{cmd}: value");
    }
}
