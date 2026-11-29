# Progress

## Status (2026-11-28, session 2; login added in session 3, below)
Protocol fully identified from the capture plus disassembly of the game's DLLs; server implemented and verified
against the real Windows DirectPlay stack. **Not yet run against the real game client** (needs the hosts entry,
admin). See docs/PROTOCOL.md for the protocol, docs/SETUP.md for running.

What works (verified without the game):
- `tef-proto`: DirectPlay 8 frames/enum/core messages + Quest3D Network Manage messages. Every one of the 2,033
  datagrams in the real session decodes and re-encodes byte-identically; our SEND_CONNECT_INFO matches a real
  server's byte for byte. Decoders are fuzzed (never panic).
- `tef-server`: DirectPlay host (handshake, acks/SACK masks, retransmission, fragmentation, keep-alive, END_STREAM
  disconnects, timeouts, reconnects) + `DX8_Server` reimplementation (items, slots, group relay, large packages,
  clock) + HTTP bootstrap (byte-identical files, GET/HEAD/keep-alive). Simulated-session tests incl. 25% loss.
- `tools/dptest/e2e.ps1`: two real-DirectPlay clients connect to tef-server, exchange relayed data, leave cleanly.

Method notes:
- Transport is DirectPlay 8 (dpnet.dll); wire details confirmed with an "oracle": real DirectPlay client <-> real
  DirectPlay server (`dptest server`) through a logging UDP relay, with injected loss.
- App protocol read from `channels/11737E4A-...dll` (exports have full C++ names) with dumpbin.
- `.cgr` decryption: srand(size) + MSVC rand() Fisher-Yates byte permutation (HighPoly.dll).
- DirectPlay rewrites 127.0.0.1 to the LAN IP, hence the 0.0.0.0 bind with a this-machine-only filter.

Guessed / unknown: see docs/PROTOCOL.md section 5 (login PHP formats, game-level group usage, slot 0).

## Session 3 (2026-11-28): login
- Decoded the login graphs (channel tree printer over decrypted .cgr; TextFilter row/column separators are stored in
  the graph) and the network variable table (`networkValues.cgr`: Array Tables, row = player slot).
- New crate `tef-cgr` (decrypt + chunk walk + network variable table), reads the installed game at runtime.
- `accounts.rs`: SQLite accounts (salted SHA-256), `logingetdata.php` / `logingetdataDEV.php` / `saveplayerdata.php`,
  auto-register option, `tef-server account ...` CLI.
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
- `[http] server_ip` / `TEF_SERVER_IP`: answer server_ip.txt dynamically (LAN/Docker).
- Docker: Dockerfile, compose.yaml, docker/tef.docker.toml, docs/DOCKER.md. **Not built or run yet.**
- Emotes/actions: carried by the same generic relay (Action ID, Deer State, Spell Cast, appearance); to be checked
  in game.

- Second bug (reported): the client in slot 0 was invisible to others. Cause: slot 0 is the server's own slot
  (LoadOtherPlayers.cgr: `A!=0 & A!=B`). Fix: clients get slots from 1; slot 0 always reported active.
- Publishing prep: README (Claude disclaimer), CHANGELOG, version 0.1.0, GPL-3.0 metadata, .gitignore (captures,
  serve/, databases, logs), personal identifiers scrubbed (LAN IP, username path, account names). Nothing committed.

## Next
1. Re-test two clients both ways (slot-0 fix); try emotes/actions/spells between them.
2. Decode Author Data semantics (AuthorPowerManager.cgr) -> admin console commands for weather/time/music etc.
3. Ename soul events: decide/implement server behaviour (Message from Server 2/3, souls counters).
4. Build and run the Docker image.
5. (done) First real-client run (user: `tools\hosts.ps1 on`, start tef-server `--dump`, start game, Connect, then Log in).
   Watch the dump: GUID registrations, group names (type 10), type 9 from the client = avatar moving; on login the
   `logingetdata.php` request, then "player logged in; symbol published".
2. Second client / bot: a bot needs the item GUIDs of one player slot - now known from `networkValues.cgr`.
3. Tickets/festivals, other server-owned variables (Message from Server, Graves/Stones Configuration, Author Data).

## History
- Session 1: recon (HTTP bootstrap, UDP flow), tef-capture stub, pktmon capture. Stub run with 404s: client stalled
  before UDP because the two patch `.cgr`s were missing.
