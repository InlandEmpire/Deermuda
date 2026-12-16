# Deermuda

Deermuda is an original multiplayer server compatible with **The Endless Forest 3** (v3.41) by Tale of Tales. It
contains none of their code or assets: it is an independent work, written from scratch, that speaks the same
network protocol so the unmodified client can play online again, on one machine, on a LAN, or on a hosted server.
You need your own installed copy of the game.

> **Disclaimer: built primarily with Claude.** Most of this project, including the protocol analysis, the Rust
> code, the tests and the documentation, was written by Claude (Anthropic's AI assistant) working in Claude Code,
> directed and tested by a human. Treat it as you would any early-stage code: read it before you rely on it.

**Status: 0.8.0, early.** With the real client against this server, it has been verified that:
- the client starts (patched, with its startup files kept locally) and connects (DirectPlay 8),
- you can play as a guest, or log in (local accounts, created on first login by default),
- two clients on the same PC see each other and move in real time,
- players on different networks play together over the internet, with the server in a container (rootless Podman
  on Fedora, [docs/DOCKER.md](docs/DOCKER.md)),
- spells are saved to the account,
- author powers from the server console reach every client (rain, snow, clear weather, night and sounds tried so
  far), and the persistent ones are replayed to players who join later.

The other author powers, emotes and actions, world events and LAN play are implemented to varying degrees but
**not yet verified** in game. See [docs/PROGRESS.md](docs/PROGRESS.md).

## How it works
A patched client reads its startup files from local copies, logs in over HTTP (carried over TLS by the launcher, see below), then talks to the game server
over **DirectPlay 8** (UDP 25857). On top of DirectPlay runs Quest3D's generic "Network Manage" protocol: a relay of
shared variables (positions, actions, appearance, ...) identified by GUIDs. Deermuda implements, independently:
- a DirectPlay 8 host (wire-compatible with Windows' `dpnet.dll`; checked against the real stack),
- a shared-variable relay that speaks the client's "Network Manage" protocol,
- the web endpoints the client logs in with, backed by a SQLite account store, and an encrypted login for
  Deermuda-Client-Launcher on the same port (TLS 1.3 with the server's own key, no certificate needed),
- publishing a player's symbol (pictogram) after login. Every account has its own: no two share one. Players can
  choose theirs with Deermuda-Client-Launcher's "Set symbol", unless the server
  switches that off (`[accounts] custom_symbols`),
- fawns: a new account's deer is a fawn for 30 days, then grows up (`[accounts] fawn_days`); players can opt out
  with Deermuda-Client-Launcher's "Start as fawn" checkbox when they create their account,
- sets (the spells a deer wears): saved from the game, or chosen in Deermuda-Client-Launcher from a set file on the
  player's PC. Only four numbers reach the server, and it stores only sets the game can draw (`[accounts]
  custom_sets` switches the launcher's part off),
- server-owned world state (persisted and settable from a console),
- author powers (night, weather, music, presents, lightning, news, ...) triggered from the console, with the server
  acting as an author through a reserved player slot ([docs/POWERS.md](docs/POWERS.md)).

Everything Deermuda has to know about the client (its application GUID, the names of its network variables, the
paths and reply texts it expects, what each author power number does) is kept apart in
[`crates/deermuda-interop`](crates/deermuda-interop/src/lib.rs). The rest of the code is generic. Protocol details,
with confidence levels, are in [docs/PROTOCOL.md](docs/PROTOCOL.md).

## Third-party content
Deermuda ships no game files and needs none on a server. Patched clients use the copies already on the player's own
PC. Don't put the game's files or anyone else's content (patch files, news files, art, music) on a public server or
in a fork of this repository: sharing them is up to their owners, not to Deermuda or the people who run it.
Deermuda's web side serves only the login endpoints and the launcher's forms, never files.

## Clients
Players use **[Deermuda-Client-Launcher](https://github.com/InlandEmpire/Deermuda-Client-Launcher)**, a separate
project (formerly Deermuda-Client-Patcher): enter the server's address, log in, and press Play. The launcher points
the game at the server, then starts it already logged in. The game's own login can only use plain HTTP, so the game
logs in at a bridge inside the launcher, which carries the login to the server over TLS with a session token in place
of the password. The Network page in the game's menu shows `Deermuda patch active - server: <address>`. Deermuda
itself never touches the client or the player's system.

## Requirements
- Windows with The Endless Forest 3 installed (default path `C:\Program Files (x86)\Tale of Tales\The Endless Forest 3`;
  the server reads one file from it, see `[game] dir`), set up with Deermuda-Client-Launcher.
- Rust (stable) to build: `cargo build --release -p deermuda`.

## Quick start (single PC)
```powershell
cargo build --release -p deermuda
.\target\release\deermuda.exe
```
In Deermuda-Client-Launcher, enter the server address `127.0.0.1`, log in with any name and password (the account is
created on first login unless `auto_register = false`), trust the server's key, and press **Play**. Ctrl+C in the
server window stops it and disconnects everyone cleanly.

More in [docs/SETUP.md](docs/SETUP.md): configuration (`deermuda.example.toml`), the server console (`who`, `kick`,
`world`, `account ...`), admin accounts (`deermuda account admin <name> on`, console/CLI only), logging.
Docker / running it on the internet: [docs/DOCKER.md](docs/DOCKER.md) and
[docs/SECURITY.md](docs/SECURITY.md) (what is protected, what is not: logins only come through the launcher,
encrypted; a game the launcher didn't start can't log in).

## Repository layout
| Path | What |
|---|---|
| `crates/deermuda-interop` | interface facts about the client (identifiers, names, paths, values); kept apart from the rest |
| `crates/deermuda-proto` | wire formats: DirectPlay 8 frames / enumeration / core messages, Quest3D messages (pure, fuzzed) |
| `crates/deermuda-cgr` | reads the network variable table from your own install at runtime (read-only) |
| `crates/deermuda` | the server: DirectPlay host, shared-variable relay, HTTP, accounts, console |
| `tools/` | server check, packet capture, fixture sanitizer, `dptest` (harness on the real DirectPlay) |
| `docs/` | protocol notes, setup, Docker, progress log |

## Tests
- `cargo test --workspace`: codecs (including every datagram of a real, sanitized session), simulated sessions
  with packet loss, fragmentation and timeouts, accounts, world state, console.
- `tools\dptest\e2e.ps1`: two clients built on Windows' real DirectPlay connect to the server and exchange data
  (needs Visual Studio Build Tools with the x86 C++ toolset).

## License
GPL-3.0 (see [LICENSE](LICENSE)).
