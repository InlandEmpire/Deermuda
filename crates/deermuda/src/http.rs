//! The web side, on one TCP port, in two forms told apart by the first byte of a connection:
//! - TLS 1.3 ([`crate::tls`]): Deermuda-Client-Launcher's encrypted connection, the only way to log in. Its bridge
//!   carries the game's login and spell-saving requests over it (with a session token instead of the password), and
//!   the launcher's own endpoints live here: [`SESSION_PATH`] (log in), [`LOGOUT_PATH`], [`SYMBOL_PATH`] (choose
//!   your symbol), [`SET_PATH`] (choose your set).
//! - plain HTTP: what a game that wasn't started by the launcher sends. Its login and spell saving are refused
//!   without looking at the password; the game shows [`PLAIN_REFUSED`].
//!
//! Nothing else is served (patched clients keep their startup files locally). GET/HEAD for the game's endpoints,
//! POST (small form bodies) for the launcher's, keep-alive (the client reuses connections).

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::{debug, info, warn};

use crate::accounts::{Accounts, Login, SaveSet, Session, SetSymbol};
use crate::guard::{LoginTokens, Throttle};
use deermuda_interop::{login, symbol, web};

/// Whole request head must arrive within this (stops clients that trickle bytes to hold connections). The TLS
/// handshake gets the same time.
const HEAD_DEADLINE: Duration = Duration::from_secs(20);
/// Sending one response may take at most this long.
const WRITE_DEADLINE: Duration = Duration::from_secs(30);
/// Requests on one keep-alive connection.
const MAX_REQUESTS: usize = 100;
const MAX_HEAD: usize = 16 * 1024;
/// Request bodies (only the launcher's forms have one: name, password or token, symbol).
const MAX_BODY: usize = 1024;

/// Deermuda's own endpoints (not the game's), for the launcher. `POST` form bodies, `text/plain` answers; the HTTP
/// status says what happened.
///
/// Log in: `name`, `pass` -> 200 `token=..\nname=..\nsymbol=..\n` (403 wrong login, 429 locked out). Only over TLS.
/// Check a session: `name`, `token` -> 200 the same lines with the same token, 403 when it has ended.
pub const SESSION_PATH: &str = "/deermuda/session";
/// Log out: `name`, `token` -> 200. Only over TLS.
pub const LOGOUT_PATH: &str = "/deermuda/logout";
/// Choose your symbol: `name`, `pass` (password, or the session token over TLS), `symbol` -> 200 changed or
/// unchanged, 400 not a drawable symbol, 403 wrong login or switched off, 409 taken, 429 locked out.
pub const SYMBOL_PATH: &str = "/deermuda/symbol";
/// Choose your set: `name`, `pass` (password, or the session token over TLS), `set` (`antlers,mask,pelt,shapeshift`,
/// four numbers; the launcher reads them from a set file on the player's computer, the file itself is never sent)
/// -> 200 changed or unchanged, 400 not a set the game can draw, 403 wrong login or switched off, 429 locked out.
pub const SET_PATH: &str = "/deermuda/set";

/// What the game is told when its login arrives over plain HTTP (not through the launcher).
pub const PLAIN_REFUSED: &str = "Log in with Deermuda-Client-Launcher.";

/// What the web side serves: the register/*.php account endpoints and the launcher's.
pub struct Site {
    pub accounts: Option<Arc<Mutex<Accounts>>>,
    pub auto_register: bool,
    /// Players may choose their own symbol at [`SYMBOL_PATH`] (`[accounts] custom_symbols`).
    pub custom_symbols: bool,
    /// Players may choose their set at [`SET_PATH`] (`[accounts] custom_sets`). The game's own "save set" is always
    /// taken (with the same check).
    pub custom_sets: bool,
    pub throttle: Arc<Throttle>,
    /// Successful web logins, so the game server only publishes symbols that a login produced.
    pub tokens: Arc<LoginTokens>,
    /// The launcher's encrypted connection (always set by the server; None only in tests that call [`respond`]).
    pub tls: Option<tokio_rustls::TlsAcceptor>,
}

impl Site {
    pub fn new(accounts: Option<Arc<Mutex<Accounts>>>, auto_register: bool) -> Site {
        Site { accounts, auto_register, custom_symbols: false, custom_sets: false, throttle: Arc::default(), tokens: Arc::default(), tls: None }
    }
}

