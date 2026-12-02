//! Admin commands, shared by the offline CLI (`deermuda account ...`) and the live console of a running server
//! (type commands into its terminal, or `docker attach`).

use std::time::Instant;

use crate::accounts::Accounts;
use crate::server::Server;

pub const ACCOUNT_HELP: &str = "account list
account add <name> <password> [symbol]      symbol: A-O, P-Z/a-d, e-s, t-z/0-7 (e.g. AQet), optionally glyph set 2-4 first (2AQet); random if omitted
account passwd <name> <password>              also logs the account out of every launcher
account logout <name>                         log the account out of every launcher (e.g. a lost PC)
account set <name> <symbol|age|spells|ticket> <value>
account admin <name> <on|off>
account del <name>";

pub const LIVE_HELP: &str = "who                             connected players (slot, account, symbol)
kick <slot>                     disconnect a player
world                           server-owned world state and its values
world set <name> <value>        set and broadcast (text: \\n for new lines; value: number; matrix: 16 numbers)
world clear <name>              forget a value (players keep theirs until they reconnect)
power list                      author powers (night, rain, music, present, lightning, news, ...)
power <name> [value] [at <slot>] [as <slot>] [text ...]   trigger one for everyone
power status                    which author variables the clients registered (diagnostics)
power reset                     default persistent power state (day, no weather)
account ...                     same as the `deermuda account` CLI (see `account`)
shutdown                        disconnect everyone and stop
help";

/// Account commands. `args` excludes the leading "account".
pub fn account(a: &Accounts, args: &[&str]) -> Result<String, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let found = |ok: bool, msg: &str| if ok { Ok(msg.to_string()) } else { Err("no such account".to_string()) };
    match args {
        ["list"] => {
            let l = a.list().map_err(e)?;
            let mut out = format!("{:<24} {:<6} {:>3}  {:<20} {:<6} admin\n", "name", "symbol", "age", "spells", "ticket");
            for x in &l {
                out.push_str(&format!("{:<24} {:<6} {:>3}  {:<20} {:<6} {}\n", x.name, x.symbol, x.age, x.spell_data, x.ticket, if x.admin { "yes" } else { "" }));
            }
            out.push_str(&format!("{} account(s)", l.len()));
            Ok(out)
        }
        ["add", name, pass] => a.create(name, pass, None).map(|x| format!("created {} with symbol {}", x.name, x.symbol)),
        ["add", name, pass, sym] => a.create(name, pass, Some(sym)).map(|x| format!("created {} with symbol {}", x.name, x.symbol)),
        ["passwd", name, pass] => found(a.set_password(name, pass).map_err(e)?, "password changed; every launcher logged out"),
        ["logout", name] => {
            a.get(name).map_err(e)?.ok_or("no such account")?;
            Ok(format!("{} launcher session(s) ended", a.close_sessions(name).map_err(e)?))
        }
        ["set", name, field, value] => found(a.set_field(name, field, value)?, &format!("{field} updated")),
        ["admin", name, flag] => {
            let on = match flag.to_ascii_lowercase().as_str() {
                "on" | "yes" | "true" | "1" => true,
                "off" | "no" | "false" | "0" => false,
                _ => return Err("account admin <name> <on|off>".into()),
            };
            found(a.set_admin(name, on).map_err(e)?, if on { "admin granted" } else { "admin revoked" })
        }
        ["del", name] => found(a.delete(name).map_err(e)?, "deleted"),
        _ => Err(ACCOUNT_HELP.into()),
    }
}

pub enum Outcome {
    Reply(String),
    Shutdown,
}

/// A console line as it may appear in the log: passwords of `account add|passwd` replaced by `***`.
pub fn loggable(line: &str) -> String {
    let w = words(line);
    let mut out: Vec<String> = w.clone();
    if w.first().is_some_and(|x| x.eq_ignore_ascii_case("account")) {
        if let Some(sub) = w.get(1).map(|s| s.to_ascii_lowercase()) {
            if (sub == "add" || sub == "passwd") && out.len() > 3 {
                out[3] = "***".into();
            }
        }
    }
    out.join(" ")
}

