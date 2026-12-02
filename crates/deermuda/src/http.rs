//! Plain-HTTP side: the login and spell-saving endpoints a patched client calls, and Deermuda's own
//! [`SYMBOL_PATH`], where Deermuda-Client-Patcher lets a player choose their symbol. Nothing else is served (patched
//! clients keep their startup files locally). GET/HEAD for the game's endpoints, POST (small form bodies) for the
//! symbol, keep-alive (the client reuses connections).

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::{debug, info, warn};

use crate::accounts::{Accounts, Login, SetSymbol};
use crate::guard::{LoginTokens, Throttle};
use deermuda_interop::{login, symbol, web};

/// Whole request head must arrive within this (stops clients that trickle bytes to hold connections).
const HEAD_DEADLINE: Duration = Duration::from_secs(20);
/// Sending one response may take at most this long.
const WRITE_DEADLINE: Duration = Duration::from_secs(30);
/// Requests on one keep-alive connection.
const MAX_REQUESTS: usize = 100;
const MAX_HEAD: usize = 16 * 1024;
/// Request bodies (only the symbol form has one: name, password, symbol).
const MAX_BODY: usize = 1024;

/// Deermuda's own endpoint (not the game's): `POST` a form `name=..&pass=..&symbol=..` to choose your symbol.
/// Answers `text/plain` meant for the player; the HTTP status says what happened (200 changed or unchanged, 400
/// not a drawable symbol, 403 wrong login or switched off, 409 taken, 429 locked out for failed logins).
pub const SYMBOL_PATH: &str = "/deermuda/symbol";

/// What the HTTP side serves: the register/*.php account endpoints.
pub struct Site {
    pub accounts: Option<Arc<Mutex<Accounts>>>,
    pub auto_register: bool,
    /// Players may choose their own symbol at [`SYMBOL_PATH`] (`[accounts] custom_symbols`).
    pub custom_symbols: bool,
    pub throttle: Arc<Throttle>,
    /// Successful web logins, so the game server only publishes symbols that a login produced.
    pub tokens: Arc<LoginTokens>,
    /// Reverse proxies whose X-Forwarded-For / X-Real-IP is believed (the real client's address).
    pub trusted_proxies: Vec<Proxy>,
}

/// A trusted proxy: one address (`127.0.0.1`) or a network (`172.18.0.0/16`, e.g. a Docker network whose
/// containers get a new address on each restart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proxy {
    net: IpAddr,
    prefix: u8,
}

impl Proxy {
    /// `a.b.c.d`, `a.b.c.d/n` or the IPv6 forms, without the local-network rule.
    fn parse_plain(s: &str) -> Option<Proxy> {
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p.parse::<u8>().ok()?)),
            None => (s, None),
        };
        let net = canon(addr.parse::<IpAddr>().ok()?);
        let max = if net.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        // /0 would trust the whole internet to name its own address
        (prefix > 0 && prefix <= max).then_some(Proxy { net, prefix })
    }

    fn is_single(&self) -> bool {
        self.prefix == if self.net.is_ipv4() { 32 } else { 128 }
    }
}

impl std::str::FromStr for Proxy {
    type Err = String;
    fn from_str(s: &str) -> Result<Proxy, String> {
        let s = s.trim();
        let proxy = Proxy::parse_plain(s).ok_or_else(|| format!("{s:?} is not an IP address or network (like 127.0.0.1 or 172.18.0.0/16)"))?;
        // A network (not a single address) must be a local one: a container network, the loopback range or a
        // private LAN. Then nobody on the internet can be inside it and claim to be someone else.
        let local = |r: &&str| Proxy::parse_plain(r).is_some_and(|r| r.prefix <= proxy.prefix && r.contains(proxy.net));
        if !proxy.is_single() && !LOCAL_RANGES.iter().any(local) {
            return Err(format!(
                "{s:?}: only a single address, or a private network (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, \
                 127.0.0.0/8, fc00::/7) may be trusted as a proxy network"
            ));
        }
        Ok(proxy)
    }
}

