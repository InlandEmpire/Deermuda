# Progress

## Status (2026-11-28, session 2; login added in session 3, below)
Protocol worked out from the capture and the client, for interoperability; server implemented and verified
against the real Windows DirectPlay stack. **Not yet run against the real game client** (at the time). See docs/PROTOCOL.md for the protocol, docs/SETUP.md for running.

What works (verified without the game):
- `deermuda-proto`: DirectPlay 8 frames/enum/core messages + Quest3D Network Manage messages. Every one of the 2,033
  datagrams in the real session decodes and re-encodes byte-identically; our SEND_CONNECT_INFO matches a real
  server's byte for byte. Decoders are fuzzed (never panic).
- `deermuda`: DirectPlay host (handshake, acks/SACK masks, retransmission, fragmentation, keep-alive, END_STREAM
  disconnects, timeouts, reconnects) + shared-variable relay (items, slots, group relay, large packages,
  clock) + HTTP bootstrap (byte-identical files, GET/HEAD/keep-alive). Simulated-session tests incl. 25% loss.
- `tools/dptest/e2e.ps1`: two real-DirectPlay clients connect to Deermuda, exchange relayed data, leave cleanly.

Method notes:
- Transport is DirectPlay 8 (dpnet.dll); wire details confirmed with an "oracle": real DirectPlay client <-> real
  DirectPlay server (`dptest server`) through a logging UDP relay, with injected loss.
- App protocol: message layouts worked out from the client and checked byte for byte against the capture.
- `.cgr` reading: srand(size) + MSVC rand() Fisher-Yates byte substitution (docs/PROTOCOL.md section 2).
- DirectPlay rewrites 127.0.0.1 to the LAN IP, hence the 0.0.0.0 bind with a this-machine-only filter.

Guessed / unknown: see docs/PROTOCOL.md section 5 (login PHP formats, game-level group usage, slot 0).

## Session 3 (2026-11-28): login
- Worked out the login exchange and the network variable table (`networkValues.cgr`: Array Tables, row = player
  slot).
- New crate `deermuda-cgr` (chunk walk + network variable table), reads the installed game at runtime.
- `accounts.rs`: SQLite accounts (salted SHA-256), `logingetdata.php` / `logingetdataDEV.php` / `saveplayerdata.php`,
  auto-register option, `deermuda account ...` CLI.
- Server-side login step: `ClientBasedLogin\r\n<symbol>` in a player's `password text` -> server publishes
  `<symbol>` in that slot's `symbol text` to everyone (the client waits for exactly this). Cleared when the slot frees.
- Verified: unit tests, a sim session using the real GUIDs from the installed game, live HTTP endpoint test,
  e2e against real DirectPlay still green. **Not yet verified with the real game client.**

## First real-client run (2026-11-28) - works
- Bootstrap over HTTP, DirectPlay enum/connect/join, slot 0, variable registration (only the rows of existing
  slots, ~20 GUIDs with one player), groups `Default` (unreliable) and `LoginDetails` (guaranteed), clock, pings.
- As a guest the client itself sends `ClientBasedLogin\r\nPlease register.\r\nGuest` as its password text; the
  server publishes that as the symbol, which is the "Please register." label shown to guests (expected).
- Log in with a new name created the account (auto-register) and the login completed in game.
- Walking streams the Deer matrix (item 3) and Look-at matrix (item 6) every ~7 ms in group `Default`.
- Second game instance on the same machine (just start it again): both players see each other's deer.
  **First milestone done** (connect, log in, spawn, a second client visible and moving).

## Session 4 (2026-11-28): bug fix, world state, admin, console, Docker
- Bug (reported): the first player could not see later players. Cause: the client registers the variables of slots
  `0..PlayerCount` only at join; the server announced only the used slots. Fix: announce `[q3d] slots` (63, like the
  original) from the first join. Regression test added. **Needs re-test with two clients.**