/// Split a console line into words; "double quotes" group words.
pub fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `power <name|number> [value] [at <slot>] [as <slot>] [text ...]`
fn power(server: &mut Server, name: &str, rest: &[&str], now: Instant) -> Result<String, String> {
    let p = crate::author::find(name).ok_or_else(|| format!("no power {name:?}; `power list`"))?;
    let mut value: Option<f32> = None;
    let (mut at, mut as_row, mut text) = (None::<usize>, None::<usize>, None::<String>);
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            "at" | "as" => {
                let slot: usize = rest.get(i + 1).and_then(|s| s.parse().ok()).ok_or_else(|| format!("`{}` needs a slot number", rest[i]))?;
                if rest[i] == "at" {
                    at = Some(slot);
                } else {
                    as_row = Some(slot);
                }
                i += 2;
            }
            "text" => {
                text = Some(rest[i + 1..].join(" "));
                break;
            }
            w => match w.parse::<f32>() {
                Ok(v) if value.is_none() => {
                    value = Some(v);
                    i += 1;
                }
                _ if p.text => {
                    text = Some(rest[i..].join(" "));
                    break;
                }
                _ => return Err(format!("unexpected {w:?}")),
            },
        }
    }
    let value = value.unwrap_or_else(|| crate::author::default_value(p));
    // where: the given slot's deer, else the first player's, else the world origin
    let slot = at.or_else(|| server.q3d.occupied_slots().first().copied());
    let matrix = slot.and_then(|s| server.q3d.player_value("Deer matrix", s)).map(|m| m.to_vec());
    if p.at_position && at.is_some() && matrix.is_none() {
        return Err(format!("no position known for slot {}", at.unwrap()));
    }
    let Some(author) = server.author.as_mut() else { return Err("author powers need the game's networkValues.cgr ([game] dir)".into()) };
    author.fire(&mut server.q3d, now, p, value, text.as_deref(), matrix, as_row)
}

