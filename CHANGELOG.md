# Changelog

## 0.3.3 (early)
- Trusted proxies (`[http] trusted_proxies`, `TEF_TRUSTED_PROXIES`) may be a network, such as nginx's Docker network
  (`172.18.0.0/16`), whose container gets a new address on each restart. Only private networks are accepted:
  public ones, wider ranges and `0.0.0.0/0` stop the server at startup.
- Docs: nginx running in a Docker container. Covers finding its network, running tef-server on the network's
  gateway address, where the config goes, reloading inside the container, and giving the game its own container
  port, so opening port 80 never exposes the other sites past Cloudflare.

## 0.3.2 (early)
- Docs: the "Behind nginx" setup in DOCKER.md is now a complete step-by-step guide. It covers:
  - using a host name, such as a DDNS name for a dynamic IP;
  - test commands that also work once other sites are local-only;
  - a section on opening port 80 when your sites so far are only reached through cloudflared (local-only listens
    for those sites, and a catch-all that drops unknown names).
- The Quadlet unit has the "behind nginx" lines ready to uncomment.

## 0.3.1 (early)
- Running behind a reverse proxy (nginx on port 80): `[http] trusted_proxies` / `TEF_TRUSTED_PROXIES`; real client
  addresses from `X-Forwarded-For` for the per-address limits. Responses carry `X-Tef-Server: <version>`.
- `tools/check-server.ps1`: checks the login and game ports from a player's PC (also through nginx).
- The log names the first game query from each address, and the variable in rejected client writes.
- Docs: patched clients need login on port 80. With `host:port` the game's login fails ('Something went
  wrong'), because its web cache can't store `host:port` names. Fedora / Podman, nginx and port-closing steps.
- Docs and tests use placeholder addresses and names only (documentation IP ranges, made-up symbols).

## 0.3.0 (early)
Ready to run on the internet (see [docs/SECURITY.md](docs/SECURITY.md) and [docs/DOCKER.md](docs/DOCKER.md)).
- Game traffic:
  - Clients may only write their own player row. Writes to other players' variables, to the server-owned world
    state and to the author rows are ignored, so a modified client can no longer trigger author powers for everyone.
    Ownership claims are checked the same way.
  - Login names and login messages are no longer relayed to other players.
  - A login symbol is only published if a recent web login produced it (no wearing someone else's symbol).
  - Budgets for unknown items, group names, value sizes and large packages.
- DirectPlay: enum answers are rate-limited (no reflection), sessions are capped (total, per address, half-open
  handshakes), messages are limited to 1 MB and player names are sanitized.
- HTTP:
  - connection caps (total and per address);
  - a deadline for each request head, write timeouts, and a cap on requests per connection;
  - failed-login lockouts (per address and per account name) and registration limits (per address, per hour,
    total);
  - symlink-safe static files and escaped log lines; passwords are never logged.
- Accounts: passwords are hashed with PBKDF2-HMAC-SHA256 (100,000 rounds, 128-bit salt), and older hashes are
  upgraded on login. New names have at most 32 characters, passwords at most 128 bytes; spell data is reduced to
  what the game sends.
- Docker:
  - works on Linux: it needs only `networkValues.cgr` in the data folder, and refuses to start without it
    (`[game] require_tables`);
  - non-root user, read-only filesystem, no capabilities, resource limits, rotated logs, pinned toolchain.
- `#![forbid(unsafe_code)]` in every crate; new `[udp] max_per_ip` option.

## 0.2.0 (early)
- Author powers from the server console: `power <name> [value] [at <slot>] [as <slot>] [text ...]`, with
  `power list`, `power status` (which author variables each client has registered) and `power reset`. The server
  acts as an author through two reserved player slots that stay active while idle. For the twin gods and the god
  sphere they appear as two deer at the spawn point (where the latest joining player appeared, or `[author] spawn`
  in the config), so the gods have somewhere to appear. All 25 powers
  are decoded from the game's graphs, with named types and values. Persistent powers (night, weather, forest, tint,
  music, twin gods) are saved and replayed to players who join later. Guide: [docs/POWERS.md](docs/POWERS.md).
- Console commands and their replies are written to the log (account passwords redacted).
- The live console's `who`, `kick`, `world`, `account ...` and `shutdown` are unchanged.

## 0.1.0 (early)
First public version.
- DirectPlay 8 host compatible with the system `dpnet.dll` client: enumeration, connect handshake, acknowledgements
  (cumulative + selective), retransmission, fragmentation, keep-alive, graceful disconnects, timeouts.
- Quest3D "Network Manage" server (`DX8_Server` reimplementation): item registration and relay, player slots
  (slot 0 reserved for the server), groups, item control, large packages, server clock.
- HTTP bootstrap for the files the client fetches from tale-of-tales.com, served from `serve/`.
- Web login (`logingetdata.php`) and spell saving (`saveplayerdata.php`) backed by SQLite accounts, auto-register
  option, admin flag (CLI/console only); server-side symbol publication after login.
- World state: server-owned network variables persisted and settable from the console.
- Live console (`who`, `kick`, `world`, `account ...`, `shutdown`), offline `tef-server account ...` CLI.
- Docker files (untested).
