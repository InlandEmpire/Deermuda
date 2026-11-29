# Changelog

## 0.2.0 (early)
- Author powers from the server console: `power <name> [value] [at <slot>] [as <slot>] [text ...]`, with
  `power list`, `power status` (which author variables each client has registered) and `power reset`. The server
  acts as an author through a reserved player slot that stays active while idle. Its author has a deer position at
  the spawn point, so place-bound powers, the twin gods and the god sphere have somewhere to appear. All 25 powers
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
