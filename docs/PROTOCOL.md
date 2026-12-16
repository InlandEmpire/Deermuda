# The Endless Forest 3.41 network protocol

What a compatible server has to speak, as worked out for interoperability. The values Deermuda uses are collected in
`crates/deermuda-interop`.

Confidence tags: **[obs]** seen on the wire, **[cli]** worked out from the client (its files and its behaviour),
**[orc]** confirmed with the *oracle* (real Microsoft DirectPlay client and server talking through a logging relay,
`tools/dptest`), **[hyp]** hypothesis. Captures with machine identifiers stay in `captures/` (never commit or quote
them). The fixture `crates/deermuda-proto/tests/fixtures/game_session.txt` is a sanitized copy (names replaced).

## 0. Big picture

| Layer | What |
|---|---|
| HTTP startup | 5 files under `http://<web host>/TheEndlessForest/...` (local copies on patched clients), then the login over HTTP |
| Transport | **DirectPlay 8** over UDP (client/server session), Windows' system `dpnet.dll` on the client |
| App protocol | Quest3D's generic **"Network Manage"** shared-variable protocol, carried as DirectPlay app data |
| Game logic | all on the client; the server is a relay plus the login step in section 6 |

The server side of "Network Manage" is a generic relay of shared variables. Deermuda implements it independently
(`crates/deermuda/src/q3d_server.rs`). [cli]

## 1. HTTP startup [obs]

User-Agent `Quest3D/3.0 (http://www.quest3d.com)`. For each file: GET, then HEAD (`Cache-Control: no-cache`), then
GET, on a keep-alive connection. Order and role:

| Path under `/TheEndlessForest/` | Role |
|---|---|
| `patches/WebInterface3.4.cgr` | patch file; loads the next one [cli] |
| `patches/WebBasedObjects3.4.cgr` | patch file; **fetches `server_ip.txt` and starts networking** [cli] |
| `patches/server_ip.txt` | DirectPlay host to enumerate/connect (an IPv4 address, no newline), port 25857 |
| `News.cgr` | news panel |
| `register/ticket.txt` | festival/event ticket (5 CRLF lines), read at login |

Without the two patch files the client never sends UDP. Deermuda-Client-Launcher points the client at a server of
your choice and keeps local copies of these files on the player's PC, so the server only sees the login and the game
traffic. Deermuda does not ship these files (see README, "Third-party content").

Login endpoints: `register/logingetdata.php?name=..&pass=..` and `register/saveplayerdata.php` (section 6).
"Connect" without logging in plays as a guest. [cli]

The client's web requests are plain HTTP only (no TLS in the client at all) [cli]. Deermuda-Client-Launcher points
the client's web address at a bridge on the player's own PC (`http://127.0.0.77`, port 80) and the DirectPlay
address at the server. The bridge forwards only `/TheEndlessForest/` GET/HEAD requests to the server over TLS 1.3,
replacing the `pass=` value with a session token (also in the cache check's `.php_name=..&pass=..` form).

**Deermuda's own endpoints** (not the game's; same port, `POST`, `application/x-www-form-urlencoded`, `text/plain`
answers, HTTP status says what happened):
| Path | Form | Answer |
|---|---|---|
| `/deermuda/session` (TLS only) | `name`, `pass` | 200 `token=dmt_..\nname=..\nsymbol=..\n`; 403 wrong login; 429 locked out |
| `/deermuda/session` (TLS only) | `name`, `token` | 200 the same lines (session still open); 403 ended |
| `/deermuda/logout` (TLS only) | `name`, `token` | 200 |
| `/deermuda/symbol` (TLS only) | `name`, `pass` (the password or the token), `symbol` | 200; 400 not drawable; 403 wrong login or off; 409 taken; 429 |
| `/deermuda/set` (TLS only, 0.8.0) | `name`, `pass` (the password or the token), `set` (`a,m,s,b`, section 6) | 200 changed or unchanged; 400 not drawable; 403 wrong login or off; 429 |

