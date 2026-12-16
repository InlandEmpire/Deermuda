//! Player accounts (SQLite).
//!
//! The client logs in with `register/logingetdata.php?name=<n>&pass=<p>` (it can only send plain HTTP; the server
//! only takes it through Deermuda-Client-Launcher's bridge, over TLS, see [`crate::http`]). The client reads the reply
//! as rows split on `\n` (texts and defaults in `deermuda_interop::login`):
//!   row 0: the player's symbol, 4 characters or a glyph-set digit and 4 characters (the login counts as correct
//!          iff its length is 4 or 5; `deermuda_interop::symbol`),
//!          or `Wrong password.` / `Please register.`
//!   row 1: age (integer; 4 = adult, what every player had in the captured session; 2 = fawn: a new account is
//!          one for `[accounts] fawn_days`, unless the player opted out when it was made)
//!   row 2: the player's set, `antlers,mask,pelt,shapeshift` (`deermuda_interop::spells`; the client would split
//!          entries on `;`, the server only ever sends one)
//!   row 3: festival ticket (`0` = none)
//! The game saves the set with `register/saveplayerdata.php?name=<n>&pass=<p>&spellData=<a,m,s,b>`; the launcher can
//! choose it too ([`Accounts::save_set`]). Either way only a set the game can draw is stored, in its shortest spelling.
//!
//! Sessions: Deermuda-Client-Launcher logs in once with the password (over TLS) and gets a random session token.
//! Its bridge then sends that token as `pass` for the game's requests (over TLS too), so the password itself never
//! leaves the launcher again. Tokens are only accepted on the encrypted connection, are stored as SHA-256 hashes,
//! expire after [`SESSION_IDLE_DAYS`] unused, and a new password revokes them all.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

pub use deermuda_interop::login::{DEFAULT_AGE, DEFAULT_FAWN_DAYS, DEFAULT_SPELLS, FAWN_AGE, NO_TICKET};
use deermuda_interop::{spells, symbol};

/// The default database file name before 0.4.0.
const LEGACY_DB: &str = "tef-accounts.sqlite";

/// An upgraded server keeps its accounts: if `path` is the default `deermuda-accounts.sqlite` and does not exist yet,
/// but the old default name sits in the same folder, rename that file (and its journal files) to `path`.
/// Returns the old path when it did.
pub fn adopt_legacy_db(path: &Path) -> Option<std::path::PathBuf> {
    let name = path.file_name()?.to_str()?;
    if name != "deermuda-accounts.sqlite" || path.exists() {
        return None;
    }
    let old = path.with_file_name(LEGACY_DB);
    if !old.is_file() {
        return None;
    }
    std::fs::rename(&old, path).ok()?;
    for ext in ["-wal", "-shm", "-journal"] {
        let o = path.with_file_name(format!("{LEGACY_DB}{ext}"));
        if o.exists() {
            let _ = std::fs::rename(&o, path.with_file_name(format!("{name}{ext}")));
        }
    }
    Some(old)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub symbol: String,
    pub age: i64,
    pub spell_data: String,
    pub ticket: String,
    /// Server administrator. Only settable from the CLI / server console (never over HTTP or by auto-register).
    pub admin: bool,
    /// Unix time until which the deer is a fawn (0: never / grown up). `age` is the age after that.
    pub fawn_until: i64,
}

const DAY: i64 = 86_400;

impl Account {
    /// The age the game is told at `now` (unix seconds): a fawn until `fawn_until`, then `age`.
    pub fn age_at(&self, now: i64) -> i64 {
        if now < self.fawn_until {
            FAWN_AGE
        } else {
            self.age
        }
    }

    /// Whole days of fawn time left at `now`, rounded up (None: not a fawn).
    pub fn fawn_days_left(&self, now: i64) -> Option<i64> {
        (now < self.fawn_until).then(|| (self.fawn_until - now + DAY - 1) / DAY)
    }

