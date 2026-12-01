//! Sockets, console and the event loop.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdp};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::{TcpListener, UdpSocket};
use tracing::{error, info, warn};

use crate::accounts::Accounts;
use crate::config::Config;
use crate::dplay::HostConfig;
use crate::q3d_server::{Q3dConfig, ValueKind, WorldVar, WORLD_COLUMNS};
use crate::server::Server;
use tef_proto::Guid;

/// Is `ip` one of this machine's own addresses? (We can bind to it iff it is.)
struct LocalCheck(HashMap<IpAddr, bool>);

impl LocalCheck {
    fn is_local(&mut self, ip: IpAddr) -> bool {
        if ip.is_loopback() {
            return true;
        }
        *self.0.entry(ip).or_insert_with(|| StdUdp::bind((ip, 0)).is_ok())
    }
}

fn random_guid() -> Guid {
    // Not cryptographic; only needs to differ between server runs.
    use std::hash::{BuildHasher, Hasher};
    let mut b = [0u8; 16];
    for chunk in b.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    b[7] = (b[7] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Guid(b)
}

/// Ctrl+C, or SIGTERM (`docker stop`).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Lines typed into the server's terminal (none when stdin is closed, e.g. a detached container).
fn console_lines() -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line.trim().trim_start_matches('\u{feff}').to_string()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

pub async fn run(cfg: Config) -> Result<(), String> {
    let udp_addr = format!("{}:{}", cfg.udp.bind, cfg.udp.port);
    let sock = UdpSocket::bind(&udp_addr).await.map_err(|e| format!("cannot bind UDP {udp_addr}: {e}"))?;
    info!("DirectPlay host listening on UDP {udp_addr} ({})", if cfg.udp.allow_lan { "LAN allowed" } else { "this machine only" });

    let accounts = if cfg.accounts.enabled {
        let a = Accounts::open(&cfg.accounts.db).map_err(|e| format!("cannot open {}: {e}", cfg.accounts.db.display()))?;
        let n = a.list().map(|l| l.len()).unwrap_or(0);
        info!("database: {} ({} accounts, auto-register {})", cfg.accounts.db.display(), n, if cfg.accounts.auto_register { "on" } else { "off" });
        Some(Arc::new(Mutex::new(a)))
    } else {
        None
    };

    // successful web logins, so the game server only publishes symbols a login actually produced
    let mut login_tokens: Option<Arc<crate::guard::LoginTokens>> = None;
    if cfg.http.enabled {
        let l = TcpListener::bind(&cfg.http.bind).await.map_err(|e| format!("cannot bind HTTP {}: {e}", cfg.http.bind))?;
        info!("HTTP bootstrap on {} serving {}", cfg.http.bind, cfg.http.root.display());
        let server_ip = Some(cfg.http.server_ip.trim().to_string()).filter(|s| !s.is_empty());
        if let Some(ip) = &server_ip {
            info!("server_ip.txt answers {ip}");
        }
        check_serve_dir(&cfg.http.root, server_ip.is_some());
        let mut site = crate::http::Site::new(cfg.http.root.clone(), accounts.clone(), cfg.accounts.auto_register, server_ip);
        for p in &cfg.http.trusted_proxies {
            match p.parse::<crate::http::Proxy>() {
                Ok(proxy) => site.trusted_proxies.push(proxy),
                Err(e) => return Err(format!("[http] trusted_proxies: {e}")),
            }
        }
        if !site.trusted_proxies.is_empty() {
            let list: Vec<String> = site.trusted_proxies.iter().map(|p| p.to_string()).collect();
            info!("HTTP: X-Forwarded-For is believed from {} (reverse proxy)", list.join(", "));
        }
        if accounts.is_some() {
            login_tokens = Some(site.tokens.clone());
        }
        tokio::spawn(crate::http::serve(l, Arc::new(site)));
    }

    let host_cfg = HostConfig {
        session_name: cfg.server.session_name.clone(),
        host_player_name: cfg.server.host_player_name.clone(),
        dump: cfg.server.dump,
        // every player slot except slot 0 (the server) and the two author slots
        max_sessions: (cfg.q3d.slots.min(crate::q3d_server::MAX_SLOTS) as usize).saturating_sub(3).max(1),
        max_per_ip: cfg.udp.max_per_ip,
        ..HostConfig::default()
    };
    let q3d_cfg = Q3dConfig {
        player_control_updates: cfg.q3d.player_control_updates,
        time_offset: cfg.q3d.time_offset,
        dump: cfg.server.dump || cfg.server.dump_messages,
        slots: cfg.q3d.slots,
    };
    let mut server = Server::new(host_cfg, q3d_cfg, Instant::now(), random_guid());
    if let Some(tokens) = login_tokens {
        server.q3d.set_symbol_check(Arc::new(move |sym: &[u8]| tokens.take(std::time::Instant::now(), sym)));
    }
    match tef_cgr::load_network_vars(&cfg.game.dir) {
        Ok(vars) => {
            match login_vars(&vars) {
                Some(lv) => {
                    server.q3d.set_login_vars(lv);
                    info!("network variables loaded from the game's networkValues.cgr");
                }
                None => warn!("networkValues.cgr has no PlayerData login variables; logins will stay guests"),
            }
            let world = world_vars(&vars);
            let n = world.len();
            server.q3d.set_world_vars(world);
            server.q3d.set_player_vars(
                vars.iter().filter(|v| v.table == "PlayerData").map(|v| ((v.column.clone(), v.row), v.guid)).collect(),
            );
            // The server's author persona: the last announced slot (clients loop over 1..PlayerCount; the Author
            // Data table has 121 rows). No player is given this slot.
            let author_rows = vars.iter().filter(|v| v.table == "Author Data" && v.column == "Author Power Request val").count();
            let row = (cfg.q3d.slots.min(crate::q3d_server::MAX_SLOTS) as usize).min(author_rows).saturating_sub(1);
            if row >= 2 {
                server.q3d.reserve_slot(row);
                server.q3d.reserve_slot(row - 1);
                let a = crate::author::Authoring::new(row, row - 1).with_spawn(cfg.author.spawn);
                a.activate(&mut server.q3d);
                server.author = Some(a);
                info!("author powers: the server acts as author through slot {row} (reserved; `power` in the console)");
            }
            if let Some(db) = &accounts {
                let saved = db.lock().unwrap().world_load().unwrap_or_default();
                let mut restored = 0;
                for (g, v) in saved {
                    if let Some(guid) = tef_proto::wire::unhex(&g).filter(|b| b.len() == 16).map(|b| Guid(b.try_into().unwrap())) {
                        server.q3d.restore_world(guid, v);
                        restored += 1;
                    }
                }
                info!("world state: {n} server-owned variables, {restored} restored from the database");
            }
        }
        Err(e) if cfg.game.require_tables => {
            return Err(format!(
                "cannot read networkValues.cgr under {}: {e}. It is required ([game] require_tables): without it the server cannot \
                 tell which player may write which variable",
                cfg.game.dir.display()
            ))
        }
        Err(e) => warn!(
            "cannot read networkValues.cgr under {}: {e}; logins stay guests, world state is not available and client writes \
             are not checked (set [game] dir; don't run it like this on the internet)",
            cfg.game.dir.display()
        ),
    }

    let mut local = LocalCheck(HashMap::new());
    let mut buf = vec![0u8; 65536];
    let mut out = Vec::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut status = tokio::time::interval(Duration::from_secs(60));
    let stop = shutdown_signal();
    tokio::pin!(stop);
    let mut console = console_lines();
    let mut rejected: HashMap<IpAddr, Instant> = HashMap::new();
    info!("console ready: type `help`");

    loop {
        tokio::select! {
            r = sock.recv_from(&mut buf) => match r {
                Ok((n, from)) => {
                    if !cfg.udp.allow_lan && !local.is_local(from.ip()) {
                        if rejected.len() > 1024 {
                            rejected.clear();
                        }
                        let t = rejected.entry(from.ip()).or_insert_with(|| Instant::now() - Duration::from_secs(3600));
                        if t.elapsed() > Duration::from_secs(60) {
                            warn!(peer = %from, "datagram from another machine rejected (set udp.allow_lan = true to allow)");
                            *t = Instant::now();
                        }
                        continue;
                    }
                    server.datagram(Instant::now(), from, &buf[..n], &mut out);
                }
                // Windows reports ICMP port-unreachable for earlier sends as a receive error; harmless.
                Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused) => continue,
                Err(e) => { error!("UDP receive failed: {e}"); tokio::time::sleep(Duration::from_millis(50)).await; }
            },
            _ = ticker.tick() => {
                server.tick(Instant::now(), &mut out);
                persist_world(&mut server, accounts.as_deref());
            }
            Some(line) = console.recv() => {
                match crate::console::live(&mut server, accounts.as_deref(), &line, Instant::now()) {
                    crate::console::Outcome::Reply(r) => {
                        if !r.is_empty() {
                            println!("{r}");
                        }
                        // keep a record in the log file (account passwords redacted; long replies only for `power`)
                        let shown = crate::console::loggable(&line);
                        if !shown.is_empty() {
                            let reply = if shown.starts_with("power") { r.clone() } else { r.lines().next().unwrap_or("").to_string() };
                            info!(target: "console", "> {shown}\n{reply}");
                        }
                        server.flush(Instant::now(), &mut out);
                        persist_world(&mut server, accounts.as_deref());
                    }
                    crate::console::Outcome::Shutdown => {
                        shutdown(&mut server, &sock, &mut buf, &mut out).await;
                        return Ok(());
                    }
                }
            }
            _ = status.tick() => {
                let who = server.q3d.who();
                if !who.is_empty() {
                    let list: Vec<String> = who.iter().map(|(s, _, n, a, _)| format!("#{s} {}", a.as_deref().unwrap_or(n))).collect();
                    info!("players: {} | items: {} | {:?}", who.len(), server.q3d.item_count(), list);
                }
            }
            _ = &mut stop => {
                shutdown(&mut server, &sock, &mut buf, &mut out).await;
                return Ok(());
            }
        }
        send_all(&sock, &mut out).await;
    }
}

