//! A DirectPlay 8 *host* (client/server session) implemented sans-IO: feed it datagrams and clock ticks, it returns
//! datagrams to send and player events. Behaviour mirrors what the real dpnet.dll server does on the wire
//! (see docs/PROTOCOL.md, "oracle" runs): CONNECT/CONNECTED handshake, keep-alive, cumulative + selective acks,
//! retransmission, fragmentation, PLAYER_CONNECT_INFO -> SEND_CONNECT_INFO -> ACK_CONNECT_INFO, process completion,
//! and graceful END_STREAM disconnects.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use deermuda_proto::dpl8::core::{NameTableEntry, PlayerConnectInfo, SendConnectInfo, ENTRY_CLIENT, ENTRY_HOST, ENTRY_SERVER};
use deermuda_proto::dpl8::frame::{cmd, ctl, op, sackf};
use deermuda_proto::dpl8::{ConnectFrame, CoreMsg, DataFrame, EnumPacket, EnumResponse, Frame, Masks, Packet, SackFrame, MAX_FRAME_PAYLOAD};
use deermuda_proto::wire::hex;
use deermuda_proto::Guid;
use tracing::{debug, info, warn};

/// Frames we keep in flight per peer before waiting for acks.
const WINDOW: usize = 24;
/// Out-of-order frames we buffer ahead of the next expected one.
const RX_AHEAD: u8 = 63;
/// Retransmissions before we consider the peer gone.
const MAX_RETRIES: u32 = 12;
/// No datagram from a peer for this long -> drop it (the real client sends keep-alives every ~27 s when idle).
const IDLE_TIMEOUT: Duration = Duration::from_secs(70);
/// Send a keep-alive if we have been silent this long.
const KEEPALIVE_AFTER: Duration = Duration::from_secs(20);
const DELAYED_ACK: Duration = Duration::from_millis(5);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// Largest reassembled message (the game's are a few KB; large packages arrive as separate chunks).
const MAX_MESSAGE: usize = 1 << 20;
/// Enum queries answered per source IP per window, and in total per second (the client sends ~5 when it starts;
/// the limits keep the server from being used to reflect traffic at a spoofed address).
const ENUM_PER_IP: u32 = 10;
const ENUM_IP_WINDOW: Duration = Duration::from_secs(10);
const ENUM_PER_SECOND: u32 = 50;
/// Remembered enum sources before the table is reset.
const ENUM_TABLE_MAX: usize = 4096;
/// DirectPlay player names longer than this are cut (they only show up in logs and the name table).
const MAX_NAME: usize = 64;
const DNET_VERSION: u32 = 7;

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub app_guid: Guid,
    pub session_name: String,
    pub host_player_name: String,
    /// Advertised in enum responses; 0 = unlimited (what the original server advertised).
    pub max_players: u32,
    /// `DPN_APPLICATION_DESC.dwFlags` advertised (1 = client/server, as the original server did).
    pub app_flags: u32,
    /// Log every frame.
    pub dump: bool,
    /// Sessions (connected or connecting) at most; further CONNECTs are ignored. 0 = unlimited.
    pub max_sessions: usize,
    /// Sessions from one IP address at most (several players behind one router share an IP). 0 = unlimited.
    pub max_per_ip: usize,
    /// Half-open handshakes at most (CONNECT seen, not yet a player).
    pub max_handshakes: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            app_guid: Guid(deermuda_interop::session::APP_GUID),
            session_name: "Deermuda".into(),
            host_player_name: "Deermuda".into(),
            max_players: 0,
            app_flags: 1,
            dump: false,
            max_sessions: 60,
            max_per_ip: 8,
            max_handshakes: 32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PlayerCreated { dpnid: u32, name: String, addr: SocketAddr },
    PlayerDestroyed { dpnid: u32, reason: &'static str },
    Receive { dpnid: u32, data: Vec<u8> },
}

