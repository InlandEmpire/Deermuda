# The Endless Forest 3.41 network protocol

Confidence tags: **[obs]** seen on the wire, **[dis]** read from disassembly of the game's own DLLs, **[orc]** confirmed
with the *oracle* (real Microsoft DirectPlay client and server talking through a logging relay, `tools/dptest`),
**[hyp]** hypothesis. Captures with machine identifiers stay in `captures/` (never commit or quote them). The fixture
`crates/tef-proto/tests/fixtures/game_session.txt` is a sanitized copy (names replaced).

## 0. Big picture

| Layer | What | Where it lives |
|---|---|---|
| HTTP bootstrap | 5 files from `http://tale-of-tales.com/TheEndlessForest/...` | Quest3D FileLoader / Internet channels |
| Transport | **DirectPlay 8** over UDP (client/server session), system `dpnet.dll` | `channels/11737E4A-A69C-4946-9D48-E560F3F29A7B.dll` (`DX8_Client`) |
| App protocol | Quest3D **"Network Manage"** shared-variable protocol | same DLL (`Aco_DX8_NetWorkManage`, and `DX8_Server` for the server side) |
| Game logic | Quest3D graphs (`.cgr`), e.g. `engine/network/Player/LoginRequest.cgr` | client-side; login itself goes over HTTP (PHP) |

The original server was the same Quest3D engine running the same channel in server mode (`DX8_Server`), which is a
generic relay. `tef-server` reimplements that class. [dis]

## 1. HTTP bootstrap [obs]

User-Agent `Quest3D/3.0 (http://www.quest3d.com)`. For each file: GET, then HEAD (`Cache-Control: no-cache`), then
GET, on a keep-alive connection. The real site now answers 301 -> HTTPS; WinINet follows that, so on the real site the
files arrive over 443. Order and role:

| Path under `/TheEndlessForest/` | Size | Role |
|---|---|---|
| `patches/WebInterface3.4.cgr` | 1,298 | patch graph; points at `WebBasedObjects3.4.cgr` (fallback `users.telenet.be`) [dis] |
| `patches/WebBasedObjects3.4.cgr` | 3,087,769 | patch graph; **fetches `server_ip.txt` and starts networking** [dis] |
| `patches/server_ip.txt` | 13 (`88.214.57.136`) | DirectPlay host to enumerate/connect, port 25857 |
| `News.cgr` | 18,338 | news panel |
| `register/ticket.txt` | 94 | festival/event ticket (5 CRLF lines), read at login |

