# Running tef-server in Docker

Status: the Dockerfile, compose file and container config are written, but **have not been built or run yet** (no
Docker on the development machine). The code is portable Rust (tokio, SQLite bundled), so it should build on Linux
unchanged; please report the first build's output if it doesn't.

## One-time setup (Windows host with Docker Desktop, project folder)
1. Fill the data folder with the bootstrap files from the client's cache (no download):
   `powershell -ExecutionPolicy Bypass -File tools\setup-serve.ps1 -Dest docker-data\serve`
2. Edit `compose.yaml`:
   - `TEF_SERVER_IP`: the Docker host's LAN address as the game clients see it (e.g. `192.168.1.50`).
     `patches/server_ip.txt` answers this, and DirectPlay connects there.
   - the game install path on the `/game` volume (read-only; only `networkValues.cgr` is read).
3. `docker compose up -d --build`

## Clients
Each PC that plays needs `tale-of-tales.com` and `www.tale-of-tales.com` in its hosts file pointing at the Docker
host (on the host itself `tools\hosts.ps1 on` points them at 127.0.0.1, which Docker Desktop forwards).

## Operating it
- Console: `docker attach tef-server`, type `help` (detach with Ctrl+P, Ctrl+Q; Ctrl+C would stop the server).
- Accounts without attaching: `docker compose exec tef tef-server account list --db /data/tef-accounts.sqlite`
  (also `add`, `passwd`, `set`, `admin <name> on|off`, `del`).
- Data: `docker-data/` holds the database (accounts + world state), `logs/tef-server.log` and `serve/`.
- `docker compose stop` sends SIGTERM; the server disconnects players cleanly first.

## Notes
- Inside a container the "only this machine" filter can't work (Docker hides the client's address), so the
  container config sets `allow_lan = true`. Limit who can reach UDP 25857 / TCP 80 with the host firewall.
- The container runs as an unprivileged user; HTTP listens on 8080 inside and compose publishes it as host port 80.