pub type Outbox = Vec<(SocketAddr, Vec<u8>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// CONNECT received, CONNECTED sent, waiting for the peer's CONNECTED.
    Handshake,
    Connected,
    /// END_STREAM exchanged or initiated; waiting for our END_STREAM to be acked.
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CorePhase {
    WaitConnectInfo,
    WaitAck,
    Player,
}

#[derive(Debug, Clone)]
struct TxFrame {
    command: u8,
    control: u8,
    payload: Vec<u8>,
    seq: u8,
    first_sent: Instant,
    last_sent: Instant,
    retries: u32,
}

enum Delivery {
    Message { core: bool, data: Vec<u8> },
    PeerEndStream,
}

struct Session {
    addr: SocketAddr,
    session_id: u32,
    version: u32,
    phase: Phase,
    core: CorePhase,
    connected_msgs: u8,
    dpnid: u32,
    name: String,
    created: Instant,
    // transmit
    next_seq: u8,
    in_flight: VecDeque<TxFrame>,
    queue: VecDeque<TxFrame>,
    end_stream_seq: Option<u8>,
    closing_since: Option<Instant>,
    // receive
    next_rx: u8,
    ooo: HashMap<u8, DataFrame>,
    abandoned: HashSet<u8>,
    reasm: Option<(bool, Vec<u8>)>,
    ack_due: Option<Instant>,
    last_poll_retry: u8,
    // timing
    srtt_ms: f64,
    last_rx: Instant,
    last_tx: Instant,
}

impl Session {
    fn new(addr: SocketAddr, c: &ConnectFrame, now: Instant) -> Self {
        Session {
            addr,
            session_id: c.session_id,
            version: c.version,
            phase: Phase::Handshake,
            core: CorePhase::WaitConnectInfo,
            connected_msgs: 0,
            dpnid: 0,
            name: String::new(),
            created: now,
            next_seq: 0,
            in_flight: VecDeque::new(),
            queue: VecDeque::new(),
            end_stream_seq: None,
            closing_since: None,
            next_rx: 0,
            ooo: HashMap::new(),
            abandoned: HashSet::new(),
            reasm: None,
            ack_due: None,
            last_poll_retry: 0,
            srtt_ms: 50.0,
            last_rx: now,
            last_tx: now,
        }
    }

    fn rto(&self, retries: u32) -> Duration {
        let base = (self.srtt_ms * 2.0 + 30.0).clamp(100.0, 1000.0);
        let ms = (base * f64::from(1u32 << retries.min(5))).min(3000.0);
        Duration::from_millis(ms as u64)
    }

    fn idle(&self) -> bool {
        self.in_flight.is_empty() && self.queue.is_empty()
    }

    /// Queue an outgoing message, fragmenting it as the real stack does.
    fn queue_message(&mut self, data: &[u8], reliable: bool, core: bool, now: Instant) {
        let base = cmd::DATA | cmd::SEQUENTIAL | if reliable { cmd::RELIABLE } else { 0 } | if core { cmd::USER_1 } else { 0 };
        let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(MAX_FRAME_PAYLOAD).collect() };
        let n = chunks.len();
        for (i, c) in chunks.into_iter().enumerate() {
            let mut command = base;
            if i == 0 {
                command |= cmd::NEW_MSG;
            }
            if i + 1 == n {
                command |= cmd::END_MSG;
            }
            self.queue.push_back(TxFrame { command, control: 0, payload: c.to_vec(), seq: 0, first_sent: now, last_sent: now, retries: 0 });
        }
    }

    fn queue_control(&mut self, control: u8, payload: Vec<u8>, now: Instant) {
        let command = cmd::DATA | cmd::RELIABLE | cmd::SEQUENTIAL | cmd::NEW_MSG | cmd::END_MSG;
        self.queue.push_back(TxFrame { command, control, payload, seq: 0, first_sent: now, last_sent: now, retries: 0 });
    }

    fn encode_tx(&self, f: &TxFrame, poll: bool, retry: bool) -> Vec<u8> {
        Frame::Data(DataFrame {
            command: f.command | if poll { cmd::POLL } else { 0 },
            control: f.control | if retry { ctl::RETRY } else { 0 },
            seq: f.seq,
            nrcv: self.next_rx,
            masks: Masks::default(),
            payload: f.payload.clone(),
        })
        .encode()
    }

    fn sack(&self, now_ms: u32) -> Vec<u8> {
        Frame::Sack(SackFrame {
            command: cmd::CFRAME,
            flags: sackf::RESPONSE,
            retry: self.last_poll_retry,
            nseq: self.next_seq,
            nrcv: self.next_rx,
            timestamp: now_ms,
            masks: Masks::from_sacked(self.next_rx, self.ooo.keys().copied()),
        })
        .encode()
    }

    /// Send queued frames while the window allows. Data frames carry our nrcv, so they also acknowledge.
    fn flush(&mut self, now: Instant, out: &mut Outbox, dump: bool) {
        if self.phase == Phase::Handshake {
            return;
        }
        let mut sent = false;
        while self.in_flight.len() < WINDOW {
            let Some(mut f) = self.queue.pop_front() else { break };
            f.seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            f.first_sent = now;
            f.last_sent = now;
            let poll = self.queue.is_empty() || self.in_flight.len() + 1 == WINDOW;
            let b = self.encode_tx(&f, poll, false);
            if dump {
                dump_out(self.addr, &b);
            }
            if f.control & ctl::END_STREAM != 0 {
                self.end_stream_seq = Some(f.seq);
            }
            out.push((self.addr, b));
            self.in_flight.push_back(f);
            sent = true;
        }
        if sent {
            self.last_tx = now;
            if self.ooo.is_empty() {
                self.ack_due = None;
            }
        }
    }

    fn rtt_sample(&mut self, f: &TxFrame, now: Instant) {
        if f.retries == 0 {
            let ms = now.duration_since(f.last_sent).as_secs_f64() * 1000.0;
            self.srtt_ms = self.srtt_ms * 0.875 + ms * 0.125;
        }
    }

    /// Process the peer's acknowledgement state. Returns true if our END_STREAM got acked.
    fn on_acks(&mut self, now: Instant, nrcv: u8, sacked: &[u8]) -> bool {
        let mut end_acked = false;
        while let Some(f) = self.in_flight.front() {
            let d = nrcv.wrapping_sub(f.seq);
            if (1..=128).contains(&d) {
                let f = self.in_flight.pop_front().unwrap();
                end_acked |= Some(f.seq) == self.end_stream_seq;
                self.rtt_sample(&f, now);
            } else {
                break;
            }
        }
        for s in sacked {
            if let Some(i) = self.in_flight.iter().position(|f| f.seq == *s) {
                let f = self.in_flight.remove(i).unwrap();
                end_acked |= Some(f.seq) == self.end_stream_seq;
                self.rtt_sample(&f, now);
            }
        }
        end_acked
    }

    fn on_abandoned(&mut self, seqs: &[u8]) {
        for s in seqs {
            let d = s.wrapping_sub(self.next_rx);
            if d <= RX_AHEAD && !self.ooo.contains_key(s) {
                self.abandoned.insert(*s);
            }
        }
    }

    /// Handle one received DFRAME (after the session is connected). Returns deliveries in order.
    fn on_data(&mut self, now: Instant, f: DataFrame) -> Vec<Delivery> {
        let mut out = Vec::new();
        let poll = f.has(cmd::POLL);
        let retry = f.ctl(ctl::RETRY);
        let d = f.seq.wrapping_sub(self.next_rx);
        if d == 0 {
            self.accept(f, &mut out);
            self.drain(&mut out);
        } else if d <= RX_AHEAD {
            self.ooo.entry(f.seq).or_insert(f);
            self.drain(&mut out);
        } // else: an old duplicate; just re-ack
        if poll {
            self.last_poll_retry = retry as u8;
            self.ack_due = Some(now);
        } else if self.ack_due.is_none() {
            self.ack_due = Some(now + DELAYED_ACK);
        }
        if !self.ooo.is_empty() {
            self.ack_due = Some(now);
        }
        out
    }

    /// Deliver frames that became in-order (including skipping frames the peer abandoned).
    fn drain(&mut self, out: &mut Vec<Delivery>) {
        loop {
            if let Some(f) = self.ooo.remove(&self.next_rx) {
                self.abandoned.remove(&f.seq);
                self.accept(f, out);
            } else if self.abandoned.remove(&self.next_rx) {
                debug!(peer = %self.addr, seq = self.next_rx, "peer abandoned frame; skipping");
                self.next_rx = self.next_rx.wrapping_add(1);
                if self.reasm.take().is_some() {
                    warn!(peer = %self.addr, "dropped a partially received message (peer abandoned a fragment)");
                }
            } else {
                break;
            }
        }
    }

    fn accept(&mut self, f: DataFrame, out: &mut Vec<Delivery>) {
        self.next_rx = self.next_rx.wrapping_add(1);
        if f.ctl(ctl::KEEPALIVE) {
            return;
        }
        if f.ctl(ctl::END_STREAM) {
            out.push(Delivery::PeerEndStream);
            return;
        }
        if f.ctl(ctl::COALESCE) {
            warn!(peer = %self.addr, "coalesced DirectPlay frame received; not supported, dropped ({})", hex(&f.payload));
            return;
        }
        let core = f.has(cmd::USER_1);
        let end = f.has(cmd::END_MSG);
        if f.has(cmd::NEW_MSG) {
            if self.reasm.is_some() {
                warn!(peer = %self.addr, "new message started before the previous one ended; dropping partial");
            }
            self.reasm = Some((core, f.payload));
        } else if let Some((_, buf)) = self.reasm.as_mut() {
            buf.extend_from_slice(&f.payload);
            if buf.len() > MAX_MESSAGE {
                warn!(peer = %self.addr, "message larger than {MAX_MESSAGE} bytes; dropped");
                self.reasm = None;
                return;
            }
        } else {
            debug!(peer = %self.addr, "continuation fragment without a start; dropped");
            return;
        }
        if end {
            if let Some((core, data)) = self.reasm.take() {
                out.push(Delivery::Message { core, data });
            }
        }
    }
}

