//! Abuse limits for the internet-facing HTTP side: connection caps, login and registration throttles, and the
//! "login tokens" that tie a game client's claimed symbol to a real web login.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Limits (all per server process).
pub mod limits {
    use std::time::Duration;
    /// Open HTTP connections in total and from one address.
    pub const HTTP_CONNECTIONS: usize = 128;
    pub const HTTP_CONNECTIONS_PER_IP: usize = 16;
    /// Failed logins counted over this window; a real login makes 3 requests (GET, HEAD, GET), so 30 is ~10 tries.
    pub const FAIL_WINDOW: Duration = Duration::from_secs(15 * 60);
    pub const FAILS_PER_IP: usize = 30;
    pub const FAILS_PER_NAME: usize = 30;
    /// New accounts per address and in total over this window.
    pub const REG_WINDOW: Duration = Duration::from_secs(60 * 60);
    pub const REGS_PER_IP: usize = 3;
    pub const REGS_TOTAL: usize = 30;
    /// A web login's symbol may be claimed in game within this time.
    pub const TOKEN_LIFETIME: Duration = Duration::from_secs(10 * 60);
    pub const MAX_TOKENS: usize = 4096;
    /// Tracked addresses / names before old entries are pruned.
    pub const TABLE_MAX: usize = 10_000;
}

fn prune(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while q.front().is_some_and(|t| now.duration_since(*t) >= window) {
        q.pop_front();
    }
}

fn prune_map<K: Eq + std::hash::Hash>(m: &mut HashMap<K, VecDeque<Instant>>, now: Instant, window: Duration) {
    if m.len() > limits::TABLE_MAX {
        m.retain(|_, q| {
            prune(q, now, window);
            !q.is_empty()
        });
        if m.len() > limits::TABLE_MAX {
            m.clear();
        }
    }
}

#[derive(Default)]
struct State {
    conns: HashMap<IpAddr, usize>,
    total_conns: usize,
    fails_ip: HashMap<IpAddr, VecDeque<Instant>>,
    fails_name: HashMap<String, VecDeque<Instant>>,
    regs_ip: HashMap<IpAddr, VecDeque<Instant>>,
    regs_all: VecDeque<Instant>,
}

#[derive(Default)]
pub struct Throttle {
    s: Mutex<State>,
}

/// Held while an HTTP connection is open; releases its slot when dropped.
pub struct ConnSlot {
    t: std::sync::Arc<Throttle>,
    ip: IpAddr,
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        let mut s = self.t.s.lock().unwrap_or_else(|e| e.into_inner());
        s.total_conns = s.total_conns.saturating_sub(1);
        if let Some(n) = s.conns.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                s.conns.remove(&self.ip);
            }
        }
    }
}

impl Throttle {
    /// A slot for a new HTTP connection, or None if the server or this address has too many.
    /// `proxy`: the address is a trusted reverse proxy carrying many clients; only the total cap applies.
    pub fn connection(this: &std::sync::Arc<Throttle>, ip: IpAddr, proxy: bool) -> Option<ConnSlot> {
        let mut s = this.s.lock().unwrap_or_else(|e| e.into_inner());
        let mine = s.conns.get(&ip).copied().unwrap_or(0);
        if s.total_conns >= limits::HTTP_CONNECTIONS || (!proxy && mine >= limits::HTTP_CONNECTIONS_PER_IP) {
            return None;
        }
        s.total_conns += 1;
        *s.conns.entry(ip).or_insert(0) += 1;
        Some(ConnSlot { t: this.clone(), ip })
    }

    /// Too many recent failed logins from this address or for this name: answer without checking.
    pub fn login_blocked(&self, now: Instant, ip: IpAddr, name: &str) -> bool {
        let mut s = self.s.lock().unwrap_or_else(|e| e.into_inner());
        let w = limits::FAIL_WINDOW;
        let by_ip = s.fails_ip.get_mut(&ip).map(|q| {
            prune(q, now, w);
            q.len()
        });
        let by_name = s.fails_name.get_mut(&name.to_lowercase()).map(|q| {
            prune(q, now, w);
            q.len()
        });
        by_ip.unwrap_or(0) >= limits::FAILS_PER_IP || by_name.unwrap_or(0) >= limits::FAILS_PER_NAME
    }

