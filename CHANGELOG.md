# Changelog

## 0.8.0 (early)
- **Sets.** A set is the four spells a deer wears (antlers, mask, pelt, shapeshift). Players can now choose theirs
  in Deermuda-Client-Launcher 0.8.0 from a set file (`SpellData.cgr`) on their PC. The launcher reads the file and
  sends only four numbers, and the server never receives, stores or serves a file. Every set file players pass
  around works, including the decimal pelts (such as 9.6875) and decorated antlers (1.01-1.03).
  - `POST /deermuda/set` (TLS only): `name`, `pass` (password or the launcher's token), `set=a,m,s,b`. Answers 200
    changed or unchanged, 400 not a set the game can draw, 403 wrong login or switched off, 429 locked out. Failed
    logins count toward the usual lockout. It never creates an account.
  - `[accounts] custom_sets` (default `true`) or `DEERMUDA_CUSTOM_SETS=true|false` switches it on or off.
- **Every set is checked, wherever it comes from.** The launcher, the game's own "save set"
  (`saveplayerdata.php`) and the console's `account set <name> spells` all use one check. It takes exactly four
  plain numbers, each one the game can draw:
  - antlers and masks: 0-31 or 40;
  - antlers also 1.01-1.03;
  - pelts: 0-41, with up to 4 decimals;
  - shapeshifts: 0-30.
  
  The set is stored in its shortest spelling (the game's `2.` becomes `2`). Before, anything made of digits and
  `.,;-` was stored.
  - A refused in-game save stores nothing and answers `Set not saved: <why>.`. The password isn't checked for it,
    so it isn't a failed login. The server logs the reason.
  - The login reply's set row now always holds one drawable set. Data stored by older versions is sent only if its
    first entry is one; otherwise the deer wears no spells (`0,0,0,0`). `account list` shows what is sent.

## 0.7.0 (early)
- **Fawns.** A new account's deer is a fawn for 30 days, then grows into an adult by itself. The login reply's age
  row says `2` (the client draws a fawn: body, antlers, sounds, motion) during that time, then the stored age (`4`).
  Found in the client's graphs and checked with the real game (a fawn and an adult account side by side).
  - `[accounts] fawn_days` (default 30; `0` = new accounts start as adults), or `DEERMUDA_FAWN_DAYS`.
  - Players choose with Deermuda-Client-Launcher 0.6.0's **Start as fawn (new accounts only)** checkbox: the
    launcher's login sends `fawn=1|0`, used only if that login creates the account. Without it (older launchers,
    game logins that register) the server's default applies: a fawn.
  - The launcher's login answer adds `created=1` (this login made the account) and `fawn_days=<n>` (days left), so
    the launcher can tell the player. Older launchers ignore the extra lines.
  - Console / CLI: `account list` has a `fawn` column (days left) and shows the age the game is told;
    `account set <name> fawn <days|off>`; `account add ... [adult]` (new accounts are fawns like any other unless
    `adult`).
  - Accounts made before 0.7.0 are grown up (new column `fawn_until`, added automatically).

## 0.6.0 (early)
- **Encrypted login for Deermuda-Client-Launcher** (the renamed Deermuda-Client-Patcher). The game can only send its
  login over plain HTTP, so the launcher carries it: the game logs in at a bridge on the player's own PC, and the
  launcher forwards the requests to the server over TLS 1.3, with a session token in place of the password.
  - **Logins only through the launcher.** The game's own plain-HTTP login is gone: a login or spell save without
    TLS is refused without looking at the password (and counts as no failed try), and the game shows "Log in with
    Deermuda-Client-Launcher." Clients set up by Deermuda-Client-Patcher 0.4.0 and earlier can't log in any more.
  - TLS comes in on the login port (plain HTTP there only gives that answer, and the 404 `tools/check-server.ps1`
    looks for). Any port works; with another one than 80, players enter `host:port` in the launcher.
  - The server makes its own key on first start (`[http] tls_key`, default `deermuda-tls.key`; in the container
    `/data/deermuda-tls.key`). No certificate: the launcher shows the key's fingerprint on first connection and
    remembers it. The startup log and `deermuda fingerprint` print it, for you to publish. Back the key up.
  - `POST /deermuda/session` (log in, or check a session) and `POST /deermuda/logout`, over TLS only. Tokens are
    stored hashed, only accepted over TLS, never register accounts, and end after 30 days unused, on logout, on a
    password change, with the new console command `account logout <name>`, or when the account is deleted. At most
    10 per account.
  - `POST /deermuda/symbol` ("Set symbol") only over TLS, with the password or the launcher's token.
- **Removed: reverse-proxy support and every nginx setup.** `[http] trusted_proxies` is gone (a config that still has
  it is refused with a message: remove the line), and so is `DEERMUDA_TRUSTED_PROXIES` (the server stops with a
  message while it is set). Forwarding headers are ignored. If you ran Deermuda behind nginx: publish its login port
  directly (80, or any port, see DOCKER.md "Another login port") and remove the nginx block.
- Logs say whether a request came over `TLS` or `HTTP`; a refused plain-HTTP login is logged as such.
- `tools/check-server.ps1`: no nginx mode; another login port is fine.
- Docs: DOCKER.md (the server's key, another login port), SECURITY.md (encrypted login), PROTOCOL.md (Deermuda's
  endpoints and TLS), README and SETUP for the launcher.

## 0.5.0 (early)
- Symbols (pictograms) follow the characters the game can draw: one character from each group, `A-O`, `P-Z`/`a-d`,
  `e-s`, `t-z`/`0-7` (e.g. `AQet`), optionally with the glyph set `2`, `3` or `4` in front (`2AQet`; without it,
  set 1, so `1AQet` is stored as `AQet`). New random symbols use these ranges. `account add` and `account set ...
  symbol` refuse other symbols. Older accounts keep their symbols and still log in.
- Symbols are unique: no two accounts share one, in any spelling (`AQet` = `1AQet`). This applies to random
  symbols, the console, and players choosing theirs. Another glyph set is another symbol (`2AQet` is not `AQet`).
- Players can choose their own symbol: Deermuda-Client-Patcher 0.4.0 sends account name, password and symbol to
  `POST /deermuda/symbol`, and shows the server's answer: changed, already set, taken, not drawable, wrong login,
  or "this server doesn't let players choose their own symbol". It never creates accounts. Failed logins count toward
  the same 15-minute lockout as the game's login. The game shows the new symbol from the next login.
- `[accounts] custom_symbols` (default `true`) or `DEERMUDA_CUSTOM_SYMBOLS=true|false` switches that on or off. The
  startup log says which.
- HTTP: request bodies (only the symbol form has one) are limited to 1 KB and must arrive within the request
  deadline. Chunked bodies and conflicting lengths are refused.
- A login symbol is now only published after a web login for any symbol-like text (4-5 letters or digits), so the
  new symbols with digits or a glyph set can't be worn without logging in either.
- Behind nginx: the block in DOCKER.md also passes `/deermuda/symbol`; add that location to an existing config.
- Docs: fixed a version-bump slip in DOCKER.md (the rename was 0.4.0).

## 0.4.1 (early)
- Docs: multiplayer over the internet is verified. Game clients on different networks played together, with the
  server image (0.3.3) built and run in rootless Podman on Fedora, directly on port 80. The README, DOCKER.md,
  SECURITY.md and PROGRESS.md no longer call the container untested. Still untried: Docker Engine with Compose,
  the Quadlet service unit, and the "Behind nginx" setups.
- The web side serves only the login and spell-saving endpoints: `server_ip.txt` and static files are gone, with
  `[http] root`, `[http] server_ip`, `--serve` and `DEERMUDA_SERVER_IP` (remove them from your `deermuda.toml`; the
  server refuses unknown keys). Clients patched by Deermuda-Client-Patcher 0.3 always keep their startup files
  locally; a client patched by tef-modder 0.2 with "local copies" off needs to be patched again.
- Docs: the README links Deermuda-Client-Patcher and mentions the line it adds to the game's Network page.

## 0.4.0 (early)
- The project is now **Deermuda**: an original server compatible with The Endless Forest 3, containing none of its
  code or assets. Crates `deermuda`, `deermuda-proto`, `deermuda-cgr`; binary `deermuda`;
  config `deermuda.toml`; database `deermuda-accounts.sqlite`; environment variables `DEERMUDA_SERVER_IP`,
  `DEERMUDA_TRUSTED_PROXIES`, `DEERMUDA_HTTP_PORT`; container, image and Quadlet unit `deermuda`
  (`docker/deermuda.container`, config in the image at `/etc/deermuda/deermuda.toml`).
- New crate `deermuda-interop`: every fact about the client (application GUID, network variable names, web paths
  and reply texts, author power table) now lives there, apart from the server's own code.
- `deermuda-cgr` only reads: the `.cgr` writer is test-only.
- Clients are patched with [Deermuda-Client-Patcher](https://github.com/InlandEmpire/Deermuda-Client-Patcher), also
  for single-PC play (server `127.0.0.1`). The server no longer knows or redirects the client's original web host:
  removed `tools/hosts.ps1`, `tools/setup-serve.ps1`, the `deermuda-capture` stub and the startup check for the
  game's startup files. The HTTP side serves the login endpoints, `server_ip.txt` and, optionally, whatever static
  files the operator puts in `[http] root`.
- Docs: README "Third-party content" (don't put the game's files or anyone else's content on a public server);
  protocol notes without DLL names, addresses or internal function names.
- Upgrading from 0.3.3: the server renames an existing `tef-accounts.sqlite` next to the configured database to
  `deermuda-accounts.sqlite` on first start, so accounts and world state are kept. Rename `tef.toml` to
  `deermuda.toml` and `TEF_*` variables to `DEERMUDA_*`. Podman: remove the old unit
  (`systemctl --user stop tef-server`, delete `~/.config/containers/systemd/tef-server.container`), build
  `deermuda:0.4.0`, copy `docker/deermuda.container`, and check its `Volume=` path (it now expects
  `~/Deermuda/docker-data`).

## 0.3.3 (early)
- Trusted proxies (`[http] trusted_proxies`, `DEERMUDA_TRUSTED_PROXIES`) may be a network, such as nginx's Docker network
  (`172.18.0.0/16`), whose container gets a new address on each restart. Only private networks are accepted:
  public ones, wider ranges and `0.0.0.0/0` stop the server at startup.
- Docs: nginx running in a Docker container. Covers finding its network, running Deermuda on the network's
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
- Running behind a reverse proxy (nginx on port 80): `[http] trusted_proxies` / `DEERMUDA_TRUSTED_PROXIES`; real client
  addresses from `X-Forwarded-For` for the per-address limits. Responses carry `X-Deermuda: <version>`.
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
  are worked out, with named types and values. Persistent powers (night, weather, forest, tint,
  music, twin gods) are saved and replayed to players who join later. Guide: [docs/POWERS.md](docs/POWERS.md).
- Console commands and their replies are written to the log (account passwords redacted).
- The live console's `who`, `kick`, `world`, `account ...` and `shutdown` are unchanged.

## 0.1.0 (early)
First public version.
- DirectPlay 8 host compatible with the system `dpnet.dll` client: enumeration, connect handshake, acknowledgements
  (cumulative + selective), retransmission, fragmentation, keep-alive, graceful disconnects, timeouts.
- Shared-variable relay for the client's Quest3D "Network Manage" protocol: item registration and relay, player slots
  (slot 0 reserved for the server), groups, item control, large packages, server clock.
- HTTP bootstrap: serves the client's startup files from a local `serve/` folder.
- Web login (`logingetdata.php`) and spell saving (`saveplayerdata.php`) backed by SQLite accounts, auto-register
  option, admin flag (CLI/console only); server-side symbol publication after login.
- World state: server-owned network variables persisted and settable from the console.
- Live console (`who`, `kick`, `world`, `account ...`, `shutdown`), offline `deermuda account ...` CLI.
- Docker files (untested).