- World state: server-owned variables (Ename graveyard/stones/souls/messages at row 0, Author Data table) are kept,
  persisted (SQLite `world` table, same database as accounts), restored on start, settable from the console.
- Accounts: `admin` flag (migration for existing databases), only settable via CLI/console.
- Live console on stdin: who, kick, world, account ..., shutdown. Log file option, `--dump-messages`.
- `[http] server_ip` / `DEERMUDA_SERVER_IP`: answer server_ip.txt dynamically (LAN/Docker).
- Docker: Dockerfile, compose.yaml, docker/deermuda.docker.toml, docs/DOCKER.md. **Not built or run yet.**
- Emotes/actions: carried by the same generic relay (Action ID, Deer State, Spell Cast, appearance); to be checked
  in game.

- Second bug (reported): the client in slot 0 was invisible to others. Cause: slot 0 is the server's own slot
  (the client never draws a deer for it). Fix: clients get slots from 1; slot 0 always reported active.
- Publishing prep: README (Claude disclaimer), CHANGELOG, version 0.1.0, GPL-3.0 metadata, .gitignore (captures,
  serve/, databases, logs), personal identifiers scrubbed (LAN IP, username path, account names). Nothing committed.

- Re-tested with two clients after the slot-0 fix: **both see each other.** (2026-11-28)

## Session 5 (2026-11-28): author powers
- Worked out the author powers: 25 powers, per-row Author Data protocol, persistent state CSV (PROTOCOL.md 7).
- Server acts as an author through a reserved slot; console `power ...`; pulses reset after 4 s; persistent powers
  update `Author Power State text[0]` (saved). Sim test with the real GUIDs. **Not yet seen in game.**
- First in-game try: nothing visible. Found and fixed: the state CSV was one field off (field i+1 = state i), night
  intensity is `FRAC(v)` (`night 1` = no night; default now 0.8), snow is 1 < v <= 2. Rain 1 should have shown, so
  delivery itself is suspect: added `power status` (per-player registered Author Data cells) and console logging.
- Second try: powers work but arrived one command late; `power status` showed the client registers the row's data only
  once it is active. Fix: the server's author row stays active (idle request 1). Moon no longer overwrites the weather.
- Third try: only the first power after joining showed, and reconnecting showed the state: that was the join-time state
  CSV replay, not the power. Real cause: request n runs power n (0 = nothing); Deermuda sent n+1 (night ran News, rain ran Explosion). Fixed; idle request is now 0.25.

## Session 6 (2026-12-01): Deermuda (0.4.0)
- Project renamed to Deermuda (crates, binary, config, container, env variables); presented as an original work
  compatible with The Endless Forest 3.
- Every game-specific fact (app GUID, table/column names, web paths and replies, power table) moved into the new
  `deermuda-interop` crate; the server, protocol and `.cgr` crates take their values from it.
- `.cgr` reading is read-only (the writer is test-only); DLL names and addresses removed from code and docs.
- Old `tef-accounts.sqlite` databases are renamed to `deermuda-accounts.sqlite` on first start.
- Clients (single PC too) are patched with Deermuda-Client-Patcher; the hosts-file redirect, the cache-copy setup
  script, the capture stub and the server's check for the game's startup files are gone.
- The web side serves only the login endpoints (no `server_ip.txt`, no static files): Deermuda-Client-Patcher 0.3
  always uses local copies of the startup files.

## Over the internet (0.3.3, 2026-11-30)
- The container image built and ran with rootless Podman on Fedora (hardening options as in docs/DOCKER.md), on
  port 80 directly (no nginx). Game clients from outside the network connected over the internet and played
  together: **multiplayer over the internet works.**
- Testing from inside the server's own network fails on many home routers (no NAT hairpinning): test from outside,
  e.g. through a VPN or a phone's mobile data.

