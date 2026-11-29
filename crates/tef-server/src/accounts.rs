//! Player accounts (SQLite), standing in for the original website's registration database.
//!
//! The client logs in over plain HTTP: `register/logingetdata.php?name=<n>&pass=<p>`. The reply is parsed by
//! TextFilter channels in `engine/network/Player/LoginRequest.cgr`, rows split on `\n`:
//!   row 0: the player's 4-letter symbol (the login counts as correct iff its length is 4 or 5),
//!          or `Wrong password.` / `Please register.`
//!   row 1: age (integer; 4 = adult, what every player had in the captured session)
//!   row 2: spell data, entries split on `;`, columns `antlers,mask,skin,body`
//!   row 3: festival ticket (`0` = none)
//! Spells are saved with `register/saveplayerdata.php?name=<n>&pass=<p>&spellData=<a,m,s,b>`.

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

pub const DEFAULT_AGE: i64 = 4;
pub const DEFAULT_SPELLS: &str = "0,0,0,0";
pub const NO_TICKET: &str = "0";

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
            Login::WrongPassword => "Wrong password.\n".into(),
            Login::Unknown => "Please register.\n".into(),
        }
    }
}

pub struct Accounts {
    db: Connection,
}

fn hash(salt: &str, password: &str) -> String {
    let d = Sha256::digest(format!("{salt}:{password}").as_bytes());
    tef_proto::wire::hex(&d[..])
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// Symbols are drawn as text in the ID-symbol font; the real ones were 4 ASCII letters (e.g. as seen in graph defaults).
fn random_symbol() -> String {
    const L: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut x = random_u64();
    (0..4)
        .map(|_| {
            let c = L[(x % L.len() as u64) as usize] as char;
            x /= L.len() as u64;
            c
        })
        .collect()
}

pub fn valid_symbol(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|c| c.is_ascii_alphabetic())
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

    fn symbol_taken(&self, s: &str) -> rusqlite::Result<bool> {
        Ok(self.db.query_row("SELECT COUNT(*) FROM accounts WHERE symbol = ?1", params![s], |r| r.get::<_, i64>(0))? > 0)
    }

    /// Create an account. A random unused symbol is chosen unless one is given.
    pub fn create(&self, name: &str, password: &str, symbol: Option<&str>) -> Result<Account, String> {
        if !valid_name(name) {
            return Err("invalid name".into());
        }
        if self.get(name).map_err(|e| e.to_string())?.is_some() {
            return Err(format!("account {name:?} already exists"));
        }
        let symbol = match symbol {
            Some(s) if !valid_symbol(s) => return Err("a symbol is 4 letters A-Z / a-z".into()),
            Some(s) if self.symbol_taken(s).map_err(|e| e.to_string())? => return Err(format!("symbol {s} is taken")),
            Some(s) => s.to_string(),
            None => loop {
                let s = random_symbol();
                if !self.symbol_taken(&s).map_err(|e| e.to_string())? {
                    break s;
                }
            },
        };
        let salt = format!("{:016x}", random_u64());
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
        let salt = format!("{:016x}", random_u64());
        Ok(self.db.execute("UPDATE accounts SET salt = ?2, hash = ?3 WHERE name = ?1", params![name, salt, hash(&salt, password)])? > 0)
    }

    pub fn set_field(&self, name: &str, field: &str, value: &str) -> Result<bool, String> {
        let col = match field {
            "symbol" if valid_symbol(value) => "symbol",
            "symbol" => return Err("a symbol is 4 letters A-Z / a-z".into()),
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
        Ok(self.row(name)?.map(|(salt, h, a)| if hash(&salt, password) == h { Ok(a) } else { Err(()) }))
    }

    pub fn login(&self, name: &str, password: &str, auto_register: bool) -> Login {
        match self.check(name, password) {
            Ok(Some(Ok(a))) => {
                let _ = self.db.execute("UPDATE accounts SET last_login = strftime('%s','now') WHERE name = ?1", params![a.name]);
                Login::Ok(a)
            }
            Ok(Some(Err(()))) => Login::WrongPassword,
            Ok(None) if auto_register && valid_name(name) && !password.is_empty() => match self.create(name, password, None) {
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

    /// saveplayerdata.php. Returns false if the credentials are wrong.
    pub fn save_spells(&self, name: &str, password: &str, spell_data: &str) -> bool {
        match self.check(name, password) {
            Ok(Some(Ok(a))) => {
                let clean: String = spell_data.chars().filter(|c| !c.is_control()).take(4096).collect();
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
    }
}
