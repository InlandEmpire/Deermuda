# Security notes for running Deermuda on the internet

Deermuda is meant to be reachable by strangers: anyone with a patched game client and your address. This page
covers what the server protects against, what it cannot, and how it was checked. Deployment steps are in
[DOCKER.md](DOCKER.md).

## What is exposed
| Port | Protocol | What answers | Who uses it |
|---|---|---|---|
| UDP 25857 | DirectPlay 8 (the game's own protocol) | the game session | every player, all game traffic |
| TCP 80 (8080 in the container; any port) | TLS 1.3 (plain HTTP on the same port only says to log in with the launcher) | login, spell saving, the launcher's forms | each login (a few requests) |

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
- **Client addresses** are always the connection's own. `X-Forwarded-For` and similar headers are ignored, so a
  client can't pick the address the limits count against (there is no reverse-proxy support).
- **Methods and paths:** over TLS, GET and HEAD for the login and spell-saving endpoints, POST only for the
  launcher's `/deermuda/session`, `/deermuda/logout`, `/deermuda/symbol` and `/deermuda/set` (below). Without TLS, all of them are
  refused (see [No plain logins](#encrypted-login-deermuda-client-launcher)). No files are served; every other path
  is a 404.
- **Request bodies:** at most 1 KB, and they must arrive within the same 20 s as the head. Chunked bodies,
  conflicting or malformed lengths are refused and the connection is closed.
- **Players choosing their symbol** (`/deermuda/symbol`, Deermuda-Client-Launcher's "Set symbol"):
  - needs the account's password or launcher token, checked like a login; failed tries count toward the same
    lockout;
  - only over the encrypted connection;
  - never creates an account, and gives the same answer for an unknown name as for a wrong password;
  - accepts only symbols the game can draw, and only if no other account has that symbol;
  - can be switched off (`[accounts] custom_symbols = false` or `DEERMUDA_CUSTOM_SYMBOLS=false`);
  - the body (with the password) is never logged.
- **Sets** (the four spells a deer wears; `/deermuda/set`, Deermuda-Client-Launcher's "Use set"):
  - **No file upload.** The server never receives, stores or serves a file. The launcher reads the player's set file
    (`SpellData.cgr`) on their own PC and sends only four numbers in the 1 KB form. Set files contain game logic,
    so they are never passed to another player's game either.
  - **One check for every way in.** The launcher's form, the game's own save (`saveplayerdata.php`) and the
    console's `account set <name> spells` all go through `deermuda_interop::spells::check_set`. It accepts exactly
    four comma-separated plain decimal numbers: digits with at most one point, at most 3 digits before it, and no
    sign, exponent, `;`, line break or other character. Each must be a value the game draws:
    - antlers: 0-31 or 40, or 1.01-1.03;
    - masks: 0-31 or 40;
    - pelts: 0-41 (4 decimals);
    - shapeshifts: 0-30.
  
    Anything else is refused whole and nothing is stored. Stored sets are kept in their shortest spelling, and the
    login reply only ever sends one set that passes the same check, so nothing stored can add rows to it.
  - The set is checked before the login: a refused set doesn't check the password and isn't a failed login.
    Otherwise it is handled like "Set symbol": password or launcher token, the same lockout, TLS only, never creates
    an account, the same answer for an unknown name and a wrong password.
  - The launcher's part can be switched off (`[accounts] custom_sets = false` or `DEERMUDA_CUSTOM_SETS=false`); the
    game's own save is always taken and checked.
  - **Not covered:** what other players see comes from the appearance values each game sends during play, which
    the server passes on without checking these ranges. A modified game could still show other values. Checking
    them in the relay is possible future work.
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
  - passwords and launcher tokens are never logged (`pass=***`, form bodies never); a test checks the log of a real
    run;
  - names, hosts and paths are escaped, so nobody can forge log lines;
  - repeated rejections are logged at most occasionally, not once per packet.

### Encrypted login (Deermuda-Client-Launcher)
The 2012 game can only speak plain HTTP, so it can't encrypt its login itself. Deermuda-Client-Launcher does it for
the game:
- **The connection:** TLS 1.3 only, on the login port. The server's identity is a key it
  makes itself (Ed25519, `[http] tls_key`, file readable only by the server's user), sent as a bare public key
  (RFC 7250), not a certificate. There is no certificate authority to trust, and nothing to buy or renew.
- **Who the server is:** the launcher shows the key's fingerprint (`SHA256:...`) on the first connection and asks
  the player to trust it, then refuses any other key for that address (pinning). An attacker in the path would have
  to be there on the very first connection, and the player can compare the fingerprint with one the operator
  publishes (`deermuda fingerprint`).
- **Passwords:** the launcher sends the password once, over TLS, to `/deermuda/session`, and gets back a session
  token (`dmt_` + 192 random bits). Only the token is kept on the player's PC, encrypted for their Windows user
  (DPAPI). The game itself never sees the password or the token: its saved login holds only the account name.
- **The bridge:** the launcher listens on a loopback address of the player's PC only (`127.0.0.77`, port 80) while
  the game runs, and the patched game logs in there. The launcher forwards only the game's login and spell-saving
  requests, over TLS, with the token in place of the password. Other programs on the same PC could use the bridge
  while it runs, as the player; programs on other machines can't reach it.
- **Tokens on the server:** stored as SHA-256 hashes, so a copy of the database doesn't give working logins. A token
  is only accepted over TLS, never over plain HTTP; it never registers an account; it ends after 30 days unused, on
  logout, when the password changes, with `account logout <name>`, and when the account is deleted. An account keeps
  at most 10 (one per PC), the oldest unused ones are dropped.
- **No plain logins:** a login or spell save that arrives without TLS (a game the launcher didn't start) is refused
  without looking at the password, and doesn't count as a failed try. So a password sent in plain text never logs
  anyone in, and an eavesdropper can't use the server to find out whether it was right. The game shows the player
  "Log in with Deermuda-Client-Launcher."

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
- **A password typed into a game the launcher didn't start.** The 2012 client has no TLS: it sends the password in
  an HTTP URL, readable by anyone on the path (shared Wi-Fi, the ISP), before the server refuses it. The server
  never accepts it, but it has crossed the network. Players should only log in through the launcher.
- **The player's PC.** Anyone who controls a player's Windows account can use the launcher's saved login (as they
  could use a saved browser login). `account logout <name>` or a password change ends it.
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
  - PBKDF2 test vectors and the legacy-hash upgrade;
  - launcher sessions: tokens only over TLS, never registering, ending on logout, password change and age;
  - a real TLS client against the server: the pinned key is accepted, a wrong pin and a client that wants a
    certificate authority are refused, and plain HTTP on the same port logs nobody in (password or token);
  - logins without TLS: refused without checking, no account created, no symbol published, no lockout.
- Deermuda-Client-Launcher's own tests, and a run of its bridge against a local server, with requests made the way
  the game makes them (see its repository).
- `tools/dptest/e2e.ps1`: two clients on the real Windows DirectPlay stack (`dpnet.dll`) still connect, exchange
  data and close cleanly with all limits active.
- A local run with the Docker configuration (other ports): refuses to start without the table; registration, login
  and lockout work over real HTTP; a client that never finishes its request is dropped after 20 s; no passwords in
  the log.
- The container image (0.3.3) was built and run with rootless Podman on Fedora, with the hardening options of
  [DOCKER.md](DOCKER.md), and real game clients played together over the internet.
- **Not done:** Docker Engine with Compose, and a deliberate attack test against the internet-facing server.
