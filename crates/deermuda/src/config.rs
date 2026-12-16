use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerCfg,
    pub udp: UdpCfg,
    pub http: HttpCfg,
    pub q3d: Q3dCfg,
    pub accounts: AccountsCfg,
    pub game: GameCfg,
    pub author: AuthorCfg,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthorCfg {
    /// Where the author deer stand for the twin gods / god sphere: [x, y, z]. None = where the latest joining
    /// player first appeared.
    pub spawn: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccountsCfg {
    /// Serve the register/*.php login endpoints.
    pub enabled: bool,
    /// SQLite file with the accounts.
    pub db: PathBuf,
    /// A login with an unknown name creates the account (with a random symbol).
    pub auto_register: bool,
    /// Players may choose their own symbol (Deermuda-Client-Launcher's "Set symbol").
    pub custom_symbols: bool,
    /// Players may choose their set (the spells their deer wears) in Deermuda-Client-Launcher, from a set file on
    /// their computer. Only the four numbers reach the server, checked like the game's own "save set" (which is
    /// always taken).
    pub custom_sets: bool,
    /// A new account's deer is a fawn for this many days (the login reply says age 2, then 4). 0 = new accounts start
    /// as adults. Players can opt out when their account is made (the launcher's "Start as fawn" checkbox).
    pub fawn_days: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GameCfg {
    /// Game install, read (never written) for the network variable table in networkValues.cgr.
    pub dir: PathBuf,
    /// Refuse to start without that table (it is what lets the server check client writes). On for public servers.
    pub require_tables: bool,
}

impl Default for AccountsCfg {
    fn default() -> Self {
        AccountsCfg {
            enabled: true,
            db: PathBuf::from("deermuda-accounts.sqlite"),
            auto_register: true,
            custom_symbols: true,
            custom_sets: true,
            fawn_days: deermuda_interop::login::DEFAULT_FAWN_DAYS,
        }
    }
}
impl Default for GameCfg {
    fn default() -> Self {
        GameCfg { dir: PathBuf::from(deermuda_interop::install::DEFAULT_DIR), require_tables: false }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerCfg {
    /// DirectPlay session name (shown nowhere in the game as far as we know).
    pub session_name: String,
    /// Name of the host player in the DirectPlay name table.
    pub host_player_name: String,
    /// Log every datagram and message in both directions, decoded.
    pub dump: bool,
    /// Log decoded Quest3D/DirectPlay messages but not individual frames (quieter than dump).
    pub dump_messages: bool,
    /// Also write the log to this file (empty = terminal only).
    pub log_file: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UdpCfg {
    /// Must not be 127.0.0.1: DirectPlay rewrites a loopback target to the machine's LAN address, so the client's
    /// packets arrive on the LAN interface even when the client was pointed at 127.0.0.1.
    pub bind: String,
    pub port: u16,
    /// false: only accept datagrams from this machine's own addresses. true: accept from the LAN too.
    pub allow_lan: bool,
    /// Game sessions from one IP address at most (players behind one router share an address). 0 = unlimited.
    pub max_per_ip: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpCfg {
    pub enabled: bool,
    pub bind: String,
    /// The server's key for Deermuda-Client-Launcher's encrypted connection (TLS 1.3, the only way to log in). Made
    /// on first start; keep it: players' launchers remember it.
    pub tls_key: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Q3dCfg {
    pub player_control_updates: bool,
    pub time_offset: f64,
    /// Player slots announced to every client (see Q3dConfig::slots). Max 122.
    pub slots: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config { server: ServerCfg::default(), udp: UdpCfg::default(), http: HttpCfg::default(), q3d: Q3dCfg::default(), accounts: AccountsCfg::default(), game: GameCfg::default(), author: AuthorCfg::default() }
    }
}
impl Default for ServerCfg {
    fn default() -> Self {
        ServerCfg { session_name: "Deermuda".into(), host_player_name: "Deermuda".into(), dump: false, dump_messages: false, log_file: String::new() }
    }
}
impl Default for UdpCfg {
    fn default() -> Self {
        UdpCfg { bind: "0.0.0.0".into(), port: deermuda_interop::session::GAME_PORT, allow_lan: false, max_per_ip: 8 }
    }
}
impl Default for HttpCfg {
    fn default() -> Self {
        HttpCfg { enabled: true, bind: "127.0.0.1:80".into(), tls_key: PathBuf::from("deermuda-tls.key") }
    }
}
impl Default for Q3dCfg {
    fn default() -> Self {
        Q3dCfg { player_control_updates: true, time_offset: 0.0, slots: deermuda_interop::session::DEFAULT_SLOTS }
    }
}

/// An on/off value from an environment variable: true/false, 1/0, on/off, yes/no (any case).
pub fn parse_switch(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Some(true),
        "false" | "0" | "off" | "no" => Some(false),
        _ => None,
    }
}

impl Config {
    pub fn load(path: &std::path::Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("bad config {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn example_config_parses() {
        let c: Config = toml::from_str(include_str!("../../../deermuda.example.toml")).unwrap();
        assert_eq!(c.udp.port, 25857);
        assert!(!c.udp.allow_lan);
        assert_eq!(c.author.spawn, None);
        let s: Config = toml::from_str("[author]\nspawn = [150.0, 0.5, -60]").unwrap();
        assert_eq!(s.author.spawn, Some([150.0, 0.5, -60.0]));
        let d: Config = toml::from_str(include_str!("../../../docker/deermuda.docker.toml")).unwrap();
        assert_eq!((d.http.bind.as_str(), d.udp.allow_lan, d.game.dir.to_str().unwrap()), ("0.0.0.0:8080", true, "/data/game"));
        assert!(d.game.require_tables && d.server.log_file.is_empty());
        assert!(c.accounts.custom_symbols && d.accounts.custom_symbols);
        assert_eq!((c.http.tls_key.to_str().unwrap(), d.http.tls_key.to_str().unwrap()), ("deermuda-tls.key", "/data/deermuda-tls.key"));
        // removed in 0.6.0 (no reverse-proxy support; logins only through the launcher, always encrypted): an old
        // config names the line to remove instead of being half-applied
        for old in ["[http]\ntrusted_proxies = [\"127.0.0.1\"]", "[http]\ntls = false", "[accounts]\nplain_login = true"] {
            let key = old.split('\n').nth(1).unwrap().split(' ').next().unwrap();
            assert!(toml::from_str::<Config>(old).unwrap_err().to_string().contains(key), "{old}");
        }
        let off: Config = toml::from_str("[accounts]\ncustom_symbols = false").unwrap();
        assert!(!off.accounts.custom_symbols && off.accounts.auto_register && off.accounts.custom_sets);
        assert!(c.accounts.custom_sets && d.accounts.custom_sets);
        let no_sets: Config = toml::from_str("[accounts]\ncustom_sets = false").unwrap();
        assert!(!no_sets.accounts.custom_sets && no_sets.accounts.custom_symbols);
        assert_eq!((c.accounts.fawn_days, d.accounts.fawn_days, off.accounts.fawn_days), (30, 30, 30));
        let adults: Config = toml::from_str("[accounts]\nfawn_days = 0").unwrap();
        assert_eq!(adults.accounts.fawn_days, 0);
        assert_eq!(["TRUE", " 1", "on", "Yes"].map(parse_switch), [Some(true); 4]);
        assert_eq!(["false", "0", "OFF", "no"].map(parse_switch), [Some(false); 4]);
        assert_eq!(parse_switch("maybe"), None);
        assert_eq!(parse_switch(""), None);
    }
}