/// Networks that can't be reached from the internet: loopback, private (RFC 1918), unique-local IPv6.
const LOCAL_RANGES: [&str; 6] = ["127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "::1/128", "fc00::/7"];

impl Proxy {
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, canon(ip)) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = u32::MAX << (32 - self.prefix as u32);
                u32::from(n) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = u128::MAX << (128 - self.prefix as u32);
                u128::from(n) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_single() { write!(f, "{}", self.net) } else { write!(f, "{}/{}", self.net, self.prefix) }
    }
}

impl Site {
    pub fn new(accounts: Option<Arc<Mutex<Accounts>>>, auto_register: bool) -> Site {
        Site { accounts, auto_register, custom_symbols: false, throttle: Arc::default(), tokens: Arc::default(), trusted_proxies: Vec::new() }
    }

    fn is_proxy(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|p| p.contains(ip))
    }

    /// The address a request really comes from: the peer, or, from a trusted proxy, the client it names.
    fn client_ip(&self, peer: IpAddr, req: &Request) -> IpAddr {
        if !self.is_proxy(peer) {
            return peer;
        }
        // X-Forwarded-For: the rightmost entry was added by our proxy (earlier ones are the client's own claims)
        let from_xff = req.forwarded_for.as_deref().and_then(|v| v.rsplit(',').next()).and_then(|s| s.trim().parse::<IpAddr>().ok());
        from_xff.or_else(|| req.real_ip.as_deref().and_then(|s| s.trim().parse().ok())).unwrap_or(peer)
    }
}