    /// The set the game is told the deer wears: the stored one in its shortest spelling. Data stored before 0.8.0
    /// was only filtered: its first entry if that is a set the game can draw, else no spells.
    pub fn worn_set(&self) -> String {
        let first = self.spell_data.split(';').next().unwrap_or_default();
        spells::check_set(first).unwrap_or_else(|_| DEFAULT_SPELLS.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    Ok(Account),
    /// Created on the fly (auto-register).
    Created(Account),
    WrongPassword,
    Unknown,
}

impl Login {
    /// Body of the logingetdata.php reply.
    pub fn response(&self) -> String {
        self.response_at(unix_now())
    }

    /// The reply at `now` (unix seconds): the age row says fawn while the account is in its fawn time.
    pub fn response_at(&self, now: i64) -> String {
        match self {
            Login::Ok(a) | Login::Created(a) => format!("{}\n{}\n{}\n{}\n", a.symbol, a.age_at(now), a.worn_set(), a.ticket),
            Login::WrongPassword => format!("{}\n", deermuda_interop::login::WRONG_PASSWORD),
            Login::Unknown => format!("{}\n", deermuda_interop::login::PLEASE_REGISTER),
        }
    }
}

pub struct Accounts {
    db: Connection,
    /// How long a new player account is a fawn (`[accounts] fawn_days`; 0 = never).
    fawn_days: u32,
}

/// The original (0.1/0.2) scheme: one SHA-256 of "salt:password". Still accepted, upgraded on the next login.
fn legacy_hash(salt: &str, password: &str) -> String {
    let d = Sha256::digest(format!("{salt}:{password}").as_bytes());
    deermuda_proto::wire::hex(&d[..])
}

/// PBKDF2 rounds for new hashes (cheaper in debug builds so the tests stay fast; the count is stored per hash).
const PBKDF2_ROUNDS: u32 = if cfg!(debug_assertions) { 1_000 } else { 100_000 };

/// HMAC-SHA256 with the key pads absorbed once (`inner`/`outer` are cloned per use).
struct Hmac {
    inner: Sha256,
    outer: Sha256,
}

impl Hmac {
    fn new(key: &[u8]) -> Hmac {
        let mut k = [0u8; 64];
        if key.len() > 64 {
            k[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let (mut inner, mut outer) = (Sha256::new(), Sha256::new());
        inner.update(k.map(|b| b ^ 0x36));
        outer.update(k.map(|b| b ^ 0x5c));
        Hmac { inner, outer }
    }

    fn mac(&self, data: &[u8]) -> [u8; 32] {
        let mut i = self.inner.clone();
        i.update(data);
        let mut o = self.outer.clone();
        o.update(i.finalize());
        o.finalize().into()
    }
}

/// PBKDF2-HMAC-SHA256, one 32-byte block (RFC 8018).
fn pbkdf2(password: &str, salt: &str, rounds: u32) -> [u8; 32] {
    let h = Hmac::new(password.as_bytes());
    let mut s = salt.as_bytes().to_vec();
    s.extend_from_slice(&1u32.to_be_bytes());
    let mut u = h.mac(&s);
    let mut out = u;
    for _ in 1..rounds {
        u = h.mac(&u);
        for (o, x) in out.iter_mut().zip(u) {
            *o ^= x;
        }
    }
    out
}

/// Stored form: `pbkdf2-sha256$<rounds>$<hex>`.
fn hash(salt: &str, password: &str) -> String {
    format!("pbkdf2-sha256${PBKDF2_ROUNDS}${}", deermuda_proto::wire::hex(&pbkdf2(password, salt, PBKDF2_ROUNDS)))
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Does `password` match the stored hash? (second value: the hash should be upgraded)
fn verify(salt: &str, stored: &str, password: &str) -> (bool, bool) {
    if let Some(rest) = stored.strip_prefix("pbkdf2-sha256$") {
        let Some((rounds, hex)) = rest.split_once('$') else { return (false, false) };
        let Ok(rounds) = rounds.parse::<u32>() else { return (false, false) };
        if rounds == 0 || rounds > 10_000_000 {
            return (false, false);
        }
        let ok = ct_eq(deermuda_proto::wire::hex(&pbkdf2(password, salt, rounds)).as_bytes(), hex.as_bytes());
        (ok, ok && rounds < PBKDF2_ROUNDS)
    } else {
        let ok = ct_eq(legacy_hash(salt, password).as_bytes(), stored.as_bytes());
        (ok, ok)
    }
}

fn new_salt() -> String {
    format!("{:016x}{:016x}", random_u64(), random_u64())
}

/// Passwords longer than this are refused (the client sends them in a URL; this bounds hashing work).
pub const MAX_PASSWORD: usize = 128;
/// Names of new accounts (existing longer names keep working).
pub const MAX_NEW_NAME: usize = 32;
/// Auto-registration stops at this many accounts (`deermuda account add` still works).
pub const MAX_ACCOUNTS: usize = 10_000;

/// Session tokens start with this (then 48 hex digits: 192 random bits).
pub const TOKEN_PREFIX: &str = "dmt_";
/// A session unused for this long expires.
pub const SESSION_IDLE_DAYS: i64 = 30;
/// Sessions kept per account (the oldest go first): one per launcher the player logs in from.
pub const MAX_SESSIONS: usize = 10;

fn is_token(s: &str) -> bool {
    s.len() == TOKEN_PREFIX.len() + 48 && s.starts_with(TOKEN_PREFIX) && s[TOKEN_PREFIX.len()..].bytes().all(|c| c.is_ascii_hexdigit())
}

fn new_token() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 24];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system's random number generator");
    format!("{TOKEN_PREFIX}{}", deermuda_proto::wire::hex(&b))
}

fn token_hash(token: &str) -> String {
    deermuda_proto::wire::hex(&Sha256::digest(token.as_bytes()))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// What a launcher login produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Session {
    Opened { token: String, account: Account, created: bool },
    WrongPassword,
    Unknown,
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// A random symbol from the first glyph set: one character from each position's range
/// (`deermuda_interop::symbol`).
fn random_symbol() -> String {
    let mut x = random_u64();
    symbol::POSITIONS
        .iter()
        .map(|set| {
            let c = set[(x % set.len() as u64) as usize] as char;
            x /= set.len() as u64;
            c
        })
        .collect()
}

/// A symbol the client can draw (optional glyph set 1-4, then one character per position).
pub fn valid_symbol(s: &str) -> bool {
    symbol::is_valid(s.as_bytes())
}

/// What happened to a player's request to choose their own symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetSymbol {
    Changed { old: String, new: String },
    /// The account already has this symbol.
    Unchanged(String),
    /// Unknown name or wrong password (not told apart).
    BadLogin,
    Invalid,
    /// Another account has it.
    Taken(String),
}

/// What happened to a request to save a player's set (the game's own save, or the launcher's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveSet {
    /// Stored (`old` is what the deer wore before).
    Changed { old: String, new: String },
    /// The account already has this set.
    Unchanged(String),
    /// Unknown name or wrong password (not told apart).
    BadLogin,
    /// Not a set the game can draw: why (nothing was stored, the login wasn't checked).
    Invalid(String),
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.chars().any(|c| c.is_control())
}

impl Accounts {
    pub fn open(path: &Path) -> rusqlite::Result<Accounts> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> rusqlite::Result<Accounts> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> rusqlite::Result<Accounts> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS accounts (
                name TEXT PRIMARY KEY COLLATE NOCASE,
                salt TEXT NOT NULL,
                hash TEXT NOT NULL,
                symbol TEXT NOT NULL UNIQUE,
                age INTEGER NOT NULL,
                spell_data TEXT NOT NULL,
                ticket TEXT NOT NULL,
                created INTEGER NOT NULL,
                last_login INTEGER
            );
            CREATE TABLE IF NOT EXISTS world (
                guid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                value BLOB NOT NULL,
                updated INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sessions (
                hash TEXT PRIMARY KEY,
                name TEXT NOT NULL COLLATE NOCASE,
                created INTEGER NOT NULL,
                last_used INTEGER NOT NULL
            );",
        )?;
        // migrations for databases created by older versions
        let has = |col: &str| -> rusqlite::Result<bool> { db.prepare("SELECT 1 FROM pragma_table_info('accounts') WHERE name = ?1")?.exists(params![col]) };
        if !has("admin")? {
            db.execute_batch("ALTER TABLE accounts ADD COLUMN admin INTEGER NOT NULL DEFAULT 0;")?;
        }
        // 0.7.0: fawn time (accounts made before it are grown up)
        if !has("fawn_until")? {
            db.execute_batch("ALTER TABLE accounts ADD COLUMN fawn_until INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(Accounts { db, fawn_days: DEFAULT_FAWN_DAYS })
    }

    /// How long new player accounts are fawns (`[accounts] fawn_days`; 0 = they start as adults).
    pub fn set_fawn_days(&mut self, days: u32) {
        self.fawn_days = days;
    }

    pub fn fawn_days(&self) -> u32 {
        self.fawn_days
    }

    fn row(&self, name: &str) -> rusqlite::Result<Option<(String, String, Account)>> {
        self.db
            .query_row("SELECT name, salt, hash, symbol, age, spell_data, ticket, admin, fawn_until FROM accounts WHERE name = ?1", params![name], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    Account {
                        name: r.get(0)?,
                        symbol: r.get(3)?,
                        age: r.get(4)?,
                        spell_data: r.get(5)?,
                        ticket: r.get(6)?,
                        admin: r.get::<_, i64>(7)? != 0,
                        fawn_until: r.get(8)?,
                    },
                ))
            })
            .optional()
    }

