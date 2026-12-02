use std::path::PathBuf;

use deermuda::config::Config;
use tracing_subscriber::EnvFilter;

const USAGE: &str = "deermuda [--config deermuda.toml] [--dump] [--allow-lan] [--udp-port N] [--http-bind ADDR] [--no-http]
       deermuda account ...   (manage login accounts; `deermuda account` for help)

Deermuda: a multiplayer server compatible with The Endless Forest 3.
  --config FILE    TOML config (default: deermuda.toml if present)
  --dump           log every datagram and message, decoded
  --dump-messages  log decoded messages only (no frames)
  --allow-lan      accept game traffic from other machines (default: this machine only)
  --log FILE       also append the log to FILE
While running, type `help` for console commands (who, kick, world, account ...).
Log level: RUST_LOG (default info).";

fn account_cmd(args: Vec<String>) -> i32 {
    let mut args = args;
    let mut db = None;
    if let Some(i) = args.iter().position(|a| a == "--db") {
        if i + 1 < args.len() {
            db = Some(PathBuf::from(args.remove(i + 1)));
        }
        args.remove(i);
    }
    let db = db.unwrap_or_else(|| {
        Some(PathBuf::from("deermuda.toml")).filter(|p| p.is_file()).and_then(|p| Config::load(&p).ok()).map(|c| c.accounts.db).unwrap_or_else(|| PathBuf::from("deermuda-accounts.sqlite"))
    });
    if let Some(old) = deermuda::accounts::adopt_legacy_db(&db) {
        eprintln!("renamed {} to {} (the default name before 0.4.0)", old.display(), db.display());
    }
    let a = match deermuda::accounts::Accounts::open(&db) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cannot open {}: {e}", db.display());
            return 1;
        }
    };
    let s: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    match deermuda::console::account(&a, &s) {
        Ok(m) => {
            println!("{m}\n(database: {})", db.display());
            0
        }
        Err(e) => {
            eprintln!("{e}\n\nusage: deermuda account <command> [--db FILE]");
            1
        }
    }
}
fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().map(|s| s.as_str()) == Some("account") {
        std::process::exit(account_cmd(all[1..].to_vec()));
    }
    let mut args = std::env::args().skip(1);
    let mut cfg_path: Option<PathBuf> = None;
    let mut overrides: Vec<(String, Option<String>)> = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "--config" => cfg_path = args.next().map(PathBuf::from),
            "--dump" | "--dump-messages" | "--allow-lan" | "--no-http" => overrides.push((a, None)),
            "--udp-port" | "--http-bind" | "--log" => {
                let v = args.next();
                if v.is_none() {
                    eprintln!("missing value for {a}\n{USAGE}");
                    std::process::exit(2);
                }
                overrides.push((a, v));
            }
            other => {
                eprintln!("unknown argument {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let mut cfg = match cfg_path.or_else(|| Some(PathBuf::from("deermuda.toml")).filter(|p| p.is_file())) {
        Some(p) => match Config::load(&p) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        },
        None => Config::default(),
    };
    for (k, v) in overrides {
        match k.as_str() {
            "--dump" => cfg.server.dump = true,
            "--dump-messages" => cfg.server.dump_messages = true,
            "--log" => cfg.server.log_file = v.unwrap(),
            "--allow-lan" => cfg.udp.allow_lan = true,
            "--no-http" => cfg.http.enabled = false,
            "--udp-port" => match v.unwrap().parse() {
                Ok(p) => cfg.udp.port = p,
                Err(_) => {
                    eprintln!("bad --udp-port");
                    std::process::exit(2);
                }
            },
            "--http-bind" => cfg.http.bind = v.unwrap(),
            _ => {}
        }
    }
    // Environment overrides (handy for containers)
    // comma-separated reverse proxy addresses (e.g. nginx in front of a container)
    if let Ok(list) = std::env::var("DEERMUDA_TRUSTED_PROXIES") {
        cfg.http.trusted_proxies = list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    }
    // players choosing their own symbol: true/false (also 1/0, on/off, yes/no)
    if let Ok(v) = std::env::var("DEERMUDA_CUSTOM_SYMBOLS") {
        match deermuda::config::parse_switch(&v) {
            Some(b) => cfg.accounts.custom_symbols = b,
            None => {
                eprintln!("DEERMUDA_CUSTOM_SYMBOLS={v:?}: use true or false");
                std::process::exit(2);
            }
        }
    }
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_file = Some(cfg.server.log_file.trim().to_string()).filter(|s| !s.is_empty());
    match log_file {
        Some(f) => {
            if let Some(dir) = std::path::Path::new(&f).parent().filter(|d| !d.as_os_str().is_empty()) {
                let _ = std::fs::create_dir_all(dir);
            }
            let file = match std::fs::OpenOptions::new().create(true).append(true).open(&f) {
                Ok(file) => std::sync::Arc::new(std::sync::Mutex::new(file)),
                Err(e) => {
                    eprintln!("cannot open log file {f}: {e}");
                    std::process::exit(2);
                }
            };
            tracing_subscriber::fmt().with_env_filter(filter).with_target(false).with_ansi(false).with_writer(Tee(file)).init();
        }
        None => tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init(),
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    if let Err(e) = rt.block_on(deermuda::run::run(cfg)) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Log writer: terminal + file.
#[derive(Clone)]
struct Tee(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

struct TeeWriter(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stdout().write_all(buf);
        if let Ok(mut f) = self.0.lock() {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stdout().flush();
        if let Ok(mut f) = self.0.lock() {
            let _ = f.flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Tee {
    type Writer = TeeWriter;
    fn make_writer(&'a self) -> TeeWriter {
        TeeWriter(self.0.clone())
    }
}