**TLS:** 1.3 only, the only way to log in; told apart from plain HTTP by the first byte (`0x16`). Over plain HTTP the
game's login and spell-saving endpoints answer `Log in with Deermuda-Client-Launcher.` without checking anything, and
Deermuda's own endpoints answer 403. The server's Ed25519 key is sent as a raw
public key (RFC 7250, a `SubjectPublicKeyInfo` instead of a certificate). Fingerprint: `SHA256:` + unpadded standard
base64 of SHA-256 over the SPKI DER (as `deermuda fingerprint` prints it); the launcher pins it per address.

## 2. `.cgr` files [cli]

Only needed to read the network variable table (section 5) from the user's own install. Header `__3_NEWP` then TLV
chunks `tag(4) len(u32) value`: `NFCT`, `NPDS` (= body size), `NPMS`, `NPNE`, then `NPE3` (or `NPE2`/`NPEN`/`NPCD`),
then the body. With `NPE3=1` each body byte is substituted through a 256-entry table built by a Fisher-Yates shuffle
driven by the MSVC CRT `rand()` seeded with the body size; reading = applying the inverse table. Plain bodies are a
chunk tree starting `QVRS` (`A3DG` group, `CHID` channel type GUID, `CHNA` name, `STVA` string value, `GUVA` GUID
value, ...). The reader is the `deermuda-cgr` crate (read-only).

## 3. DirectPlay 8 transport (protocol version 0x00010006)

UDP, client port 2302 (DirectPlay default), server port 25857. **DirectPlay rewrites a target of 127.0.0.1 to the
machine's LAN address** and binds the client socket to the LAN address, so a local server must listen on the LAN
interface (Deermuda binds 0.0.0.0 and by default accepts only datagrams from this machine). [orc]

### 3.1 Enumeration [obs][orc]
First byte 0x00. Query `00 02 <u16 payload> 01 <app guid>` (sent every second). Response
`00 03 <u16 same payload>` + `DPN_APPLICATION_DESC`-like body; offsets are relative to byte 4:
reply off/size, desc size (0x50), flags (1 = client/server), max players (0), current players,
session-name off/size, 6 x 0 (password, reserved, app reserved), guidInstance, guidApplication, then UTF-16 strings.
The client only checks guidApplication = `8E494221-D959-4B2F-BEDD-8812F8D0B05E`. [obs]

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
  (off/size pairs), guidInstance, guidApplication, 2 dwords, strings. Name = the client's computer name - private.
- `C2` SEND_CONNECT_INFO: reply off/size, desc size 0x50, flags, max, current, session name off/size, 6 x 0,
  guidInstance, guidApplication, your DPNID, name-table version, 0, entry count (2), membership count (0), entries
  (12 dwords: dpnid, owner, flags, version, 0, dnet version 7, name off/size, data off/size, url off/size), strings
  (entry names last-to-first, then session name). Entry flags: server 0x402 (SERVER|HOST), client 0x200.
  deermuda-proto's encoder reproduces a real server's C2 byte for byte (unit test).
- DPNID = `((version << 20) | nametable index) ^ mask`; real servers use index 1 / version 2 for the host.
  Deermuda uses mask 0.
- `C3` ACK_CONNECT_INFO (empty). `E0` = handle + app data (DPNSEND_COMPLETEONPROCESS), answered with `E1` = handle.

## 4. "Network Manage" shared-variable protocol [obs][cli]

A DirectPlay app message holds one or more `[u32 len][u8 type][data; len]`. Client send flags: guaranteed = 8,
non-guaranteed = 0x22 (150 ms timeout), ping = 0x0C. Server send flags: guaranteed 8 (0x28 broadcast), else 2/0x22.

| Type | Dir | Data | Meaning / server behaviour |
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

On leave the server also drops the values of items the player controlled. In a real session the client registered
589 GUIDs (its network variables, many per player slot); the server had 63 slots and pushed 4x4 float matrices
(64-byte values) for other players' transforms. [obs]

