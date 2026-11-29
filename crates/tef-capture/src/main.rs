//! tef-capture: a logging stub for The Endless Forest 3 client.
//!
//! * HTTP (default 127.0.0.1:80): serves files from `serve/` (GET and HEAD) so the client's bootstrap
//!   requests (`server_ip.txt`, `ticket.txt`, ...) succeed over plain HTTP. Unknown paths get a 404 and are logged.
//! * UDP (default 127.0.0.1:25857): logs every datagram (hex) and replies with nothing.
//!
//! Usage: tef-capture [--bind 127.0.0.1] [--http-port 80] [--udp-port 25857] [--serve serve] [--log captures/stub.log]

use std::{
    fs::OpenOptions,
    io::Write,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
};

struct Config {
    bind: String,
    http_port: u16,
    udp_port: u16,
    serve: PathBuf,
    log: PathBuf,
}

#[derive(Clone)]
struct Logger(Arc<Mutex<std::fs::File>>);

impl Logger {
    fn new(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let f = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self(Arc::new(Mutex::new(f))))
    }

    fn line(&self, msg: &str) {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let line = format!("{}.{:03} {}", ms / 1000, ms % 1000, msg);
        println!("{line}");
        if let Ok(mut f) = self.0.lock() {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn parse_args() -> Config {
    let mut c = Config {
        bind: "127.0.0.1".into(),
        http_port: 80,
        udp_port: 25857,
        serve: PathBuf::from("serve"),
        log: PathBuf::from("captures/stub.log"),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = |name: &str| args.next().unwrap_or_else(|| panic!("missing value for {name}"));
        match a.as_str() {
            "--bind" => c.bind = val("--bind"),
            "--http-port" => c.http_port = val("--http-port").parse().expect("bad --http-port"),
            "--udp-port" => c.udp_port = val("--udp-port").parse().expect("bad --udp-port"),
            "--serve" => c.serve = PathBuf::from(val("--serve")),
            "--log" => c.log = PathBuf::from(val("--log")),
            other => panic!("unknown argument {other}"),
        }
    }
    c
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

/// Map a request path to a file under `root`, refusing anything that escapes it.
fn resolve(root: &Path, url_path: &str) -> Option<PathBuf> {
    let path = url_path.split(['?', '#']).next()?;
    let rel = Path::new(path.trim_start_matches('/'));
    let mut out = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => out.push(p),
            _ => return None,
        }
    }
    Some(out)
}

async fn handle_http(mut sock: TcpStream, peer: SocketAddr, root: PathBuf, log: Logger) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        match sock.read(&mut tmp).await {
            Ok(0) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return,
        }
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let first = text.lines().next().unwrap_or("").to_string();
    let headers: Vec<&str> = text.lines().skip(1).take_while(|l| !l.is_empty()).collect();
    log.line(&format!("HTTP {peer} {first} | {}", headers.join(" | ")));

    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let head_only = method.eq_ignore_ascii_case("HEAD");

    let (status, body, ctype): (&str, Vec<u8>, &str) = if !(method.eq_ignore_ascii_case("GET") || head_only) {
        ("405 Method Not Allowed", b"method not allowed".to_vec(), "text/plain")
    } else {
        match resolve(&root, target).and_then(|p| std::fs::read(p).ok()) {
            Some(data) => ("200 OK", data, "text/plain"),
            None => {
                log.line(&format!("HTTP 404 for {target}"));
                ("404 Not Found", b"not found".to_vec(), "text/plain")
            }
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nServer: tef-capture\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    if !head_only {
        let _ = sock.write_all(&body).await;
    }
    let _ = sock.shutdown().await;
    log.line(&format!("HTTP -> {peer} {status} ({} bytes)", body.len()));
}

async fn run_http(addr: String, root: PathBuf, log: Logger) -> std::io::Result<()> {
    let listener = TcpListener::bind(&addr).await?;
    log.line(&format!("HTTP listening on {addr}, serving {}", root.display()));
    loop {
        let (sock, peer) = listener.accept().await?;
        tokio::spawn(handle_http(sock, peer, root.clone(), log.clone()));
    }
}

async fn run_udp(addr: String, log: Logger) -> std::io::Result<()> {
    let sock = UdpSocket::bind(&addr).await?;
    log.line(&format!("UDP listening on {addr} (logging only, sending nothing)"));
    let mut buf = vec![0u8; 65535];
    loop {
        let (n, peer) = sock.recv_from(&mut buf).await?;
        log.line(&format!("UDP {peer} len={n} {}", hex(&buf[..n])));
    }
}

#[tokio::main]
async fn main() {
    let cfg = parse_args();
    let log = Logger::new(&cfg.log).expect("cannot open log file");
    log.line(&format!("tef-capture starting; log file {}", cfg.log.display()));
    let http = tokio::spawn(run_http(format!("{}:{}", cfg.bind, cfg.http_port), cfg.serve.clone(), log.clone()));
    let udp = tokio::spawn(run_udp(format!("{}:{}", cfg.bind, cfg.udp_port), log.clone()));
    tokio::select! {
        r = http => log.line(&format!("HTTP task ended: {r:?}")),
        r = udp => log.line(&format!("UDP task ended: {r:?}")),
        _ = tokio::signal::ctrl_c() => log.line("ctrl-c, exiting"),
    }
}