    pub fn get(&self, name: &str) -> rusqlite::Result<Option<Account>> {
        Ok(self.row(name)?.map(|r| r.2))
    }

    pub fn list(&self) -> rusqlite::Result<Vec<Account>> {
        let mut st = self.db.prepare("SELECT name, symbol, age, spell_data, ticket, admin, fawn_until FROM accounts ORDER BY name")?;
        let rows = st.query_map([], |r| {
            Ok(Account { name: r.get(0)?, symbol: r.get(1)?, age: r.get(2)?, spell_data: r.get(3)?, ticket: r.get(4)?, admin: r.get::<_, i64>(5)? != 0, fawn_until: r.get(6)? })
        })?;
        rows.collect()
    }

    /// The account (other than `except`) that wears this symbol. `ABCD` and `1ABCD` are the same symbol.
    fn symbol_owner(&self, s: &str, except: Option<&str>) -> rusqlite::Result<Option<String>> {
        let canon = symbol::canonical(s.as_bytes()).unwrap_or_else(|| s.to_string());
        let long = if canon.len() == 4 { format!("1{canon}") } else { canon.clone() };
        self.db
            .query_row(
                "SELECT name FROM accounts WHERE symbol IN (?1, ?2) AND name <> ?3 LIMIT 1",
                params![canon, long, except.unwrap_or("")],
                |r| r.get::<_, String>(0),
            )
            .optional()
    }

    fn symbol_taken(&self, s: &str) -> rusqlite::Result<bool> {
        Ok(self.symbol_owner(s, None)?.is_some())
    }

    /// Create an adult account (no fawn time). A random unused symbol is chosen unless one is given.
    pub fn create(&self, name: &str, password: &str, symbol: Option<&str>) -> Result<Account, String> {
        self.create_as(name, password, symbol, false)
    }

    /// Create a player's account. With `fawn` (and `fawn_days` > 0) its deer is a fawn for `fawn_days` days.
    pub fn create_as(&self, name: &str, password: &str, symbol: Option<&str>, fawn: bool) -> Result<Account, String> {
        if !valid_name(name) || name.chars().count() > MAX_NEW_NAME || name.trim() != name {
            return Err(format!("invalid name (1-{MAX_NEW_NAME} characters, no control characters, no leading/trailing spaces)"));
        }
        if password.is_empty() || password.len() > MAX_PASSWORD {
            return Err(format!("the password must be 1-{MAX_PASSWORD} bytes"));
        }
        if self.get(name).map_err(|e| e.to_string())?.is_some() {
            return Err(format!("account {name:?} already exists"));
        }
        let symbol = match symbol.map(|s| symbol::canonical(s.as_bytes())) {
            Some(None) => return Err(symbol::FORMAT_HELP.into()),
            Some(Some(s)) if self.symbol_taken(&s).map_err(|e| e.to_string())? => return Err(format!("symbol {s} is taken")),
            Some(Some(s)) => s,
            None => loop {
                let s = random_symbol();
                if !self.symbol_taken(&s).map_err(|e| e.to_string())? {
                    break s;
                }
            },
        };
        let salt = new_salt();
        let now = unix_now();
        let fawn_until = if fawn && self.fawn_days > 0 { now + i64::from(self.fawn_days) * DAY } else { 0 };
        self.db
            .execute(
                "INSERT INTO accounts (name, salt, hash, symbol, age, spell_data, ticket, created, fawn_until) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![name, salt, hash(&salt, password), symbol, DEFAULT_AGE, DEFAULT_SPELLS, NO_TICKET, now, fawn_until],
            )
            .map_err(|e| e.to_string())?;
        Ok(self.get(name).map_err(|e| e.to_string())?.unwrap())
    }

    /// Grant or revoke admin. Deliberately not reachable from HTTP.
    pub fn set_admin(&self, name: &str, admin: bool) -> rusqlite::Result<bool> {
        Ok(self.db.execute("UPDATE accounts SET admin = ?2 WHERE name = ?1", params![name, admin as i64])? > 0)
    }

    pub fn is_admin(&self, name: &str) -> bool {
        self.get(name).ok().flatten().is_some_and(|a| a.admin)
    }