## 5. Network variables [cli]
The client's network variables are cells of two tables in `engine/network/Common/networkValues.cgr`: `PlayerData`
(22 columns x 122 rows) and `Author Data` (8 x 121). Row = player slot. Each cell has its GUID (the GUIDs the
client registers with type 0; all 589 from the capture are there), a default controlling player (the row for
player-owned variables, 0 for server-owned ones) and a network group (`Default` or `LoginDetails`).
Columns the server cares about: Deer matrix, Look at matrix, **symbol text**, **login text**, **password text**,
the world columns (section 7) and the look of a deer (state, body, antlers, mask, age, ...). Values on the wire:
Network Value = f32, Network Matrix = 4x4 f32 (64 bytes), Network Text = C string incl. NUL (`strlen+1` bytes).
`deermuda-cgr` reads this table from the user's own install at runtime; the names are in `deermuda-interop`.

## 6. Login [obs][cli]
1. HTTP `GET /TheEndlessForest/register/logingetdata.php?name=<name>&pass=<password>` (some builds ask for
   `logingetdataDEV.php`; both are served). The reply is read as rows split on `\n`:
   - row 0: symbol. Correct login iff its length is 4 or 5 (so a glyph-set digit in front fits). Drawable symbols
     are one character from each of `A-O`, `P-Z`/`a-d`, `e-s`, `t-z`/`0-7`, optionally preceded by the glyph set
     `1`-`4` (none = 1) [given by the project; drawing not checked in game here].
     `Wrong password.` / `Please register.` are compared literally.
   - row 1: age (integer; 4 = adult, the value every player had in the capture; **2 = fawn**). [cli] LoginRequest.cgr
     "Set Age cc" converts the row to an integer and sets both `Age val` (drawn, and sent to everyone as
     `Age netval`) and `Real Age val`. Body, antlers, mask, sounds, motion and shadows choose by age: Call Selected
     runs child `age + 2` (`2-Fawn cc` / `4-Adult cc`, e.g. PlayerAvatar.cgr "Deer Body cs"; CharacterManager tests
     `A!=2`). The game's own Options only offer a "Fawn?" checkbox when the real age is >= 4 (adults may look like
     a fawn), so a fawn stays one until the server sends 4. Guests are set to 4. The `Registered val` / date channels
     next to it (YYYYMMDD) are not wired in. [obs] A login answered with 2 draws a fawn (checked with the real game).
   - row 2: the set: entries split on `;`, columns `,`: antlers, mask, skin (pelt), body (shapeshift). [cli]
     UserDataManager.cgr reads only entry 0: it empties the client's four spell stacks (the one-column tables
     `Spell Antlers/Mask/Skin/Body Inventory`, column `Type`, last row = top) and puts one value in each. This happens
     on every login, and with "load set from server" in the game's settings. Deermuda sends exactly one entry.
     What the client can draw, read from its drawing graphs:
     - antlers (PlayerAntlers): type `FLOOR(v)`, 0-31 and 40. Type 1 has a decoration in hundredths
       (`ROUND(FRAC(v)*100)`: 1.01, 1.02, 1.03);
     - masks (PlayerMask): 0-31 and 40;
     - pelts: the body type sent to others is `shapeshift + pelt*0.01`, and the texture `ROUND(FRAC(..)*100)`, 0 to
       "Number of Skins" (41). Fractions such as 9.0625 and 9.6875 occur in players' set files and round to a
       texture;
     - shapeshifts (PlayerAvatar): 0-30 (0 is drawn as the deer, 4).
     
     `deermuda_interop::spells` holds these ranges.
   - row 3: ticket (`0` = none)
2. The client then sets its own `password text` (group LoginDetails) to `ClientBasedLogin\r\n<symbol>` and its
   `login text` to the name, and waits until **its slot's `symbol text` equals the symbol**. Only the server
   writes `symbol text`, so the server must publish it; Deermuda does (q3d_server `LoginVars`). Guests' symbol is
   `no symbol`, set by the client.
