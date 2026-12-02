# Running Deermuda against the real client

One-time:
1. Build: `cargo build -p deermuda --release`
2. Patch the game with [Deermuda-Client-Patcher](https://github.com/InlandEmpire/Deermuda-Client-Patcher), server
   address `127.0.0.1` (or this PC's LAN address for players on your network).

Each play session:
1. PowerShell in the project folder: `.\target\release\deermuda.exe --dump`
   - HTTP on 127.0.0.1:80, DirectPlay on UDP 25857 (all interfaces, but only this machine's packets are accepted).
   - If Windows Firewall asks about Deermuda: local play works whichever you choose; allow "Private" only if you
     want LAN players later (`--allow-lan`).
2. Start the game (`ForestViewer.exe` or the screensaver) and **Connect** (guest) or **Log in**.
   - Accounts live in `deermuda-accounts.sqlite`. By default the first login with a new name creates the account with a
     random symbol (`[accounts] auto_register`). Manage them with
     `.\target\release\deermuda.exe account list | add <name> <pass> [symbol] | passwd | set | del`.
   - Symbols (pictograms) are unique per account and made of one character from each group `A-O`, `P-Z`/`a-d`,
     `e-s`, `t-z`/`0-7` (e.g. `AQet`), optionally with the glyph set `2`, `3` or `4` in front (`2AQet`). Players
     can choose theirs with Deermuda-Client-Patcher's "Set symbol" (account name and password); turn that off
     with `[accounts] custom_symbols = false`.
   - The server reads the login variable table from the game's `engine\network\Common\networkValues.cgr`
     (read-only; `[game] dir` if the game is installed elsewhere). Without it logins stay guests.
3. Ctrl+C in the server window disconnects everyone cleanly.

Config: copy `deermuda.example.toml` to `deermuda.toml` (all keys optional). Docker: see docs/DOCKER.md.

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
  at the spawn point (`[author] spawn` in deermuda.toml to fix the place). Every power and its values: [POWERS.md](POWERS.md).
- `account list | add | passwd | set | admin <name> on|off | del` - same as the offline CLI
- `shutdown`
Admin status can only be granted here or with the CLI (`deermuda account admin <name> on`), never from the game
or the web endpoints. It is shown in `who` and logged at login; in-game powers for admins are not wired up yet.

Logging: `--dump` (every frame), `--dump-messages` (decoded messages only), `--log FILE` / `[server] log_file`.

## Tests that need no game
- `cargo test --workspace` (codecs, fixtures from a real session, simulated sessions with loss/fragmentation/timeouts).
- `powershell -ExecutionPolicy Bypass -File tools\dptest\e2e.ps1`: two clients built on the *real* Windows DirectPlay
  (`dpnet.dll`, the same stack the game uses) connect to Deermuda and exchange data. Needs VS Build Tools (x86).

## Capture tools
- `tools\capture.ps1` (admin pktmon capture), `tools\make_fixtures.py` (sanitized fixture from a pktmon text
  export).