fn dump_in(addr: SocketAddr, b: &[u8]) {
    match Packet::decode(b) {
        Ok(Packet::Frame(f)) => info!(target: "dump", "<- {addr} {}", f.summary()),
        Ok(Packet::Enum(e)) => info!(target: "dump", "<- {addr} ENUM {:?}", e),
        Err(e) => info!(target: "dump", "<- {addr} undecodable ({e}): {}", hex(b)),
    }
}

fn dump_out(addr: SocketAddr, b: &[u8]) {
    match Packet::decode(b) {
        Ok(Packet::Frame(f)) => info!(target: "dump", "-> {addr} {}", f.summary()),
        Ok(Packet::Enum(_)) => info!(target: "dump", "-> {addr} ENUM response"),
        Err(e) => info!(target: "dump", "-> {addr} ?? ({e})"),
    }
}

/// The DirectPlay host: owns all peer sessions and the name table.
pub struct Host {
    cfg: HostConfig,
    epoch: Instant,
    instance_guid: Guid,
    sessions: HashMap<SocketAddr, Session>,
    by_dpnid: HashMap<u32, SocketAddr>,
    server_dpnid: u32,
    next_index: u32,
    nametable_version: u32,
    /// Enum rate limiting: per source IP (window start, count) and the global per-second count.
    enum_by_ip: HashMap<std::net::IpAddr, (Instant, u32)>,
    enum_second: (Instant, u32),
    /// Refused CONNECTs (logged once in a while).
    refused: u64,
}

