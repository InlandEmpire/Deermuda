# Running Deermuda in a container (Docker or Podman, internet-facing)

Status: written for a Linux host with Docker Engine + Compose, or Podman (Fedora: see below).
- **Verified (0.3.3, December 2026):** on Fedora with rootless Podman, the image built from the `Dockerfile` and
  ran with the hardening options of step 4, directly on port 80 (no nginx). Game clients from outside the network
  connected over the internet and played together.
- **Smoke-tested outside a container** (Windows, other ports, the same configuration):
  - refusing to start without the game's variable table;
  - registration, login and the login lockout;
  - dropping a client that never finishes its request;
  - no passwords in the log.
- **Not yet tried:** Docker Engine with Compose, the Quadlet service unit, and the "Behind nginx" setups. The 0.4.0
  rename changed only names in these files.

Please report the output of the first build if it fails. Read [SECURITY.md](SECURITY.md) before opening ports.

## What the server needs
- **One file from your own game install:** `engine/network/Common/networkValues.cgr` (3.41). No other game files,
  and nothing is downloaded. The server refuses to start without it (`[game] require_tables`), because it is
  what lets the server check which player may write which variable.
- **Ports:** TCP for login, published as host port 80 (it is 8080 inside the container), and **UDP 25857** for the
  game. The game always uses 25857, and patched clients must reach login on **port 80**: give Deermuda-Client-Patcher just the host. With `host:port` the login fails, because the game's web cache can't store `host:port` names.
- **Clients:** patched with [Deermuda-Client-Patcher](https://github.com/InlandEmpire/Deermuda-Client-Patcher) (a
  separate project), pointing at this host. Patched clients keep their startup files locally, so this server only
  answers the login endpoints. It serves no game files, and none are needed on the server.

## Docker: one-time setup
```sh
git clone <repository URL> && cd Deermuda
mkdir -p docker-data/game/engine/network/Common
# copy networkValues.cgr from a game install into docker-data/game/engine/network/Common/
sudo chown -R 10001:10001 docker-data      # the container runs as uid 10001
docker compose up -d --build
docker logs -f deermuda                   # expect "network variables loaded" and "console ready"
```
> **Third-party content:** the only game file the server reads is `networkValues.cgr` from your own install, and it
> never sends it to anyone. Don't put the game's files or anyone else's content on a public server: sharing them is
> up to their owners.

## Fedora with Podman (rootless)
Podman builds and runs the same `Dockerfile`. Four differences from Docker matter here:
- **No root, but login must be on port 80.** The container runs as your user, and by default ordinary users can't
  use ports below 1024, so step 0 allows port 80. It has to be 80: in Deermuda-Client-Patcher you enter just `<host>`. With
  `<host>:<port>` the game's login fails ("Something went wrong. Please try again."), because the game saves every
  download in a cache folder named after the host, and Windows doesn't allow `:` in folder names. Inside the
  container the server still listens on 8080, which doesn't clash with anything on the host. UDP 25857 is fixed by
  the game.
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
podman build -t deermuda:0.5.0 .
```

**4. First run, in the foreground with the console.** Type `help`; Ctrl+C stops it:
```sh
podman run --rm -it --name deermuda --init \
  -p 80:8080/tcp -p 25857:25857/udp \
  -v ~/Deermuda/docker-data:/data:Z \
  --read-only --tmpfs /tmp:size=16m --cap-drop=all --security-opt no-new-privileges \
  --memory=512m --cpus=1 --pids-limit=64 --ulimit nofile=4096:4096 \
  localhost/deermuda:0.5.0
```
Expect `network variables loaded from the game's networkValues.cgr` and `console ready`. If it stops with
`cannot read networkValues.cgr`, check step 2 (the path and the `chown`).

**5. Open the ports** (firewalld):
```sh
sudo firewall-cmd --permanent --add-port=80/tcp --add-port=25857/udp
sudo firewall-cmd --reload
```
Forward the same two ports on your router (**TCP 80** and **UDP 25857**). Then patch a client with Deermuda-Client-Patcher
using just `<public address>` (no port) and log in. The address can be a host name. If your IP changes, use a DDNS
name (see step 2 of "Behind nginx").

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
- Accounts: `podman exec deermuda deermuda account list --db /data/deermuda-accounts.sqlite`. `add`, `passwd`, `set`,
  `admin` and `del` work the same way.