    /// Persisted world state: (guid hex, value).
    pub fn world_load(&self) -> rusqlite::Result<Vec<(String, Vec<u8>)>> {
        let mut st = self.db.prepare("SELECT guid, value FROM world")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn world_save(&self, guid: &str, name: &str, value: &[u8]) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO world (guid, name, value, updated) VALUES (?1, ?2, ?3, strftime('%s','now'))
             ON CONFLICT(guid) DO UPDATE SET value = excluded.value, name = excluded.name, updated = excluded.updated",
            params![guid, name, value],
        )?;
        Ok(())
    }

    pub fn world_delete(&self, guid: &str) -> rusqlite::Result<bool> {
        Ok(self.db.execute("DELETE FROM world WHERE guid = ?1", params![guid])? > 0)
    }

    pub fn delete(&self, name: &str) -> rusqlite::Result<bool> {
        self.db.execute("DELETE FROM sessions WHERE name = ?1", params![name])?;
        Ok(self.db.execute("DELETE FROM accounts WHERE name = ?1", params![name])? > 0)
    }

    /// A new password also logs the account out of every launcher.
    pub fn set_password(&self, name: &str, password: &str) -> rusqlite::Result<bool> {
        let salt = new_salt();
        let changed = self.db.execute("UPDATE accounts SET salt = ?2, hash = ?3 WHERE name = ?1", params![name, salt, hash(&salt, password)])? > 0;
        self.db.execute("DELETE FROM sessions WHERE name = ?1", params![name])?;
        Ok(changed)
    }

    /// A launcher logs in with the password: a new session token (the account is created like a game login would
    /// be, if `auto_register`). `fawn`: the player's "Start as fawn" choice, used only if this creates the account.
    pub fn open_session(&self, name: &str, password: &str, auto_register: bool, fawn: bool) -> Session {
        let (account, created) = match self.login_as(name, password, auto_register, false, fawn) {
            Login::Ok(a) => (a, false),
            Login::Created(a) => (a, true),
            Login::WrongPassword => return Session::WrongPassword,
            Login::Unknown => return Session::Unknown,
        };
        let token = new_token();
        let now = unix_now();
        let r = self
            .db
            .execute("INSERT INTO sessions (hash, name, created, last_used) VALUES (?1, ?2, ?3, ?3)", params![token_hash(&token), account.name, now])
            .and_then(|_| {
                // keep the new session and the most recently used others
                self.db.execute(
                    "DELETE FROM sessions WHERE name = ?1 AND hash <> ?3 AND hash NOT IN \
                     (SELECT hash FROM sessions WHERE name = ?1 AND hash <> ?3 ORDER BY last_used DESC, created DESC LIMIT ?2)",
                    params![account.name, MAX_SESSIONS as i64 - 1, token_hash(&token)],
                )
            })
            .and_then(|_| self.db.execute("DELETE FROM sessions WHERE last_used < ?1", params![now - SESSION_IDLE_DAYS * 86_400]));
        match r {
            Ok(_) => Session::Opened { token, account, created },
            Err(e) => {
                tracing::error!("account database error: {e}");
                Session::Unknown
            }
        }
    }

    /// The launcher logs out: its token stops working. False if there was no such session.
    pub fn close_session(&self, name: &str, token: &str) -> bool {
        self.db.execute("DELETE FROM sessions WHERE hash = ?1 AND name = ?2", params![token_hash(token), name]).is_ok_and(|n| n > 0)
    }

    /// Open sessions of an account (for the console).
    pub fn session_count(&self, name: &str) -> usize {
        let cutoff = unix_now() - SESSION_IDLE_DAYS * 86_400;
        self.db
            .query_row("SELECT COUNT(*) FROM sessions WHERE name = ?1 AND last_used >= ?2", params![name, cutoff], |r| r.get::<_, i64>(0))
            .map(|n| n as usize)
            .unwrap_or(0)
    }

    /// Log an account out of every launcher.
    pub fn close_sessions(&self, name: &str) -> rusqlite::Result<usize> {
        self.db.execute("DELETE FROM sessions WHERE name = ?1", params![name])
    }

    /// The account of a launcher session that is still open (and marks it used), for the launcher's check before it
    /// starts the game.
    pub fn resume_session(&self, name: &str, token: &str) -> Option<Account> {
        if !is_token(token) {
            return None;
        }
        self.session_account(name, token).ok().flatten()
    }

    fn session_account(&self, name: &str, token: &str) -> rusqlite::Result<Option<Account>> {
        let (h, now) = (token_hash(token), unix_now());
        let owner: Option<String> = self
            .db
            .query_row("SELECT name FROM sessions WHERE hash = ?1 AND name = ?2 AND last_used >= ?3", params![h, name, now - SESSION_IDLE_DAYS * 86_400], |r| r.get(0))
            .optional()?;
        let Some(owner) = owner else { return Ok(None) };
        self.db.execute("UPDATE sessions SET last_used = ?2 WHERE hash = ?1", params![h, now])?;
        self.get(&owner)
    }

    pub fn set_field(&self, name: &str, field: &str, value: &str) -> Result<bool, String> {
        if field == "symbol" {
            let s = symbol::canonical(value.as_bytes()).ok_or_else(|| symbol::FORMAT_HELP.to_string())?;
            if let Some(other) = self.symbol_owner(&s, Some(name)).map_err(|e| e.to_string())? {
                return Err(format!("symbol {s} is taken by {other}"));
            }
            return self.db.execute("UPDATE accounts SET symbol = ?2 WHERE name = ?1", params![name, s]).map(|n| n > 0).map_err(|e| e.to_string());
        }
        if field == "fawn" {
            // days from now, or off/0: grown up now
            let until = match value.trim().to_ascii_lowercase().as_str() {
                "off" | "no" | "false" | "0" => 0,
                v => match v.parse::<u32>() {
                    Ok(d) if d <= 3650 => unix_now() + i64::from(d) * DAY,
                    _ => return Err("fawn: a number of days from now (1-3650), or off".into()),
                },
            };
            return self.db.execute("UPDATE accounts SET fawn_until = ?2 WHERE name = ?1", params![name, until]).map(|n| n > 0).map_err(|e| e.to_string());
        }
        if field == "spells" {
            // the same check as the game's own save and the launcher's
            let s = spells::check_set(value).map_err(|e| format!("{e}; {}", spells::FORMAT_HELP))?;
            return self.db.execute("UPDATE accounts SET spell_data = ?2 WHERE name = ?1", params![name, s]).map(|n| n > 0).map_err(|e| e.to_string());
        }
        let col = match field {
            "age" => "age",
            "ticket" => "ticket",
            _ => return Err(format!("unknown field {field} (symbol, age, spells, ticket, fawn)")),
        };
        let sql = format!("UPDATE accounts SET {col} = ?2 WHERE name = ?1");
        let r = if col == "age" {
            let v: i64 = value.parse().map_err(|_| "age must be an integer".to_string())?;
            self.db.execute(&sql, params![name, v])
        } else {
            self.db.execute(&sql, params![name, value])
        };
        r.map(|n| n > 0).map_err(|e| e.to_string())
    }

    /// `password` may be a session token when `secure` (it came over the launcher's encrypted connection).
    fn check(&self, name: &str, password: &str, secure: bool) -> rusqlite::Result<Option<Result<Account, ()>>> {
        if secure && is_token(password) {
            if let Some(a) = self.session_account(name, password)? {
                return Ok(Some(Ok(a)));
            }
            // otherwise it may be a password that merely looks like a token
        }
        if password.len() > MAX_PASSWORD {
            return Ok(self.row(name)?.map(|_| Err(())));
        }
        let Some((salt, stored, a)) = self.row(name)? else { return Ok(None) };
        let (ok, upgrade) = verify(&salt, &stored, password);
        if !ok {
            return Ok(Some(Err(())));
        }
        if upgrade {
            let salt = new_salt();
            if let Err(e) = self.db.execute("UPDATE accounts SET salt = ?2, hash = ?3 WHERE name = ?1", params![a.name, salt, hash(&salt, password)]) {
                tracing::warn!("could not upgrade the password hash of {:?}: {e}", a.name);
            }
        }
        Ok(Some(Ok(a)))
    }

    pub fn count(&self) -> rusqlite::Result<usize> {
        self.db.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get::<_, i64>(0)).map(|n| n as usize)
    }

    /// A game login. `secure`: over the launcher's encrypted connection, where `password` may be a session token.
    /// An account it creates starts as a fawn (when the server has fawn time).
    pub fn login(&self, name: &str, password: &str, auto_register: bool, secure: bool) -> Login {
        self.login_as(name, password, auto_register, secure, true)
    }

    /// [`Accounts::login`]; `fawn` decides the fawn time of an account it creates.
    fn login_as(&self, name: &str, password: &str, auto_register: bool, secure: bool, fawn: bool) -> Login {
        match self.check(name, password, secure) {
            Ok(Some(Ok(a))) => {
                let _ = self.db.execute("UPDATE accounts SET last_login = strftime('%s','now') WHERE name = ?1", params![a.name]);
                Login::Ok(a)
            }
            Ok(Some(Err(()))) => Login::WrongPassword,
            // a token never creates an account
            Ok(None) if auto_register && !(secure && is_token(password)) && self.count().is_ok_and(|n| n < MAX_ACCOUNTS) => match self.create_as(name, password, None, fawn) {
                Ok(a) => Login::Created(a),
                Err(_) => Login::Unknown,
            },
            Ok(None) => Login::Unknown,
            Err(e) => {
                tracing::error!("account database error: {e}");
                Login::Unknown
            }
        }
    }

    /// A player chooses their own symbol (with their password, or a session token when `secure`). Never creates an
    /// account.
    pub fn set_symbol(&self, name: &str, password: &str, wanted: &str, secure: bool) -> SetSymbol {
        let Some(new) = symbol::canonical(wanted.as_bytes()) else { return SetSymbol::Invalid };
        let a = match self.check(name, password, secure) {
            Ok(Some(Ok(a))) => a,
            Ok(_) => return SetSymbol::BadLogin,
            Err(e) => {
                tracing::error!("account database error: {e}");
                return SetSymbol::BadLogin;
            }
        };
        if a.symbol == new {
            return SetSymbol::Unchanged(new);
        }
        match self.symbol_owner(&new, Some(&a.name)) {
            Ok(None) => {}
            Ok(Some(_)) => return SetSymbol::Taken(new),
            Err(e) => {
                tracing::error!("account database error: {e}");
                return SetSymbol::Taken(new);
            }
        }
        // UNIQUE(symbol) still guards against a race with another change
        match self.db.execute("UPDATE accounts SET symbol = ?2 WHERE name = ?1", params![a.name, new]) {
            Ok(1) => SetSymbol::Changed { old: a.symbol, new },
            Ok(_) => SetSymbol::BadLogin,
            Err(_) => SetSymbol::Taken(new),
        }
    }

    /// A player saves their set: the game's saveplayerdata.php (e.g. `2.,6,19,18`), or the launcher. With their
    /// password, or a session token when `secure`. Only a set the game can draw is stored (in its shortest spelling,
    /// `2,6,19,18`); anything else is refused before the login is even checked. Never creates an account.
    pub fn save_set(&self, name: &str, password: &str, set: &str, secure: bool) -> SaveSet {
        let new = match spells::check_set(set) {
            Ok(s) => s,
            Err(why) => return SaveSet::Invalid(why),
        };
        let a = match self.check(name, password, secure) {
            Ok(Some(Ok(a))) => a,
            Ok(_) => return SaveSet::BadLogin,
            Err(e) => {
                tracing::error!("account database error: {e}");
                return SaveSet::BadLogin;
            }
        };
        if a.spell_data == new {
            return SaveSet::Unchanged(new);
        }
        let old = a.worn_set();
        match self.db.execute("UPDATE accounts SET spell_data = ?2 WHERE name = ?1", params![a.name, new]) {
            // the same set, stored before 0.8.0 in another spelling
            Ok(1) if old == new => SaveSet::Unchanged(new),
            Ok(1) => SaveSet::Changed { old, new },
            Ok(_) => SaveSet::BadLogin,
            Err(e) => {
                tracing::error!("account database error: {e}");
                SaveSet::BadLogin
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_db_is_adopted() {
        let dir = std::env::temp_dir().join(format!("deermuda-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let new = dir.join("deermuda-accounts.sqlite");
        // nothing to adopt
        assert_eq!(adopt_legacy_db(&new), None);
        {
            let a = Accounts::open(&dir.join(LEGACY_DB)).unwrap();
            a.create("Deer", "pw", None).unwrap();
        }
        assert_eq!(adopt_legacy_db(&new), Some(dir.join(LEGACY_DB)));
        assert!(!dir.join(LEGACY_DB).exists());
        assert!(Accounts::open(&new).unwrap().list().unwrap().iter().any(|a| a.name == "Deer"));
        // the new file exists now: never touched again; other names are never adopted
        std::fs::write(dir.join(LEGACY_DB), b"x").unwrap();
        assert_eq!(adopt_legacy_db(&new), None);
        assert_eq!(adopt_legacy_db(&dir.join("other.sqlite")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pbkdf2_matches_rfc_vectors() {
        // RFC 7914 section 11 / common PBKDF2-HMAC-SHA256 vectors
        assert_eq!(deermuda_proto::wire::hex(&pbkdf2("password", "salt", 1)), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        assert_eq!(deermuda_proto::wire::hex(&pbkdf2("password", "salt", 2)), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");
        assert_eq!(deermuda_proto::wire::hex(&pbkdf2("password", "salt", 4096)), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
    }

    #[test]
    fn legacy_hashes_are_upgraded() {
        let a = Accounts::in_memory().unwrap();
        a.create("Old", "pw", Some("Odet")).unwrap();
        // store a 0.2-style hash
        let salt = "0123456789abcdef";
        a.db.execute("UPDATE accounts SET salt = ?2, hash = ?3 WHERE name = ?1", params!["Old", salt, legacy_hash(salt, "pw")]).unwrap();
        assert!(matches!(a.login("Old", "nope", false, false), Login::WrongPassword));
        assert!(matches!(a.login("Old", "pw", false, false), Login::Ok(_)));
        let (_, stored, _) = a.row("Old").unwrap().unwrap();
        assert!(stored.starts_with("pbkdf2-sha256$"), "{stored}");
        assert!(matches!(a.login("Old", "pw", false, false), Login::Ok(_)), "still works after the upgrade");
        // limits on new accounts
        assert!(a.create("x".repeat(MAX_NEW_NAME + 1).as_str(), "pw", None).is_err());
        assert!(a.create(" padded", "pw", None).is_err());
        assert!(a.create("Long", &"p".repeat(MAX_PASSWORD + 1), None).is_err());
        assert!(matches!(a.login("Old", &"p".repeat(MAX_PASSWORD + 1), false, false), Login::WrongPassword));
        // a set that isn't only four drawable numbers is refused whole
        assert!(matches!(a.save_set("Old", "pw", "2.,6,19,18\r\nEvil", false), SaveSet::Invalid(_)));
        assert_eq!(a.get("Old").unwrap().unwrap().spell_data, DEFAULT_SPELLS);
    }

    #[test]
    fn sets() {
        let a = Accounts::in_memory().unwrap();
        a.create("Deer", "pw", Some("AQet")).unwrap();
        let worn = |a: &Accounts| a.get("Deer").unwrap().unwrap().worn_set();
        // the game's own save (antlers with a trailing point), stored and sent back in the shortest spelling
        assert_eq!(a.save_set("Deer", "pw", "2.,6,19,18", false), SaveSet::Changed { old: "0,0,0,0".into(), new: "2,6,19,18".into() });
        assert_eq!(a.get("Deer").unwrap().unwrap().spell_data, "2,6,19,18");
        assert_eq!(a.save_set("Deer", "pw", "2,6,19,18", false), SaveSet::Unchanged("2,6,19,18".into()));
        // decorated antlers and a pelt part way through fading in
        assert!(matches!(a.save_set("deer", "pw", "1.03,10,9.6875,4", false), SaveSet::Changed { .. }));
        assert_eq!(worn(&a), "1.03,10,9.6875,4");
        // refused without checking the login (so it counts as no failed login), nothing changes
        for bad in ["99,0,0,0", "1,2,3", "1,2,3,4;5,6,7,8", "1,2,3,4\n0", "-1,0,0,0", "1e3,0,0,0", "", "0,0,0,31"] {
            let SaveSet::Invalid(why) = a.save_set("Deer", "nope", bad, false) else { panic!("{bad:?}") };
            assert!(!why.is_empty() && !why.contains('\n'), "{why}");
        }
        assert_eq!(worn(&a), "1.03,10,9.6875,4");
        assert_eq!(a.save_set("Deer", "nope", "0,0,0,0", false), SaveSet::BadLogin);
        assert_eq!(a.save_set("Nobody", "pw", "0,0,0,0", false), SaveSet::BadLogin);
        assert!(a.get("Nobody").unwrap().is_none(), "never creates an account");
        // the console: the same check
        let e = a.set_field("Deer", "spells", "41,0,0,0").unwrap_err();
        assert!(e.contains("antlers") && e.contains("e.g. 30,30,40,0"), "{e}");
        assert_eq!(a.set_field("Deer", "spells", "30,30,40,0"), Ok(true));
        assert_eq!(worn(&a), "30,30,40,0");
        // what older servers stored (only filtered) is sent only if it is a drawable set
        for (stored, sent) in [("2.,6,19,18", "2,6,19,18"), ("9,9,7,0;1,1,1,1", "9,9,7,0"), ("-5,,;;", "0,0,0,0"), ("99,99,99,99", "0,0,0,0"), ("", "0,0,0,0")] {
            a.db.execute("UPDATE accounts SET spell_data = ?1 WHERE name = 'Deer'", params![stored]).unwrap();
            assert_eq!(worn(&a), sent, "{stored:?}");
            let Login::Ok(acc) = a.login("Deer", "pw", false, false) else { panic!() };
            assert_eq!(Login::Ok(acc).response_at(0), format!("AQet\n4\n{sent}\n0\n"));
        }
        // the same set in an old spelling: stored anew, but unchanged
        a.db.execute("UPDATE accounts SET spell_data = '2.,6,19,18' WHERE name = 'Deer'", []).unwrap();
        assert_eq!(a.save_set("Deer", "pw", "2,6,19,18", false), SaveSet::Unchanged("2,6,19,18".into()));
        assert_eq!(a.get("Deer").unwrap().unwrap().spell_data, "2,6,19,18");
    }

    #[test]
    fn login_flow() {
        let a = Accounts::in_memory().unwrap();
        assert_eq!(a.login("deer", "pw", false, false), Login::Unknown);
        assert_eq!(Login::Unknown.response(), "Please register.\n");
        let acc = a.create("Deer", "pw", Some("FTiy")).unwrap();
        assert_eq!(acc.symbol, "FTiy");
        assert!(a.create("deer", "x", None).is_err(), "names are case-insensitive");
        assert!(a.create("other", "x", Some("FTiy")).is_err(), "symbols are unique");
        assert_eq!(a.login("deer", "nope", false, false), Login::WrongPassword);
        match a.login("DEER", "pw", false, false) {
            Login::Ok(x) => assert_eq!(Login::Ok(x).response(), "FTiy\n4\n0,0,0,0\n0\n"),
            l => panic!("{l:?}"),
        }
        assert!(matches!(a.save_set("deer", "pw", "2.,6,19,18", false), SaveSet::Changed { .. }));
        assert_eq!(a.save_set("deer", "bad", "1,1,1,1", false), SaveSet::BadLogin);
        assert_eq!(a.get("deer").unwrap().unwrap().spell_data, "2,6,19,18");
        assert!(!a.get("deer").unwrap().unwrap().admin, "accounts start as non-admin");
        assert!(a.set_admin("deer", true).unwrap());
        assert!(a.is_admin("DEER"));
        a.world_save("ab", "graves", b"x\0").unwrap();
        a.world_save("ab", "graves", b"y\0").unwrap();
        assert_eq!(a.world_load().unwrap(), vec![("ab".to_string(), b"y\0".to_vec())]);
        assert!(a.set_password("deer", "new").unwrap());
        assert_eq!(a.login("deer", "pw", false, false), Login::WrongPassword);
    }

    #[test]
    fn migrates_old_database() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE accounts (name TEXT PRIMARY KEY COLLATE NOCASE, salt TEXT NOT NULL, hash TEXT NOT NULL,
             symbol TEXT NOT NULL UNIQUE, age INTEGER NOT NULL, spell_data TEXT NOT NULL, ticket TEXT NOT NULL,
             created INTEGER NOT NULL, last_login INTEGER);
             INSERT INTO accounts VALUES ('old', 's', 'h', 'ABCD', 4, '0,0,0,0', '0', 0, NULL);",
        )
        .unwrap();
        let a = Accounts::init(db).unwrap();
        let old = a.get("old").unwrap().unwrap();
        assert_eq!((old.symbol.as_str(), old.admin), ("ABCD", false));
        assert!(a.world_load().unwrap().is_empty());
    }

    #[test]
    fn auto_register_and_symbols() {
        let a = Accounts::in_memory().unwrap();
        match a.login("newbie", "secret", true, false) {
            Login::Created(x) => assert!(valid_symbol(&x.symbol) && x.symbol.len() == 4),
            l => panic!("{l:?}"),
        }
        assert!(matches!(a.login("newbie", "secret", true, false), Login::Ok(_)));
        assert_eq!(a.login("newbie", "wrong", true, false), Login::WrongPassword);
        assert_eq!(a.login("x", "", true, false), Login::Unknown, "no account without a password");
        let syms: std::collections::HashSet<String> = (0..50).map(|i| a.create(&format!("p{i}"), "x", None).unwrap().symbol).collect();
        assert_eq!(syms.len(), 50);
        assert!(syms.iter().all(|s| valid_symbol(s) && s.len() == 4), "random symbols are drawable, glyph set 1");
        // given symbols: checked, stored in the short form, unique across spellings
        assert!(a.create("bad", "x", Some("zzzz")).is_err());
        assert_eq!(a.create("g1", "x", Some("1Ods7")).unwrap().symbol, "Ods7");
        assert!(a.create("g1b", "x", Some("Ods7")).is_err(), "1Ods7 and Ods7 are the same symbol");
        assert_eq!(a.create("g2", "x", Some("2Ods7")).unwrap().symbol, "2Ods7", "another glyph set is another symbol");
    }

    #[test]
    fn no_two_accounts_share_a_symbol() {
        let a = Accounts::in_memory().unwrap();
        a.create("Deer", "pw", Some("AQet")).unwrap();
        a.create("Fawn", "pw", Some("2BRfu")).unwrap();
        // every way a symbol gets to an account refuses one in use, in either spelling of glyph set 1
        for s in ["AQet", "1AQet", "2BRfu"] {
            assert!(a.create("x", "pw", Some(s)).is_err(), "create {s}");
        }
        a.create("Stag", "pw", Some("CSgv")).unwrap();
        for s in ["AQet", "1AQet", "2BRfu"] {
            assert!(a.set_field("Stag", "symbol", s).is_err(), "console set {s}");
            assert!(matches!(a.set_symbol("Stag", "pw", s, false), SetSymbol::Taken(_)), "player set {s}");
        }
        // the database itself refuses a duplicate, whatever the code above does
        assert!(a.db.execute("UPDATE accounts SET symbol = 'AQet' WHERE name = 'Stag'", []).is_err());
        // another glyph set draws other glyphs: a different symbol
        assert!(matches!(a.set_symbol("Stag", "pw", "3AQet", false), SetSymbol::Changed { .. }));
        // random symbols for many new accounts never repeat one in use
        for i in 0..300 {
            a.create(&format!("r{i}"), "pw", None).unwrap();
        }
        let all: Vec<String> = a.list().unwrap().into_iter().map(|x| symbol::canonical(x.symbol.as_bytes()).unwrap()).collect();
        let unique: std::collections::HashSet<&String> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn players_choose_their_symbol() {
        let a = Accounts::in_memory().unwrap();
        a.create("Deer", "pw", Some("AQet")).unwrap();
        a.create("Fawn", "pw2", Some("BRfu")).unwrap();
        assert_eq!(a.set_symbol("deer", "pw", "1Ods7", false), SetSymbol::Changed { old: "AQet".into(), new: "Ods7".into() });
        assert_eq!(a.login("Deer", "pw", false, false).response(), "Ods7\n4\n0,0,0,0\n0\n");
        assert_eq!(a.set_symbol("Deer", "pw", "Ods7", false), SetSymbol::Unchanged("Ods7".into()));
        assert_eq!(a.set_symbol("Deer", "pw", "3Ods7", false), SetSymbol::Changed { old: "Ods7".into(), new: "3Ods7".into() });
        assert_eq!(a.login("Deer", "pw", false, false).response(), "3Ods7\n4\n0,0,0,0\n0\n", "5 characters: the client accepts 4 or 5");
        // someone else's (in any spelling), wrong password, unknown name, bad format: nothing changes
        assert_eq!(a.set_symbol("Deer", "pw", "1BRfu", false), SetSymbol::Taken("BRfu".into()));
        assert_eq!(a.set_symbol("Deer", "nope", "CSgv", false), SetSymbol::BadLogin);
        assert_eq!(a.set_symbol("Nobody", "pw", "CSgv", false), SetSymbol::BadLogin);
        assert_eq!(a.set_symbol("Deer", "pw", "zzzz", false), SetSymbol::Invalid);
        assert_eq!(a.set_symbol("Deer", "pw", "5CSgv", false), SetSymbol::Invalid);
        assert_eq!(a.set_symbol("Deer", "pw", "CSgv\r\nx", false), SetSymbol::Invalid);
        assert_eq!(a.get("deer").unwrap().unwrap().symbol, "3Ods7");
        // the freed symbol can be taken by someone else
        assert!(matches!(a.set_symbol("Fawn", "pw2", "AQet", false), SetSymbol::Changed { .. }));
        // the console's `account set <name> symbol` follows the same rules
        assert!(a.set_field("Fawn", "symbol", "zzzz").is_err());
        assert!(a.set_field("Fawn", "symbol", "3Ods7").is_err(), "taken");
        assert_eq!(a.set_field("Fawn", "symbol", "1AQet"), Ok(true), "its own symbol, other spelling");
        assert_eq!(a.get("fawn").unwrap().unwrap().symbol, "AQet");
        // an account whose old symbol isn't drawable (made before 0.5.0) still logs in with it
        a.db.execute("UPDATE accounts SET symbol = 'WxYz' WHERE name = 'Fawn'", []).unwrap();
        assert_eq!(a.login("Fawn", "pw2", false, false).response(), "WxYz\n4\n0,0,0,0\n0\n");
        assert!(matches!(a.set_symbol("Fawn", "pw2", "AQet", false), SetSymbol::Changed { .. }));
    }

    #[test]
    fn launcher_sessions() {
        let a = Accounts::in_memory().unwrap();
        a.create("Deer", "pw", Some("AQet")).unwrap();
        a.create("Fawn", "pw2", Some("BRfu")).unwrap();
        assert_eq!(a.open_session("Deer", "nope", true, true), Session::WrongPassword);
        assert_eq!(a.open_session("Nobody", "pw", false, true), Session::Unknown);
        let Session::Opened { token, account, created: false } = a.open_session("deer", "pw", false, true) else { panic!() };
        assert_eq!(account.name, "Deer");
        assert!(is_token(&token) && token.len() == 52);
        let Session::Opened { token: other, .. } = a.open_session("Deer", "pw", false, true) else { panic!() };
        assert_ne!(token, other, "every login gets its own token");
        // the token only stands in for the password on the encrypted connection
        assert!(matches!(a.login("Deer", &token, false, true), Login::Ok(_)));
        assert!(matches!(a.login("DEER", &token, false, true), Login::Ok(_)), "names are case-insensitive");
        assert_eq!(a.login("Deer", &token, false, false), Login::WrongPassword, "never over plain HTTP");
        assert_eq!(a.login("Fawn", &token, false, true), Login::WrongPassword, "only for its own account");
        assert!(matches!(a.save_set("Deer", &token, "1,2,3,4", true), SaveSet::Changed { .. }));
        assert_eq!(a.save_set("Deer", &token, "1,2,3,5", false), SaveSet::BadLogin);
        assert!(matches!(a.set_symbol("Deer", &token, "CSgv", true), SetSymbol::Changed { .. }));
        assert_eq!(a.set_symbol("Deer", &token, "AQet", false), SetSymbol::BadLogin);
        // the password still works too
        assert!(matches!(a.login("Deer", "pw", false, true), Login::Ok(_)));
        // a made-up token never logs in, and never registers an account
        let fake = format!("{TOKEN_PREFIX}{}", "ab".repeat(24));
        assert_eq!(a.login("Deer", &fake, true, true), Login::WrongPassword);
        assert_eq!(a.login("Stag", &fake, true, true), Login::Unknown);
        assert!(a.get("Stag").unwrap().is_none());
        // no plaintext token in the database
        let stored: Vec<String> = a.db.prepare("SELECT hash FROM sessions").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert!(stored.iter().all(|h| h.len() == 64 && !h.contains(&token[4..])));
        // logging out ends that session only
        assert!(!a.close_session("Fawn", &token), "someone else's name");
        assert!(a.close_session("Deer", &token));
        assert_eq!(a.login("Deer", &token, false, true), Login::WrongPassword);
        assert!(matches!(a.login("Deer", &other, false, true), Login::Ok(_)));
        // a new password logs out every launcher
        a.set_password("Deer", "new").unwrap();
        assert_eq!(a.login("Deer", &other, false, true), Login::WrongPassword);
        assert_eq!(a.session_count("Deer"), 0);
        // at most MAX_SESSIONS per account; the oldest go
        let tokens: Vec<String> = (0..MAX_SESSIONS + 2)
            .map(|i| {
                let Session::Opened { token, .. } = a.open_session("Deer", "new", false, true) else { panic!() };
                a.db.execute("UPDATE sessions SET last_used = last_used + ?2 WHERE hash = ?1", params![token_hash(&token), i as i64]).unwrap();
                token
            })
            .collect();
        assert_eq!(a.session_count("Deer"), MAX_SESSIONS);
        assert_eq!(a.login("Deer", &tokens[0], false, true), Login::WrongPassword, "the oldest was dropped");
        assert!(matches!(a.login("Deer", tokens.last().unwrap(), false, true), Login::Ok(_)));
        // unused for SESSION_IDLE_DAYS: expired
        a.db.execute("UPDATE sessions SET last_used = last_used - ?1", params![SESSION_IDLE_DAYS * 86_400 + 60]).unwrap();
        assert_eq!(a.login("Deer", tokens.last().unwrap(), false, true), Login::WrongPassword);
        // launcher login may register like a game login
        assert!(matches!(a.open_session("Newbie", "pw", true, true), Session::Opened { created: true, .. }));
        // deleting an account removes its sessions
        a.delete("Newbie").unwrap();
        assert_eq!(a.session_count("Newbie"), 0);
    }

    #[test]
    fn new_accounts_start_as_fawns_for_fawn_days() {
        let mut a = Accounts::in_memory().unwrap();
        assert_eq!(a.fawn_days(), 30, "the default");
        let now = unix_now();
        // launcher login, "Start as fawn" ticked: a fawn for 30 days, then the stored adult age
        let Session::Opened { account: f, created: true, .. } = a.open_session("Fawn", "pw", true, true) else { panic!() };
        assert_eq!((f.age_at(now), f.fawn_days_left(now)), (FAWN_AGE, Some(30)));
        assert_eq!(f.age_at(f.fawn_until), DEFAULT_AGE, "grown up on the day");
        assert_eq!(f.fawn_days_left(f.fawn_until - 1), Some(1));
        let Login::Ok(again) = a.login("Fawn", "pw", false, false) else { panic!() };
        assert_eq!(Login::Ok(again.clone()).response_at(now), format!("{}\n2\n0,0,0,0\n0\n", again.symbol));
        assert_eq!(Login::Ok(again.clone()).response_at(now + 30 * DAY), format!("{}\n4\n0,0,0,0\n0\n", again.symbol));
        // not ticked: an adult from the start
        let Session::Opened { account: d, .. } = a.open_session("Deer", "pw", true, false) else { panic!() };
        assert_eq!((d.age_at(now), d.fawn_days_left(now), d.fawn_until), (DEFAULT_AGE, None, 0));
        // the choice only applies when the login makes the account: an existing one keeps its age
        let Session::Opened { account: d2, created: false, .. } = a.open_session("Deer", "pw", true, true) else { panic!() };
        assert_eq!(d2.fawn_until, 0);
        let Session::Opened { account: f2, created: false, .. } = a.open_session("Fawn", "pw", true, false) else { panic!() };
        assert_eq!(f2.fawn_until, f.fawn_until);
        // a game login that registers follows the server's default (a fawn); `create` is an adult
        let Login::Created(g) = a.login("Game", "pw", true, false) else { panic!() };
        assert!(g.fawn_days_left(now).is_some());
        assert_eq!(a.create("Made", "pw", None).unwrap().fawn_until, 0);
        // fawn_days = 0: nobody starts as a fawn, whatever they chose
        a.set_fawn_days(0);
        let Session::Opened { account: n, .. } = a.open_session("Later", "pw", true, true) else { panic!() };
        assert_eq!(n.age_at(now), DEFAULT_AGE);
        a.set_fawn_days(7);
        let Session::Opened { account: w, .. } = a.open_session("Week", "pw", true, true) else { panic!() };
        assert_eq!(w.fawn_days_left(now), Some(7));
        // the console: days from now, or off
        assert_eq!(a.set_field("Deer", "fawn", "3"), Ok(true));
        assert_eq!(a.get("deer").unwrap().unwrap().fawn_days_left(unix_now()), Some(3));
        assert_eq!(a.set_field("Fawn", "fawn", "off"), Ok(true));
        assert_eq!(a.get("fawn").unwrap().unwrap().age_at(unix_now()), DEFAULT_AGE);
        assert!(a.set_field("Fawn", "fawn", "soon").is_err());
        assert!(a.set_field("Fawn", "fawn", "99999").is_err());
        assert_eq!(a.set_field("Nobody", "fawn", "3"), Ok(false));
        assert!(a.list().unwrap().iter().any(|x| x.name == "Deer" && x.fawn_until > 0));
    }

    #[test]
    fn accounts_from_before_fawns_are_grown_up() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE accounts (name TEXT PRIMARY KEY COLLATE NOCASE, salt TEXT NOT NULL, hash TEXT NOT NULL,
             symbol TEXT NOT NULL UNIQUE, age INTEGER NOT NULL, spell_data TEXT NOT NULL, ticket TEXT NOT NULL,
             created INTEGER NOT NULL, last_login INTEGER, admin INTEGER NOT NULL DEFAULT 0);
             INSERT INTO accounts VALUES ('old', 's', 'h', 'ABCD', 4, '0,0,0,0', '0', 0, NULL, 0);",
        )
        .unwrap();
        let a = Accounts::init(db).unwrap();
        let old = a.get("old").unwrap().unwrap();
        assert_eq!((old.fawn_until, old.age_at(unix_now())), (0, DEFAULT_AGE));
    }
}
