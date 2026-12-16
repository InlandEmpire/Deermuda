# Running Deermuda against the real client

One-time:
1. Build: `cargo build -p deermuda --release`
2. Get [Deermuda-Client-Launcher](https://github.com/InlandEmpire/Deermuda-Client-Launcher) (formerly
   Deermuda-Client-Patcher).

Each play session:
1. PowerShell in the project folder: `.\target\release\deermuda.exe --dump`
   - Login on 127.0.0.1:80, only through the launcher (TLS; a game the launcher didn't start is told to log in with
     it), DirectPlay on UDP 25857 (all interfaces, but only this machine's packets are accepted).
   - The first start makes the server's key (`deermuda-tls.key`) and logs its fingerprint; `deermuda fingerprint`
     prints it again. Keep the file: launchers remember the key.
   - If Windows Firewall asks about Deermuda: local play works whichever you choose; allow "Private" only if you
     want LAN players later (`--allow-lan`).
2. In the launcher, enter the server address `127.0.0.1` (or this PC's LAN address for players on your network), log
   in, trust the key, and press **Play**. The game starts logged in. (Without the launcher: start the game and
   **Connect** as a guest.)
   - Accounts live in `deermuda-accounts.sqlite`. By default the first login with a new name creates the account with a
     random symbol (`[accounts] auto_register`). Manage them with
     `.\target\release\deermuda.exe account list | add <name> <pass> [symbol] | passwd | set | del`.
   - Symbols (pictograms) are unique per account and made of one character from each group `A-O`, `P-Z`/`a-d`,
     `e-s`, `t-z`/`0-7` (e.g. `AQet`), optionally with the glyph set `2`, `3` or `4` in front (`2AQet`). Players
     can choose theirs with Deermuda-Client-Launcher's "Set symbol"; turn that off
     with `[accounts] custom_symbols = false`.
   - A new account's deer is a fawn for 30 days, then an adult (`[accounts] fawn_days`, `0` = start as adults). The
     player decides when the account is made (the launcher's "Start as fawn (new accounts only)" checkbox, on by
     default). `account list` shows the days left; `account set <name> fawn <days|off>` changes them.
   - Sets (the four spells a deer wears) are saved from the game, or chosen in Deermuda-Client-Launcher from a set
     file on the player's PC (only four numbers reach the server). Only sets the game can draw are stored. Turn the
     launcher's part off with `[accounts] custom_sets = false`. `account set <name> spells 30,30,40,0` sets one
     (antlers, mask, pelt, shapeshift).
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
- `account list | add | passwd | logout | set | admin <name> on|off | del` - same as the offline CLI (`logout` ends
  the account's launcher logins; `passwd` does too)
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
