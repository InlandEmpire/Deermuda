//! Player accounts (SQLite).
//!
//! The client logs in over plain HTTP: `register/logingetdata.php?name=<n>&pass=<p>`. The client reads the reply
//! as rows split on `\n` (texts and defaults in `deermuda_interop::login`):
//!   row 0: the player's symbol, 4 characters or a glyph-set digit and 4 characters (the login counts as correct
//!          iff its length is 4 or 5; `deermuda_interop::symbol`),
//!          or `Wrong password.` / `Please register.`
//!   row 1: age (integer; 4 = adult, what every player had in the captured session)
//!   row 2: spell data, entries split on `;`, columns `antlers,mask,skin,body`
//!   row 3: festival ticket (`0` = none)
//! Spells are saved with `register/saveplayerdata.php?name=<n>&pass=<p>&spellData=<a,m,s,b>`.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

pub use deermuda_interop::login::{DEFAULT_AGE, DEFAULT_SPELLS, NO_TICKET};
use deermuda_interop::symbol;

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
        match self {
            Login::Ok(a) | Login::Created(a) => format!("{}\n{}\n{}\n{}\n", a.symbol, a.age, a.spell_data, a.ticket),
            Login::WrongPassword => format!("{}\n", deermuda_interop::login::WRONG_PASSWORD),
            Login::Unknown => format!("{}\n", deermuda_interop::login::PLEASE_REGISTER),
        }
    }
}