- Players choosing their own symbol (Deermuda-Client-Patcher's "Set symbol") is on by default. To switch it off, add
  `-e DEERMUDA_CUSTOM_SYMBOLS=false` to the `podman run` command, or uncomment `Environment=DEERMUDA_CUSTOM_SYMBOLS=false`
  in the unit. The patcher then tells players that this server doesn't allow it. Symbols stay unique either way.
- The interactive console (`who`, `kick`, `power ...`) needs a terminal, which a systemd service doesn't have. For
  a session with the console, stop the service and run step 4 with `-dit` instead of `--rm -it`. Then use
  `podman attach deermuda`, and detach with Ctrl+P, Ctrl+Q.
- Updating: `git pull`, `podman build -t deermuda:0.5.0 .`, `systemctl --user restart deermuda`. If the
  version number changed, also update `Image=` in the unit and the tag.

### Behind nginx (port 80 already used by a web server on the same machine)
Skip this if nothing else uses port 80: Deermuda on port 80 itself (step 0 and steps 4–6 above) needs no nginx.
If nginx already listens on port 80, Deermuda can't take it. Instead, nginx passes only the game's paths
(`/TheEndlessForest/...`, plus the patcher's `/deermuda/symbol`) to Deermuda on a port that only this machine can reach. Your other sites and services
(Matrix, Rails, cloudflared) keep working.

Do steps 1–3 above first (code, game file, build). Skip step 0. Then:

**1. Check who has port 80:**
```sh
sudo ss -tlnp | grep ':80 '
sudo firewall-cmd --list-all
```
- nginx on `0.0.0.0:80`, `*:80` or `[::]:80`, **and** `http` or `80/tcp` listed by firewall-cmd: nginx already
  serves port 80 to the internet. Continue with step 2.
- nginx only on `127.0.0.1:80`, or port 80 not open in the firewall (your sites are reached only through
  cloudflared): port 80 has been closed until now. Read
  [Opening port 80 when your sites use cloudflared](#opening-port-80-when-your-sites-use-cloudflared) first.
- Nothing listed by `ss`: you don't need nginx. Use step 0 and steps 4–6 above.

**2. Choose the address players use.** It goes in three places: Deermuda-Client-Patcher, the nginx block (step 4) and the
check (step 8). Either:
- **your public IP**, if it never changes; or
- **a host name**, if your IP changes (a dynamic IP from your ISP). Use a DDNS name (DuckDNS, No-IP, your
  router's DDNS feature, or a record in your own domain kept current by a DDNS client). When the IP changes,
  players are offline until the record follows (usually minutes). They don't need to patch again. With a raw IP,
  every player has to re-patch after each change.

  The name must point **straight at your IP**. In Cloudflare that means "DNS only" (grey cloud), not "Proxied":
  Cloudflare's proxy carries neither the game's UDP nor this old HTTP client. Login works with names (the client
  originally used one). The game hands the name to DirectPlay (Windows' `dpnet.dll`), which looks it
  up: that was checked with the DirectPlay test client, not yet with the game itself.

**3. Run Deermuda on a local-only port** (8857 here; any free port). `127.0.0.1:` means only programs on this
machine can reach it, so don't open it in the firewall or the router. From the repository folder:
```sh
cd ~/Deermuda
podman stop deermuda; podman rm deermuda      # an old container, if any ("no such container" is fine)
podman run -dit --name deermuda --init \
  -p 127.0.0.1:8857:8080/tcp -p 25857:25857/udp \
  -e DEERMUDA_TRUSTED_PROXIES=127.0.0.1 \
  -v "$PWD/docker-data:/data:Z" \
  --read-only --tmpfs /tmp:size=16m --cap-drop=all --security-opt no-new-privileges \
  --memory=512m --cpus=1 --pids-limit=64 --ulimit nofile=4096:4096 \
  localhost/deermuda:0.5.0
podman logs deermuda
curl -i http://127.0.0.1:8857/TheEndlessForest/
```
The log should show `network variables loaded ...` and `console ready`. curl should get `404` with
`X-Deermuda: 0.5.0`. `-dit` keeps it running in the background with its console: `podman attach deermuda`,
then detach with Ctrl+P, Ctrl+Q. To run it as a service instead (step 6 above), use the two commented
"behind nginx" lines in the copied unit in place of `PublishPort=80:8080/tcp`.

**4. An nginx block for the game:** `sudo nano /etc/nginx/conf.d/deermuda.conf`. The game sends the address from step 2
as `Host`, so this block answers only that name and leaves your other sites alone:
```nginx
server {
    listen 80;
    listen [::]:80;
    server_name YOUR_ADDRESS;          # REPLACE with the address from step 2, e.g. forest.example.org or 203.0.113.10

    location /TheEndlessForest/ {
        proxy_pass http://127.0.0.1:8857;
        proxy_set_header Host $host;
        # set (not append): the client can't fake its address
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_read_timeout 30s;
        client_max_body_size 1k;
    }
    # Deermuda-Client-Patcher's "Set symbol" (players choosing their symbol; a small POST form)
    location = /deermuda/symbol {
        proxy_pass http://127.0.0.1:8857;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_read_timeout 30s;
        client_max_body_size 1k;
    }
    location / { return 404; }
}
```
No HTTPS, no redirect to HTTPS: the 2012 client only speaks plain HTTP. Without the `/deermuda/symbol` block
everything else works, but the patcher's "Set symbol" reports that the server didn't answer as a Deermuda server.

**5. Let nginx reach Deermuda, then reload nginx:**
```sh
sudo setsebool -P httpd_can_network_connect 1
sudo nginx -t && sudo systemctl reload nginx
```
The first line is for SELinux, which otherwise forbids nginx to connect to port 8857 (the nginx error log shows
`Permission denied` and `connect() to 127.0.0.1:8857 failed`). If you already proxy Synapse or Rails through
nginx, it is probably on already.

**6. Test through nginx, on the server.** This uses the machine's LAN address, so nginx treats it like a
request from outside:
```sh
curl -i -H "Host: YOUR_ADDRESS" "http://$(hostname -I | cut -d' ' -f1)/TheEndlessForest/"
```
Expect the same `404` with `X-Deermuda: 0.5.0`. A 404 without that header, or `Empty reply from server`, means
another block answered: `server_name` doesn't match what you put after `Host:`.

**7. Firewall and router:**
```sh
sudo firewall-cmd --permanent --add-port=80/tcp --add-port=25857/udp
sudo firewall-cmd --permanent --remove-port=8857/tcp    # only if you opened it earlier ("not enabled" is fine)
sudo firewall-cmd --reload
```
On the router, forward **TCP 80** and **UDP 25857** to this machine, and delete any 8857 rule.

**8. Patch and check.** In Deermuda-Client-Patcher, enter the address from step 2, **without a port**. From a Windows PC
outside your network (see the hairpin note under Troubleshooting):
```powershell
powershell -ExecutionPolicy Bypass -File tools\check-server.ps1 -Server YOUR_ADDRESS
```
It should report `deermuda 0.5.0 behind nginx` and that the game server answered.

**9. Check that the server sees real client addresses.** Watch `podman logs -f deermuda` while someone logs in.
Each request should show `client=<player's IP> via=...`. If it shows `peer=<something>` without `client=`, the
connection from nginx came from another address: put the address shown after `peer=` into `DEERMUDA_TRUSTED_PROXIES`
(comma-separate several) and restart. Only programs on this machine can reach the local-only port, so trusting
that address is safe. Without this, every player counts as one address for the login lockout.

#### If nginx itself runs in a container (Docker)
Two things differ:
- nginx reads its files from the folder mounted into its container (for example `~/nginx`), not `/etc/nginx`.
  `sudo nginx -t` on the machine checks a different config.
- `127.0.0.1` inside nginx's container is nginx itself. nginx reaches Deermuda at this machine's address **on
  nginx's Docker network** (its gateway). Only this machine and its containers can reach that address, not the
  internet.

Steps 3–7 above change like this; steps 1, 2, 8 and 9 stay the same. `NGINX`, `NET`, `SUBNET`, `GATEWAY` and
`LAN_IP` below are placeholders for your values.

**a. Look at the nginx container:**
```sh
sudo docker ps --format '{{.Names}}  {{.Ports}}  {{.Networks}}'
sudo docker inspect NGINX --format '{{.HostConfig.NetworkMode}}'
sudo docker network inspect NET --format '{{range .IPAM.Config}}{{.Subnet}} gateway {{.Gateway}}{{end}}'
```
From the first line, note nginx's name (`NGINX`), its network (`NET`) and its ports. The last line prints the
network's `SUBNET` (e.g. `172.18.0.0/16`) and `GATEWAY` (e.g. `172.18.0.1`; if it's empty, it's the subnet's
first address).
- NetworkMode `host`: nginx shares this machine's network. Use steps 3–6 as written (`127.0.0.1`), but with (c)
  and (d) below for the file and the reload.
- Otherwise, use (b)–(e).

**b. Run Deermuda on the gateway address** (instead of step 3):
```sh
cd ~/Deermuda
podman stop deermuda; podman rm deermuda
podman run -dit --name deermuda --init \
  -p GATEWAY:8857:8080/tcp -p 25857:25857/udp \
  -e DEERMUDA_TRUSTED_PROXIES=SUBNET \
  -v "$PWD/docker-data:/data:Z" \
  --read-only --tmpfs /tmp:size=16m --cap-drop=all --security-opt no-new-privileges \
  --memory=512m --cpus=1 --pids-limit=64 --ulimit nofile=4096:4096 \
  localhost/deermuda:0.5.0
curl -i http://GATEWAY:8857/TheEndlessForest/
```
- **Why a whole subnet is trusted:** nginx's container gets a new address when it restarts, so Deermuda trusts
  its whole network. Only private networks are accepted there (10.x, 172.16–31.x, 192.168.x, 127.x); Deermuda
  refuses to start with anything else. Containers on that network could claim a different player address for the
  login limits, so keep only your own containers on it.
- **As a service:** in the copied unit, use `PublishPort=GATEWAY:8857:8080/tcp` and
  `Environment=DEERMUDA_TRUSTED_PROXIES=SUBNET`.
- **If nginx's network is recreated** (`docker compose down` and `up`), restart Deermuda afterwards.

**c. The nginx block** (instead of step 4): it is the same block, with `proxy_pass http://GATEWAY:8857;` in both locations. It goes
where your container's nginx reads site configs. `grep -rl server_name ~/nginx` lists the files with your sites:
- **Separate files in a folder:** put `deermuda.conf` in that folder.
- **All sites in one `nginx.conf`:** paste the block inside its `http { ... }` section, after the `}` that ends
  another site. Never inside another `server { ... }`: that is what `"server" directive is not allowed here` means.

**d. Check and reload** (instead of step 5). The SELinux setting isn't needed:
```sh
sudo docker exec NGINX nginx -t
sudo docker exec NGINX nginx -s reload
```
If a change doesn't show up, `sudo docker restart NGINX`. A single mounted file edited in place isn't always seen
until then.

**e. Port 80** (instead of step 7). Docker opens published ports itself, past firewalld, so the router decides
what the internet reaches. Look at nginx's ports from (a):
- **`0.0.0.0:80->80/tcp`, and your router already forwards TCP 80 to this machine:** your sites are already
  public on port 80, so the game block adds nothing new there. Run step 6, open `25857/udp` in firewalld and on the
  router, and continue with step 8.
- **Anything else** (no port 80, `127.0.0.1:80->80/tcp`, or the router doesn't forward TCP 80 yet): forwarding port
  80 now would make your sites reachable directly at your IP, past Cloudflare. Instead, give the game its own
  container port, so the public port 80 reaches only the game block:
  1. In `deermuda.conf`, change both `listen` lines to `listen 8081;`, and add after the block:
     `server { listen 8081 default_server; return 444; }`.
  2. Publish **LAN_IP:80 → 8081**, where LAN_IP is this machine's LAN address (`hostname -I`; give the machine a
     fixed address in the router, which port forwarding needs anyway). In nginx's compose file, add under
     `ports:` the line `- "LAN_IP:80:8081"` (with `docker run`: `-p LAN_IP:80:8081`). Then recreate it:
     `sudo docker compose up -d` in that folder.

     Leave any existing `127.0.0.1:80:80` entry alone: cloudflared may use it. If nginx has `0.0.0.0:80:80` (or
     `80:80`), first check how cloudflared reaches nginx (its `service:` line). If it's a container name such as
     `http://nginx:80`, remove the `80:80` entry. If it's `http://localhost:80`, change the entry to
     `127.0.0.1:80:80`.
  3. Check: `curl -i -H "Host: YOUR_ADDRESS" http://LAN_IP/TheEndlessForest/` gets the 404 with `X-Deermuda`.
     `curl -i -H "Host: your-site.example.org" http://LAN_IP/` gets `Empty reply from server`. Your sites still
     work through Cloudflare.
  4. Router: forward TCP 80 and UDP 25857 to LAN_IP. firewalld: `sudo firewall-cmd --permanent
     --add-port=25857/udp && sudo firewall-cmd --reload` (port 80 is opened by Docker).

#### Opening port 80 when your sites use cloudflared
If your sites are only reached through a Cloudflare tunnel, opening port 80 makes nginx reachable directly at your
IP for the first time, skipping Cloudflare. Anyone can then send a request to your IP with one of your domain names
as `Host`, and nginx serves that site directly if its block has a plain `listen 80;`. That gets past Cloudflare's
protections, such as rate limits, the firewall rules and Access logins. Close that before step 7:
1. **See where cloudflared sends traffic:** the `service:` lines in `/etc/cloudflared/config.yml`, or the tunnel's
   Public Hostnames in the Cloudflare dashboard. Sites sent straight to an app port (e.g. `http://localhost:8008`
   for Synapse, `:3000` for Rails) don't go through nginx's port 80 and aren't affected.
2. **Sites sent to nginx on port 80:** in each of their server blocks, change `listen 80;` to
   `listen 127.0.0.1:80;` (and `listen [::]:80;` to `listen [::1]:80;`). cloudflared still reaches them on this
   machine, but requests from outside no longer do. nginx keeps the game's `listen 80;` block for outside requests.
3. **Drop everything else:** add this line to `deermuda.conf`, so requests for any other name get no answer at all:
   ```nginx
   server { listen 80 default_server; listen [::]:80 default_server; return 444; }
   ```
   If `nginx -t` then reports `a duplicate default server`, another block already claims that role: remove
   `default_server` there, or leave this line out if that block only returns errors.
4. Reload and check. Asking for one of your sites by the LAN address (like a stranger would by your IP) must get
   `Empty reply from server`, while the site still works through its normal name:
   ```sh
   sudo nginx -t && sudo systemctl reload nginx
   curl -i -H "Host: your-site.example.org" "http://$(hostname -I | cut -d' ' -f1)/"
   ```

What stays exposed on port 80 after that: nginx itself (keep it updated with `sudo dnf upgrade`) and the game's
login paths, which have their own limits ([SECURITY.md](SECURITY.md)). Expect requests from bots in the nginx log:
every open port 80 gets scanned. That is noise, not a breach.

### Closing ports you opened earlier
For example, the 8857 tried above. In the firewall:
```sh
sudo firewall-cmd --list-ports                      # what is open now
sudo firewall-cmd --permanent --remove-port=8857/tcp
sudo firewall-cmd --permanent --remove-port=8857/udp   # only if you opened UDP 8857 too ("not enabled" is fine)
sudo firewall-cmd --reload
sudo firewall-cmd --list-ports                      # 8857 is gone; keep 25857/udp (and 80/tcp)
```
If you added it with a zone (`--zone=...`), add the same `--zone=...` to the remove commands.
`sudo firewall-cmd --get-active-zones` shows the zones. On the router, delete the port-forwarding rule for 8857
(TCP and/or UDP), and keep the ones for UDP 25857 and TCP 80. The local-only `127.0.0.1:8857` from the nginx setup
needs neither: nothing outside the machine can reach it.

**Client addresses:** Podman's default rootless networking on current Fedora (pasta) keeps the players' real
addresses, which the per-address limits rely on. Check the log: `web login ok ... ip=` should show their public
IPs. If they all show the same private address, run with `--network=host`, or `Network=host` in the unit.

`podman compose up -d --build` with `compose.yaml` also works if `podman-compose` is installed (`sudo dnf install
podman-compose`). Its login port is 80, so step 0 is needed for it too.

## Troubleshooting: the game doesn't connect
Start with the server log. When anything reaches the server, it logs lines like these:
- `HTTP GET ...`: someone reached the login port;
- `game client looking for the server`: someone reached the game port;
- `CONNECT`, then `player joined`: a client connected.

If none of these appear while a client tries to connect, the packets aren't arriving. Check the hops in order. The
checker below runs on a Windows PC and tests both ports the way the game does:
```powershell
powershell -ExecutionPolicy Bypass -File tools\check-server.ps1 -Server <address>
```
1. **On the server itself:** `curl -i http://127.0.0.1/TheEndlessForest/` must answer `404` with
   `Server: deermuda`. If it doesn't, the container isn't running or the mapping is wrong. It must be
   `-p 80:8080`: the server listens on 8080 *inside* the container. Behind nginx, use steps 3 and 6 of
   "Behind nginx" instead.
2. **From a PC on the same network, using the server's LAN address** (for example `192.168.1.20`, shown by
   `ip -4 addr`): run the checker with `-Server <LAN address>`. If this fails, it's the firewall.
   `sudo firewall-cmd --list-all` must show `80/tcp` and `25857/udp` (or a port range covering them) in the
   active zone.
3. **The public address, tested from outside your network** (a phone hotspot, a friend). A PC at home that uses
   your own public IP often gets **no answer even when everything is right**: many routers don't loop traffic
   back in ("NAT hairpinning"). Play from home with the LAN address (patch that client with Deermuda-Client-Patcher using
   `<LAN address>`), and give the public address to players outside. If the test from outside fails, check
   the router: forward **TCP 80** and **UDP 25857** to the server's LAN address. Also check that the public IP is
   really yours: with carrier-grade NAT (common on mobile and some fibre ISPs) the router's WAN address is
   not the address the internet sees, and no port forward can work.
4. **The client:** Deermuda-Client-Patcher's status line must say `Patched -> <address>` with **no port**: with `<address>:<port>` the login fails with "Something went wrong. Please try again." (the game can't create a cache folder named `host:port`). Re-apply after changing the
   address. The game always uses UDP 25857, whatever HTTP port you give.

`podman compose` failing with `failed to connect to the docker API at unix:///run/user/1000/podman/podman.sock`
means it's using Docker's compose plugin, which needs Podman's socket: `systemctl --user enable --now podman.socket`.
`podman run` or the systemd unit doesn't need it.

## Opening it to the internet
1. Forward **UDP 25857** and **TCP 80** (or the HTTP port you chose) to the host. Nothing else.
2. Host firewall: allow exactly those two. Docker's published ports bypass `ufw`'s default rules on many
   distributions. Check from outside with `nmap -sU -p 25857 <host>` and `nmap -p 80 <host>`.
3. Check that the log shows the clients' real addresses (`web login ok ... ip=<their IP>`). If every client
   appears as `172.x.x.x`, Docker's userland proxy is in use. The per-address limits would then treat everyone as one
   address: disable it (`"userland-proxy": false` in `/etc/docker/daemon.json`) or use `network_mode: host`.
4. Decide on registration: `[accounts] auto_register = true` (the default in `docker/deermuda.docker.toml`) lets anyone
   who reaches the server create an account by logging in with a new name. It is limited to 3 per address and 30 in
   total per hour, and to 10,000 accounts. Set it to `false` and use `account add` in the console for a private server.

## Operating it
- **Console:** `docker attach deermuda`, then type `help`. Detach with Ctrl+P, Ctrl+Q; Ctrl+C stops the server.
- **Accounts without attaching:** `docker compose exec deermuda deermuda account list --db /data/deermuda-accounts.sqlite`.
  `add`, `passwd`, `set`, `admin <name> on|off` and `del` work the same way.
- **Logs:** `docker logs deermuda`, kept by Docker and rotated (5 × 10 MB). They contain account names and client
  IP addresses, never passwords.
- **Data:** `docker-data/deermuda-accounts.sqlite` holds the accounts (passwords are PBKDF2 hashes) and the world state.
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
