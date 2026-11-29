# Changelog

## 0.1.0 (unreleased, early)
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