Without the two patches the client never sends UDP (stub run 1). The client keeps copies in
`%APPDATA%\Quest3D\The Endless Forest 3_*\Cache\Web\Tale-of-Tales.com\` and `tools/setup-serve.ps1` copies them into
`serve/` (byte-identical, sizes match the real site).

Login endpoints: `register/logingetdata.php?name=..&pass=..` and `register/saveplayerdata.php` (section 6).
"Connect" without logging in plays as a guest ("Connecting simply connects you to the network. Logging in identifies you
as a registered user." - Options text). [dis]

## 2. `.cgr` files [dis]

Header `__3_NEWP` then TLV chunks `tag(4) len(u32) value`: `NFCT`, `NPDS` (= body size), `NPMS`, `NPNE`, then `NPE3`
(or `NPE2`/`NPEN`/`NPCD`), then the body. With `NPE3=1` the body is run through a byte permutation built by
Fisher-Yates with MSVC `rand()` after `srand(body_size)` (`HighPoly.dll` 0x1000B956); decrypting = applying the
inverse table. Decrypted bodies (and the cached patch files, which are plain) are a chunk tree starting `QVRS`
(`A3DG` group, `CHID` channel type GUID, `CHNA` name, `STVA` string value, `GUVA` GUID value, ...). Decoder used
during RE: scratch Python; the Rust version is the `tef-cgr` crate.

## 3. DirectPlay 8 transport (protocol version 0x00010006)

UDP, client port 2302 (DirectPlay default), server port 25857 (set by the graphs). **DirectPlay rewrites a target of
127.0.0.1 to the machine's LAN address** and binds the client socket to the LAN address, so a local server must listen
on the LAN interface (tef-server binds 0.0.0.0 and by default accepts only datagrams from this machine). [orc]

### 3.1 Enumeration [obs][orc]
First byte 0x00. Query `00 02 <u16 payload> 01 <app guid>` (sent every second). Response
`00 03 <u16 same payload>` + `DPN_APPLICATION_DESC`-like body; offsets are relative to byte 4:
reply off/size, desc size (0x50), flags (TEF server: 1 = client/server), max players (0), current players,
session-name off/size, 6 x 0 (password, reserved, app reserved), guidInstance, guidApplication, then UTF-16 strings.
The client only checks guidApplication = `8E494221-D959-4B2F-BEDD-8812F8D0B05E` (`DX8_Client::MsgEnumHostsResponse`). [dis]

### 3.2 Frames
`bCommand` bit 0x01 = DFRAME, otherwise 0x80 = CFRAME.

DFRAME: `bCommand bControl bSeq bNRcv [sack1][sack2][send1][send2] payload` [obs][orc]
- bCommand: 0x01 DATA, 0x02 RELIABLE, 0x04 SEQUENTIAL, 0x08 POLL (ack now), 0x10 NEW_MSG, 0x20 END_MSG,
  0x40 USER_1 (= DirectPlay core message, else app data). Guaranteed sends: 0x37/0x3f; non-guaranteed: 0x35/0x3d.
- bControl: 0x01 RETRY, 0x02 KEEPALIVE (payload = session id), 0x04 COALESCE (never seen), 0x08 END_STREAM,
  0x10/0x20 SACK mask 1/2 present, 0x40/0x80 send mask 1/2 present.
- SACK mask bit i: frame `bNRcv+1+i` received. Send mask bit i: sender abandoned frame `bSeq-1-i`. [orc]
- Fragmentation: payload max 1356 bytes (1360-byte frames); NEW on first fragment, END on last. [orc]

CFRAME CONNECT/CONNECTED/HARD_DISCONNECT (16 bytes): `cmd op msgId rspId u32 version u32 sessionId u32 timestamp`.
CFRAME SACK (12 bytes + masks): `80 06 flags retry nseq nrcv u16 0 u32 timestamp`; flags 0x01 on every SACK seen,
0x02/0x04 sack masks, 0x08/0x10 send masks. [obs][orc]

### 3.3 Session lifecycle [obs][orc]
1. C: `88 01` CONNECT (msg 0) -> S: `88 02` CONNECTED (rsp = client msg) -> C: `80 02` CONNECTED.
2. Both send a KEEPALIVE DFRAME as seq 0 (server: right after the client's CONNECTED).
3. C: core PLAYER_CONNECT_INFO -> S: core SEND_CONNECT_INFO -> C: core ACK_CONNECT_INFO. The server app now sees
   CREATE_PLAYER.
4. Data. Receiver acks POLL frames with a SACK (~10 ms on the real stack); acks also piggyback in bNRcv. Lost
   frames are retransmitted after ~100 ms with RETRY. Idle peers send a KEEPALIVE after ~27 s.
5. Disconnect: initiator sends an empty reliable DFRAME with END_STREAM; the other side SACKs it **4 times** and sends its
   own END_STREAM, which is SACKed 4 times back. A server shutdown looks the same from the server side.

### 3.4 Core messages (USER_1), offsets relative to byte 4 [obs][orc]
- `C1` PLAYER_CONNECT_INFO: flags (2), dnet version (7), name off/size, data, password, connect data, url
  (off/size pairs), guidInstance, guidApplication, 2 dwords, strings. Name = the client's computer name
  (`DX8_Client::JoinHost` uses GetComputerNameA) - private.
- `C2` SEND_CONNECT_INFO: reply off/size, desc size 0x50, flags, max, current, session name off/size, 6 x 0,
  guidInstance, guidApplication, your DPNID, name-table version, 0, entry count (2), membership count (0), entries
  (12 dwords: dpnid, owner, flags, version, 0, dnet version 7, name off/size, data off/size, url off/size), strings
  (entry names last-to-first, then session name). Entry flags: server 0x402 (SERVER|HOST), client 0x200.
  tef-proto's encoder reproduces a real server's C2 byte for byte (unit test).
- DPNID = `((version << 20) | nametable index) ^ mask`; the real servers used index 1 / version 2 for the host.
  tef-server uses mask 0.
- `C3` ACK_CONNECT_INFO (empty). `E0` = handle + app data (DPNSEND_COMPLETEONPROCESS), answered with `E1` = handle.

## 4. Quest3D Network Manage protocol [dis][obs]

A DirectPlay app message holds one or more `[u32 len][u8 type][data; len]`. Client send flags: guaranteed = 8,
non-guaranteed = 0x22 (150 ms timeout), ping = 0x0C. Server send flags: guaranteed 8 (0x28 broadcast), else 2/0x22.

| Type | Dir | Data | Meaning / server behaviour (`DX8_Server`) |
|---|---|---|---|
| 0 | C>S | guid | register item; reply type 2; if the server holds a value, also type 3 (+ type 5 if control updates on) |
| 2 | S>C | guid, u16 id | ids are 1-based in **first-registration order across all clients** |
| 3 | S>C | u16 id, value | current value (late join) |
| 4 | S>C | u32 slot, u32 dpnid | your player slot (first free slot from 1; slot 0 = the server, never drawn as a deer) |
| 5 | both | u32 slot, u16 id | item control; server broadcasts when the owner changes |
| 6 | S>C | u32 count | slot count (max ever) after a join |
| 7 | S>C | u32 slot, u8 active | broadcast for every slot after a join; for one slot after a leave |
| 9 | both | u16 group, u16 n, n x (u32 size, u16 id, value[size-2]) | C>S: store values, mark dirty for every *other* player; S>C: dirty values, flushed per group only when the player's DirectPlay send queue is empty; reliable iff the group is "guaranteed" |
| 10 | C>S: u16 len, name / S>C: u32 index, u16 len, name\0 | group name -> index (case-insensitive, created on demand) |
| 11 | C>S | u32 group, u8 flag | set group guaranteed flag |
| 12 | C>S | - | ping (inside E0); ignored |
| 13 | both | u16 id, u32 total, u32 offset, guid, u32 chunk len, u32 count, bytes | large-package chunk; stored and relayed verbatim, one per tick |
| 14 | C>S: guid, u16 id, u8 serverOnly / S>C: u16 id, guid | begin large package / broadcast confirmation |
| 15 | S>C | u32 count | a player left |
| 16 | S>C | f64 seconds | server clock, broadcast every 0.5 s |

On leave the server also drops the values of items the player controlled. In the real session the client registered
589 GUIDs (the game's network variables, many per player slot); the server had 63 slots and pushed 4x4 float matrices
(64-byte values) for other players' transforms. [obs]

## 5. Network variables (`engine/network/Common/networkValues.cgr`) [dis]
Array Tables whose cells are network channels: `PlayerData` (22 columns x 122 rows) and `Author Data`
(8 x 121). Row = the cell's position in its column = player slot. Each cell carries `NDIG` (its GUID - these are the
GUIDs the client registers with type 0; all 589 from the capture are here), `NDPN` (default controlling player: the
row for player-owned variables, 0 for server-owned ones), `NDNA` (network group: `Default` or `LoginDetails`).
Columns: Deer matrix, Deer State val, Action ID val, Look at matrix, **symbol text**, **login text**,
**password text**, Login Request Signal, Request to Server, Graves/Stones Configuration, Message from Server,
Souls Released/Converted, Body Type, Framerate, Client Version, Antlers/Mask Type, Spell Cast mx, Age, Account mx.
Values on the wire: Network Value = f32, Network Matrix = 4x4 f32 (64 bytes), Network Text = C string incl. NUL
(Network Text DLL `SetString` sends `strlen+1`). `tef-cgr` reads this table from the installed game at runtime.

## 6. Login (`engine/network/Player/LoginRequest.cgr`, `engine/FileManagement/UserDataManager.cgr`) [dis]
1. HTTP `GET /TheEndlessForest/register/logingetdata.php?name=<name>&pass=<password>` (graph default points to
   `logingetdataDEV.php`, switched at runtime; both served). Loaded with a Group Loader, converted to text, split by
   TextFilter channels (row separator `\n`, stored in the graph as TFRS):
   - row 0: symbol (4 letters). Correct login iff its length is 4 or 5 (5 tolerates a trailing `\r`).
     `Wrong password.` / `Please register.` are compared literally.
   - row 1: age (integer; 4 = adult, the value every player had in the capture)
   - row 2: spell data: rows `;`, columns `,`: antlers, mask, skin, body (TFRS `;` TFCS `,`)
   - row 3: ticket (`0` = none, compared with "Zero txt")
2. The client then sets its own `password text` (group LoginDetails) to `ClientBasedLogin\r\n<symbol>` and its
   `login text` to the name, and waits ("Symbol on Server?") until **its slot's `symbol text` equals the symbol**.
   `symbol text` is fed from the server-side array "Server Data for Players: Symbol", so the original server
   published it; tef-server does the same (q3d_server `LoginVars`). Guests' symbol is `no symbol`, set by the client.
3. Spells are saved with `GET /TheEndlessForest/register/saveplayerdata.php?name=..&pass=..&spellData=a,m,s,b`
   (e.g. `2.,6,19,18`); the reply body is not inspected beyond download success [hyp]. tef-server answers `OK`.
The old "Login via Game Server" FSM (login/pass through network variables, reply in `symbol text` as
`<symbol>\r\n<name>\r\n<pass>`) is still in the graph but the web flow is the one used [hyp: chosen by "Direct Login?"].

## 7. World state and server-driven features [dis]
- Clients read the server-owned PlayerData columns at row `Server ID val` (= 0, never changed in the shipped
  graphs): Graves Configuration, Stones Configuration (text: CRLF-separated numbers laying out the Ename graveyard;
  the graph keeps the last values as local defaults), Message from Server, Souls Released, Souls Converted.
  (MaintainPlayerNetworkChannels.cgr "Maintain Server Network Channels".)
- `Message from Server` changes trigger events (ListenToServer.cgr): 2 = a soul was released, 3 = a soul was
  converted; Ename clients answer by setting their `Request to Server` to -1 / -2 (RequestToServer.cgr, with a
  timeout that negates the value). No other client sends requests. The original server's own logic for when to send
  these is not in the client files.
- `Author Data` table (8 columns x 121 rows: Author Power Request/trigger/Data val/matrix/text/buffer/State text):
  the authors' powers (weather, time, music, mood, forest, presents) applied by AuthorPowerManager.cgr on every
  client. The author UI itself (CTRL+SHIFT+A loads AuthorToolsLoader.cgr) references files that are not shipped.
- Author powers (AuthorPowerManager.cgr): each client loops over slots 1..PlayerCount (slot 0 skipped) reading that
  slot's Author Data row. `Author Power Request val` > 0 = active author; when its `Data val` changes (non-zero),
  its `Data matrix` moves, or its trigger fires, every client runs power `trunc(request)` (Call Selected runs child `trunc(v)+2`: child 0 = selector, child 1 =
  out-of-range fallback, so request n = power n; 0 = Nothing) (25 powers: 1 rock, 2 ribbon,
  3 night, 4 news, 5 burst, 6 rain/snow/moon, 7 explosion, 8 forest, 9 grow ring, 10 soul, 11 title, 12 tint,
  13 shadow, 14 present, 15 lightning, 16 avatar, 17/18 apparitions, 19 sound, 20/22 music, 21 twin gods,
  23 overlay, 24 god sphere, 25 mood loop). Value use per power: e.g. rock/explosion `FLOOR` = type, `FRAC` =
  size/strength; night: Time.cgr uses `FRAC(state)` as the night intensity (so whole numbers show nothing, -1 =
  default); rain: Weather/Rain/Snow.cgr read the state as 0 < v <= 1 rain (amount v), 1 < v <= 2 snow (strength
  `FRAC`), <= 0 clear, and the power's Call Selected on `ABS(v)` sends 3.x to the moon (sign = on/off); sound: 1 Tarzan,
  2 tiger, 3 wolf, 4 church bell, 5 ship horn, 6 wind (Sound.cgr); twin gods `FLOOR` / `FRAC*100` = the two authors' slots. Matrix = where it happens; text = news.
  Persistent powers (night 3, rain 6, forest 8, tint 12, music 20, twin gods 21, mood loop 25) also set the CSV
  `Author Power State text[0]`, which joining clients replay: field `i+1` = state `i` (field 0 is empty; graph default
  `,0,0,0,-1,0,...` = night -1; states 0..21 are read). [dis; values unverified in game]
- A client only applies values of items it registered (type 0), and registers lazily: `Author Power Request val` for
  every row 1..PlayerCount right away (the loop reads it), a row's data/matrix/text only once its request is > 0 [obs].
  So tef-server keeps its author row active and idle (request 0.25 -> `Nothing cc`) and pulses the power number for
  4 s. The moon (rain `trunc|v| = 3`) does not change the weather state. Joining clients also re-read the state CSV
  for about a minute, whenever its length changes (`Change Trigger` on the text length) [obs]. `power status` shows the registrations per connected player.
- tef-server holds all of these as "world variables" (persisted, restored, settable from the console) and acts as an
  author through two reserved slots (the last two announced): `power <name> [value] [at <slot>] [as <slot>]`.
- Twin gods / god sphere (TwinGods logic in AuthorPowerManager, GodSphere.cgr): god 1 / god 2 = the deer of the
  `Previous` / `Before` author ID (the last two different rows that executed a power), or the gods' statues
  (`0-Forest Objects : Position[3]`) when 0; the sphere sits 1.5 above god 1, halfway towards god 2. A slot only has a
  position (`Other Players: Compensated matrix`) if the client loaded a deer for it, which LoadOtherPlayers does only
  for active slots. So tef-server shows its two author slots as active players with a `Deer matrix` at the spawn point
  (where the latest joining player first appeared, or `[author] spawn`), touches the partner row, then fires through
  the main row. The joiners' state for twin gods is `row + partner/100` (FLOOR = Previous, FRAC*100 = Before). [dis]
- Player slots: a client registers the variables of slots `0..PlayerCount` only when it joins, so the server must
  announce the final slot count from the start (the original announced 63; tef-server `[q3d] slots`, default 63).

## 8. Open questions
1. Which groups and items the client uses at runtime (to be read from a `--dump` of the real client).
2. (resolved) Player slot 0 is the server's: LoadOtherPlayers.cgr draws only players with `A!=0 & A!=B`; clients get slots from 1.
3. Valid symbol alphabet (tef-server generates 4 random ASCII letters, as seen in graph defaults) [hyp].
4. Festival tickets (`register/ticket.txt` + row 3) are not emulated beyond "no ticket".
