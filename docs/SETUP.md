# Running tef-server against the real client

One-time:
1. Build: `cargo build -p tef-server --release`
2. Fill `serve\` from the client's own cache (no download, no admin): `powershell -ExecutionPolicy Bypass -File tools\setup-serve.ps1`
   (copies the three `.cgr` patches, writes `server_ip.txt` = `127.0.0.1`, keeps `ticket.txt`).

Each play session:
1. Admin PowerShell: `powershell -ExecutionPolicy Bypass -File tools\hosts.ps1 on`
   (maps `tale-of-tales.com` and `www.tale-of-tales.com` to 127.0.0.1, lines tagged `# tef-emulator`).
2. Normal PowerShell in the project folder: `.\target\release\tef-server.exe --dump`
   - HTTP on 127.0.0.1:80, DirectPlay on UDP 25857 (all interfaces, but only this machine's packets are accepted).
   - If Windows Firewall asks about tef-server: local play works whichever you choose; allow "Private" only if you
     want LAN players later (`--allow-lan`).
3. Start the game (`ForestViewer.exe` or the screensaver) and **Connect** (guest) or **Log in**.
   - Accounts live in `tef-accounts.sqlite`. By default the first login with a new name creates the account with a
     random symbol (`[accounts] auto_register`). Manage them with
     `.\target\release\tef-server.exe account list | add <name> <pass> [symbol] | passwd | set | del`.
   - The server reads the login variable table from the game's `engine\network\Common\networkValues.cgr`
     (read-only; `[game] dir` if the game is installed elsewhere). Without it logins stay guests.
4. Ctrl+C in the server window disconnects everyone cleanly.
5. Undo: admin PowerShell `powershell -ExecutionPolicy Bypass -File tools\hosts.ps1 off`

Config: copy `tef.example.toml` to `tef.toml` (all keys optional). Docker: see docs/DOCKER.md.

## Server console
Type into the server's window while it runs:
- `who` - connected players with slot, account and symbol; `kick <slot>`
- `world` - server-owned world state with values; `world all` lists every variable; `world set <name> <value>`,
  `world clear <name>` (values are saved in the database and restored on restart, and pushed to players at once)
- `power list`, `power <name|number> [value] [at <slot>] [as <slot>] [text ...]` - author powers for everyone, e.g.
  `power night 0.8` (fraction = intensity; `power night -1` = normal), `power rain 1` (rain), `power rain 1.8` (snow),
  `power rain 0` (clear), `power rain 3` / `-3` (moon on / off), `power sound 3 at 1` (wolf howl at slot 1's deer), `power present at 1`,
  `power news text Hello forest`. Persistent ones (night, rain, forest, tint, music, twin gods, mood) are remembered
  for late joiners; `power reset` restores the defaults. `power status` shows which author variables each connected
  client has registered (a client ignores values it has not registered). The server's author uses two reserved slots
  (the last two of `[q3d] slots`), which players never get; for the twin gods and the god sphere they appear as deer
  at the spawn point (`[author] spawn` in tef.toml to fix the place). Every power and its values: [POWERS.md](POWERS.md).
- `account list | add | passwd | set | admin <name> on|off | del` - same as the offline CLI
- `shutdown`
Admin status can only be granted here or with the CLI (`tef-server account admin <name> on`), never from the game
or the web endpoints. It is shown in `who` and logged at login; in-game powers for admins are not wired up yet.

Logging: `--dump` (every frame), `--dump-messages` (decoded messages only), `--log FILE` / `[server] log_file`.

## Tests that need no game
- `cargo test --workspace` (codecs, fixtures from a real session, simulated sessions with loss/fragmentation/timeouts).
- `powershell -ExecutionPolicy Bypass -File tools\dptest\e2e.ps1`: two clients built on the *real* Windows DirectPlay
  (`dpnet.dll`, the same stack the game uses) connect to tef-server and exchange data. Needs VS Build Tools (x86).

## Capture tools
- `tef-capture` (old stub: HTTP + UDP hex logger), `tools\capture.ps1` (admin pktmon capture),
  `tools\make_fixtures.py` (sanitized fixture from a pktmon text export).