pub async fn serve(listener: TcpListener, site: Arc<Site>) {
    let mut refused: u64 = 0;
    loop {
        match listener.accept().await {
            Ok((sock, peer)) => {
                let site = site.clone();
                // claim a connection slot before spending anything on it
                let Some(slot) = Throttle::connection(&site.throttle, peer.ip()) else {
                    refused += 1;
                    if refused.is_power_of_two() {
                        warn!(%peer, refused, "HTTP connection refused: too many open connections");
                    }
                    drop(sock);
                    continue;
                };
                tokio::spawn(async move {
                    let _slot = slot;
                    if let Err(e) = accept(sock, peer, site).await {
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

/// Plain HTTP or TLS, by the first byte (within the head deadline).
async fn accept(sock: TcpStream, peer: SocketAddr, site: Arc<Site>) -> std::io::Result<()> {
    let mut first = [0u8; 1];
    let n = match tokio::time::timeout(HEAD_DEADLINE, sock.peek(&mut first)).await {
        Ok(r) => r?,
        Err(_) => return Ok(()),
    };
    if n == 0 {
        return Ok(());
    }
    if first[0] != crate::tls::HANDSHAKE_BYTE {
        return connection(sock, peer, false, site).await;
    }
    let Some(acceptor) = site.tls.clone() else {
        debug!(%peer, "TLS connection refused: no key loaded");
        return Ok(());
    };
    match tokio::time::timeout(HEAD_DEADLINE, acceptor.accept(sock)).await {
        Ok(Ok(stream)) => connection(stream, peer, true, site).await,
        Ok(Err(e)) => {
            debug!(%peer, "TLS handshake failed: {e}");
            Ok(())
        }
        Err(_) => Ok(()),
    }
}

struct Request {
    method: String,
    target: String,
    keep_alive: bool,
    host: String,
    /// Body length from `Content-Length` (0 without one), or why the body can't be read: chunked bodies,
    /// conflicting or bad lengths, too large.
    body_len: Result<usize, &'static str>,
    body: Vec<u8>,
    /// Came over the launcher's encrypted connection.
    secure: bool,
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
        }
    }
    Some(Request { method, target, keep_alive, host, body_len, body: Vec::new(), secure: false })
}

async fn connection<S: AsyncRead + AsyncWrite + Unpin>(mut sock: S, peer: SocketAddr, secure: bool, site: Arc<Site>) -> std::io::Result<()> {
    let proto = if secure { "TLS" } else { "HTTP" };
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
        req.secure = secure;
        let client = peer.ip();
        // the body (only the launcher's forms have one) arrives within the same deadline as the head
        let len = match req.body_len {
            Ok(n) => n,
            Err(status) => {
                info!(%client, "{proto} {} {} -> {status} (body refused)", req.method.escape_debug(), redact(&req.target).escape_debug());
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
        info!(%peer, host = %req.host.escape_debug(), "{proto} {} {} -> {} ({} bytes)", req.method.escape_debug(), redact(&req.target).escape_debug(), status, body.len());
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

async fn write_response<S: AsyncWrite + Unpin>(sock: &mut S, req: &Request, status: &str, body: &[u8], ctype: &str) -> std::io::Result<()> {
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
    sock.flush().await?;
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

type Reply = (&'static str, Vec<u8>, &'static str);

fn text(status: &'static str, msg: &str) -> Reply {
    (status, format!("{msg}\n").into_bytes(), "text/plain; charset=utf-8")
}

/// The login and spell-saving scripts under `register/` (`deermuda_interop::web`).
fn php(req: &Request, site: &Site, script: &str, ip: IpAddr, now: Instant) -> Option<Reply> {
    let accounts = site.accounts.as_ref()?;
    let login = web::LOGIN_SCRIPTS.contains(&script);
    if !login && script != web::SAVE_SCRIPT {
        return None;
    }
    let q = query(&req.target);
    let get = |k: &str| q.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let (name, pass) = (get("name"), get("pass"));
    let shown = name.escape_debug().to_string();
    // only through the launcher's encrypted connection; a password sent in plain text is not even looked at
    if !req.secure {
        info!(name = %shown, %ip, "plain-HTTP login refused: logins only through Deermuda-Client-Launcher");
        return Some(("200 OK", format!("{PLAIN_REFUSED}\n").into_bytes(), "text/html"));
    }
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
            let r = db.login(&name, &pass, may_register, req.secure);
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
        // the game's "save set": the same check as the launcher's
        _ => match db.save_set(&name, &pass, &get("spelldata"), req.secure) {
            SaveSet::Changed { old, new } => {
                info!(name = %shown, %old, %new, "set saved by the game");
                "OK\n".to_string()
            }
            SaveSet::Unchanged(_) => "OK\n".to_string(),
            SaveSet::BadLogin => {
                warn!(name = %shown, %ip, "saveplayerdata: bad credentials");
                th.login_failed(now, ip, &name);
                format!("{}\n", login::WRONG_PASSWORD)
            }
            SaveSet::Invalid(why) => {
                // the password wasn't checked: not a failed login
                warn!(name = %shown, %ip, "saveplayerdata: set refused: {}", why.escape_debug());
                format!("Set not saved: {why}.\n")
            }
        },
    };
    Some(("200 OK", body.into_bytes(), "text/html"))
}

/// The form of a launcher endpoint (POST, only over the encrypted connection).
fn launcher_form(req: &Request) -> Result<Vec<(String, String)>, Reply> {
    if !req.method.eq_ignore_ascii_case("POST") {
        return Err(text("405 Method Not Allowed", "Send the form with POST."));
    }
    if !req.secure {
        return Err(text("403 Forbidden", "This needs Deermuda-Client-Launcher's encrypted connection."));
    }
    Ok(query(&format!("?{}", String::from_utf8_lossy(&req.body))))
}

fn field(form: &[(String, String)], k: &str) -> String {
    form.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default()
}

/// The launcher's login answer: `token=`, `name=`, `symbol=`, then `created=1` when this login made the account and
/// `fawn_days=<n>` while its deer is a fawn (launchers before 0.6.0 read only the first three).
fn session_answer(token: &str, a: &crate::accounts::Account, created: bool) -> Reply {
    let mut s = format!("token={token}\nname={}\nsymbol={}\n", a.name, a.symbol);
    if created {
        s.push_str("created=1\n");
    }
    if let Some(d) = a.fawn_days_left(unix_secs()) {
        s.push_str(&format!("fawn_days={d}\n"));
    }
    ("200 OK", s.into_bytes(), "text/plain; charset=utf-8")
}

fn unix_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// [`SESSION_PATH`]: the launcher logs in with the password and gets a session token for its bridge.
fn open_session(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> Reply {
    let form = match launcher_form(req) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(accounts) = site.accounts.as_ref() else { return text("403 Forbidden", "This server has no player accounts.") };
    let (name, pass, token) = (field(&form, "name"), field(&form, "pass"), field(&form, "token"));
    if name.is_empty() || (pass.is_empty() && token.is_empty()) {
        return text("400 Bad Request", "Enter your account name and password.");
    }
    let shown = name.escape_debug().to_string();
    let th = &site.throttle;
    if th.login_blocked(now, ip, &name) {
        warn!(name = %shown, %ip, "launcher login refused: too many failed attempts (try again in 15 minutes)");
        return text("429 Too Many Requests", "Too many failed logins for this account or from your address. Try again in 15 minutes.");
    }
    let db = accounts.lock().unwrap_or_else(|e| e.into_inner());
    if pass.is_empty() {
        // a check of a session the launcher already has
        return match db.resume_session(&name, &token) {
            Some(a) => session_answer(&token, &a, false),
            None => {
                debug!(name = %shown, "launcher session check: ended");
                th.login_failed(now, ip, &name);
                text("403 Forbidden", "Your launcher login has ended. Log in again.")
            }
        };
    }
    let may_register = site.auto_register && th.may_register(now, ip);
    // "Start as fawn": only matters if this login makes the account. Launchers before 0.6.0 don't send it: the
    // server's default (a fawn, when it has fawn time).
    let fawn = !matches!(field(&form, "fawn").trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no");
    match db.open_session(&name, &pass, may_register, fawn) {
        Session::Opened { token, account, created } => {
            if created {
                th.registered(now, ip);
                let fawn_days = account.fawn_days_left(unix_secs()).unwrap_or(0);
                info!(name = %account.name.escape_debug(), symbol = %account.symbol, %ip, fawn_days, "launcher login: new account registered");
            } else {
                info!(name = %account.name.escape_debug(), symbol = %account.symbol, "launcher login ok");
            }
            session_answer(&token, &account, created)
        }
        Session::WrongPassword | Session::Unknown => {
            warn!(name = %shown, %ip, "launcher login: wrong name or password");
            th.login_failed(now, ip, &name);
            text("403 Forbidden", "Wrong account name or password.")
        }
    }
}

/// [`LOGOUT_PATH`]: the launcher's token stops working.
fn close_session(req: &Request, site: &Site) -> Reply {
    let form = match launcher_form(req) {
        Ok(f) => f,
        Err(r) => return r,
    };
    if let Some(accounts) = site.accounts.as_ref() {
        let name = field(&form, "name");
        if accounts.lock().unwrap_or_else(|e| e.into_inner()).close_session(&name, &field(&form, "token")) {
            info!(name = %name.escape_debug(), "launcher logged out");
        }
    }
    text("200 OK", "Logged out.")
}

/// [`SYMBOL_PATH`]: a player chooses their own symbol with their account name and password (or session token).
fn choose_symbol(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> Reply {
    let form = match launcher_form(req) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(accounts) = site.accounts.as_ref() else {
        return text("403 Forbidden", "This server has no player accounts.");
    };
    if !site.custom_symbols {
        info!(%ip, "symbol change refused: players can't choose their symbol on this server ([accounts] custom_symbols)");
        return text("403 Forbidden", "This server doesn't let players choose their own symbol.");
    }
    let (name, pass, wanted) = (field(&form, "name"), field(&form, "pass"), field(&form, "symbol"));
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
    match db.set_symbol(&name, &pass, wanted.trim(), req.secure) {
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

/// [`SET_PATH`]: a player chooses their set with their account name and password (or session token). Only four
/// numbers arrive, each checked against what the game can draw ([`deermuda_interop::spells`]); no file is ever
/// received or stored.
fn choose_set(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> Reply {
    let form = match launcher_form(req) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(accounts) = site.accounts.as_ref() else {
        return text("403 Forbidden", "This server has no player accounts.");
    };
    if !site.custom_sets {
        info!(%ip, "set change refused: players can't choose their set in the launcher on this server ([accounts] custom_sets)");
        return text("403 Forbidden", "This server doesn't let players choose their set in the launcher. Save it in the game instead.");
    }
    let (name, pass, wanted) = (field(&form, "name"), field(&form, "pass"), field(&form, "set"));
    if name.is_empty() || pass.is_empty() {
        return text("400 Bad Request", "Enter your account name and password.");
    }
    let shown = name.escape_debug().to_string();
    let th = &site.throttle;
    if th.login_blocked(now, ip, &name) {
        warn!(name = %shown, %ip, "set change refused: too many failed attempts (try again in 15 minutes)");
        return text("429 Too Many Requests", "Too many failed logins for this account or from your address. Try again in 15 minutes.");
    }
    let db = accounts.lock().unwrap_or_else(|e| e.into_inner());
    match db.save_set(&name, &pass, &wanted, req.secure) {
        SaveSet::Changed { old, new } => {
            info!(name = %shown, %old, %new, %ip, "set changed by the player");
            text("200 OK", &format!("Your set is now {new}. Your deer wears it from your next login."))
        }
        SaveSet::Unchanged(s) => text("200 OK", &format!("Your set already is {s}.")),
        SaveSet::BadLogin => {
            warn!(name = %shown, %ip, "set change: wrong name or password");
            th.login_failed(now, ip, &name);
            text("403 Forbidden", "Wrong account name or password.")
        }
        SaveSet::Invalid(why) => {
            info!(name = %shown, %ip, "set change refused: {}", why.escape_debug());
            text("400 Bad Request", &format!("Not a set the game can draw: {why}."))
        }
    }
}

fn respond(req: &Request, site: &Site, ip: IpAddr, now: Instant) -> Reply {
    let path = req.target.split(['?', '#']).next().unwrap_or("/");
    if path.eq_ignore_ascii_case(SESSION_PATH) {
        return open_session(req, site, ip, now);
    }
    if path.eq_ignore_ascii_case(LOGOUT_PATH) {
        return close_session(req, site);
    }
    if path.eq_ignore_ascii_case(SYMBOL_PATH) {
        return choose_symbol(req, site, ip, now);
    }
    if path.eq_ignore_ascii_case(SET_PATH) {
        return choose_set(req, site, ip, now);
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

    /// A request over the launcher's encrypted connection (the only way in); [`plain`] for one without TLS.
    fn get_req(target: &str) -> Request {
        Request { method: "GET".into(), target: target.into(), keep_alive: true, host: "forest.example.org".into(), body_len: Ok(0), body: Vec::new(), secure: true }
    }

    fn post_req(target: &str, body: &str) -> Request {
        Request { method: "POST".into(), body_len: Ok(body.len()), body: body.as_bytes().to_vec(), ..get_req(target) }
    }

    fn plain(r: Request) -> Request {
        Request { secure: false, ..r }
    }

    fn tls(r: Request) -> Request {
        Request { secure: true, ..r }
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
        // never without TLS
        site.custom_symbols = true;
        assert_eq!(respond(&plain(post_req("/deermuda/symbol", "name=Deer&pass=pw&symbol=Ods7")), &site, ip, now).0, "403 Forbidden");
        assert_eq!(site.accounts.as_ref().unwrap().lock().unwrap().get("Deer").unwrap().unwrap().symbol, "CSgv");
    }

    #[test]
    fn players_choose_their_set() {
        let accounts = Accounts::in_memory().unwrap();
        accounts.create("Deer", "pw", Some("AQet")).unwrap();
        accounts.create("Fawn", "pw2", Some("BRfu")).unwrap();
        let mut site = Site::new(Some(Arc::new(Mutex::new(accounts))), true);
        site.custom_sets = true;
        let now = Instant::now();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let call = |site: &Site, body: &str| {
            let (status, body, ctype) = respond(&post_req(SET_PATH, body), site, ip, now);
            assert_eq!(ctype, "text/plain; charset=utf-8");
            (status, String::from_utf8(body).unwrap())
        };
        let login = |site: &Site, who: &str| String::from_utf8(respond(&get_req(&format!("/TheEndlessForest/register/logingetdata.php?{who}")), site, ip, now).1).unwrap();
        let (s, b) = call(&site, "name=deer&pass=pw&set=30,30,40,0");
        assert_eq!((s, b.as_str()), ("200 OK", "Your set is now 30,30,40,0. Your deer wears it from your next login.\n"));
        // the game's next login puts it on
        assert_eq!(login(&site, "name=Deer&pass=pw"), "AQet\n4\n30,30,40,0\n0\n");
        assert_eq!(call(&site, "name=Deer&pass=pw&set=30,30,40,0").1, "Your set already is 30,30,40,0.\n");
        // percent-encoded, decimals as a set file holds them, in the shortest spelling
        assert_eq!(call(&site, "name=Deer&pass=pw&set=1.0299999713897705%2C10%2C9.6875%2C4").1, "Your set is now 1.03,10,9.6875,4. Your deer wears it from your next login.\n");
        assert_eq!(login(&site, "name=Deer&pass=pw"), "AQet\n4\n1.03,10,9.6875,4\n0\n");
        // anything but four drawable numbers: 400, nothing stored, the password isn't even checked
        for bad in ["99,0,0,0", "1,2,3", "1,2,3,4;5,6,7,8", "1,2,3,4%0A0", "1,2,3,4%0D%0AEvil", "-1,0,0,0", "0,0,0,31", "QVRS", "%00", ""] {
            let (s, b) = call(&site, &format!("name=Deer&pass=wrong&set={bad}"));
            assert!(s == "400 Bad Request" && b.starts_with("Not a set the game can draw: ") && b.matches('\n').count() == 1, "{bad}: {s} {b}");
        }
        assert_eq!(login(&site, "name=Deer&pass=pw"), "AQet\n4\n1.03,10,9.6875,4\n0\n");
        // a whole file as the value: the body limit stops it before anything is read
        let big = format!("name=Deer&pass=pw&set={}", "1".repeat(MAX_BODY));
        assert_eq!(parse_request(&format!("POST {SET_PATH} HTTP/1.1\r\nContent-Length: {}", big.len())).unwrap().body_len, Err("413 Content Too Large"));
        assert_eq!(call(&site, "name=Deer&pass=pw").0, "400 Bad Request");
        assert_eq!(call(&site, "name=Deer&set=0,0,0,0").0, "400 Bad Request");
        assert_eq!(call(&site, "name=Deer&pass=nope&set=0,0,0,0"), ("403 Forbidden", "Wrong account name or password.\n".into()));
        assert_eq!(call(&site, "name=Nobody&pass=pw&set=0,0,0,0"), ("403 Forbidden", "Wrong account name or password.\n".into()));
        assert!(site.accounts.as_ref().unwrap().lock().unwrap().get("Nobody").unwrap().is_none(), "never registers an account");
        // only POST, only over TLS
        assert_eq!(respond(&get_req(&format!("{SET_PATH}?name=Deer&pass=pw&set=0,0,0,0")), &site, ip, now).0, "405 Method Not Allowed");
        assert_eq!(respond(&plain(post_req(SET_PATH, "name=Deer&pass=pw&set=0,0,0,0")), &site, ip, now).0, "403 Forbidden");
        // a session token works like the password
        let b = String::from_utf8(respond(&tls(post_req(SESSION_PATH, "name=Fawn&pass=pw2")), &site, ip, now).1).unwrap();
        let token = b.lines().find_map(|l| l.strip_prefix("token=")).unwrap().to_string();
        assert_eq!(call(&site, &format!("name=Fawn&pass={token}&set=21,21,31,17")).0, "200 OK");
        assert_eq!(login(&site, &format!("name=Fawn&pass={token}")), "BRfu\n4\n21,21,31,17\n0\n");
        // no accounts at all
        let none = Site { custom_sets: true, ..Site::new(None, false) };
        assert_eq!(call(&none, "name=Deer&pass=pw&set=0,0,0,0").1, "This server has no player accounts.\n");
        // switched off: says so, changes nothing; the game's own save still works (and is checked)
        site.custom_sets = false;
        assert_eq!(call(&site, "name=Deer&pass=pw&set=0,0,0,0"), ("403 Forbidden", "This server doesn't let players choose their set in the launcher. Save it in the game instead.\n".into()));
        assert_eq!(login(&site, "name=Deer&pass=pw"), "AQet\n4\n1.03,10,9.6875,4\n0\n");
        assert_eq!(String::from_utf8(respond(&get_req("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=pw&spellData=9,9,7,0"), &site, ip, now).1).unwrap(), "OK\n");
        assert_eq!(login(&site, "name=Deer&pass=pw"), "AQet\n4\n9,9,7,0\n0\n");
        // failed logins here count toward the same lockout as the game's login
        site.custom_sets = true;
        for _ in 0..crate::guard::limits::FAILS_PER_NAME {
            call(&site, "name=Fawn&pass=guess&set=0,0,0,0");
        }
        assert_eq!(call(&site, "name=Fawn&pass=pw2&set=0,0,0,0").0, "429 Too Many Requests");
        assert_eq!(login(&site, "name=Fawn&pass=pw2"), "Wrong password.\n");
    }

    #[test]
    fn start_as_fawn_from_the_launcher() {
        let site = Site::new(Some(Arc::new(Mutex::new(Accounts::in_memory().unwrap()))), true);
        let now = Instant::now();
        let call = |body: &str, ip: &str| {
            let (status, body, _) = respond(&tls(post_req(SESSION_PATH, body)), &site, ip.parse().unwrap(), now);
            (status, String::from_utf8(body).unwrap())
        };
        let game_age = |name: &str, body: &str| {
            let token = body.lines().find_map(|l| l.strip_prefix("token=")).unwrap();
            let login = format!("/TheEndlessForest/register/logingetdata.php?name={name}&pass={token}");
            let reply = String::from_utf8(respond(&tls(get_req(&login)), &site, "203.0.113.1".parse().unwrap(), now).1).unwrap();
            reply.lines().nth(1).unwrap().to_string()
        };
        // ticked: a new account, a fawn for 30 days; the game is told age 2
        let (s, b) = call("name=Bambi&pass=pw&fawn=1", "203.0.113.1");
        assert_eq!(s, "200 OK");
        assert!(b.ends_with("\ncreated=1\nfawn_days=30\n"), "{b}");
        assert_eq!(game_age("Bambi", &b), "2");
        // the next login (or the check before Play) still says so, without `created`
        let (_, again) = call("name=Bambi&pass=pw&fawn=0", "203.0.113.1");
        assert!(again.ends_with("\nfawn_days=30\n") && !again.contains("created="), "{again}");
        // not ticked: an adult from the start
        let (_, b) = call("name=Stag&pass=pw&fawn=0", "203.0.113.2");
        assert!(b.ends_with("\ncreated=1\n") && !b.contains("fawn_days"), "{b}");
        assert_eq!(game_age("Stag", &b), "4");
        // a launcher that doesn't send the field (before 0.6.0): the server's default
        let (_, b) = call("name=Faun&pass=pw", "203.0.113.3");
        assert!(b.contains("\nfawn_days=30\n"), "{b}");
        // and old launchers still find their three lines
        assert!(b.starts_with("token=dmt_") && b.contains("\nname=Faun\nsymbol="), "{b}");
    }

    #[test]
    fn launcher_sessions() {
        let accounts = Accounts::in_memory().unwrap();
        accounts.create("Deer", "pw", Some("AQet")).unwrap();
        let mut site = Site::new(Some(Arc::new(Mutex::new(accounts))), false);
        site.custom_symbols = true;
        let now = Instant::now();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let call = |site: &Site, r: Request| {
            let (status, body, _) = respond(&r, site, ip, now);
            (status, String::from_utf8(body).unwrap())
        };
        // only over the encrypted connection, only POST
        assert_eq!(call(&site, plain(post_req(SESSION_PATH, "name=Deer&pass=pw"))), ("403 Forbidden", "This needs Deermuda-Client-Launcher's encrypted connection.\n".into()));
        assert_eq!(call(&site, tls(get_req("/deermuda/session?name=Deer&pass=pw"))).0, "405 Method Not Allowed");
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, "name=Deer&pass=nope"))), ("403 Forbidden", "Wrong account name or password.\n".into()));
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, "name=Deer"))).0, "400 Bad Request");
        let (status, body) = call(&site, tls(post_req(SESSION_PATH, "name=deer&pass=pw")));
        assert_eq!(status, "200 OK");
        let token = body.lines().find_map(|l| l.strip_prefix("token=")).unwrap().to_string();
        assert!(body.ends_with("\nname=Deer\nsymbol=AQet\n"), "{body}");
        // the launcher checks its session before it starts the game
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, &format!("name=Deer&token={token}")))), ("200 OK", body.clone()));
        assert_eq!(call(&site, plain(post_req(SESSION_PATH, &format!("name=Deer&token={token}")))).0, "403 Forbidden", "only over TLS");
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, "name=Deer&token=dmt_00"))).0, "403 Forbidden");
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, &format!("name=Fawn&token={token}")))).0, "403 Forbidden", "another account's token");
        // the bridge's game requests carry the token instead of the password
        let login = format!("/TheEndlessForest/register/logingetdata.php?name=Deer&pass={token}");
        assert_eq!(call(&site, tls(get_req(&login))).1, "AQet\n4\n0,0,0,0\n0\n");
        assert!(site.tokens.take(now, b"AQet"), "and the symbol may be worn");
        // the game's cache check (`.php_name=..`, HEAD) goes through as well
        let head = parse_request(&format!("HEAD {} HTTP/1.1\r\nHost: a", login.replace("logingetdata.php?", "logingetdata.php_"))).unwrap();
        assert_eq!(call(&site, tls(head)).0, "200 OK");
        assert_eq!(call(&site, plain(get_req(&login))).1, format!("{PLAIN_REFUSED}\n"), "nothing logs in over plain HTTP");
        let save = format!("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass={token}&spellData=1,2,3,4");
        assert_eq!(call(&site, tls(get_req(&save))).1, "OK\n");
        assert_eq!(call(&site, tls(post_req(SYMBOL_PATH, &format!("name=Deer&pass={token}&symbol=CSgv")))).0, "200 OK");
        // the game's own plain-HTTP login is refused without checking the password; nothing changes
        assert_eq!(call(&site, plain(get_req("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw"))).1, format!("{PLAIN_REFUSED}\n"));
        assert_eq!(call(&site, plain(get_req("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=pw&spellData=1,1,1,1"))).1, format!("{PLAIN_REFUSED}\n"));
        assert_eq!(call(&site, plain(post_req(SYMBOL_PATH, "name=Deer&pass=pw&symbol=AQet"))).0, "403 Forbidden");
        assert_eq!(call(&site, tls(get_req(&login))).1, "CSgv\n4\n1,2,3,4\n0\n");
        // logging out ends the token
        assert_eq!(call(&site, plain(post_req(LOGOUT_PATH, &format!("name=Deer&token={token}")))).0, "403 Forbidden", "only over TLS");
        assert_eq!(call(&site, tls(post_req(LOGOUT_PATH, &format!("name=Deer&token={token}")))), ("200 OK", "Logged out.\n".into()));
        assert_eq!(call(&site, tls(get_req(&login))).1, "Wrong password.\n");
        assert_eq!(call(&site, tls(post_req(SESSION_PATH, &format!("name=Deer&token={token}")))), ("403 Forbidden", "Your launcher login has ended. Log in again.\n".into()));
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
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw").1, "FTiy\n4\n2,6,19,18\n0\n");
        // a set the game can't draw is refused, nothing is stored, and it isn't a failed login
        for bad in ["99,6,19,18", "2,6,19,18;1,1,1,1", "2,6,19,18%0A0", "2,6,19", "%2D1,0,0,0"] {
            let (s, b) = call(&format!("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=wrong&spellData={bad}"));
            assert!(s == "200 OK" && b.starts_with("Set not saved: ") && b.ends_with(".\n") && b.matches('\n').count() == 1, "{bad}: {b}");
        }
        assert!(call("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=pw").1.starts_with("Set not saved: "), "no set at all");
        assert_eq!(call("/TheEndlessForest/register/nope.php").0, "404 Not Found");
        // nothing but the endpoints: no startup files, no server_ip.txt, no path tricks
        for p in ["/TheEndlessForest/patches/server_ip.txt", "/TheEndlessForest/News.cgr", "/../etc/passwd", "/%2e%2e/x", "/"] {
            assert_eq!(call(p).0, "404 Not Found", "{p}");
        }
        // successful logins issued claimable symbol tokens
        assert!(site.tokens.take(Instant::now(), b"FTiy"));
        // without TLS (a game the launcher didn't start): refused without looking at the password, no account
        // created, no symbol published, no failed attempt counted
        let plain_call = |t: &str| String::from_utf8(respond(&plain(get_req(t)), &site, ip, Instant::now()).1).unwrap();
        while site.tokens.take(Instant::now(), b"FTiy") {}
        for _ in 0..crate::guard::limits::FAILS_PER_IP + 1 {
            assert_eq!(plain_call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw"), format!("{PLAIN_REFUSED}\n"));
        }
        assert_eq!(plain_call("/TheEndlessForest/register/logingetdata.php?name=Newcomer&pass=pw"), format!("{PLAIN_REFUSED}\n"));
        assert_eq!(plain_call("/TheEndlessForest/register/saveplayerdata.php?name=Deer&pass=pw&spellData=9,9,9,9"), format!("{PLAIN_REFUSED}\n"));
        assert!(!site.tokens.take(Instant::now(), b"FTiy"));
        assert!(site.accounts.as_ref().unwrap().lock().unwrap().get("Newcomer").unwrap().is_none());
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=Deer&pass=pw").1, "FTiy\n4\n2,6,19,18\n0\n", "still not locked out");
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
        // ... and through the launcher too
        let (status, _, _) = respond(&tls(post_req(SESSION_PATH, "name=Deer&pass=right")), &site, "198.51.100.7".parse().unwrap(), now);
        assert_eq!(status, "429 Too Many Requests");
        // auto-registration: 3 accounts per address per hour
        for i in 0..crate::guard::limits::REGS_PER_IP {
            assert!(call(&format!("/TheEndlessForest/register/logingetdata.php?name=New{i}&pass=pw"), "198.51.100.8").ends_with("\n0\n"));
        }
        assert_eq!(call("/TheEndlessForest/register/logingetdata.php?name=New9&pass=pw", "198.51.100.8"), "Please register.\n");
        let (status, _, _) = respond(&tls(post_req(SESSION_PATH, "name=New10&pass=pw")), &site, "198.51.100.8".parse().unwrap(), now);
        assert_eq!(status, "403 Forbidden", "the launcher is held to the same registration limit");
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
        assert!(!r.keep_alive && !r.secure);
        assert!(parse_request("").is_none());
        // forwarding headers mean nothing (no reverse-proxy support)
        let r = parse_request("GET / HTTP/1.1\r\nX-Forwarded-For: 198.51.100.1\r\nX-Real-IP: 198.51.100.1").unwrap();
        assert_eq!(r.host, "");
    }

    /// A client like the launcher's: TLS 1.3, the server's raw public key pinned by fingerprint.
    #[derive(Debug)]
    struct Pinned(String);

    impl rustls::client::danger::ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &rustls::pki_types::CertificateDer<'_>,
            _: &[rustls::pki_types::CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            if crate::tls::fingerprint(end_entity.as_ref()) == self.0 {
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General("key changed".into()))
            }
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("TLS 1.3 only".into()))
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            cert: &rustls::pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature_with_raw_key(
                msg,
                &rustls::pki_types::SubjectPublicKeyInfoDer::from(cert.as_ref()),
                dss,
                &rustls::crypto::ring::default_provider().signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
        }
        fn requires_raw_public_keys(&self) -> bool {
            true
        }
    }

    async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, req: &str) -> String {
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).to_string()
    }

    #[tokio::test]
    async fn tls_and_plain_http_on_one_port() {
        let key = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let id = crate::tls::identity(key.as_ref().to_vec()).unwrap();
        let accounts = Accounts::in_memory().unwrap();
        accounts.create("Deer", "pw", Some("AQet")).unwrap();
        let mut site = Site::new(Some(Arc::new(Mutex::new(accounts))), false);
        site.tls = Some(tokio_rustls::TlsAcceptor::from(id.config.clone()));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, Arc::new(site)));

        let connector = |pin: &str| {
            let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Pinned(pin.to_string())))
                .with_no_client_auth();
            tokio_rustls::TlsConnector::from(Arc::new(cfg))
        };
        let name = rustls::pki_types::ServerName::try_from("forest.example.org").unwrap();
        let form = "name=Deer&pass=pw";
        let post = format!("POST {SESSION_PATH} HTTP/1.1\r\nHost: forest.example.org\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form}", form.len());

        // the launcher logs in over TLS
        let tcp = TcpStream::connect(addr).await.unwrap();
        let s = connector(&id.fingerprint).connect(name.clone(), tcp).await.unwrap();
        let reply = exchange(s, &post).await;
        assert!(reply.starts_with("HTTP/1.1 200 OK\r\n") && reply.contains("\r\n\r\ntoken=dmt_"), "{reply}");
        let token = reply.split("token=").nth(1).unwrap().lines().next().unwrap().to_string();

        // its bridge: the game's request, with the token, over TLS
        let tcp = TcpStream::connect(addr).await.unwrap();
        let s = connector(&id.fingerprint).connect(name.clone(), tcp).await.unwrap();
        let reply = exchange(s, &format!("GET /TheEndlessForest/register/logingetdata.php?name=Deer&pass={token} HTTP/1.0\r\nHost: forest.example.org\r\n\r\n")).await;
        assert!(reply.ends_with("\r\n\r\nAQet\n4\n0,0,0,0\n0\n"), "{reply}");

        // the same port answers plain HTTP only to say where to log in: neither the token nor the password works
        for pass in [token.as_str(), "pw"] {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let reply = exchange(tcp, &format!("GET /TheEndlessForest/register/logingetdata.php?name=Deer&pass={pass} HTTP/1.0\r\n\r\n")).await;
            assert!(reply.ends_with(&format!("\r\n\r\n{PLAIN_REFUSED}\n")), "{reply}");
        }
        // and the launcher's endpoints refuse plain HTTP
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert!(exchange(tcp, &post).await.starts_with("HTTP/1.1 403 Forbidden"));

        // a client that expects another key refuses to talk (nothing is sent)
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert!(connector("SHA256:someone-else").connect(name.clone(), tcp).await.is_err());
        // a client that wants a CA certificate gets no handshake
        let roots = rustls::RootCertStore::empty();
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert!(tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.is_err());
    }
}
