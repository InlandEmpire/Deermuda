# Running tef-server in a container (Docker or Podman, internet-facing)

Status: written for a Linux host with Docker Engine + Compose, or Podman (Fedora: see below). **Not built or run in Docker yet** (no
Docker on the development machine). The same configuration was smoke-tested outside Docker, on Windows with other
ports. These all behaved as described below:
- refusing to start without the game's variable table,
- registration, login and the login lockout,
- dropping a client that never finishes its request,
- no passwords in the log.

Please report the output of the first build if it fails. Read [SECURITY.md](SECURITY.md) before opening ports.

## What the server needs
- **One file from the game:** `engine/network/Common/networkValues.cgr` (3.41). No other game files, and nothing
  from Tale of Tales is downloaded. The server refuses to start without it (`[game] require_tables`), because it is
  what lets the server check which player may write which variable.
- **Ports:** TCP for login, published as host port 80 (it is 8080 inside the container), and **UDP 25857** for the
  game. The game always uses 25857; the HTTP port is whatever you give tef-modder (`host` = 80, `host:8080` = 8080).
- **Clients:** patched with tef-modder (a separate project), pointing at this host. Patched clients keep the bootstrap
  files locally, so this server only answers the login endpoints for them.

## Docker: one-time setup
```sh
git clone <this repository> tef-emulator && cd tef-emulator
mkdir -p docker-data/game/engine/network/Common
# copy networkValues.cgr from a game install into docker-data/game/engine/network/Common/
sudo chown -R 10001:10001 docker-data      # the container runs as uid 10001
docker compose up -d --build
docker logs -f tef-server                   # expect "network variables loaded" and "console ready"
```
Optional, for unpatched clients (hosts-file redirect) or tef-modder's "bootstrap from your server" mode:
- put the bootstrap files in `docker-data/serve/` (`tef-modder-cli export-serve docker-data/serve --server <host>`,
  or `tools\setup-serve.ps1 -Dest docker-data\serve` on Windows);
- set `TEF_SERVER_IP` in `compose.yaml` to the public name or IP.

## Fedora with Podman (rootless)
Podman builds and runs the same `Dockerfile`. Four differences from Docker matter here:
- **No root.** The container runs as your user. Ports below 1024 aren't allowed, so login uses host port **8857**: in
  tef-modder, enter `<host>:8857`. Any free port works: it maps to 8080 inside the container, which doesn't
  clash with anything on the host. Check a port is free with `ss -tlnp | grep :8857`. UDP 25857 is fixed by the game.
- **SELinux.** The data folder is mounted with `:Z`.
- **File ownership.** The container user (uid 10001) maps to a sub-uid of yours, so the data folder is
  `chown`ed with `podman unshare`.
- **Firewall.** firewalld is not bypassed the way Docker bypasses ufw: you open the ports yourself.

**1. Install and get the code** (Podman is preinstalled on Fedora Workstation and Server):
```sh
sudo dnf install -y podman git
git clone <this repository> ~/tef-emulator
cd ~/tef-emulator
```

**2. The one game file.** From the Windows PC (PowerShell, OpenSSH is built into Windows 11):
```powershell
scp "C:\Program Files (x86)\Tale of Tales\The Endless Forest 3\engine\network\Common\networkValues.cgr" you@fedora-host:
```
Then on Fedora:
```sh
mkdir -p ~/tef-emulator/docker-data/game/engine/network/Common
mv ~/networkValues.cgr ~/tef-emulator/docker-data/game/engine/network/Common/
podman unshare chown -R 10001:10001 ~/tef-emulator/docker-data
```

**3. Build the image** (it downloads the Rust image and the crates, and takes a few minutes):
```sh
cd ~/tef-emulator
podman build -t tef-server:0.3.0 .
```

**4. First run, in the foreground with the console.** Type `help`; Ctrl+C stops it:
```sh
podman run --rm -it --name tef-server --init \
  -p 8857:8080/tcp -p 25857:25857/udp \
  -v ~/tef-emulator/docker-data:/data:Z \
  --read-only --tmpfs /tmp:size=16m --cap-drop=all --security-opt no-new-privileges \
  --memory=512m --cpus=1 --pids-limit=64 --ulimit nofile=4096:4096 \
  localhost/tef-server:0.3.0
```
Expect `network variables loaded from the game's networkValues.cgr` and `console ready`. If it stops with
`cannot read networkValues.cgr`, check step 2 (the path and the `chown`).

**5. Open the ports** (firewalld):
```sh
sudo firewall-cmd --permanent --add-port=8857/tcp --add-port=25857/udp
sudo firewall-cmd --reload
```
Forward the same two ports on your router. Then patch a client with tef-modder using `<public address>:8857`
and log in.