3. The game's "save set" sends `GET /TheEndlessForest/register/saveplayerdata.php?name=..&pass=..&spellData=a,m,s,b`
   (e.g. `2.,6,19,18`). [cli] It sends the top of each stack: antlers through `sprintf` (decimals kept, hence `2.`),
   the other three as whole numbers, so a decimal pelt is saved without its decimals. The reply body is not
   inspected beyond download success [hyp]. Deermuda answers `OK`. A set that isn't four drawable numbers is
   answered `Set not saved: <why>.` and not stored.
4. Set files [cli]: a player's `userdata\SpellData.cgr` is the client's own graph (load and save logic plus the four
   stacks), so it is never passed to the client from outside. Deermuda-Client-Launcher only reads the stacks' numbers
   from one and sends a set to `/deermuda/set`. After loading such a file, the client shows the antlers and mask
   second from the top of their stacks, and the pelt and shapeshift on top. The launcher preselects these and lets
   the player choose any other spell of a stack.

## 7. World state and server-driven features [cli]
- Clients read the server-owned PlayerData columns at row 0: Graves Configuration, Stones Configuration (text:
  CRLF-separated numbers laying out a graveyard), Message from Server, Souls Released, Souls Converted.
- `Message from Server` changes trigger events: 2 = a soul was released, 3 = a soul was converted; some clients
  answer by setting their `Request to Server` to -1 / -2 (with a timeout that negates the value). When a server
  should send these is not known.
- `Author Data` (8 columns x 121 rows: request, trigger, data value/matrix/text, buffer, state text): the authors'
  powers (weather, time, music, mood, forest, presents), applied on every client.
- Author powers: each client loops over slots 1..PlayerCount (slot 0 skipped) reading that slot's Author Data row.
  `Author Power Request val` > 0 = active author; when its `Data val` changes (non-zero), its `Data matrix` moves,
  or its trigger fires, every client runs power `trunc(request)` (0 = nothing). There are 25 powers; their numbers
  and value meanings are listed in `deermuda-interop` (`powers::POWERS`) and docs/POWERS.md. Matrix = where it
  happens; text = news. Persistent powers (night 3, rain 6, forest 8, tint 12, music 20, twin gods 21, mood loop 25)
  also set the CSV `Author Power State text[0]`, which joining clients replay: field `i+1` = state `i` (field 0 is
  empty; default `,0,0,0,-1,0,...` = night -1; states 0..21 are read). [cli; values partly unverified in game]
- A client only applies values of items it registered (type 0), and registers lazily: `Author Power Request val` for
  every row 1..PlayerCount right away, a row's data/matrix/text only once its request is > 0 [obs].
  So Deermuda keeps its author row active and idle (request 0.25 = nothing) and pulses the power number for
  4 s. The moon (rain with |value| 3) does not change the weather state. Joining clients also re-read the state CSV
  for about a minute, whenever its length changes [obs]. `power status` shows the registrations per connected player.
- Deermuda holds all of these as "world variables" (persisted, restored, settable from the console) and acts as an
  author through two reserved slots (the last two announced): `power <name> [value] [at <slot>] [as <slot>]`.
- Twin gods / god sphere: god 1 / god 2 are the deer of the last two different authors that executed a power, or
  fixed statues when there are none; the sphere sits 1.5 above god 1, halfway towards god 2. A client only knows
  a slot's position if it loaded a deer for it, which it does only for active slots. So Deermuda shows its two
  author slots as active players with a `Deer matrix` at the spawn point (where the latest joining player first
  appeared, or `[author] spawn`), touches the partner row, then fires through the main row. The joiners' state for
  twin gods is `row + partner/100` (FLOOR = last author, FRAC*100 = the one before). [cli]
- Player slots: a client registers the variables of slots `0..PlayerCount` only when it joins, so the server must
  announce the final slot count from the start (63 by default; Deermuda `[q3d] slots`).

## 8. Open questions
1. Which groups and items the client uses at runtime (to be read from a `--dump` of the real client).
2. (resolved) Player slot 0 is the server's: the client never draws a deer for it; clients get slots from 1.
3. (resolved) Valid symbol alphabet: see section 6 (`deermuda-interop` `symbol`).
4. Festival tickets (`register/ticket.txt` + row 3) are not handled beyond "no ticket".
