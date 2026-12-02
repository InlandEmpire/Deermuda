# Security notes for running Deermuda on the internet

Deermuda is meant to be reachable by strangers: anyone with a patched game client and your address. This page
covers what the server protects against, what it cannot, and how it was checked. Deployment steps are in
[DOCKER.md](DOCKER.md).

## What is exposed
| Port | Protocol | What answers | Who uses it |
|---|---|---|---|
| UDP 25857 | DirectPlay 8 (the game's own protocol) | the game session | every player, all game traffic |
| TCP 80 (8080 in the container) | plain HTTP | login, spell saving | each login (a few requests) |

There is no web page, no admin API and no remote console. Admin rights and author powers exist only in the server
console (stdin; `docker attach`).

## Protections

### Game traffic (DirectPlay / Quest3D)
- **Parsing.** Every parser is total: malformed input is dropped, never a crash. A test feeds 20,000 random datagrams
  from 300 addresses. The code has no `unsafe` (`#![forbid(unsafe_code)]` in every crate).
- **Reflection.** Unanswered packets can't be used to flood a third party:
  - Enum queries are answered at most 10 times per 10 s per source address and 50 times per second in total.
  - No reply is larger than the packet that caused it.
- **Session limits:**
  - at most 60 sessions (one per player slot);
  - at most 8 from one address;
  - at most 32 half-open handshakes;
  - idle sessions are dropped after 70 s;
  - messages are limited to 1 MB.
- **Who may write what.** A client may only change its own player row: its deer, actions, appearance and so on.
  The server ignores writes from clients to:
  - other players' variables;
  - the server-owned world state (graves, souls, messages);
  - the author rows, so a modified client cannot trigger author powers such as a black screen for everyone;
  - its own login symbol, which only the server sets. A client may only reset it to the guest value.

  Ownership claims are checked the same way.
- **Login symbols.** A symbol is only published if a successful web login produced it in the last 10 minutes. Each
  login's symbol can be claimed once, so nobody can wear someone else's symbol.
- **Privacy.** Each player's login name and login messages stay on the server. They are never relayed to other
  players.
- **Resource budgets:**
  - 256 unregistered-item ids per player (a real client uses 1);
  - 64 group names;
  - 16 KB per value;
  - 2 MB of large-package data per player and 32 MB in total, released when that player leaves.

### HTTP
- **Connections:** at most 128 open, 16 per address.
- **Slow and stalling clients:**
  - a request head must arrive completely within 20 s, and may be at most 16 KB;
  - responses must be sent within 30 s;
  - at most 100 requests per connection.
- **Behind a reverse proxy:** `X-Forwarded-For` / `X-Real-IP` are only believed from addresses in
  `[http] trusted_proxies` (or `DEERMUDA_TRUSTED_PROXIES`). The rightmost entry is used, the one the proxy added, so
  a client can't pick its own address. A whole network may be trusted (for nginx in a Docker container, whose address
  changes), but only a private one (10.x, 172.16–31.x, 192.168.x, 127.x, fc00::/7). The server refuses to start
  with a public network or `0.0.0.0/0`. Everyone else's headers are ignored.
- **Methods and paths:** GET and HEAD for the login and spell-saving endpoints, POST only for
  `/deermuda/symbol` (below). No files are served; every other path is a 404.
- **Request bodies:** at most 1 KB, and they must arrive within the same 20 s as the head. Chunked bodies,
  conflicting or malformed lengths are refused and the connection is closed.
- **Players choosing their symbol** (`/deermuda/symbol`, Deermuda-Client-Patcher's "Set symbol"):
  - needs the account's password, checked like a login; failed tries count toward the same lockout;
  - never creates an account, and gives the same answer for an unknown name as for a wrong password;
  - accepts only symbols the game can draw, and only if no other account has that symbol;
  - can be switched off (`[accounts] custom_symbols = false` or `DEERMUDA_CUSTOM_SYMBOLS=false`);
  - the body (with the password) is never logged.
- **Unique symbols:** the database refuses two accounts with the same symbol, and `AQet` and `1AQet` count as the
  same. A symbol-like text (4-5 letters or digits) is only shown in game after a web login for it, so nobody can
  wear someone else's symbol.
- **Brute force.** After 30 failed logins in 15 minutes, from one address or for one account name, the server
  answers "Wrong password." without checking. One real login makes 3 requests, so that is about 10 tries.
  Side effect: someone can lock an account name for 15 minutes by failing on purpose.
- **Registration:** auto-registration is limited to 3 new accounts per address and 30 in total per hour, and stops
  at 10,000 accounts. New names have at most 32 characters, with no control characters; passwords are 1–128 bytes.
- **Password storage:** PBKDF2-HMAC-SHA256 with 100,000 rounds and a 128-bit random salt. Checked against the RFC
  test vectors, and compared in constant time. Hashes from 0.1/0.2 (a single salted SHA-256) are upgraded on the next
  successful login.
- **Logging:**
  - passwords are never logged (`pass=***`); a test checks the log of a real run;
  - names, hosts and paths are escaped, so nobody can forge log lines;
  - repeated rejections are logged at most occasionally, not once per packet.

### Container
The container:
- runs as an unprivileged user (uid 10001);
- has a read-only root filesystem and no Linux capabilities;
- has `no-new-privileges` set;
- is limited to 512 MB of memory, 1 CPU, 64 processes and 4,096 open files;
- writes only to `/data`;
- rotates its logs.

The server refuses to start without the game's variable table, because without it the write rules above can't be
checked.

## What it cannot protect
- **Passwords cross the internet in plain text.** The game sends them in HTTP URLs, and the 2012 client has no
  TLS. Anyone on the path (shared Wi-Fi, the ISP) can read them. **Tell players to use a password they use nowhere
  else.** Nothing on the server can fix this: the client would have to change.
- **Game traffic is not encrypted or signed** (DirectPlay 8). An attacker on the network path could read it, or
  inject packets into a session. Attackers elsewhere on the internet can't, because they don't see the session.
- **Players control their own deer.** A modified client can move its own deer anywhere and play any animation;
  the original server trusted clients the same way. It cannot touch other players' deer or the world.
- **Volumetric floods.** A flood big enough to fill your line has to be stopped upstream, by your provider or host
  firewall. The server only keeps its own memory and CPU bounded.
- **Your host.** Keep the OS and Docker updated, and expose only the two ports.

## How this was checked
- Unit and simulator tests (`cargo test --workspace`) cover:
  - the access rules (own row only, server-owned and author rows, login privacy, symbol claims, ownership claims);
  - the budgets;
  - enum and CONNECT floods from spoofed addresses, and random-datagram fuzzing;
  - login and registration throttles, and token expiry;
  - PBKDF2 test vectors and the legacy-hash upgrade.
- `tools/dptest/e2e.ps1`: two clients on the real Windows DirectPlay stack (`dpnet.dll`) still connect, exchange
  data and close cleanly with all limits active.
- A local run with the Docker configuration (other ports): refuses to start without the table; registration, login
  and lockout work over real HTTP; a client that never finishes its request is dropped after 20 s; no passwords in
  the log.
- The container image (0.3.3) was built and run with rootless Podman on Fedora, with the hardening options of
  [DOCKER.md](DOCKER.md), and real game clients played together over the internet.
- **Not done:** Docker Engine with Compose, and a deliberate attack test against the internet-facing server.