**6. Run it as a service** (starts on boot, restarts on failure). Uses the Quadlet unit in `docker/`:
```sh
mkdir -p ~/.config/containers/systemd
cp ~/tef-emulator/docker/tef-server.container ~/.config/containers/systemd/
systemctl --user daemon-reload
systemctl --user start tef-server
sudo loginctl enable-linger "$USER"          # keep it running when you are logged out / after reboot
journalctl --user -u tef-server -f           # the log
```
The unit expects the folder at `~/tef-emulator/docker-data`; edit `Volume=` in the copied file if it is elsewhere.
Stop with `systemctl --user stop tef-server`.

**Managing it while it runs as a service:**
- Accounts: `podman exec tef-server tef-server account list --db /data/tef-accounts.sqlite`. `add`, `passwd`, `set`,
  `admin` and `del` work the same way.
- The interactive console (`who`, `kick`, `power ...`) needs a terminal, which a systemd service doesn't have. For
  a session with the console, stop the service and run step 4 with `-dit` instead of `--rm -it`. Then use
  `podman attach tef-server`, and detach with Ctrl+P, Ctrl+Q.
- Updating: `git pull`, `podman build -t tef-server:0.3.0 .`, `systemctl --user restart tef-server`. If the
  version number changed, also update `Image=` in the unit and the tag.

**Port 80 instead of 8857** (optional, so clients can enter just the host name):
```sh
echo 'net.ipv4.ip_unprivileged_port_start=80' | sudo tee /etc/sysctl.d/90-unprivileged-port-80.conf
sudo sysctl --system
```
Then publish `-p 80:8080/tcp` (or `PublishPort=80:8080/tcp` in the unit), and open `80/tcp` in firewalld instead
of 8857.

**Client addresses:** Podman's default rootless networking on current Fedora (pasta) keeps the players' real
addresses, which the per-address limits rely on. Check the log: `web login ok ... ip=` should show their public
IPs. If they all show the same private address, run with `--network=host`, or `Network=host` in the unit.

`podman compose up -d --build` with `compose.yaml` also works if `podman-compose` is installed (`sudo dnf install
podman-compose`). Run it as `TEF_HTTP_PORT=8857 podman compose up -d --build`, because rootless can't publish
port 80.

## Opening it to the internet
1. Forward **UDP 25857** and **TCP 80** (or the HTTP port you chose) to the host. Nothing else.
2. Host firewall: allow exactly those two. Docker's published ports bypass `ufw`'s default rules on many
   distributions. Check from outside with `nmap -sU -p 25857 <host>` and `nmap -p 80 <host>`.
3. Check that the log shows the clients' real addresses (`web login ok ... ip=<their IP>`). If every client
   appears as `172.x.x.x`, Docker's userland proxy is in use. The per-address limits would then treat everyone as one
   address: disable it (`"userland-proxy": false` in `/etc/docker/daemon.json`) or use `network_mode: host`.
4. Decide on registration: `[accounts] auto_register = true` (the default in `docker/tef.docker.toml`) lets anyone
   who reaches the server create an account by logging in with a new name. It is limited to 3 per address and 30 in
   total per hour, and to 10,000 accounts. Set it to `false` and use `account add` in the console for a private server.

## Operating it
- **Console:** `docker attach tef-server`, then type `help`. Detach with Ctrl+P, Ctrl+Q; Ctrl+C stops the server.
- **Accounts without attaching:** `docker compose exec tef tef-server account list --db /data/tef-accounts.sqlite`.
  `add`, `passwd`, `set`, `admin <name> on|off` and `del` work the same way.
- **Logs:** `docker logs tef-server`, kept by Docker and rotated (5 × 10 MB). They contain account names and client
  IP addresses, never passwords.
- **Data:** `docker-data/tef-accounts.sqlite` holds the accounts (passwords are PBKDF2 hashes) and the world state.
  Back it up while the server is stopped, or with `sqlite3 ... ".backup ..."`.
- **Stopping and updating:** `docker compose stop` sends SIGTERM, and the server disconnects players cleanly first.
  To update: `git pull && docker compose up -d --build`.

## What the container is allowed to do
`compose.yaml` runs it like this:
- as uid 10001;
- with a read-only root filesystem, plus a 16 MB `/tmp`;
- with all Linux capabilities dropped and `no-new-privileges`;
- with at most 512 MB of memory, 1 CPU, 64 processes and 4,096 open files;
- writing only to `/data`.

The image is Debian slim with one stripped binary. It is built with the Rust version and dependency versions pinned
in this repository.