impl Host {
    pub fn new(cfg: HostConfig, now: Instant, instance_guid: Guid) -> Self {
        Host {
            cfg,
            epoch: now,
            instance_guid,
            sessions: HashMap::new(),
            by_dpnid: HashMap::new(),
            // DPNIDs are (version << 20 | name-table index); index 1 / version 2 is the host, as on the real server.
            server_dpnid: dpnid(2, 1),
            next_index: 2,
            nametable_version: 2,
            enum_by_ip: HashMap::new(),
            enum_second: (now, 0),
            refused: 0,
        }
    }

    /// May we answer an enum query from `ip` now?
    fn enum_allowed(&mut self, now: Instant, ip: std::net::IpAddr) -> bool {
        if now.duration_since(self.enum_second.0) >= Duration::from_secs(1) {
            self.enum_second = (now, 0);
        }
        if self.enum_second.1 >= ENUM_PER_SECOND {
            return false;
        }
        if self.enum_by_ip.len() >= ENUM_TABLE_MAX {
            self.enum_by_ip.retain(|_, (t, _)| now.duration_since(*t) < ENUM_IP_WINDOW);
            if self.enum_by_ip.len() >= ENUM_TABLE_MAX {
                self.enum_by_ip.clear();
            }
        }
        let e = self.enum_by_ip.entry(ip).or_insert((now, 0));
        if now.duration_since(e.0) >= ENUM_IP_WINDOW {
            *e = (now, 0);
        }
        if e.1 >= ENUM_PER_IP {
            return false;
        }
        e.1 += 1;
        if e.1 == 1 {
            // the first thing a game client sends: makes "can it reach me at all?" visible in the log
            info!(%ip, "game client looking for the server (enum query answered)");
        }
        self.enum_second.1 += 1;
        true
    }