    pub fn login_failed(&self, now: Instant, ip: IpAddr, name: &str) {
        let mut s = self.s.lock().unwrap_or_else(|e| e.into_inner());
        prune_map(&mut s.fails_ip, now, limits::FAIL_WINDOW);
        prune_map(&mut s.fails_name, now, limits::FAIL_WINDOW);
        s.fails_ip.entry(ip).or_default().push_back(now);
        s.fails_name.entry(name.to_lowercase()).or_default().push_back(now);
    }

    /// May this address create an account now?
    pub fn may_register(&self, now: Instant, ip: IpAddr) -> bool {
        let mut s = self.s.lock().unwrap_or_else(|e| e.into_inner());
        let w = limits::REG_WINDOW;
        prune(&mut s.regs_all, now, w);
        let mine = s.regs_ip.get_mut(&ip).map(|q| {
            prune(q, now, w);
            q.len()
        });
        s.regs_all.len() < limits::REGS_TOTAL && mine.unwrap_or(0) < limits::REGS_PER_IP
    }

    pub fn registered(&self, now: Instant, ip: IpAddr) {
        let mut s = self.s.lock().unwrap_or_else(|e| e.into_inner());
        prune_map(&mut s.regs_ip, now, limits::REG_WINDOW);
        s.regs_ip.entry(ip).or_default().push_back(now);
        s.regs_all.push_back(now);
    }
}

/// Symbols handed out by successful web logins, each claimable once in game within [`limits::TOKEN_LIFETIME`].
/// Without this, any client could claim any account's symbol (`ClientBasedLogin\r\n<symbol>`) and wear it.
#[derive(Default)]
pub struct LoginTokens {
    q: Mutex<VecDeque<(String, Instant)>>,
}

impl LoginTokens {
    pub fn issue(&self, now: Instant, symbol: &str) {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        while q.front().is_some_and(|(_, t)| now.duration_since(*t) >= limits::TOKEN_LIFETIME) || q.len() >= limits::MAX_TOKENS {
            q.pop_front();
        }
        q.push_back((symbol.to_string(), now));
    }

    /// Use up one token for `symbol` (exact, case-sensitive) if a recent web login issued one.
    pub fn take(&self, now: Instant, symbol: &[u8]) -> bool {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        match q.iter().position(|(s, t)| s.as_bytes() == symbol && now.duration_since(*t) < limits::TOKEN_LIFETIME) {
            Some(i) => {
                q.remove(i);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_caps() {
        let t = std::sync::Arc::new(Throttle::default());
        let ip: IpAddr = "203.0.113.5".parse().unwrap();
        let held: Vec<_> = (0..limits::HTTP_CONNECTIONS_PER_IP).map(|_| Throttle::connection(&t, ip, false).unwrap()).collect();
        assert!(Throttle::connection(&t, ip, false).is_none(), "per-address cap");
        assert!(Throttle::connection(&t, ip, true).is_some(), "a trusted proxy is not held to the per-address cap");
        assert!(Throttle::connection(&t, "203.0.113.6".parse().unwrap(), false).is_some(), "others still get in");
        drop(held);
        assert!(Throttle::connection(&t, ip, false).is_some(), "released on drop");
    }

    #[test]
    fn login_and_registration_throttles() {
        let t = Throttle::default();
        let now = Instant::now();
        let ip: IpAddr = "203.0.113.5".parse().unwrap();
        for _ in 0..limits::FAILS_PER_IP {
            assert!(!t.login_blocked(now, ip, "deer"));
            t.login_failed(now, ip, "Deer");
        }
        assert!(t.login_blocked(now, ip, "deer"));
        assert!(t.login_blocked(now, "198.51.100.1".parse().unwrap(), "DEER"), "the name is locked from anywhere");
        assert!(!t.login_blocked(now, "198.51.100.1".parse().unwrap(), "fawn"));
        assert!(!t.login_blocked(now + limits::FAIL_WINDOW, ip, "deer"), "expires");
        for _ in 0..limits::REGS_PER_IP {
            assert!(t.may_register(now, ip));
            t.registered(now, ip);
        }
        assert!(!t.may_register(now, ip));
        assert!(t.may_register(now + limits::REG_WINDOW, ip));
    }

    #[test]
    fn tokens_are_single_use_and_expire() {
        let k = LoginTokens::default();
        let now = Instant::now();
        k.issue(now, "FTiy");
        assert!(!k.take(now, b"ftiy"), "case-sensitive");
        assert!(k.take(now, b"FTiy"));
        assert!(!k.take(now, b"FTiy"), "used up");
        k.issue(now, "AbCd");
        assert!(!k.take(now + limits::TOKEN_LIFETIME, b"AbCd"), "expired");
    }
}