fn persist_world(server: &mut Server, db: Option<&Mutex<Accounts>>) {
    let changes = server.q3d.take_world_changes();
    let Some(db) = db else { return };
    if changes.is_empty() {
        return;
    }
    let db = db.lock().unwrap_or_else(|e| e.into_inner());
    for (guid, value) in changes {
        let name = server.q3d.world_vars().into_iter().find(|v| v.guid == guid).map(|v| v.name.clone()).unwrap_or_default();
        let g = tef_proto::wire::hex(&guid.0);
        let r = if value.is_empty() { db.world_delete(&g).map(|_| ()) } else { db.world_save(&g, &name, &value) };
        if let Err(e) = r {
            error!("cannot save world variable {name}: {e}");
        }
    }
}

async fn shutdown(server: &mut Server, sock: &UdpSocket, buf: &mut [u8], out: &mut Vec<(SocketAddr, Vec<u8>)>) {
    info!("shutting down; disconnecting players");
    server.shutdown(Instant::now(), out);
    send_all(sock, out).await;
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        if let Ok(Ok((n, from))) = tokio::time::timeout(Duration::from_millis(20), sock.recv_from(buf)).await {
            server.datagram(Instant::now(), from, &buf[..n], out);
        }
        server.tick(Instant::now(), out);
        send_all(sock, out).await;
        if server.host.player_count() == 0 {
            break;
        }
    }
}