    /// May a new session from `from` start?
    fn connect_allowed(&mut self, from: SocketAddr) -> Result<(), &'static str> {
        let c = &self.cfg;
        if c.max_sessions > 0 && self.sessions.len() >= c.max_sessions {
            return Err("server full");
        }
        if c.max_per_ip > 0 && self.sessions.keys().filter(|a| a.ip() == from.ip()).count() >= c.max_per_ip {
            return Err("too many sessions from this address");
        }
        if self.sessions.values().filter(|s| s.phase == Phase::Handshake).count() >= c.max_handshakes {
            return Err("too many connections in progress");
        }
        Ok(())
    }

    pub fn server_dpnid(&self) -> u32 {
        self.server_dpnid
    }

    pub fn player_count(&self) -> usize {
        self.sessions.values().filter(|s| s.core == CorePhase::Player).count()
    }

    pub fn player_addr(&self, dpnid: u32) -> Option<SocketAddr> {
        self.by_dpnid.get(&dpnid).copied()
    }

    /// True when nothing is queued or unacknowledged for this player (DirectPlay GetSendQueueInfo == 0).
    pub fn send_queue_empty(&self, dpnid: u32) -> bool {
        self.by_dpnid.get(&dpnid).and_then(|a| self.sessions.get(a)).map(|s| s.idle()).unwrap_or(true)
    }

    pub fn players(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.by_dpnid.keys().copied().collect();
        v.sort_unstable();
        v
    }

    fn now_ms(&self, now: Instant) -> u32 {
        // An arbitrary, non-zero base, like GetTickCount on a machine that has been up for a while.
        0x0100_0000u32.wrapping_add(now.duration_since(self.epoch).as_millis() as u32)
    }

    /// Queue application data for a player (`dpnid` 0 = all players). Returns false if no such player.
    pub fn send(&mut self, now: Instant, dpnid: u32, data: &[u8], reliable: bool) -> bool {
        if dpnid == 0 {
            let addrs: Vec<SocketAddr> = self.by_dpnid.values().copied().collect();
            for a in addrs {
                if let Some(s) = self.sessions.get_mut(&a) {
                    s.queue_message(data, reliable, false, now);
                }
            }
            return true;
        }
        match self.by_dpnid.get(&dpnid).and_then(|a| self.sessions.get_mut(a)) {
            Some(s) => {
                s.queue_message(data, reliable, false, now);
                true
            }
            None => false,
        }
    }

    /// Start a graceful disconnect of one player (or everyone with `dpnid` 0).
    pub fn disconnect(&mut self, now: Instant, dpnid: u32) {
        let addrs: Vec<SocketAddr> = if dpnid == 0 {
            self.sessions.keys().copied().collect()
        } else {
            self.by_dpnid.get(&dpnid).copied().into_iter().collect()
        };
        for a in addrs {
            if let Some(s) = self.sessions.get_mut(&a) {
                if s.phase != Phase::Closing {
                    s.phase = Phase::Closing;
                    s.closing_since = Some(now);
                    s.queue_control(ctl::END_STREAM, vec![], now);
                }
            }
        }
    }

    /// Flush every session (call after `send`).
    pub fn flush(&mut self, now: Instant, out: &mut Outbox) {
        let dump = self.cfg.dump;
        for s in self.sessions.values_mut() {
            s.flush(now, out, dump);
        }
    }

    pub fn on_datagram(&mut self, now: Instant, from: SocketAddr, b: &[u8], out: &mut Outbox, events: &mut Vec<Event>) {
        if self.cfg.dump {
            dump_in(from, b);
        }
        let pkt = match Packet::decode(b) {
            Ok(p) => p,
            Err(e) => {
                debug!(peer = %from, "ignoring undecodable datagram: {e}");
                return;
            }
        };
        match pkt {
            Packet::Enum(EnumPacket::Query(q)) => {
                if q.app_guid.is_some_and(|g| g != self.cfg.app_guid) {
                    debug!(peer = %from, "enum query for another application; ignored");
                    return;
                }
                if !self.enum_allowed(now, from.ip()) {
                    debug!(peer = %from, "enum query rate-limited");
                    return;
                }
                let resp = EnumPacket::Response(EnumResponse {
                    enum_payload: q.enum_payload,
                    reply_data: vec![],
                    flags: self.cfg.app_flags,
                    max_players: self.cfg.max_players,
                    current_players: self.player_count() as u32 + 1,
                    session_name: self.cfg.session_name.clone(),
                    instance_guid: self.instance_guid,
                    app_guid: self.cfg.app_guid,
                })
                .encode();
                if self.cfg.dump {
                    dump_out(from, &resp);
                }
                out.push((from, resp));
            }
            Packet::Enum(EnumPacket::Response(_)) => {}
            Packet::Frame(Frame::Connect(c)) => self.on_connect_frame(now, from, c, out, events),
            Packet::Frame(Frame::Sack(sk)) => {
                let now_ms = self.now_ms(now);
                let Some(s) = self.sessions.get_mut(&from) else { return };
                s.last_rx = now;
                let end_acked = s.on_acks(now, sk.nrcv, &sk.masks.sacked(sk.nrcv));
                s.on_abandoned(&sk.masks.abandoned(sk.nseq));
                let mut deliveries = Vec::new();
                s.drain(&mut deliveries);
                if sk.command & cmd::POLL != 0 {
                    s.last_poll_retry = sk.retry;
                    let b = s.sack(now_ms);
                    out.push((from, b));
                }
                self.after_rx(now, from, deliveries, end_acked, out, events);
            }
            Packet::Frame(Frame::Data(d)) => {
                let Some(s) = self.sessions.get_mut(&from) else {
                    debug!(peer = %from, "data frame from unknown peer; ignored");
                    return;
                };
                s.last_rx = now;
                if s.phase == Phase::Handshake {
                    // Our CONNECTED reached the peer but its CONNECTED to us got lost; data proves it is connected.
                    self.become_connected(now, from);
                }
                let s = self.sessions.get_mut(&from).unwrap();
                let end_acked = s.on_acks(now, d.nrcv, &d.masks.sacked(d.nrcv));
                s.on_abandoned(&d.masks.abandoned(d.seq));
                let deliveries = s.on_data(now, d);
                self.after_rx(now, from, deliveries, end_acked, out, events);
            }
            Packet::Frame(Frame::OtherControl { command, op, .. }) => {
                debug!(peer = %from, "unhandled control frame cmd={command:02x} op={op:02x}");
            }
        }
    }

    fn on_connect_frame(&mut self, now: Instant, from: SocketAddr, c: ConnectFrame, out: &mut Outbox, events: &mut Vec<Event>) {
        match c.op {
            op::CONNECT => {
                if let Some(s) = self.sessions.get(&from) {
                    if s.session_id != c.session_id {
                        info!(peer = %from, "new CONNECT replaces an old session");
                        self.remove(from, "reconnected", events);
                    }
                }
                if !self.sessions.contains_key(&from) {
                    if let Err(why) = self.connect_allowed(from) {
                        self.refused += 1;
                        if self.refused.is_power_of_two() {
                            warn!(peer = %from, refused = self.refused, "ignoring CONNECT: {why}");
                        }
                        return;
                    }
                    if c.version >> 16 != 1 {
                        warn!(peer = %from, "unexpected DirectPlay protocol version {:08x}; trying anyway", c.version);
                    }
                    info!(peer = %from, session = format!("{:08x}", c.session_id), "CONNECT");
                    self.sessions.insert(from, Session::new(from, &c, now));
                }
                let now_ms = self.now_ms(now);
                let s = self.sessions.get_mut(&from).unwrap();
                if s.phase != Phase::Handshake {
                    return; // late duplicate CONNECT for an established session
                }
                let reply = Frame::Connect(ConnectFrame {
                    command: cmd::CFRAME | cmd::POLL,
                    op: op::CONNECTED,
                    msg_id: s.connected_msgs,
                    rsp_id: c.msg_id,
                    version: s.version,
                    session_id: s.session_id,
                    timestamp: now_ms,
                })
                .encode();
                s.connected_msgs = s.connected_msgs.wrapping_add(1);
                if self.cfg.dump {
                    dump_out(from, &reply);
                }
                out.push((from, reply));
            }
            op::CONNECTED => {
                let ok = self.sessions.get(&from).map(|s| s.session_id == c.session_id && s.phase == Phase::Handshake).unwrap_or(false);
                if ok {
                    self.sessions.get_mut(&from).unwrap().last_rx = now;
                    self.become_connected(now, from);
                    self.flush(now, out);
                }
            }
            op::HARD_DISCONNECT => {
                if self.sessions.get(&from).is_some_and(|s| s.session_id == c.session_id) {
                    self.remove(from, "hard disconnect", events);
                }
            }
            _ => {}
        }
    }

    fn become_connected(&mut self, now: Instant, from: SocketAddr) {
        let s = self.sessions.get_mut(&from).unwrap();
        s.phase = Phase::Connected;
        // The real server's first frame (seq 0) is a keep-alive carrying the session id.
        let sid = s.session_id.to_le_bytes().to_vec();
        s.queue.push_front(TxFrame {
            command: cmd::DATA | cmd::RELIABLE | cmd::SEQUENTIAL | cmd::NEW_MSG | cmd::END_MSG,
            control: ctl::KEEPALIVE,
            payload: sid,
            seq: 0,
            first_sent: now,
            last_sent: now,
            retries: 0,
        });
        debug!(peer = %from, "connected");
    }

    fn after_rx(&mut self, now: Instant, from: SocketAddr, deliveries: Vec<Delivery>, end_acked: bool, out: &mut Outbox, events: &mut Vec<Event>) {
        for d in deliveries {
            match d {
                Delivery::Message { core: true, data } => self.on_core(now, from, &data, events),
                Delivery::Message { core: false, data } => {
                    let s = &self.sessions[&from];
                    if s.core == CorePhase::Player {
                        events.push(Event::Receive { dpnid: s.dpnid, data });
                    } else {
                        debug!(peer = %from, "application data before the player was created; dropped");
                    }
                }
                Delivery::PeerEndStream => {
                    let now_ms = self.now_ms(now);
                    let s = self.sessions.get_mut(&from).unwrap();
                    info!(peer = %from, "peer disconnecting (END_STREAM)");
                    // The real stack acknowledges the END_STREAM four times, then sends its own.
                    let ack = s.sack(now_ms);
                    for _ in 0..4 {
                        out.push((from, ack.clone()));
                    }
                    s.ack_due = None;
                    if s.phase != Phase::Closing {
                        s.phase = Phase::Closing;
                        s.closing_since = Some(now);
                        s.queue_control(ctl::END_STREAM, vec![], now);
                    }
                }
            }
        }
        if let Some(s) = self.sessions.get_mut(&from) {
            s.flush(now, out, self.cfg.dump);
            if end_acked && s.phase == Phase::Closing {
                self.remove(from, "disconnected", events);
                return;
            }
            let now_ms = self.now_ms(now);
            let s = self.sessions.get_mut(&from).unwrap();
            if s.ack_due.is_some_and(|t| t <= now) {
                let b = s.sack(now_ms);
                if self.cfg.dump {
                    dump_out(from, &b);
                }
                out.push((from, b));
                s.ack_due = None;
            }
        }
    }

    fn on_core(&mut self, now: Instant, from: SocketAddr, data: &[u8], events: &mut Vec<Event>) {
        let msg = match CoreMsg::decode(data) {
            Ok(m) => m,
            Err(e) => {
                debug!(peer = %from, "bad DirectPlay core message ({e}): {}", hex(&data[..data.len().min(64)]));
                return;
            }
        };
        if self.cfg.dump {
            info!(target: "dump", "<- {from} core {}", core_summary(&msg));
        }
        match msg {
            CoreMsg::PlayerConnectInfo(p) => self.on_player_connect_info(now, from, p),
            CoreMsg::AckConnectInfo => {
                let s = self.sessions.get_mut(&from).unwrap();
                if s.core == CorePhase::WaitAck {
                    s.core = CorePhase::Player;
                    self.by_dpnid.insert(s.dpnid, from);
                    info!(peer = %from, dpnid = format!("{:08x}", s.dpnid), name = %s.name, "player joined");
                    events.push(Event::PlayerCreated { dpnid: s.dpnid, name: s.name.clone(), addr: from });
                }
            }
            CoreMsg::ReqProcessCompletion { handle, data } => {
                let s = self.sessions.get_mut(&from).unwrap();
                if s.core == CorePhase::Player {
                    events.push(Event::Receive { dpnid: s.dpnid, data });
                }
                let reply = CoreMsg::ProcessCompletion { handle }.encode();
                s.queue_message(&reply, true, true, now);
            }
            CoreMsg::ProcessCompletion { .. } => {}
            CoreMsg::SendConnectInfo(_) => warn!(peer = %from, "client sent SEND_CONNECT_INFO?"),
            CoreMsg::Other { kind, body } => debug!(peer = %from, "unhandled core message {kind:#x}: {}", hex(&body)),
        }
    }

    fn on_player_connect_info(&mut self, now: Instant, from: SocketAddr, p: PlayerConnectInfo) {
        if self.sessions[&from].core != CorePhase::WaitConnectInfo {
            return;
        }
        if p.app_guid != self.cfg.app_guid {
            warn!(peer = %from, "client application GUID {} differs from ours; accepting anyway", p.app_guid);
        }
        self.nametable_version += 1;
        let version = self.nametable_version;
        let index = self.next_index;
        self.next_index = if self.next_index >= 0xFFFFF { 2 } else { self.next_index + 1 };
        let id = dpnid(version, index);
        let players = self.player_count() as u32;
        let s = self.sessions.get_mut(&from).unwrap();
        s.dpnid = id;
        s.name = p.name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
        s.core = CorePhase::WaitAck;
        let info = CoreMsg::SendConnectInfo(SendConnectInfo {
            app_flags: self.cfg.app_flags,
            max_players: self.cfg.max_players,
            current_players: players + 2,
            session_name: self.cfg.session_name.clone(),
            instance_guid: self.instance_guid,
            app_guid: self.cfg.app_guid,
            dpnid: id,
            nametable_version: version,
            entries: vec![
                NameTableEntry {
                    dpnid: self.server_dpnid,
                    owner: 0,
                    flags: ENTRY_SERVER | ENTRY_HOST,
                    version: 2,
                    dnet_version: DNET_VERSION,
                    name: self.cfg.host_player_name.clone(),
                },
                NameTableEntry { dpnid: id, owner: 0, flags: ENTRY_CLIENT, version, dnet_version: DNET_VERSION, name: p.name },
            ],
        })
        .encode();
        s.queue_message(&info, true, true, now);
    }

    fn remove(&mut self, addr: SocketAddr, reason: &'static str, events: &mut Vec<Event>) {
        if let Some(s) = self.sessions.remove(&addr) {
            if s.core == CorePhase::Player {
                self.by_dpnid.remove(&s.dpnid);
                info!(peer = %addr, dpnid = format!("{:08x}", s.dpnid), name = %s.name, reason, "player left");
                events.push(Event::PlayerDestroyed { dpnid: s.dpnid, reason });
            } else {
                debug!(peer = %addr, reason, "session dropped before joining");
            }
        }
    }

    /// Timers: retransmission, delayed acks, keep-alives, timeouts.
    pub fn tick(&mut self, now: Instant, out: &mut Outbox, events: &mut Vec<Event>) {
        let now_ms = self.now_ms(now);
        let dump = self.cfg.dump;
        let mut dead: Vec<(SocketAddr, &'static str)> = Vec::new();
        for (addr, s) in self.sessions.iter_mut() {
            if now.duration_since(s.last_rx) > IDLE_TIMEOUT {
                dead.push((*addr, "timed out"));
                continue;
            }
            if s.phase == Phase::Handshake {
                if now.duration_since(s.created) > HANDSHAKE_TIMEOUT {
                    dead.push((*addr, "handshake timed out"));
                }
                continue;
            }
            if s.phase == Phase::Closing && s.closing_since.is_some_and(|t| now.duration_since(t) > CLOSE_TIMEOUT) {
                dead.push((*addr, "disconnected"));
                continue;
            }
            // retransmit
            let mut give_up = false;
            for i in 0..s.in_flight.len() {
                let due = s.in_flight[i].last_sent + s.rto(s.in_flight[i].retries);
                if now >= due {
                    s.in_flight[i].retries += 1;
                    s.in_flight[i].last_sent = now;
                    if s.in_flight[i].retries > MAX_RETRIES {
                        give_up = true;
                        break;
                    }
                    let b = s.encode_tx(&s.in_flight[i], true, true);
                    if dump {
                        dump_out(*addr, &b);
                    }
                    out.push((*addr, b));
                    s.last_tx = now;
                }
            }
            if give_up {
                dead.push((*addr, "not acknowledging"));
                continue;
            }
            if s.phase == Phase::Connected && s.idle() && now.duration_since(s.last_tx) > KEEPALIVE_AFTER {
                let sid = s.session_id.to_le_bytes().to_vec();
                s.queue_control(ctl::KEEPALIVE, sid, now);
            }
            s.flush(now, out, dump);
            if s.ack_due.is_some_and(|t| t <= now) {
                let b = s.sack(now_ms);
                if dump {
                    dump_out(*addr, &b);
                }
                out.push((*addr, b));
                s.ack_due = None;
            }
        }
        for (a, why) in dead {
            self.remove(a, why, events);
        }
    }
}

fn dpnid(version: u32, index: u32) -> u32 {
    ((version & 0xFFF) << 20) | (index & 0xFFFFF)
}

fn core_summary(m: &CoreMsg) -> String {
    match m {
        CoreMsg::PlayerConnectInfo(p) => format!("PLAYER_CONNECT_INFO name={:?} app={}", p.name, p.app_guid),
        CoreMsg::SendConnectInfo(s) => format!("SEND_CONNECT_INFO dpnid={:08x}", s.dpnid),
        CoreMsg::AckConnectInfo => "ACK_CONNECT_INFO".into(),
        CoreMsg::ReqProcessCompletion { handle, data } => format!("REQ_PROCESS_COMPLETION handle={handle:08x} data={}", hex(data)),
        CoreMsg::ProcessCompletion { handle } => format!("PROCESS_COMPLETION handle={handle:08x}"),
        CoreMsg::Other { kind, body } => format!("core {kind:#x} {}", hex(body)),
    }
}