/// A command typed into a running server.
pub fn live(server: &mut Server, accounts: Option<&std::sync::Mutex<Accounts>>, line: &str, now: Instant) -> Outcome {
    let w = words(line);
    let a: Vec<&str> = w.iter().map(|s| s.as_str()).collect();
    let r: Result<String, String> = match a.as_slice() {
        [] => Ok(String::new()),
        ["help"] | ["?"] => Ok(LIVE_HELP.into()),
        ["shutdown"] | ["quit"] | ["exit"] => return Outcome::Shutdown,
        ["who"] | ["players"] => {
            let list = server.q3d.who();
            let mut out = format!("{:>4}  {:<8}  {:<20} {:<20} symbol\n", "slot", "dpnid", "computer", "account");
            for (slot, dpnid, name, account, symbol) in &list {
                let admin = match (accounts, account) {
                    (Some(db), Some(acc)) if db.lock().map(|d| d.is_admin(acc)).unwrap_or(false) => " (admin)",
                    _ => "",
                };
                out.push_str(&format!(
                    "{slot:>4}  {dpnid:08x}  {:<20} {:<20} {}{admin}\n",
                    name,
                    account.as_deref().unwrap_or("-"),
                    symbol.as_deref().map(|s| s.replace(['\r', '\n'], " ")).unwrap_or_else(|| "-".into())
                ));
            }
            out.push_str(&format!("{} player(s), {} items registered", list.len(), server.q3d.item_count()));
            Ok(out)
        }
        ["kick", slot] => match slot.parse::<usize>().ok().and_then(|s| server.q3d.dpnid_of_slot(s)) {
            Some(d) => {
                server.host.disconnect(now, d);
                Ok(format!("disconnecting slot {slot}"))
            }
            None => Err(format!("no player in slot {slot}")),
        },
        ["world"] | ["world", "list"] => {
            let vars = server.q3d.world_vars();
            let mut out = String::new();
            let mut shown = 0;
            for v in &vars {
                if let Some(val) = server.q3d.value_of(&v.guid) {
                    out.push_str(&format!("{:<40} = {}\n", v.name, v.kind.display(val)));
                    shown += 1;
                }
            }
            out.push_str(&format!("{shown} of {} world variables have a value", vars.len()));
            if vars.len() > shown {
                out.push_str(" (`world all` lists every name)");
            }
            Ok(out)
        }
        ["world", "all"] => Ok(server.q3d.world_vars().iter().map(|v| format!("{} ({:?})", v.name, v.kind)).collect::<Vec<_>>().join("\n")),
        ["power"] | ["power", "list"] | ["powers"] => Ok(crate::author::help()),
        ["power", "status"] => match server.author.as_ref() {
            Some(a) => Ok(a.status(&server.q3d)),
            None => Err("author powers need the game's networkValues.cgr ([game] dir)".into()),
        },
        ["power", "reset"] => match server.author.as_ref() {
            Some(a) => a.reset_state(&mut server.q3d),
            None => Err("author powers need the game's networkValues.cgr ([game] dir)".into()),
        },
        ["power", name, rest @ ..] => power(server, name, rest, now),
        ["world", "set", name, value] => match server.q3d.world_var(name) {
            Some(v) => v.kind.encode(value).map(|b| {
                server.q3d.set_world(v.guid, b);
                format!("{} set", v.name)
            }),
            None => Err(format!("no world variable {name:?} (`world all`)")),
        },
        ["world", "clear", name] => match server.q3d.world_var(name) {
            Some(v) => {
                server.q3d.set_world(v.guid, Vec::new());
                Ok(format!("{} cleared", v.name))
            }
            None => Err(format!("no world variable {name:?}")),
        },
        ["account", rest @ ..] => match accounts {
            Some(db) => {
                let db = db.lock().unwrap_or_else(|e| e.into_inner());
                account(&db, rest)
            }
            None => Err("accounts are disabled ([accounts] enabled = false)".into()),
        },
        _ => Err(format!("unknown command {:?}; try `help`", a[0])),
    };
    Outcome::Reply(match r {
        Ok(s) => s,
        Err(e) => format!("error: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_splitting() {
        assert_eq!(words(r#"world set graves "a b\nc""#), vec!["world", "set", "graves", r"a b\nc"]);
        assert_eq!(words(r#"world set message """#), vec!["world", "set", "message", ""]);
        assert!(words("   ").is_empty());
    }

    #[test]
    fn passwords_not_logged() {
        assert_eq!(loggable("account add Deer secret FTiy"), "account add Deer *** FTiy");
        assert_eq!(loggable("account passwd Deer secret"), "account passwd Deer ***");
        assert_eq!(loggable("power night 0.8"), "power night 0.8");
    }

    #[test]
    fn account_commands() {
        let a = Accounts::in_memory().unwrap();
        assert!(account(&a, &["add", "Deer", "pw", "FTiy"]).unwrap().contains("FTiy"));
        assert!(account(&a, &["admin", "deer", "on"]).is_ok());
        assert!(account(&a, &["list"]).unwrap().contains("yes"));
        assert!(account(&a, &["admin", "nobody", "on"]).is_err());
        assert!(account(&a, &["admin", "deer", "maybe"]).is_err());
        assert!(account(&a, &[]).is_err());
        assert!(matches!(a.open_session("Deer", "pw", false), crate::accounts::Session::Opened { .. }));
        assert_eq!(account(&a, &["logout", "deer"]).unwrap(), "1 launcher session(s) ended");
        assert_eq!(a.session_count("Deer"), 0);
        assert!(account(&a, &["logout", "nobody"]).is_err());
    }
}
