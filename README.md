# tef-emulator

A server emulator for **The Endless Forest 3** (v3.41, Tale of Tales, 2012), so the original, unmodified client can
play online again: on one machine, on a LAN, or (eventually) on a small hosted server.

> **Disclaimer: built primarily with Claude.** Most of this project, including the reverse engineering, the Rust
> code, the tests and the documentation, was written by Claude (Anthropic's AI assistant) working in Claude Code,
> directed and tested by a human. Treat it as you would any early-stage code: read it before you rely on it.
>
> This is an independent, unofficial fan project for preservation and interoperability. It is **not affiliated with
> or endorsed by Tale of Tales**. It contains no game files or assets; you need your own installed copy of the game.

**Status: 0.3.3, early.** With the real client against this server, it has been verified that:
- the client boots (the HTTP bootstrap files are served locally) and connects (DirectPlay 8),
- you can play as a guest, or log in (local accounts, created on first login by default),
- two clients on the same PC see each other and move in real time,
- spells are saved to the account,
- author powers from the server console reach every client (rain, snow, clear weather, night and sounds tried so
  far), and the persistent ones are replayed to players who join later.

The other author powers, emotes and actions, world events, LAN play and the Docker image are implemented to varying
degrees but **not yet verified** in game. See [docs/PROGRESS.md](docs/PROGRESS.md).

## How it works
The client talks to `tale-of-tales.com` over plain HTTP for a few bootstrap files and its login, then to a game
server over **DirectPlay 8** (UDP 25857). On top of DirectPlay runs Quest3D's generic "Network Manage" protocol: a
relay of shared variables (positions, actions, appearance, ...) identified by GUIDs. tef-server reimplements:
- the DirectPlay 8 host (wire-compatible with Windows' `dpnet.dll`; checked against the real stack),
- the Quest3D network server (`DX8_Server`, reimplemented from the game's channel DLL),
- the web endpoints (`logingetdata.php`, `saveplayerdata.php`) with a SQLite account store,
- the one piece of game logic the original server ran itself (publishing a player's symbol after login),
- server-owned world state (persisted and settable from a console),
- author powers (night, weather, music, presents, lightning, news, ...) triggered from the console, with the server
  acting as an author through a reserved player slot ([docs/POWERS.md](docs/POWERS.md)).

Details, with confidence levels, are in [docs/PROTOCOL.md](docs/PROTOCOL.md).

## Requirements
- Windows with The Endless Forest 3 installed (default path `C:\Program Files (x86)\Tale of Tales\The Endless Forest 3`).
  The game must have been started once **with internet access**: it then caches the three patch files from the
  official site, which `tools\setup-serve.ps1` copies (nothing is downloaded by this project).
- Rust (stable) to build: `cargo build --release -p tef-server`.
- Admin rights once per play session, to point `tale-of-tales.com` at your machine in the hosts file.

## Quick start (single PC)
```powershell
cargo build --release -p tef-server
powershell -ExecutionPolicy Bypass -File tools\setup-serve.ps1      # copies the client's cached patch files to serve\
# admin PowerShell:
powershell -ExecutionPolicy Bypass -File tools\hosts.ps1 on
# normal PowerShell, project folder:
.\target\release\tef-server.exe
```
Start the game and use **Connect**, then **Log in** with any name and password (the account is created on first
login unless `auto_register = false`). When you are done: Ctrl+C in the server, then `tools\hosts.ps1 off` as admin.

More in [docs/SETUP.md](docs/SETUP.md): configuration (`tef.example.toml`), the server console (`who`, `kick`,
`world`, `account ...`), admin accounts (`tef-server account admin <name> on`, console/CLI only), logging.
Docker / running it on the internet: [docs/DOCKER.md](docs/DOCKER.md) (written, the image not yet built) and
[docs/SECURITY.md](docs/SECURITY.md) (what is protected, what is not: the game sends passwords in plain text, so
players should use a password they use nowhere else). Clients are pointed at a server with tef-modder, a
separate project.

## Repository layout
| Path | What |
|---|---|
| `crates/tef-proto` | wire formats: DirectPlay 8 frames / enumeration / core messages, Quest3D messages (pure, fuzzed) |
| `crates/tef-cgr` | reader for the game's `.cgr` graph files (reads network variable IDs from your install at runtime) |
| `crates/tef-server` | the server: DirectPlay host, Quest3D server, HTTP, accounts, console |
| `crates/tef-capture` | early logging stub used during reverse engineering |
| `tools/` | hosts toggle, setup, packet capture, fixture sanitizer, `dptest` (harness on the real DirectPlay) |
| `docs/` | protocol notes, setup, Docker, progress log |

## Tests
- `cargo test --workspace`: codecs (including every datagram of a real, sanitized session), simulated sessions
  with packet loss, fragmentation and timeouts, accounts, world state, console.
- `tools\dptest\e2e.ps1`: two clients built on Windows' real DirectPlay connect to the server and exchange data
  (needs Visual Studio Build Tools with the x86 C++ toolset).

## Etiquette
The original server is still partly online. This project never contacts it; please don't point tools at it either.

## License
GPL-3.0 (see [LICENSE](LICENSE)). The Endless Forest is Â© Tale of Tales BVBA; its license forbids commercial use of
the application and anything derived from it without their consent.