/// IPv4-mapped IPv6 (::ffff:a.b.c.d) as plain IPv4, so both spellings compare equal.
fn canon(x: IpAddr) -> IpAddr {
    match x {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

pub async fn serve(listener: TcpListener, site: Arc<Site>) {
    let mut refused: u64 = 0;
    loop {
        match listener.accept().await {
            Ok((sock, peer)) => {
                let site = site.clone();
                // claim a connection slot before spending anything on it (a trusted proxy carries many clients'
                // requests, so only the total cap applies to it)
                let Some(slot) = Throttle::connection(&site.throttle, peer.ip(), site.is_proxy(peer.ip())) else {
                    refused += 1;
                    if refused.is_power_of_two() {
                        warn!(%peer, refused, "HTTP connection refused: too many open connections");
                    }
                    drop(sock);
                    continue;
                };
                tokio::spawn(async move {
                    let _slot = slot;
                    if let Err(e) = connection(sock, site).await {
                        debug!(%peer, "http connection ended: {e}");
                    }
                });
            }
            Err(e) => {
                warn!("http accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

struct Request {
    method: String,
    target: String,
    keep_alive: bool,
    host: String,
    forwarded_for: Option<String>,
    real_ip: Option<String>,
    /// Body length from `Content-Length` (0 without one), or why the body can't be read: chunked bodies,
    /// conflicting or bad lengths, too large.
    body_len: Result<usize, &'static str>,
    body: Vec<u8>,
}

fn parse_request(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let mut target = parts.next()?.to_string();
    // Quest3D's cache check asks for `script.php_name=..&pass=..` (the '?' replaced by '_'): treat it as a query.
    if !target.contains('?') {
        if let Some(i) = target.to_ascii_lowercase().find(".php_") {
            target.replace_range(i + 4..i + 5, "?");
        }
    }
    let version = parts.next().unwrap_or("HTTP/1.0");
    let mut keep_alive = version.eq_ignore_ascii_case("HTTP/1.1");
    let mut host = String::new();
    let (mut forwarded_for, mut real_ip) = (None, None);
    let mut body_len: Result<usize, &'static str> = Ok(0);
    let mut seen_length: Option<&str> = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            // one plain decimal length; anything else (signs, lists, a second different value) is refused
            body_len = match (seen_length, v.parse::<usize>()) {
                (Some(prev), _) if prev != v => Err("400 Bad Request"),
                (_, Ok(n)) if v.bytes().all(|c| c.is_ascii_digit()) && n <= MAX_BODY => body_len.and(Ok(n)),
                (_, Ok(_)) if v.bytes().all(|c| c.is_ascii_digit()) => Err("413 Content Too Large"),
                _ => Err("400 Bad Request"),
            };
            seen_length = Some(v);
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            body_len = Err("411 Length Required");
        } else if k.eq_ignore_ascii_case("connection") {
            keep_alive = v.eq_ignore_ascii_case("keep-alive") || (keep_alive && !v.eq_ignore_ascii_case("close"));
        } else if k.eq_ignore_ascii_case("host") {
            host = v.to_string();
        } else if k.eq_ignore_ascii_case("x-forwarded-for") {
            forwarded_for = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("x-real-ip") {
            real_ip = Some(v.to_string());
        }
    }
    Some(Request { method, target, keep_alive, host, forwarded_for, real_ip, body_len, body: Vec::new() })
}

async fn connection(mut sock: TcpStream, site: Arc<Site>) -> std::io::Result<()> {
    let peer = sock.peer_addr()?;
    let mut buf: Vec<u8> = Vec::new();
    for _ in 0..MAX_REQUESTS {
        // read one request head, all of it within the deadline
        let deadline = tokio::time::Instant::now() + HEAD_DEADLINE;
        let end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if buf.len() > MAX_HEAD {
                return Ok(());
            }
            let mut tmp = [0u8; 4096];
            let n = match tokio::time::timeout_at(deadline, sock.read(&mut tmp)).await {
                Ok(r) => r?,
                Err(_) => return Ok(()),
            };
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        buf.drain(..end + 4);
        let Some(mut req) = parse_request(&head) else { return Ok(()) };
        let client = site.client_ip(peer.ip(), &req);
        // the body (only the symbol form has one) arrives within the same deadline as the head
        let len = match req.body_len {
            Ok(n) => n,
            Err(status) => {
                info!(%client, "HTTP {} {} -> {status} (body refused)", req.method.escape_debug(), redact(&req.target).escape_debug());
                req.keep_alive = false;
                let _ = tokio::time::timeout(WRITE_DEADLINE, write_response(&mut sock, &req, status, status.as_bytes(), "text/plain")).await;
                return Ok(());
            }
        };
        while buf.len() < len {
            let mut tmp = [0u8; 4096];
            let n = match tokio::time::timeout_at(deadline, sock.read(&mut tmp)).await {
                Ok(r) => r?,
                Err(_) => return Ok(()),
            };
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        req.body = buf.drain(..len).collect();
        // account work hashes passwords on purpose slowly: keep it off the async threads
        let (req, (status, body, ctype)) = {
            let site = site.clone();
            tokio::task::spawn_blocking(move || {
                let r = respond(&req, &site, client, Instant::now());
                (req, r)
            })
            .await
            .map_err(std::io::Error::other)?
        };
        if client == peer.ip() {
            info!(%peer, host = %req.host.escape_debug(), "HTTP {} {} -> {} ({} bytes)", req.method.escape_debug(), redact(&req.target).escape_debug(), status, body.len());
        } else {
            info!(%client, via = %peer, host = %req.host.escape_debug(), "HTTP {} {} -> {} ({} bytes)", req.method.escape_debug(), redact(&req.target).escape_debug(), status, body.len());
        }
        match tokio::time::timeout(WRITE_DEADLINE, write_response(&mut sock, &req, status, &body, ctype)).await {
            Ok(r) => r?,
            Err(_) => return Ok(()),
        }
        if !req.keep_alive {
            return Ok(());
        }
    }
    Ok(())
}

async fn write_response(sock: &mut TcpStream, req: &Request, status: &str, body: &[u8], ctype: &str) -> std::io::Result<()> {
    let h = format!(
        "HTTP/1.1 {status}\r\nDate: {}\r\nServer: deermuda\r\nX-Deermuda: {}\r\nContent-Length: {}\r\nContent-Type: {ctype}\r\nConnection: {}\r\n\r\n",
        http_date(SystemTime::now()),
        env!("CARGO_PKG_VERSION"),
        body.len(),
        if req.keep_alive { "keep-alive" } else { "close" }
    );
    sock.write_all(h.as_bytes()).await?;
    if !req.method.eq_ignore_ascii_case("HEAD") {
        sock.write_all(body).await?;
    }
    if !req.keep_alive {
        let _ = tokio::time::timeout(Duration::from_secs(2), sock.shutdown()).await;
    }
    Ok(())
}

/// Hide `pass=` values in logs.
fn redact(target: &str) -> String {
    let Some((path, q)) = target.split_once('?') else { return target.to_string() };
    let q: Vec<String> = q.split('&').map(|kv| if kv.to_ascii_lowercase().starts_with("pass=") { "pass=***".to_string() } else { kv.to_string() }).collect();
    format!("{path}?{}", q.join("&"))
}

/// Decode an application/x-www-form-urlencoded query into (key, value) pairs (keys lowercased).
pub fn query(target: &str) -> Vec<(String, String)> {
    let Some((_, q)) = target.split_once('?') else { return vec![] };
    q.split('&')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            let dec = |s: &str| percent_decode(&s.replace('+', " "));
            Some((dec(k)?.to_ascii_lowercase(), dec(v)?))
        })
        .collect()
}

/// The login and spell-saving scripts under `register/` (`deermuda_interop::web`).
fn php(req: &Request, site: &Site, script: &str, ip: IpAddr, now: Instant) -> Option<(&'static str, Vec<u8>, &'static str)> {
    let accounts = site.accounts.as_ref()?;
    let login = web::LOGIN_SCRIPTS.contains(&script);
    if !login && script != web::SAVE_SCRIPT {
        return None;
    }
    let q = query(&req.target);
    let get = |k: &str| q.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let (name, pass) = (get("name"), get("pass"));
    let shown = name.escape_debug().to_string();
    let th = &site.throttle;
    // too many failures from this address or for this name: answer like a wrong password, without checking
    if th.login_blocked(now, ip, &name) {
        warn!(name = %shown, %ip, "login refused: too many failed attempts (try again in 15 minutes)");
        return Some(("200 OK", format!("{}\n", login::WRONG_PASSWORD).into_bytes(), "text/html"));
    }
    let db = accounts.lock().unwrap_or_else(|e| e.into_inner());
    let body = match login {
        true => {
            let may_register = site.auto_register && th.may_register(now, ip);
            let r = db.login(&name, &pass, may_register);
            match &r {
                Login::Ok(a) => {
                    info!(name = %a.name.escape_debug(), symbol = %a.symbol, admin = a.admin, "web login ok");
                    site.tokens.issue(now, &a.symbol);
                }
                Login::Created(a) => {
                    info!(name = %a.name.escape_debug(), symbol = %a.symbol, %ip, "web login: new account registered");
                    th.registered(now, ip);
                    site.tokens.issue(now, &a.symbol);
                }
                Login::WrongPassword => {
                    warn!(name = %shown, %ip, "web login: wrong password");
                    th.login_failed(now, ip, &name);
                }
                Login::Unknown => {
                    if site.auto_register && !may_register {
                        warn!(name = %shown, %ip, "web login: not registered (registration limit for now)");
                    } else {
                        warn!(name = %shown, "web login: unknown account (create one with `deermuda account add`)");
                    }
                    th.login_failed(now, ip, &name);
                }
            }
            r.response()
        }
        _ => {
            if db.save_spells(&name, &pass, &get("spelldata")) {
                info!(name = %shown, "player data saved");
                "OK\n".to_string()
            } else {
                warn!(name = %shown, %ip, "saveplayerdata: bad credentials");
                th.login_failed(now, ip, &name);
                format!("{}\n", login::WRONG_PASSWORD)
            }
        }
    };
    Some(("200 OK", body.into_bytes(), "text/html"))
}

/// [`SYMBOL_PATH`]: a player chooses their own symbol with their account name and password.
fn choose_symbol(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> (&'static str, Vec<u8>, &'static str) {
    let text = |status: &'static str, msg: &str| (status, format!("{msg}\n").into_bytes(), "text/plain; charset=utf-8");
    if !req.method.eq_ignore_ascii_case("POST") {
        return text("405 Method Not Allowed", "Send the symbol form with POST.");
    }
    let Some(accounts) = site.accounts.as_ref() else {
        return text("403 Forbidden", "This server has no player accounts.");
    };
    if !site.custom_symbols {
        info!(%ip, "symbol change refused: players can't choose their symbol on this server ([accounts] custom_symbols)");
        return text("403 Forbidden", "This server doesn't let players choose their own symbol.");
    }
    let form = query(&format!("?{}", String::from_utf8_lossy(&req.body)));
    let get = |k: &str| form.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let (name, pass, wanted) = (get("name"), get("pass"), get("symbol"));
    if name.is_empty() || pass.is_empty() {
        return text("400 Bad Request", "Enter your account name and password.");
    }
    let shown = name.escape_debug().to_string();
    let th = &site.throttle;
    if th.login_blocked(now, ip, &name) {
        warn!(name = %shown, %ip, "symbol change refused: too many failed attempts (try again in 15 minutes)");
        return text("429 Too Many Requests", "Too many failed logins for this account or from your address. Try again in 15 minutes.");
    }
    let db = accounts.lock().unwrap_or_else(|e| e.into_inner());
    match db.set_symbol(&name, &pass, wanted.trim()) {
        SetSymbol::Changed { old, new } => {
            info!(name = %shown, old = %old.escape_debug(), new = %new, %ip, "symbol changed by the player");
            text("200 OK", &format!("Your symbol is now {new}. The game shows it from your next login."))
        }
        SetSymbol::Unchanged(s) => text("200 OK", &format!("Your symbol already is {s}.")),
        SetSymbol::BadLogin => {
            warn!(name = %shown, %ip, "symbol change: wrong name or password");
            th.login_failed(now, ip, &name);
            text("403 Forbidden", "Wrong account name or password.")
        }
        SetSymbol::Invalid => {
            let w: String = wanted.chars().take(16).collect();
            text("400 Bad Request", &format!("{:?} can't be drawn by the game: {}.", w, symbol::FORMAT_HELP))
        }
        SetSymbol::Taken(s) => text("409 Conflict", &format!("The symbol {s} belongs to another player. Choose another one.")),
    }
}

fn respond(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> (&'static str, Vec<u8>, &'static str) {
    let path = req.target.split(['?', '#']).next().unwrap_or("/");
    if path.eq_ignore_ascii_case(SYMBOL_PATH) {
        return choose_symbol(req, site, ip, now);
    }
    let get = req.method.eq_ignore_ascii_case("GET") || req.method.eq_ignore_ascii_case("HEAD");
    if !get {
        return ("405 Method Not Allowed", b"method not allowed".to_vec(), "text/plain");
    }
    let lower = path.to_ascii_lowercase();
    if let Some(script) = lower.strip_prefix(&format!("/{}/register/", web::ROOT.to_ascii_lowercase())) {
        if let Some(r) = php(req, site, script, ip, now) {
            return r;
        }
    }
    debug!("HTTP 404 for {}", redact(&req.target).escape_debug());
    ("404 Not Found", b"not found".to_vec(), "text/plain")
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(out).ok()?;
    if s.contains('\0') {
        return None;
    }
    Some(s)
}

/// RFC 7231 IMF-fixdate.
pub fn http_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    format!("{wd}, {d:02} {mon} {y} {:02}:{:02}:{:02} GMT", sod / 3600, sod / 60 % 60, sod % 60)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get_req(target: &str) -> Request {
        Request { method: "GET".into(), target: target.into(), keep_alive: true, host: "forest.example.org".into(), forwarded_for: None, real_ip: None, body_len: Ok(0), body: Vec::new() }
    }

    fn post_req(target: &str, body: &str) -> Request {
        Request { method: "POST".into(), body_len: Ok(body.len()), body: body.as_bytes().to_vec(), ..get_req(target) }
    }

    #[test]
    fn players_choose_their_symbol() {
        let accounts = Accounts::in_memory().unwrap();
        accounts.create("Deer", "pw", Some("AQet")).unwrap();
        accounts.create("Fawn", "pw2", Some("BRfu")).unwrap();
        let mut site = Site::new(Some(Arc::new(Mutex::new(accounts))), true);
        site.custom_symbols = true;
        let now = Instant::now();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let call = |site: &Site, body: &str| {
            let (status, body, ctype) = respond(&post_req("/deermuda/symbol", body), site, ip, now);
            assert_eq!(ctype, "text/plain; charset=utf-8");
            (status, String::from_utf8(body).unwrap())
        };
        let (s, b) = call(&site, "name=deer&pass=pw&symbol=2Ods7");
        assert_eq!((s, b.as_str()), ("200 OK", "Your symbol is now 2Ods7. The game shows it from your next login.\n"));
        // the game's next login gets it, and a token for it
        let login = |site: &Site| String::from_utf8(respond(&get_req("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw"), site, ip, now).1).unwrap();
        assert_eq!(login(&site), "2Ods7\n4\n0,0,0,0\n0\n");
        assert!(site.tokens.take(now, b"2Ods7"));
        assert_eq!(call(&site, "name=Deer&pass=pw&symbol=2Ods7").1, "Your symbol already is 2Ods7.\n");
        // percent-encoded form values, the short spelling of glyph set 1
        assert_eq!(call(&site, "name=De%65r&pass=p%77&symbol=1CSgv").1, "Your symbol is now CSgv. The game shows it from your next login.\n");
        assert_eq!(call(&site, "name=Deer&pass=pw&symbol=BRfu").0, "409 Conflict");
        assert_eq!(call(&site, "name=Deer&pass=pw&symbol=zzzz").0, "400 Bad Request");
        assert_eq!(call(&site, "name=Deer&pass=pw").0, "400 Bad Request");
        assert_eq!(call(&site, "name=Deer&symbol=CSgv").0, "400 Bad Request");
        assert_eq!(call(&site, "name=Deer&pass=nope&symbol=Ods7"), ("403 Forbidden", "Wrong account name or password.\n".into()));
        assert_eq!(call(&site, "name=Nobody&pass=pw&symbol=Ods7"), ("403 Forbidden", "Wrong account name or password.\n".into()));
        // never registers a new account
        assert!(site.accounts.as_ref().unwrap().lock().unwrap().get("Nobody").unwrap().is_none());
        // only POST
        assert_eq!(respond(&get_req("/deermuda/symbol?name=Deer&pass=pw&symbol=Ods7"), &site, ip, now).0, "405 Method Not Allowed");
        // failed logins here count toward the same lockout as the game's login
        for _ in 0..crate::guard::limits::FAILS_PER_NAME {
            call(&site, "name=Fawn&pass=guess&symbol=Ods7");
        }
        assert_eq!(call(&site, "name=Fawn&pass=pw2&symbol=Ods7").0, "429 Too Many Requests");
        assert_eq!(String::from_utf8(respond(&get_req("/TheEndlessForest/register/logingetdata.php?name=Fawn&pass=pw2"), &site, ip, now).1).unwrap(), "Wrong password.\n");
        // switched off by the server: says so, changes nothing
        site.custom_symbols = false;
        assert_eq!(call(&site, "name=Deer&pass=pw&symbol=Ods7"), ("403 Forbidden", "This server doesn't let players choose their own symbol.\n".into()));
        assert_eq!(site.accounts.as_ref().unwrap().lock().unwrap().get("Deer").unwrap().unwrap().symbol, "CSgv");
        // no accounts at all
        let none = Site { custom_symbols: true, ..Site::new(None, false) };
        assert_eq!(call(&none, "name=Deer&pass=pw&symbol=Ods7").1, "This server has no player accounts.\n");
        // the game's endpoints still take only GET/HEAD
        assert_eq!(respond(&post_req("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw", ""), &site, ip, now).0, "405 Method Not Allowed");
    }

    #[test]
    fn request_bodies() {
        let len = |h: &str| parse_request(&format!("POST /deermuda/symbol HTTP/1.1\r\nHost: a{h}")).unwrap().body_len;
        assert_eq!(len(""), Ok(0));
        assert_eq!(len("\r\nContent-Length: 42"), Ok(42));
        assert_eq!(len("\r\ncontent-length: 7\r\nContent-Length: 7"), Ok(7), "a repeated identical length is fine");
        assert_eq!(len("\r\nContent-Length: 7\r\nContent-Length: 8"), Err("400 Bad Request"));
        assert_eq!(len("\r\nContent-Length: +7"), Err("400 Bad Request"));
        assert_eq!(len("\r\nContent-Length: 7, 7"), Err("400 Bad Request"));
        assert_eq!(len(&format!("\r\nContent-Length: {}", MAX_BODY + 1)), Err("413 Content Too Large"));
        assert_eq!(len("\r\nContent-Length: 99999999999999999999999"), Err("400 Bad Request"));
        assert_eq!(len("\r\nTransfer-Encoding: chunked"), Err("411 Length Required"));
        assert_eq!(len("\r\nTransfer-Encoding: chunked\r\nContent-Length: 5"), Err("411 Length Required"));
    }

    #[test]
    fn dates() {
        assert_eq!(http_date(UNIX_EPOCH), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(UNIX_EPOCH + Duration::from_secs(1_795_914_581)), "Sun, 29 Nov 2026 01:09:41 GMT");
    }

    #[test]
    fn query_decoding() {
        let q = query("/x?name=Gekke+Mens&pass=a%26b&spellData=2.,6,19,18");
        let want: Vec<(String, String)> = [("name", "Gekke Mens"), ("pass", "a&b"), ("spelldata", "2.,6,19,18")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(q, want);
        assert_eq!(redact("/a.php?name=x&pass=secret"), "/a.php?name=x&pass=***");
    }

    #[test]
    fn php_endpoints() {
        let accounts = Accounts::in_memory().unwrap();
        accounts.create("Deer", "pw", Some("FTiy")).unwrap();
        let site = Site::new(Some(Arc::new(Mutex::new(accounts))), false);
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let call = |t: &str| {
            let r = get_req(t);
            let (status, body, _) = respond(&r, &site, ip, Instant::now());
            (status, String::from_utf8(body).unwrap())
        };
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw"), ("200 OK", "FTiy\n4\n0,0,0,0\n0\n".into()));
        assert_eq!(call("/TheEndlessForest/register/logingetdataDEV.php?name=deer&pass=pw").1, "FTiy\n4\n0,0,0,0\n0\n");
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=x").1, "Wrong password.\n");
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Nobody&pass=x").1, "Please register.\n");
        assert_eq!(call("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=pw&spellData=2.,6,19,18").1, "OK\n");
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw").1, "FTiy\n4\n2.,6,19,18\n0\n");
        assert_eq!(call("/TheEndlessForest/register/nope.php").0, "404 Not Found");
        // nothing but the endpoints: no startup files, no server_ip.txt, no path tricks
        for p in ["/TheEndlessForest/patches/server_ip.txt", "/TheEndlessForest/News.cgr", "/../etc/passwd", "/%2e%2e/x", "/"] {
            assert_eq!(call(p).0, "404 Not Found", "{p}");
        }
        // successful logins issued claimable symbol tokens
        assert!(site.tokens.take(Instant::now(), b"FTiy"));
    }

    #[test]
    fn forwarded_for_only_from_trusted_proxies() {
        let mut site = Site::new(None, false);
        site.trusted_proxies = vec!["127.0.0.1".parse().unwrap()];
        let req = |xff: Option<&str>, real: Option<&str>| parse_request(&format!(
            "GET / HTTP/1.1\r\nHost: h{}{}",
            xff.map(|v| format!("\r\nX-Forwarded-For: {v}")).unwrap_or_default(),
            real.map(|v| format!("\r\nX-Real-IP: {v}")).unwrap_or_default()
        ))
        .unwrap();
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        // from the proxy: the rightmost X-Forwarded-For entry (what nginx added), not what the client claimed
        assert_eq!(site.client_ip(ip("127.0.0.1"), &req(Some("6.6.6.6, 203.0.113.7"), None)), ip("203.0.113.7"));
        assert_eq!(site.client_ip(ip("::ffff:127.0.0.1"), &req(Some("203.0.113.7"), None)), ip("203.0.113.7"));
        assert_eq!(site.client_ip(ip("127.0.0.1"), &req(None, Some("198.51.100.4"))), ip("198.51.100.4"));
        assert_eq!(site.client_ip(ip("127.0.0.1"), &req(Some("garbage"), None)), ip("127.0.0.1"));
        // from anyone else: headers ignored
        assert_eq!(site.client_ip(ip("203.0.113.9"), &req(Some("1.2.3.4"), Some("1.2.3.4"))), ip("203.0.113.9"));

        // a whole Docker network (the nginx container's address changes on restart)
        site.trusted_proxies = vec!["172.18.0.0/16".parse().unwrap()];
        assert_eq!(site.client_ip(ip("172.18.0.5"), &req(Some("203.0.113.7"), None)), ip("203.0.113.7"));
        assert_eq!(site.client_ip(ip("::ffff:172.18.255.254"), &req(Some("203.0.113.7"), None)), ip("203.0.113.7"));
        assert_eq!(site.client_ip(ip("172.19.0.5"), &req(Some("203.0.113.7"), None)), ip("172.19.0.5"));
        assert_eq!(site.client_ip(ip("203.0.113.9"), &req(Some("1.2.3.4"), None)), ip("203.0.113.9"));
    }

    #[test]
    fn trusted_proxy_syntax() {
        let p = |s: &str| s.parse::<Proxy>();
        assert_eq!(p(" 127.0.0.1 ").unwrap().to_string(), "127.0.0.1");
        assert_eq!(p("172.18.0.0/16").unwrap().to_string(), "172.18.0.0/16");
        assert_eq!(p("::ffff:10.0.0.1").unwrap().to_string(), "10.0.0.1");
        assert!(p("fd00::/8").unwrap().contains("fd12::1".parse().unwrap()));
        assert!(!p("fd00::/8").unwrap().contains("10.0.0.1".parse().unwrap()));
        assert!(p("10.0.0.0/8").unwrap().contains("10.255.1.2".parse().unwrap()));
        assert!(!p("10.0.0.0/8").unwrap().contains("11.0.0.1".parse().unwrap()));
        // the whole internet, bad prefixes and junk are refused
        for bad in ["0.0.0.0/0", "::/0", "10.0.0.0/33", "fd00::/129", "10.0.0.0/", "10.0.0.0/x", "nginx", ""] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        // networks only if they are local: public ones, and ranges wider than the private block, are refused
        for bad in ["203.0.113.0/24", "8.0.0.0/8", "172.0.0.0/8", "172.16.0.0/11", "10.0.0.0/7", "2001:db8::/32", "::/1"] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        for ok in ["172.17.0.0/16", "172.31.255.0/24", "10.88.0.0/16", "192.168.1.0/24", "127.0.0.0/8", "fd00::/8", "203.0.113.5"] {
            assert!(p(ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn brute_force_and_registration_limits() {
        let site = Site::new(Some(Arc::new(Mutex::new(Accounts::in_memory().unwrap()))), true);
        site.accounts.as_ref().unwrap().lock().unwrap().create("Deer", "right", Some("FTiy")).unwrap();
        let now = Instant::now();
        let call = |t: &str, ip: &str| {
            let r = get_req(t);
            String::from_utf8(respond(&r, &site, ip.parse().unwrap(), now).1).unwrap()
        };
        for _ in 0..crate::guard::limits::FAILS_PER_IP {
            assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=guess", "203.0.113.1"), "Wrong password.\n");
        }
        // locked: even the right password is refused now (from anywhere, for this name)
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=right", "198.51.100.7"), "Wrong password.\n");
        // auto-registration: 3 accounts per address per hour
        for i in 0..crate::guard::limits::REGS_PER_IP {
            assert!(call(&format!("/TheEndlessForest/register/logingetdata.php?name=New{i}&pass=pw"), "198.51.100.8").ends_with("\n0\n"));
        }
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=New9&pass=pw", "198.51.100.8"), "Please register.\n");
        // a path with a password that is not an endpoint is not echoed anywhere
        assert_eq!(redact("/x/nope.php?pass=hunter2"), "/x/nope.php?pass=***");
    }

    #[test]
    fn request_parsing() {
        let r = parse_request("GET /TheEndlessForest/News.cgr HTTP/1.1\r\nUser-Agent: Quest3D/3.0 (http://www.quest3d.com)\r\nHost: forest.example.org").unwrap();
        assert_eq!((r.method.as_str(), r.target.as_str(), r.keep_alive, r.host.as_str()), ("GET", "/TheEndlessForest/News.cgr", true, "forest.example.org"));
        let r = parse_request("HEAD /TheEndlessForest/register/logingetdataDEV.php_name=fawn&pass=x HTTP/1.1\r\nHost: a").unwrap();
        assert_eq!(r.target, "/TheEndlessForest/register/logingetdataDEV.php?name=fawn&pass=x");
        assert_eq!(redact(&r.target), "/TheEndlessForest/register/logingetdataDEV.php?name=fawn&pass=***");
        let r = parse_request("HEAD / HTTP/1.1\r\nConnection: close").unwrap();
        assert!(!r.keep_alive);
        assert!(parse_request("").is_none());
    }
}