pub struct Accounts {
    db: Connection,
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
            );",
        )?;
        // migrations for databases created by older versions
        let has_admin: bool = db.prepare("SELECT 1 FROM pragma_table_info('accounts') WHERE name = 'admin'")?.exists([])?;
        if !has_admin {
            db.execute_batch("ALTER TABLE accounts ADD COLUMN admin INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(Accounts { db })
    }

    fn row(&self, name: &str) -> rusqlite::Result<Option<(String, String, Account)>> {
        self.db
            .query_row("SELECT name, salt, hash, symbol, age, spell_data, ticket, admin FROM accounts WHERE name = ?1", params![name], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    Account { name: r.get(0)?, symbol: r.get(3)?, age: r.get(4)?, spell_data: r.get(5)?, ticket: r.get(6)?, admin: r.get::<_, i64>(7)? != 0 },
                ))
            })
            .optional()
    }

    pub fn get(&self, name: &str) -> rusqlite::Result<Option<Account>> {
        Ok(self.row(name)?.map(|r| r.2))
    }

    pub fn list(&self) -> rusqlite::Result<Vec<Account>> {
        let mut st = self.db.prepare("SELECT name, symbol, age, spell_data, ticket, admin FROM accounts ORDER BY name")?;
        let rows = st.query_map([], |r| Ok(Account { name: r.get(0)?, symbol: r.get(1)?, age: r.get(2)?, spell_data: r.get(3)?, ticket: r.get(4)?, admin: r.get::<_, i64>(5)? != 0 }))?;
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

    /// Create an account. A random unused symbol is chosen unless one is given.
    pub fn create(&self, name: &str, password: &str, symbol: Option<&str>) -> Result<Account, String> {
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
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        self.db
            .execute(
                "INSERT INTO accounts (name, salt, hash, symbol, age, spell_data, ticket, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![name, salt, hash(&salt, password), symbol, DEFAULT_AGE, DEFAULT_SPELLS, NO_TICKET, now],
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
        Ok(self.db.execute("DELETE FROM accounts WHERE name = ?1", params![name])? > 0)
    }

    pub fn set_password(&self, name: &str, password: &str) -> rusqlite::Result<bool> {
        let salt = new_salt();
        Ok(self.db.execute("UPDATE accounts SET salt = ?2, hash = ?3 WHERE name = ?1", params![name, salt, hash(&salt, password)])? > 0)
    }

    pub fn set_field(&self, name: &str, field: &str, value: &str) -> Result<bool, String> {
        if field == "symbol" {
            let s = symbol::canonical(value.as_bytes()).ok_or_else(|| symbol::FORMAT_HELP.to_string())?;
            if let Some(other) = self.symbol_owner(&s, Some(name)).map_err(|e| e.to_string())? {
                return Err(format!("symbol {s} is taken by {other}"));
            }
            return self.db.execute("UPDATE accounts SET symbol = ?2 WHERE name = ?1", params![name, s]).map(|n| n > 0).map_err(|e| e.to_string());
        }
        let col = match field {
            "age" => "age",
            "spells" => "spell_data",
            "ticket" => "ticket",
            _ => return Err(format!("unknown field {field} (symbol, age, spells, ticket)")),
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

    fn check(&self, name: &str, password: &str) -> rusqlite::Result<Option<Result<Account, ()>>> {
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

    pub fn login(&self, name: &str, password: &str, auto_register: bool) -> Login {
        match self.check(name, password) {
            Ok(Some(Ok(a))) => {
                let _ = self.db.execute("UPDATE accounts SET last_login = strftime('%s','now') WHERE name = ?1", params![a.name]);
                Login::Ok(a)
            }
            Ok(Some(Err(()))) => Login::WrongPassword,
            Ok(None) if auto_register && self.count().is_ok_and(|n| n < MAX_ACCOUNTS) => match self.create(name, password, None) {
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

    /// A player chooses their own symbol (with their password). Never creates an account.
    pub fn set_symbol(&self, name: &str, password: &str, wanted: &str) -> SetSymbol {
        let Some(new) = symbol::canonical(wanted.as_bytes()) else { return SetSymbol::Invalid };
        let a = match self.check(name, password) {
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

    /// saveplayerdata.php. Returns false if the credentials are wrong.
    pub fn save_spells(&self, name: &str, password: &str, spell_data: &str) -> bool {
        match self.check(name, password) {
            Ok(Some(Ok(a))) => {
                // the game sends e.g. "2.,6,19,18"; it is echoed back in the login reply, so keep it short and clean
                let clean: String = spell_data.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ';' | '-')).take(256).collect();
                self.db.execute("UPDATE accounts SET spell_data = ?2 WHERE name = ?1", params![a.name, clean]).map(|n| n > 0).unwrap_or(false)
            }
            _ => false,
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
        assert!(matches!(a.login("Old", "nope", false), Login::WrongPassword));
        assert!(matches!(a.login("Old", "pw", false), Login::Ok(_)));
        let (_, stored, _) = a.row("Old").unwrap().unwrap();
        assert!(stored.starts_with("pbkdf2-sha256$"), "{stored}");
        assert!(matches!(a.login("Old", "pw", false), Login::Ok(_)), "still works after the upgrade");
        // limits on new accounts
        assert!(a.create("x".repeat(MAX_NEW_NAME + 1).as_str(), "pw", None).is_err());
        assert!(a.create(" padded", "pw", None).is_err());
        assert!(a.create("Long", &"p".repeat(MAX_PASSWORD + 1), None).is_err());
        assert!(matches!(a.login("Old", &"p".repeat(MAX_PASSWORD + 1), false), Login::WrongPassword));
        // spell data is reduced to what the game sends
        assert!(a.save_spells("Old", "pw", "2.,6,19,18\r\nEvil"));
        assert_eq!(a.get("Old").unwrap().unwrap().spell_data, "2.,6,19,18");
    }

    #[test]
    fn login_flow() {
        let a = Accounts::in_memory().unwrap();
        assert_eq!(a.login("deer", "pw", false), Login::Unknown);
        assert_eq!(Login::Unknown.response(), "Please register.\n");
        let acc = a.create("Deer", "pw", Some("FTiy")).unwrap();
        assert_eq!(acc.symbol, "FTiy");
        assert!(a.create("deer", "x", None).is_err(), "names are case-insensitive");
        assert!(a.create("other", "x", Some("FTiy")).is_err(), "symbols are unique");
        assert_eq!(a.login("deer", "nope", false), Login::WrongPassword);
        match a.login("DEER", "pw", false) {
            Login::Ok(x) => assert_eq!(Login::Ok(x).response(), "FTiy\n4\n0,0,0,0\n0\n"),
            l => panic!("{l:?}"),
        }
        assert!(a.save_spells("deer", "pw", "2.,6,19,18"));
        assert!(!a.save_spells("deer", "bad", "1,1,1,1"));
        assert_eq!(a.get("deer").unwrap().unwrap().spell_data, "2.,6,19,18");
        assert!(!a.get("deer").unwrap().unwrap().admin, "accounts start as non-admin");
        assert!(a.set_admin("deer", true).unwrap());
        assert!(a.is_admin("DEER"));
        a.world_save("ab", "graves", b"x\0").unwrap();
        a.world_save("ab", "graves", b"y\0").unwrap();
        assert_eq!(a.world_load().unwrap(), vec![("ab".to_string(), b"y\0".to_vec())]);
        assert!(a.set_password("deer", "new").unwrap());
        assert_eq!(a.login("deer", "pw", false), Login::WrongPassword);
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
        match a.login("newbie", "secret", true) {
            Login::Created(x) => assert!(valid_symbol(&x.symbol) && x.symbol.len() == 4),
            l => panic!("{l:?}"),
        }
        assert!(matches!(a.login("newbie", "secret", true), Login::Ok(_)));
        assert_eq!(a.login("newbie", "wrong", true), Login::WrongPassword);
        assert_eq!(a.login("x", "", true), Login::Unknown, "no account without a password");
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
            assert!(matches!(a.set_symbol("Stag", "pw", s), SetSymbol::Taken(_)), "player set {s}");
        }
        // the database itself refuses a duplicate, whatever the code above does
        assert!(a.db.execute("UPDATE accounts SET symbol = 'AQet' WHERE name = 'Stag'", []).is_err());
        // another glyph set draws other glyphs: a different symbol
        assert!(matches!(a.set_symbol("Stag", "pw", "3AQet"), SetSymbol::Changed { .. }));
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
        assert_eq!(a.set_symbol("deer", "pw", "1Ods7"), SetSymbol::Changed { old: "AQet".into(), new: "Ods7".into() });
        assert_eq!(a.login("Deer", "pw", false).response(), "Ods7\n4\n0,0,0,0\n0\n");
        assert_eq!(a.set_symbol("Deer", "pw", "Ods7"), SetSymbol::Unchanged("Ods7".into()));
        assert_eq!(a.set_symbol("Deer", "pw", "3Ods7"), SetSymbol::Changed { old: "Ods7".into(), new: "3Ods7".into() });
        assert_eq!(a.login("Deer", "pw", false).response(), "3Ods7\n4\n0,0,0,0\n0\n", "5 characters: the client accepts 4 or 5");
        // someone else's (in any spelling), wrong password, unknown name, bad format: nothing changes
        assert_eq!(a.set_symbol("Deer", "pw", "1BRfu"), SetSymbol::Taken("BRfu".into()));
        assert_eq!(a.set_symbol("Deer", "nope", "CSgv"), SetSymbol::BadLogin);
        assert_eq!(a.set_symbol("Nobody", "pw", "CSgv"), SetSymbol::BadLogin);
        assert_eq!(a.set_symbol("Deer", "pw", "zzzz"), SetSymbol::Invalid);
        assert_eq!(a.set_symbol("Deer", "pw", "5CSgv"), SetSymbol::Invalid);
        assert_eq!(a.set_symbol("Deer", "pw", "CSgv\r\nx"), SetSymbol::Invalid);
        assert_eq!(a.get("deer").unwrap().unwrap().symbol, "3Ods7");
        // the freed symbol can be taken by someone else
        assert!(matches!(a.set_symbol("Fawn", "pw2", "AQet"), SetSymbol::Changed { .. }));
        // the console's `account set <name> symbol` follows the same rules
        assert!(a.set_field("Fawn", "symbol", "zzzz").is_err());
        assert!(a.set_field("Fawn", "symbol", "3Ods7").is_err(), "taken");
        assert_eq!(a.set_field("Fawn", "symbol", "1AQet"), Ok(true), "its own symbol, other spelling");
        assert_eq!(a.get("fawn").unwrap().unwrap().symbol, "AQet");
        // an account whose old symbol isn't drawable (made before 0.5.0) still logs in with it
        a.db.execute("UPDATE accounts SET symbol = 'WxYz' WHERE name = 'Fawn'", []).unwrap();
        assert_eq!(a.login("Fawn", "pw2", false).response(), "WxYz\n4\n0,0,0,0\n0\n");
        assert!(matches!(a.set_symbol("Fawn", "pw2", "AQet"), SetSymbol::Changed { .. }));
    }
}
