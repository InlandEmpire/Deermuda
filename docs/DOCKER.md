# Running Deermuda in a container (Docker or Podman, internet-facing)

Status: written for a Linux host with Docker Engine + Compose, or Podman (Fedora: see below).
- **Verified (0.3.3, December 2026):** on Fedora with rootless Podman, the image built from the `Dockerfile` and
  ran with the hardening options of step 4, directly on port 80. Game clients from outside the network connected
  over the internet and played together.
- **Smoke-tested outside a container** (Windows, other ports, the same configuration):
  - refusing to start without the game's variable table;
  - registration, login and the login lockout;
  - Deermuda-Client-Launcher's encrypted connection (0.6.0): login, the game's requests through its bridge, and
    logins without it being refused;
  - dropping a client that never finishes its request;
  - no passwords in the log.
- **Not yet tried:** Docker Engine with Compose, and the Quadlet service unit.

Please report the output of the first build if it fails. Read [SECURITY.md](SECURITY.md) before opening ports.

## What the server needs
- **One file from your own game install:** `engine/network/Common/networkValues.cgr` (3.41). No other game files,
  and nothing is downloaded. The server refuses to start without it (`[game] require_tables`), because it is
  what lets the server check which player may write which variable.
- **Ports:** one TCP port for login, published as host port 80 by default (it is 8080 inside the container), and
  **UDP 25857** for the game. The game always uses 25857. Logins only come through **Deermuda-Client-Launcher**,
  encrypted (TLS 1.3): players enter your address in the launcher, log in there, and the launcher logs the game in.
  Any TCP port works; with another one than 80, players enter `host:port` (see
  [Another login port](#another-login-port)). A game that wasn't started by the launcher can't log in: the server
  doesn't look at a password sent without encryption, and the game shows "Log in with Deermuda-Client-Launcher."
- **Clients:** [Deermuda-Client-Launcher](https://github.com/InlandEmpire/Deermuda-Client-Launcher) (a separate
  project), pointing at this host. Patched clients keep their startup files locally, so this server only answers the
  login endpoints. It serves no game files, and none are needed on the server.
- **A key** for the encrypted connection, `docker-data/deermuda-tls.key`. The server makes it on its first start.
  Keep it with the data and back it up: players' launchers remember it, and a new key makes them warn that the
  server changed. See [The server's key](#the-servers-key).

## Docker: one-time setup
```sh
git clone <repository URL> && cd Deermuda
mkdir -p docker-data/game/engine/network/Common
# copy networkValues.cgr from a game install into docker-data/game/engine/network/Common/
sudo chown -R 10001:10001 docker-data      # the container runs as uid 10001
docker compose up -d --build
docker logs -f deermuda                   # expect "network variables loaded", the key fingerprint and "console ready"
```
> **Third-party content:** the only game file the server reads is `networkValues.cgr` from your own install, and it
> never sends it to anyone. Don't put the game's files or anyone else's content on a public server: sharing them is
> up to their owners.

## Fedora with Podman (rootless)
Podman builds and runs the same `Dockerfile`. Four differences from Docker matter here:
- **No root, and port 80.** The container runs as your user, and by default ordinary users can't use ports below
  1024, so step 0 allows port 80 (players then enter just your address). You can publish any port above 1024
  instead and skip step 0: see [Another login port](#another-login-port). Inside the container the server listens on 8080,
  which doesn't clash with anything on the host. UDP 25857 is fixed by the game.
- **SELinux.** The data folder is mounted with `:Z`.
- **File ownership.** The container user (uid 10001) maps to a sub-uid of yours, so the data folder is
  `chown`ed with `podman unshare`.
- **Firewall.** firewalld is not bypassed the way Docker bypasses ufw: you open the ports yourself.

**0. Allow port 80 for your user** (once). Check nothing else uses it: `sudo ss -tlnp | grep ':80 '` must print
nothing.
```sh
echo 'net.ipv4.ip_unprivileged_port_start=80' | sudo tee /etc/sysctl.d/90-unprivileged-port-80.conf
sudo sysctl --system
```

**1. Install and get the code** (Podman is preinstalled on Fedora Workstation and Server):
```sh
sudo dnf install -y podman git
git clone <repository URL> ~/Deermuda
cd ~/Deermuda
```

**2. The one game file.** From the Windows PC (PowerShell, OpenSSH is built into Windows 11):
```powershell
scp "C:\Program Files (x86)\Tale of Tales\The Endless Forest 3\engine\network\Common\networkValues.cgr" you@fedora-host:
```
Then on Fedora:
```sh
mkdir -p ~/Deermuda/docker-data/game/engine/network/Common
mv ~/networkValues.cgr ~/Deermuda/docker-data/game/engine/network/Common/
podman unshare chown -R 10001:10001 ~/Deermuda/docker-data
```

**3. Build the image** (it downloads the Rust image and the crates, and takes a few minutes):
```sh
cd ~/Deermuda
podman build -t deermuda:0.8.0 .
```

**4. First run, in the foreground with the console.** Type `help`; Ctrl+C stops it:
```sh
podman run --rm -it --name deermuda --init \
  -p 80:8080/tcp -p 25857:25857/udp \
  -v ~/Deermuda/docker-data:/data:Z \
  --read-only --tmpfs /tmp:size=16m --cap-drop=all --security-opt no-new-privileges \
  --memory=512m --cpus=1 --pids-limit=64 --ulimit nofile=4096:4096 \
  localhost/deermuda:0.8.0
```
Expect `network variables loaded from the game's networkValues.cgr`, a line with `key fingerprint SHA256:...` and
`console ready`. If it stops with `cannot read networkValues.cgr`, check step 2 (the path and the `chown`).

**5. Open the ports** (firewalld):
```sh
sudo firewall-cmd --permanent --add-port=80/tcp --add-port=25857/udp
sudo firewall-cmd --reload
```
Forward the same two ports on your router (**TCP 80** and **UDP 25857**). Then enter `<public address>` in
Deermuda-Client-Launcher and log in. The address can be a host name. If your IP changes, use a DDNS name (see
[Your address](#your-address)).

**6. Run it as a service** (starts on boot, restarts on failure). Uses the Quadlet unit in `docker/`:
```sh
mkdir -p ~/.config/containers/systemd
cp ~/Deermuda/docker/deermuda.container ~/.config/containers/systemd/
systemctl --user daemon-reload
systemctl --user start deermuda
sudo loginctl enable-linger "$USER"          # keep it running when you are logged out / after reboot
journalctl --user -u deermuda -f           # the log
```
The unit expects the folder at `~/Deermuda/docker-data`; edit `Volume=` in the copied file if it is elsewhere.
Stop with `systemctl --user stop deermuda`.

**Managing it while it runs as a service:**
- Accounts: `podman exec deermuda deermuda account list --db /data/deermuda-accounts.sqlite`. `add`, `passwd`,
  `logout`, `set`, `admin` and `del` work the same way.
- Players choosing their own symbol (Deermuda-Client-Launcher's "Set symbol") is on by default. To switch it off,
  add `-e DEERMUDA_CUSTOM_SYMBOLS=false` to the `podman run` command, or uncomment
  `Environment=DEERMUDA_CUSTOM_SYMBOLS=false` in the unit. The launcher then tells players that this server doesn't
  allow it. Symbols stay unique either way.
- Fawns: a new account's deer is a fawn for 30 days, unless the player unticks the launcher's "Start as fawn". Change
  the time with `-e DEERMUDA_FAWN_DAYS=14` (or `Environment=DEERMUDA_FAWN_DAYS=14` in the unit); `0` makes new
  accounts start as adults. For one account: `account set <name> fawn <days|off>`.
- Players choosing their set in the launcher (from a set file on their PC; only four checked numbers reach the
  server) is on by default. Switch it off with `-e DEERMUDA_CUSTOM_SETS=false` (or `Environment=` in the unit). The
  game's own "save set" keeps working, with the same check.
- The interactive console (`who`, `kick`, `power ...`) needs a terminal, which a systemd service doesn't have. For
  a session with the console, stop the service and run step 4 with `-dit` instead of `--rm -it`. Then use
  `podman attach deermuda`, and detach with Ctrl+P, Ctrl+Q.
- Updating: `git pull`, `podman build -t deermuda:0.8.0 .`, `systemctl --user restart deermuda`. If the
  version number changed, also update `Image=` in the unit and the tag.

**Client addresses:** Podman's default rootless networking on current Fedora (pasta) keeps the players' real
addresses, which the per-address limits rely on. Check the log: `TLS ...` and `HTTP ...` lines should show their
public IPs after `peer=`. If they all show the same private address, run with `--network=host`, or `Network=host` in the
unit.

`podman compose up -d --build` with `compose.yaml` also works if `podman-compose` is installed (`sudo dnf install
podman-compose`). Its login port is 80, so step 0 is needed for it too.

## The server's key
The launcher's connection is encrypted with a key the server makes itself (`deermuda-tls.key` in the data folder).
There is no certificate and nothing to buy or renew. The first time a player connects, the launcher shows the key's
**fingerprint** and asks them to trust it. After that it refuses any other key for your address, so nobody in
between can pretend to be your server.

Publish the fingerprint where your players look (your website, Discord), so they can compare it on their first
connection. It is printed at every start (`key fingerprint SHA256:...`), and by:
```sh
podman exec deermuda deermuda fingerprint --config /etc/deermuda/deermuda.toml    # Docker: docker exec ...
```
- **Back it up** with the accounts database. If the key is lost, the server makes a new one, and every player's
  launcher refuses it until the player confirms the new fingerprint (the launcher explains this).
- **Never share the key file.** Whoever has it can pretend to be your server.
- **To replace it on purpose** (for example after it leaked): stop the server, delete `deermuda-tls.key`, start the
  server, and publish the new fingerprint.

## Another login port
Port 80 is the default only so that players can enter just your address. If port 80 is taken on your machine (a web
server), or you don't want to allow it for your user:
1. Publish another port, for example 8857: `-p 8857:8080/tcp` with `podman run`, `PublishPort=8857:8080/tcp` in the
   unit, or `DEERMUDA_HTTP_PORT=8857` for `compose.yaml`. Step 0 isn't needed for ports above 1024.
2. Open and forward TCP 8857 instead of 80 (step 5).
3. Players enter `<address>:8857` in the launcher. The game still uses UDP 25857.

## Your address
Players enter either:
- **your public IP**, if it never changes; or
- **a host name**, if your IP changes (a dynamic IP from your ISP). Use a DDNS name (DuckDNS, No-IP, your
  router's DDNS feature, or a record in your own domain kept current by a DDNS client). When the IP changes,
  players are offline until the record follows (usually minutes). They don't need to do anything. With a raw IP,
  every player has to enter the new one.

  The name must point **straight at your IP**. In Cloudflare that means "DNS only" (grey cloud), not "Proxied":
  Cloudflare's proxy carries neither the game's UDP nor the launcher's connection. The game hands the name to
  DirectPlay (Windows' `dpnet.dll`), which looks it up: that was checked with the DirectPlay test client, not yet
  with the game itself.

## Troubleshooting: the game doesn't connect
Start with the server log. When anything reaches the server, it logs lines like these:
- `TLS POST /deermuda/session ...` / `launcher login ok`: a launcher logged in;
- `TLS GET ...`: the game's login through a launcher;
- `plain-HTTP login refused`: a game that wasn't started by the launcher (it tells the player to log in with it);
- `game client looking for the server`: someone reached the game port;
- `CONNECT`, then `player joined`: a client connected.

If none of these appear while a client tries to connect, the packets aren't arriving. Check the hops in order. The
checker below runs on a Windows PC and tests both ports the way the game does:
```powershell
powershell -ExecutionPolicy Bypass -File tools\check-server.ps1 -Server <address>
```
1. **On the server itself:** `curl -i http://127.0.0.1/TheEndlessForest/` must answer `404` with
   `Server: deermuda`. If it doesn't, the container isn't running or the mapping is wrong. It must be
   `-p 80:8080` (or your port, `:8080`): the server listens on 8080 *inside* the container.
2. **From a PC on the same network, using the server's LAN address** (for example `192.168.1.20`, shown by
   `ip -4 addr`): run the checker with `-Server <LAN address>`. If this fails, it's the firewall.
   `sudo firewall-cmd --list-all` must show `80/tcp` and `25857/udp` (or a port range covering them) in the
   active zone.
3. **The public address, tested from outside your network** (a phone hotspot, a friend). A PC at home that uses
   your own public IP often gets **no answer even when everything is right**: many routers don't loop traffic
   back in ("NAT hairpinning"). Play from home with the LAN address (enter `<LAN address>` in the launcher), and
   give the public address to players outside. If the test from outside fails, check the router: forward **TCP
   80** and **UDP 25857** to the server's LAN address. Also check that the public IP is really yours: with
   carrier-grade NAT (common on mobile and some fibre ISPs) the router's WAN address is not the address the internet
   sees, and no port forward can work.
4. **The client:** Deermuda-Client-Launcher must show the server as ready, and the player logged in. If it says the
   server's key changed, see [The server's key](#the-servers-key). The game always uses UDP 25857, whatever TCP port
   you give.

`podman compose` failing with `failed to connect to the docker API at unix:///run/user/1000/podman/podman.sock`
means it's using Docker's compose plugin, which needs Podman's socket: `systemctl --user enable --now podman.socket`.
`podman run` or the systemd unit doesn't need it.

## Opening it to the internet
1. Forward **UDP 25857** and **TCP 80** (or the login port you chose) to the host. Nothing else.
2. Host firewall: allow exactly those two. Docker's published ports bypass `ufw`'s default rules on many
   distributions. Check from outside with `nmap -sU -p 25857 <host>` and `nmap -p 80 <host>`.
3. Check that the log shows the clients' real addresses (`peer=<their IP>` on `TLS ...` and `HTTP ...` lines). If every
   client appears as `172.x.x.x`, Docker's userland proxy is in use. The per-address limits would then treat everyone
   as one address: disable it (`"userland-proxy": false` in `/etc/docker/daemon.json`) or use `network_mode: host`.
4. Decide on registration: `[accounts] auto_register = true` (the default in `docker/deermuda.docker.toml`) lets anyone
   who reaches the server create an account by logging in with a new name. It is limited to 3 per address and 30 in
   total per hour, and to 10,000 accounts. Set it to `false` and use `account add` in the console for a private server.

## Operating it
- **Console:** `docker attach deermuda`, then type `help`. Detach with Ctrl+P, Ctrl+Q; Ctrl+C stops the server.
- **Accounts without attaching:** `docker compose exec deermuda deermuda account list --db /data/deermuda-accounts.sqlite`.
  `add`, `passwd`, `logout`, `set`, `admin <name> on|off` and `del` work the same way. `passwd` and `logout` also
  end the account's launcher logins (for a player who lost their PC, for example).
- **Logs:** `docker logs deermuda`, kept by Docker and rotated (5 × 10 MB). They contain account names and client
  IP addresses, never passwords or launcher tokens.
- **Data:** `docker-data/deermuda-accounts.sqlite` holds the accounts (passwords are PBKDF2 hashes, launcher logins
  are stored as hashes too) and the world state. `docker-data/deermuda-tls.key` is the server's key. Back both up
  while the server is stopped, or the database with `sqlite3 ... ".backup ..."`.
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