async fn send_all(sock: &UdpSocket, out: &mut Vec<(SocketAddr, Vec<u8>)>) {
    for (to, b) in out.drain(..) {
        if let Err(e) = sock.send_to(&b, to).await {
            warn!(peer = %to, "UDP send failed: {e}");
        }
    }
}

fn login_vars(vars: &[tef_cgr::NetVar]) -> Option<crate::q3d_server::LoginVars> {
    crate::q3d_server::LoginVars::new(vars.iter().filter(|v| v.table == "PlayerData").map(|v| (v.column.as_str(), v.row, v.guid, v.group.as_str())))
}

/// Server-owned variables: the PlayerData world columns at row 0 ("Server ID") and the whole Author Data table.
pub fn world_vars(vars: &[tef_cgr::NetVar]) -> Vec<WorldVar> {
    let mut out = Vec::new();
    for v in vars {
        let name = if v.table == "PlayerData" {
            match WORLD_COLUMNS.iter().find(|(c, _)| *c == v.column) {
                Some((_, short)) if v.row == 0 => short.to_string(),
                _ => continue,
            }
        } else if v.table == "Author Data" {
            format!("author:{}[{}]", v.column.split_whitespace().collect::<Vec<_>>().join(" "), v.row)
        } else {
            continue;
        };
        out.push(WorldVar { name, guid: v.guid, kind: ValueKind::from_channel_name(&v.kind), group: v.group.as_bytes().to_vec() });
    }
    out
}

pub fn load_login_vars(game_dir: &std::path::Path) -> Result<crate::q3d_server::LoginVars, String> {
    let vars = tef_cgr::load_network_vars(game_dir).map_err(|e| format!("cannot read networkValues.cgr under {}: {e}", game_dir.display()))?;
    login_vars(&vars).ok_or_else(|| "networkValues.cgr has no PlayerData login variables".to_string())
}

fn check_serve_dir(root: &std::path::Path, dynamic_ip: bool) {
    for f in [
        "TheEndlessForest/patches/WebInterface3.4.cgr",
        "TheEndlessForest/patches/WebBasedObjects3.4.cgr",
        "TheEndlessForest/patches/server_ip.txt",
        "TheEndlessForest/News.cgr",
        "TheEndlessForest/register/ticket.txt",
    ] {
        if dynamic_ip && f.ends_with("server_ip.txt") {
            continue;
        }
        if !root.join(f).is_file() {
            warn!("missing {} under {} - needed only by clients that fetch the bootstrap files from this server (unpatched with a hosts entry, or tef-modder online mode); see tools\\setup-serve.ps1", f, root.display());
        }
    }
}