## Session 7 (2026-12-02): symbols (0.5.0)
- Symbol format from the project: one character per position (`A-O`, `P-Z`/`a-d`, `e-s`, `t-z`/`0-7`), optional
  glyph set `1`-`4` in front (`deermuda-interop` `symbol`). Symbols are unique (`AQet` = `1AQet`).
- Players set their own symbol from Deermuda-Client-Patcher 0.4.0 (`POST /deermuda/symbol`, account name and
  password); `[accounts] custom_symbols` switches it off, and the patcher then shows the server's refusal.
- Verified: unit tests (including the lockout), and the patcher's CLI and window against a local server (changed,
  unchanged, taken, invalid, wrong login, switched off, server down). **Not yet seen in game:** whether every
  symbol in the ranges draws, and the glyph sets 2-4.

## Session 8 (2026-12-02): encrypted login (0.6.0)
- The game can only speak plain HTTP (no TLS at all), so the server alone can't protect its login.
  Deermuda-Client-Launcher (the renamed patcher) carries it: the game logs in at a bridge on a loopback address of
  the player's PC, and the launcher forwards the requests over TLS 1.3 with a session token in place of the password.
- Server: logins only over TLS (plain HTTP on the same port only says to use the launcher); a self-made Ed25519 key
  sent as a bare public key (RFC 7250), pinned by the launcher on first use (`deermuda fingerprint`);
  `/deermuda/session` (log in, check) and `/deermuda/logout`; tokens hashed, TLS-only, 30 days unused, 10 per
  account; `account logout`. No plain-HTTP login at all (nobody used the older patcher outside testing).
- The launcher fills the game's own saved login (account name only, never the password) and its automatic login, so
  the game logs in by itself.
- Reverse-proxy support and every nginx setup removed: with the launcher, any login port works.

## Session 9 (2026-12-15): sets (0.8.0)
- A set is the four spells a deer wears. Read from the client's graphs:
  - how the game saves a set (top of each stack, only the antlers with decimals) and loads it (row 2, entry 0, into
    emptied stacks);
  - what each value draws (`deermuda-interop` `spells`);
  - which layer of a set file the game shows.
- Players' set files (passed around for use with tricks on the original server) all read and give drawable sets.
  Deermuda supports them without any trick: Deermuda-Client-Launcher 0.8.0 reads a set file on the player's PC and
  sends four numbers to `POST /deermuda/set`. One strict check covers that, the game's own save and the console.
- Verified:
  - unit tests;
  - an end-to-end run against a local server: launcher CLI, the game's save through the bridge, plain HTTP, console,
    switched off;
  - the launcher's window, hidden.
  
  **Not yet seen in game:** that a chosen set shows after the next login, and that decimal pelts (9.6875) draw as
  intended when they come from the server.

## Next
1. Check the launcher's Play in game (automatic login through the bridge).
2. Check the new symbols in game (a few per position range, and `2...`/`3...`/`4...`).
2b. Check sets in game: one chosen in the launcher shows after the next login; a decimal pelt (9.6875).
    Then consider checking the appearance values in the relay against the same ranges.
3. Try `power` commands in game (which values look right per power); emotes/actions/spells between two clients.
4. Admin players as authors (e.g. Twin Gods around an admin's deer: `power twingods <slot> as <slot>`).
5. Ename soul events: decide/implement server behaviour (Message from Server 2/3, souls counters).
6. Try the other container setups: Docker Engine with Compose, the Quadlet service unit.
7. A bot client for tests: it needs the item GUIDs of one player slot, now known from `networkValues.cgr`.
8. Tickets/festivals, other server-owned variables (Message from Server, Graves/Stones Configuration, Author Data).
9. (done) First real-client run; Docker/Podman image built and run; multiplayer over the internet.

## History
- Session 1: recon (HTTP bootstrap, UDP flow), deermuda-capture stub, pktmon capture. Stub run with 404s: client stalled
  before UDP because the two patch `.cgr`s were missing.
