//! Admin commands, shared by the offline CLI (`tef-server account ...`) and the live console of a running server
//! (type commands into its terminal, or `docker attach`).

use std::time::Instant;

use crate::accounts::Accounts;
use crate::server::Server;

pub const ACCOUNT_HELP: &str = "account list
account add <name> <password> [symbol]      symbol: 4 letters A-Z/a-z (random if omitted)
account passwd <name> <password>
account set <name> <symbol|age|spells|ticket> <value>
account admin <name> <on|off>
account del <name>";

pub const LIVE_HELP: &str = "who                             connected players (slot, account, symbol)
kick <slot>                     disconnect a player
world                           server-owned world state and its values
world set <name> <value>        set and broadcast (text: \\n for new lines; value: number; matrix: 16 numbers)
world clear <name>              forget a value (players keep theirs until they reconnect)
account ...                     same as the `tef-server account` CLI (see `account`)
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
        ["passwd", name, pass] => found(a.set_password(name, pass).map_err(e)?, "password changed"),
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
    fn account_commands() {
        let a = Accounts::in_memory().unwrap();
        assert!(account(&a, &["add", "Deer", "pw", "FTiy"]).unwrap().contains("FTiy"));
        assert!(account(&a, &["admin", "deer", "on"]).is_ok());
        assert!(account(&a, &["list"]).unwrap().contains("yes"));
        assert!(account(&a, &["admin", "nobody", "on"]).is_err());
        assert!(account(&a, &["admin", "deer", "maybe"]).is_err());
        assert!(account(&a, &[]).is_err());
    }
}
