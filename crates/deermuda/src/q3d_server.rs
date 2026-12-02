//! Deermuda's shared-variable relay, sans-IO: an independent implementation of the server side of the Quest3D
//! "Network Manage" protocol the client speaks (message layouts in `deermuda_proto::q3d`, docs/PROTOCOL.md):
//! * clients register item GUIDs (type 0) and get 1-based ids in first-registration order (type 2), plus the
//!   item's last known value (type 3) if the server has one;
//! * clients publish batched item values per group (type 9); the server stores the latest value of each item and
//!   marks it dirty for every *other* player; dirty items are flushed to a player in one type 9 per group, only
//!   when that player's send queue is empty;
//! * player slots: type 4 (your slot + DPNID), type 6 (slot count), type 7 (slot active), type 15 (someone left);
//! * group names -> ids (type 10), per-group reliability (type 11), item ownership (type 5),
//!   large packages (types 13/14), and a 0.5 s server clock broadcast (type 16).

use std::collections::{HashMap, HashSet};

use deermuda_proto::q3d::{self, ClientMsg, GroupData, ServerMsg};
use deermuda_proto::wire::hex;
use deermuda_interop::tables;
use deermuda_proto::Guid;
use tracing::{debug, info, warn};

#[derive(Debug, Clone)]
pub struct Q3dConfig {
    /// Also tell late joiners who controls an item.
    pub player_control_updates: bool,
    /// Added to the server clock broadcast (seconds).
    pub time_offset: f64,
    /// Log every decoded message.
    pub dump: bool,
    /// Player slot count announced to clients (type 6) from the first join on. Clients register the network
    /// variables of slots `0..count` only when they join, so this must cover every slot that will ever be used,
    /// or earlier players never see later ones. The original server announced 63 (its historical maximum); the
    /// game's PlayerData table has 122 rows.
    pub slots: u32,
}

/// Rows of the PlayerData table: the hard upper bound for player slots.
pub const MAX_SLOTS: u32 = deermuda_interop::tables::PLAYER_ROWS;

impl Default for Q3dConfig {
    fn default() -> Self {
        Self { player_control_updates: true, time_offset: 0.0, dump: false, slots: deermuda_interop::session::DEFAULT_SLOTS }
    }
}

/// A message for the transport. `dpnid` 0 = all players.
#[derive(Debug, Clone, PartialEq)]
pub struct Send {
    pub dpnid: u32,
    pub data: Vec<u8>,
    pub reliable: bool,
}

#[derive(Debug, Default)]
struct ItemData {
    data: Vec<u8>,
    large: bool,
    owner: Option<u32>,
    large_guid: Guid,
    server_only: bool,
    chunks: Vec<Vec<u8>>,
    /// Slot that uploaded the large package (its bytes are released when that player leaves).
    large_from: Option<usize>,
}

#[derive(Debug, Default)]
struct Dirty {
    order: Vec<u16>,
    set: HashSet<u16>,
}

#[derive(Debug)]
struct Player {
    dpnid: u32,
    name: String,
    groups: HashMap<u16, Dirty>,
    /// (item, chunk indices still to send)
    large_pending: Vec<(u16, Vec<usize>)>,
    /// Name from the slot's login text (what the player typed when logging in).
    account: Option<String>,
    /// Symbol published after a web login.
    symbol: Option<String>,
    /// Items this player registered (type 0): the only ones whose values its client can apply.
    registered: std::collections::HashSet<u16>,
    /// Its first real deer position has been seen (its spawn point).
    spawn_seen: bool,
    /// Registrations of GUIDs that are not in the game's network variable table (budgeted).
    unknown_registrations: usize,
    /// Bytes this player has stored in large packages.
    large_bytes: usize,
    /// Rejected writes (logged once in a while, not per message).
    rejected: u64,
}

/// Abuse limits. A real 3.41 client registers ~880 known variables and 1 unknown one, uses 2-3 groups, and sends
/// small values; these leave plenty of room for that and stop a modified client from exhausting the server.
pub mod limits {
    /// GUIDs outside networkValues.cgr one player may register (when the table is loaded).
    pub const UNKNOWN_ITEMS_PER_PLAYER: usize = 256;
    /// Registrations per player when the table is not loaded (everything is "unknown" then).
    pub const ITEMS_PER_PLAYER_UNCHECKED: usize = 8192;
    /// Distinct network group names.
    pub const MAX_GROUPS: usize = 64;
    pub const MAX_GROUP_NAME: usize = 64;
    /// One item value (a matrix is 64 bytes, texts are short).
    pub const MAX_VALUE: usize = 16 * 1024;
    /// Large packages: per player and for the whole server.
    pub const LARGE_PER_PLAYER: usize = 2 << 20;
    pub const LARGE_TOTAL: usize = 32 << 20;
}

/// What a client may do with a variable.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Access {
    /// Not allowed (server-owned, another player's, ...).
    Deny(&'static str),
    /// Store it (the server reads it) but don't send it to other players (login details).
    Private,
    /// Store and relay to everyone else.
    Relay,
}

#[derive(Debug, Clone)]
struct GroupName {
    name: Vec<u8>,
    guaranteed: bool,
}

/// The per-player login variables of the `PlayerData` table (row = player slot). The one piece of game logic the
/// server runs itself: after a web login the client sets its `password text` to `"ClientBasedLogin\r\n<symbol>"`
/// and waits until the server publishes `<symbol>` as its `symbol text`.
#[derive(Debug, Clone, Default)]
pub struct LoginVars {
    password_rows: HashMap<Guid, u32>,
    login_rows: HashMap<Guid, u32>,
    symbol_by_row: HashMap<u32, Guid>,
    /// Network group of the symbol variable ("Default").
    symbol_group: Vec<u8>,
}

impl LoginVars {
    /// From (column, row, guid, group) of the PlayerData table.
    pub fn new<'a>(vars: impl IntoIterator<Item = (&'a str, u32, Guid, &'a str)>) -> Option<LoginVars> {
        let mut lv = LoginVars::default();
        for (col, row, guid, group) in vars {
            match col {
                c if c == tables::PASSWORD => {
                    lv.password_rows.insert(guid, row);
                }
                c if c == tables::LOGIN => {
                    lv.login_rows.insert(guid, row);
                }
                c if c == tables::SYMBOL => {
                    lv.symbol_by_row.insert(row, guid);
                    lv.symbol_group = group.as_bytes().to_vec();
                }
                _ => {}
            }
        }
        (!lv.password_rows.is_empty() && !lv.symbol_by_row.is_empty()).then_some(lv)
    }
}

/// How a network variable's value is encoded on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// Network Text: C string including its NUL.
    Text,
    /// Network Value: f32.
    Value,
    /// Network Matrix: 16 x f32.
    Matrix,
    /// Trigger / Buffer / unknown: raw bytes.
    Raw,
}

impl ValueKind {
    pub fn from_channel_name(n: &str) -> ValueKind {
        match n {
            n if n == tables::CHANNEL_TEXT => ValueKind::Text,
            n if n == tables::CHANNEL_VALUE => ValueKind::Value,
            n if tables::CHANNEL_MATRIX.contains(&n) => ValueKind::Matrix,
            _ => ValueKind::Raw,
        }
    }

    /// Parse a console value into wire bytes.
    pub fn encode(self, s: &str) -> Result<Vec<u8>, String> {
        match self {
            ValueKind::Text => {
                let mut v = s.replace("\\r", "\r").replace("\\n", "\n").into_bytes();
                v.push(0);
                Ok(v)
            }
            ValueKind::Value => s.trim().parse::<f32>().map(|f| f.to_le_bytes().to_vec()).map_err(|_| format!("not a number: {s}")),
            ValueKind::Matrix => {
                let f: Result<Vec<f32>, _> = s.split([',', ' ']).filter(|x| !x.is_empty()).map(|x| x.parse::<f32>()).collect();
                match f {
                    Ok(f) if f.len() == 16 => Ok(f.iter().flat_map(|x| x.to_le_bytes()).collect()),
                    _ => Err("a matrix is 16 numbers".into()),
                }
            }
            ValueKind::Raw => deermuda_proto::wire::unhex(s).ok_or_else(|| "raw values are hex".to_string()),
        }
    }

    /// Show wire bytes for the console.
    pub fn display(self, v: &[u8]) -> String {
        match self {
            ValueKind::Text => format!("{:?}", String::from_utf8_lossy(v.split(|&c| c == 0).next().unwrap_or(&[]))),
            ValueKind::Value if v.len() == 4 => format!("{}", f32::from_le_bytes([v[0], v[1], v[2], v[3]])),
            ValueKind::Matrix if v.len() == 64 => {
                let f: Vec<String> = v.chunks_exact(4).map(|c| format!("{}", f32::from_le_bytes([c[0], c[1], c[2], c[3]]))).collect();
                f.join(",")
            }
            _ => hex(v),
        }
    }
}

/// A server-owned network variable (world state): persisted, settable from the console.
#[derive(Debug, Clone)]
pub struct WorldVar {
    /// Console name, e.g. `graves` or `Author Power State text[0]`.
    pub name: String,
    pub guid: Guid,
    pub kind: ValueKind,
    pub group: Vec<u8>,
}

/// PlayerData columns the server owns (read by every client at row 0), with their console names.
pub use deermuda_interop::tables::WORLD_COLUMNS;

/// `"ClientBasedLogin\r\n<symbol>"` (a Network Text value: C string with its NUL).
fn client_based_login(v: &[u8]) -> Option<Vec<u8>> {
    let s: &[u8] = v.split(|&c| c == 0).next().unwrap_or(&[]);
    let rest = s.strip_prefix(deermuda_interop::login::CLIENT_BASED_LOGIN)?;
    let rest = rest.strip_prefix(b"\r\n").or_else(|| rest.strip_prefix(b"\n"))?;
    (!rest.is_empty()).then(|| rest.to_vec())
}

/// Translation (x, y, z) of a 4x4 f32 matrix (row-major, translation in the last row).
pub fn translation(m: &[u8]) -> [f32; 3] {
    let f = |i: usize| m.get(i * 4..i * 4 + 4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0.0);
    [f(12), f(13), f(14)]
}

/// A deer matrix that is an actual place: 64 bytes, finite, not the origin, not the "never placed" y <= -999.
fn plausible_position(m: &[u8]) -> bool {
    if m.len() != 64 {
        return false;
    }
    let t = translation(m);
    t.iter().all(|v| v.is_finite()) && t[1] > -900.0 && (t[0] != 0.0 || t[2] != 0.0)
}

pub struct Q3dServer {
    cfg: Q3dConfig,
    login: Option<LoginVars>,
    world: HashMap<Guid, WorldVar>,
    /// Slots never given to a player (the server's author rows).
    reserved: Vec<usize>,
    /// Reserved slots currently shown as active players (the author deer).
    virtual_active: std::collections::BTreeSet<usize>,
    player_vars: HashMap<(String, u32), Guid>,
    /// `Deer matrix` GUID -> slot, to notice where a player first appears.
    deer_rows: HashMap<Guid, usize>,
    /// Every PlayerData GUID -> (column, row): who may write it.
    player_rows: HashMap<Guid, (String, usize)>,
    /// Decides whether a `ClientBasedLogin` symbol may be published (a matching web login happened). None = trust.
    symbol_check: Option<std::sync::Arc<dyn Fn(&[u8]) -> bool + std::marker::Send + Sync>>,
    /// Bytes held in large packages.
    large_total: usize,
    /// Where the most recently joined player first appeared: (slot, deer matrix).
    last_spawn: Option<(usize, Vec<u8>)>,
    world_changes: Vec<(Guid, Vec<u8>)>,
    server_dpnid: u32,
    items: Vec<Guid>,
    item_index: HashMap<Guid, u16>,
    data: HashMap<u16, ItemData>,
    slots: Vec<Option<Player>>,
    /// Highest slot count ever (`[esi+9C]`), sent in types 6 and 15.
    slot_count: u32,
    groups: Vec<GroupName>,
    last_time_sent: Option<f64>,
    out: Vec<Send>,
}

impl Q3dServer {
    pub fn new(cfg: Q3dConfig, server_dpnid: u32) -> Self {
        Q3dServer {
            cfg,
            login: None,
            world: HashMap::new(),
            reserved: Vec::new(),
            virtual_active: Default::default(),
            player_vars: HashMap::new(),
            deer_rows: HashMap::new(),
            player_rows: HashMap::new(),
            symbol_check: None,
            large_total: 0,
            last_spawn: None,
            world_changes: Vec::new(),
            server_dpnid,
            items: Vec::new(),
            item_index: HashMap::new(),
            data: HashMap::new(),
            slots: Vec::new(),
            slot_count: 0,
            groups: Vec::new(),
            last_time_sent: None,
            out: Vec::new(),
        }
    }

    /// Enable the server-side half of web logins (see [`LoginVars`]).
    pub fn set_login_vars(&mut self, lv: LoginVars) {
        self.login = Some(lv);
    }

    /// Declare the server-owned (world) variables.
    pub fn set_world_vars(&mut self, vars: Vec<WorldVar>) {
        self.world = vars.into_iter().map(|v| (v.guid, v)).collect();
    }

    pub fn world_vars(&self) -> Vec<&WorldVar> {
        let mut v: Vec<&WorldVar> = self.world.values().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn world_var(&self, name: &str) -> Option<WorldVar> {
        self.world.values().find(|v| v.name.eq_ignore_ascii_case(name)).cloned()
    }

    /// Current value of a variable, if the server holds one.
    pub fn value_of(&self, guid: &Guid) -> Option<&[u8]> {
        self.item_index.get(guid).and_then(|id| self.data.get(id)).map(|d| d.data.as_slice()).filter(|d| !d.is_empty())
    }

    /// Load a persisted world value at startup (no broadcast, no change record).
    pub fn restore_world(&mut self, guid: Guid, value: Vec<u8>) {
        if let Some(id) = self.ensure_item(guid) {
            self.item_mut(id).data = value;
        }
    }

    /// Set a world value from the console: stored, persisted, and pushed to every player.
    pub fn set_world(&mut self, guid: Guid, value: Vec<u8>) -> bool {
        self.push_world(guid, value, true)
    }

    /// Like `set_world` but not persisted (author-power pulses).
    pub fn set_world_transient(&mut self, guid: Guid, value: Vec<u8>) -> bool {
        self.push_world(guid, value, false)
    }

    fn push_world(&mut self, guid: Guid, value: Vec<u8>, persist: bool) -> bool {
        let Some(var) = self.world.get(&guid).cloned() else { return false };
        self.set_value(guid, &var.group, value.clone());
        if persist {
            self.world_changes.push((guid, value));
        }
        true
    }

    /// Store a value for any variable and push it to every player (who applies it once registered).
    pub fn set_value(&mut self, guid: Guid, group: &[u8], value: Vec<u8>) -> bool {
        let Some(id) = self.ensure_item(guid) else { return false };
        let group = self.ensure_group(group);
        self.item_mut(id).data = value;
        for p in self.slots.iter_mut().flatten() {
            let dirty = p.groups.entry(group).or_default();
            if dirty.set.insert(id) {
                dirty.order.push(id);
            }
        }
        true
    }

    /// Never give this slot to a player (the server's author persona uses its Author Data row).
    pub fn reserve_slot(&mut self, slot: usize) {
        if !self.reserved.contains(&slot) {
            self.reserved.push(slot);
        }
    }

    pub fn reserved_slots(&self) -> &[usize] {
        &self.reserved
    }

    /// Show (or stop showing) a reserved slot as an active player, so clients load a deer for it and draw it at
    /// its `Deer matrix` (the client only loads deer for active slots).
    pub fn set_virtual_player(&mut self, slot: usize, active: bool) {
        if !self.reserved.contains(&slot) {
            return;
        }
        let changed = if active { self.virtual_active.insert(slot) } else { self.virtual_active.remove(&slot) };
        if !changed {
            return;
        }
        self.slot_count = self.slot_count.max(slot as u32 + 1);
        self.send(0, ServerMsg::PlayerState { index: slot as u32, active }, true);
        if !active {
            self.send(0, ServerMsg::PlayerLeft(self.slot_count), true);
        }
    }

    pub fn is_virtual_player(&self, slot: usize) -> bool {
        self.virtual_active.contains(&slot)
    }

    /// PlayerData variables by (column, row), e.g. ("Deer matrix", slot).
    pub fn set_player_vars(&mut self, vars: HashMap<(String, u32), Guid>) {
        self.deer_rows = vars.iter().filter(|((c, _), _)| c == tables::DEER_MATRIX).map(|((_, r), g)| (*g, *r as usize)).collect();
        self.player_rows = vars.iter().map(|((c, r), g)| (*g, (c.clone(), *r as usize))).collect();
        self.player_vars = vars;
    }

    /// Only publish a client-claimed login symbol if `check(symbol)` says a web login produced it.
    pub fn set_symbol_check(&mut self, check: std::sync::Arc<dyn Fn(&[u8]) -> bool + std::marker::Send + Sync>) {
        self.symbol_check = Some(check);
    }

    /// The game's variable table is loaded, so writes can be checked.
    fn checking(&self) -> bool {
        !self.player_rows.is_empty() || !self.world.is_empty()
    }

    /// May the player in `slot` write `guid` (and with `value`, if given)?
    fn access(&self, slot: Option<usize>, guid: Option<Guid>, value: Option<&[u8]>) -> Access {
        if !self.checking() {
            return Access::Relay;
        }
        let Some(guid) = guid else { return Access::Deny("unregistered item") };
        if self.world.contains_key(&guid) {
            return Access::Deny("server-owned variable");
        }
        if let Some((col, row)) = self.player_rows.get(&guid) {
            if Some(*row) != slot {
                return Access::Deny("another player's variable");
            }
            match col.as_str() {
                // published by the server after a login; a client may only reset its own to the guest value
                "symbol text" => {
                    return match value {
                        Some(v) if v.split(|&c| c == 0).next() == Some(deermuda_interop::login::NO_SYMBOL) => Access::Relay,
                        Some(_) => Access::Deny("symbol text is set by the server"),
                        None => Access::Relay,
                    }
                }
                // the server reads these; other players have no business seeing account names
                "login text" | "password text" | "Login Request Signal" => return Access::Private,
                _ => {}
            }
        }
        Access::Relay
    }

    /// A readable name for a variable in logs.
    fn var_label(&self, guid: Option<Guid>) -> String {
        let Some(g) = guid else { return "unregistered item".into() };
        if let Some(w) = self.world.get(&g) {
            return w.name.clone();
        }
        if let Some((col, row)) = self.player_rows.get(&g) {
            return format!("{col}[{row}]");
        }
        g.to_string()
    }

    fn reject(&mut self, slot: Option<usize>, why: &str) {
        let Some(p) = slot.and_then(|s| self.slots.get_mut(s)).and_then(|p| p.as_mut()) else { return };
        p.rejected += 1;
        if p.rejected.is_power_of_two() {
            warn!(slot, rejected = p.rejected, "ignored a client write: {why}");
        }
    }

    pub fn player_var(&self, column: &str, slot: usize) -> Option<Guid> {
        self.player_vars.get(&(column.to_string(), slot as u32)).copied()
    }

    /// Where the most recently joined player first appeared (slot, 64-byte deer matrix).
    pub fn last_spawn(&self) -> Option<(usize, Vec<u8>)> {
        self.last_spawn.clone()
    }

    /// Current value of a PlayerData variable of a slot (e.g. a player's deer matrix).
    pub fn player_value(&self, column: &str, slot: usize) -> Option<&[u8]> {
        self.player_vars.get(&(column.to_string(), slot as u32)).and_then(|g| self.value_of(g))
    }

    /// Slots of the connected players whose clients registered `guid` (and so can receive its value).
    pub fn registered_by(&self, guid: &Guid) -> Vec<usize> {
        let Some(id) = self.item_index.get(guid) else { return Vec::new() };
        self.slots.iter().enumerate().filter(|(_, p)| p.as_ref().is_some_and(|p| p.registered.contains(id))).map(|(i, _)| i).collect()
    }

    pub fn occupied_slots(&self) -> Vec<usize> {
        self.slots.iter().enumerate().filter(|(_, p)| p.is_some()).map(|(i, _)| i).collect()
    }

    /// World values changed since the last call (to persist).
    pub fn take_world_changes(&mut self) -> Vec<(Guid, Vec<u8>)> {
        std::mem::take(&mut self.world_changes)
    }

    /// Id for a GUID, registering it like CreateItemGuid would.
    fn ensure_item(&mut self, guid: Guid) -> Option<u16> {
        if let Some(&id) = self.item_index.get(&guid) {
            return Some(id);
        }
        if self.items.len() >= u16::MAX as usize {
            return None;
        }
        self.items.push(guid);
        let id = self.items.len() as u16;
        self.item_index.insert(guid, id);
        Some(id)
    }

    fn ensure_group(&mut self, name: &[u8]) -> u16 {
        match self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name)) {
            Some(i) => i as u16,
            None => {
                self.groups.push(GroupName { name: name.to_vec(), guaranteed: false });
                (self.groups.len() - 1) as u16
            }
        }
    }

    /// Publish `symbol` as the `symbol text` of player slot `row` to every player (the requester included).
    fn publish_symbol(&mut self, row: u32, symbol: &[u8]) {
        let Some(lv) = self.login.clone() else { return };
        let Some(&guid) = lv.symbol_by_row.get(&row) else {
            warn!(row, "no symbol variable for this player slot");
            return;
        };
        let Some(id) = self.ensure_item(guid) else { return };
        let group = self.ensure_group(&lv.symbol_group);
        let mut v = symbol.to_vec();
        v.push(0);
        self.item_mut(id).data = v;
        for p in self.slots.iter_mut().flatten() {
            let dirty = p.groups.entry(group).or_default();
            if dirty.set.insert(id) {
                dirty.order.push(id);
            }
        }
        let shown = String::from_utf8_lossy(symbol).into_owned();
        if let Some(Some(p)) = self.slots.get_mut(row as usize) {
            p.symbol = Some(shown.clone());
        }
        info!(slot = row, symbol = %shown.escape_debug(), "symbol published");
    }

    fn send(&mut self, dpnid: u32, m: ServerMsg, reliable: bool) {
        if self.cfg.dump {
            info!(target: "dump", "q3d -> {} {}", if dpnid == 0 { "all".to_string() } else { format!("{dpnid:08x}") }, m.summary());
        }
        self.out.push(Send { dpnid, data: m.encode(), reliable });
    }

    /// Messages produced since the last call.
    pub fn take_output(&mut self) -> Vec<Send> {
        std::mem::take(&mut self.out)
    }

    pub fn slot_of(&self, dpnid: u32) -> Option<usize> {
        self.slots.iter().position(|p| p.as_ref().is_some_and(|p| p.dpnid == dpnid))
    }

    /// (slot, dpnid, name) for every connected player.
    pub fn roster(&self) -> Vec<(usize, u32, String)> {
        self.slots.iter().enumerate().filter_map(|(i, p)| p.as_ref().map(|p| (i, p.dpnid, p.name.clone()))).collect()
    }

    /// (slot, dpnid, DirectPlay name, account, symbol) for every connected player.
    pub fn who(&self) -> Vec<(usize, u32, String, Option<String>, Option<String>)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i, p.dpnid, p.name.clone(), p.account.clone(), p.symbol.clone())))
            .collect()
    }

    pub fn dpnid_of_slot(&self, slot: usize) -> Option<u32> {
        self.slots.get(slot).and_then(|p| p.as_ref()).map(|p| p.dpnid)
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// `CreatePlayers`: give the player the first free slot, tell it its number, broadcast slot count + states.
    pub fn player_joined(&mut self, dpnid: u32, name: &str) {
        let slot = match self.slot_of(dpnid) {
            Some(s) => s,
            None => {
                let p = Player { dpnid, name: name.to_string(), groups: HashMap::new(), large_pending: Vec::new(), account: None, symbol: None, registered: Default::default(), spawn_seen: false, unknown_registrations: 0, large_bytes: 0, rejected: 0 };
                // Slot 0 is the server's own (the client never draws a deer for slot 0, and the
                // world variables live at row "Server ID" 0). Never give it to a client.
                if self.slots.is_empty() {
                    self.slots.push(None);
                }
                let reserved = self.reserved.clone();
                match self.slots.iter().enumerate().skip(1).position(|(i, s)| s.is_none() && !reserved.contains(&i)).map(|i| i + 1) {
                    Some(i) => {
                        self.slots[i] = Some(p);
                        i
                    }
                    None => {
                        while reserved.contains(&self.slots.len()) {
                            self.slots.push(None);
                        }
                        self.slots.push(Some(p));
                        self.slots.len() - 1
                    }
                }
            }
        };
        info!(dpnid = format!("{dpnid:08x}"), slot, name, "player slot assigned");
        if slot as u32 >= self.cfg.slots.min(MAX_SLOTS) {
            warn!(slot, "more players than announced slots ([q3d] slots); earlier players will not see this one");
        }
        self.send(dpnid, ServerMsg::PlayerNumber { index: slot as u32, dpnid }, true);
        self.slot_count = self.slot_count.max(self.slots.len() as u32).max(self.cfg.slots.min(MAX_SLOTS));
        self.send(0, ServerMsg::PlayerCount(self.slot_count), true);
        // SendPlayerStateUpdates -> SendPlayerStateChange, which always broadcasts (for every slot).
        for i in 0..(self.slot_count as usize).max(self.slots.len()) {
            // slot 0 = the server, always present (the original server reported it active too)
            let active = i == 0 || self.slots.get(i).is_some_and(|s| s.is_some()) || self.virtual_active.contains(&i);
            self.send(0, ServerMsg::PlayerState { index: i as u32, active }, true);
        }
    }

    /// `DestroyPlayers`: free the slot, drop items the player controlled, broadcast.
    pub fn player_left(&mut self, dpnid: u32) {
        let Some(slot) = self.slot_of(dpnid) else { return };
        self.slots[slot] = None;
        let owned: Vec<u16> = self.data.iter().filter(|(_, d)| d.owner == Some(slot as u32) || d.large_from == Some(slot)).map(|(id, _)| *id).collect();
        for id in &owned {
            if let Some(d) = self.data.remove(id) {
                self.large_total = self.large_total.saturating_sub(d.chunks.iter().map(|c| c.len()).sum());
            }
        }
        for p in self.slots.iter_mut().flatten() {
            p.large_pending.retain(|(i, _)| !owned.contains(i));
        }
        // forget the slot's logged-in symbol so late joiners don't see it on the next occupant
        if let Some(id) = self.login.as_ref().and_then(|lv| lv.symbol_by_row.get(&(slot as u32))).and_then(|g| self.item_index.get(g)).copied() {
            self.data.remove(&id);
        }
        info!(dpnid = format!("{dpnid:08x}"), slot, dropped_items = owned.len(), "player slot freed");
        self.send(0, ServerMsg::PlayerState { index: slot as u32, active: false }, true);
        self.send(0, ServerMsg::PlayerLeft(self.slot_count), true);
    }

    /// One DirectPlay message from a player (may hold several Quest3D messages).
    pub fn receive(&mut self, from: u32, data: &[u8]) {
        for item in q3d::split(data) {
            let (t, d) = match item {
                Ok(x) => x,
                Err(e) => {
                    warn!(from = format!("{from:08x}"), "truncated Quest3D message ({e}): {}", short(data));
                    break;
                }
            };
            let msg = match ClientMsg::decode(t, d) {
                Ok(m) => m,
                Err(e) => {
                    warn!(from = format!("{from:08x}"), ty = t, "malformed Quest3D message ({e}): {}", short(d));
                    continue;
                }
            };
            if self.cfg.dump {
                info!(target: "dump", "q3d <- {from:08x} {}", msg.summary());
            }
            self.handle(from, msg);
        }
    }

    fn item_mut(&mut self, id: u16) -> &mut ItemData {
        self.data.entry(id).or_default()
    }

    fn handle(&mut self, from: u32, msg: ClientMsg) {
        match msg {
            ClientMsg::RequestItemId { guid } => {
                // budget: GUIDs the game doesn't know about (a modified client could fill the 65535-item table)
                let known = self.world.contains_key(&guid) || self.player_rows.contains_key(&guid);
                let from_slot = self.slot_of(from);
                if !known && !self.item_index.contains_key(&guid) {
                    let cap = if self.checking() { limits::UNKNOWN_ITEMS_PER_PLAYER } else { limits::ITEMS_PER_PLAYER_UNCHECKED };
                    let Some(p) = from_slot.and_then(|s| self.slots.get_mut(s)).and_then(|p| p.as_mut()) else { return };
                    if p.unknown_registrations >= cap {
                        self.reject(from_slot, "too many unknown item registrations");
                        return;
                    }
                    p.unknown_registrations += 1;
                }
                // CreateItemGuid
                let id = if let Some(&id) = self.item_index.get(&guid) {
                    self.send(from, ServerMsg::ItemId { guid, item: id }, true);
                    self.send_item_state(from, id);
                    id
                } else if self.items.len() < u16::MAX as usize {
                    self.items.push(guid);
                    let id = self.items.len() as u16;
                    self.item_index.insert(guid, id);
                    self.send(from, ServerMsg::ItemId { guid, item: id }, true);
                    id
                } else {
                    warn!("item table full; ignoring {guid}");
                    return;
                };
                if let Some(slot) = self.slot_of(from) {
                    if let Some(p) = self.slots[slot].as_mut() {
                        p.registered.insert(id);
                    }
                }
                if let Some(v) = self.world.get(&guid) {
                    debug!(slot = self.slot_of(from), var = %v.name, "client registered a world variable");
                }
            }
            ClientMsg::ItemControl { owner, item, raw } => {
                // a player may only claim items for itself, and only ones it may write
                let from_slot = self.slot_of(from);
                let guid = item.checked_sub(1).and_then(|i| self.items.get(i as usize)).copied();
                if self.checking() && (Some(owner as usize) != from_slot || matches!(self.access(from_slot, guid, None), Access::Deny(_))) {
                    self.reject(from_slot, "item control claim");
                    return;
                }
                let d = self.item_mut(item);
                if d.owner != Some(owner) {
                    d.owner = Some(owner);
                    if self.cfg.dump {
                        info!(target: "dump", "q3d -> all ItemControl item={item} owner={owner}");
                    }
                    self.out.push(Send { dpnid: 0, data: q3d::frame(q3d::ty::ITEM_CONTROL, &raw), reliable: true });
                }
            }
            ClientMsg::GroupData(g) => self.group_data(from, g),
            ClientMsg::GroupIdRequest { name } => {
                // RequestGroupNameID: the name is a C string; compare case-insensitively.
                let name: Vec<u8> = name.iter().copied().take_while(|&c| c != 0).collect();
                let idx = match self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(&name)) {
                    Some(i) => i,
                    None if self.groups.len() >= limits::MAX_GROUPS || name.len() > limits::MAX_GROUP_NAME => {
                        let s = self.slot_of(from);
                        self.reject(s, "too many / too long group names");
                        return;
                    }
                    None => {
                        self.groups.push(GroupName { name: name.clone(), guaranteed: false });
                        debug!(group = %String::from_utf8_lossy(&name), index = self.groups.len() - 1, "new group");
                        self.groups.len() - 1
                    }
                };
                let mut z = name;
                z.push(0);
                self.send(from, ServerMsg::GroupId { index: idx as u32, name: z }, true);
            }
            ClientMsg::GroupGuaranteed { group, guaranteed } => {
                if let Some(g) = self.groups.get_mut(group as usize) {
                    g.guaranteed = guaranteed;
                }
            }
            ClientMsg::Ping => {}
            ClientMsg::LargeBegin { guid, item, server_only } => {
                // ConfirmLargeNetworkPackage
                let from_slot = self.slot_of(from);
                let item_guid = item.checked_sub(1).and_then(|i| self.items.get(i as usize)).copied();
                if self.checking() && (item_guid.is_none() || matches!(self.access(from_slot, item_guid, None), Access::Deny(_))) {
                    self.reject(from_slot, "large package for an item it may not write");
                    return;
                }
                // a new package replaces the old one: release its bytes
                let old: usize = self.data.get(&item).map(|d| d.chunks.iter().map(|c| c.len()).sum()).unwrap_or(0);
                self.large_total = self.large_total.saturating_sub(old);
                if let Some(p) = from_slot.and_then(|s| self.slots.get_mut(s)).and_then(|p| p.as_mut()) {
                    p.large_bytes = p.large_bytes.saturating_sub(old);
                }
                let d = self.item_mut(item);
                d.server_only = server_only;
                d.large_guid = guid;
                d.chunks.clear();
                self.send(0, ServerMsg::LargeBegin { item, guid }, true);
            }
            ClientMsg::LargeChunk(c, raw) => {
                // ProcessLargeNetworkPackage
                let server_dpnid = self.server_dpnid;
                let from_slot = self.slot_of(from);
                let mine = from_slot.and_then(|s| self.slots.get(s)).and_then(|p| p.as_ref()).map(|p| p.large_bytes).unwrap_or(0);
                if mine + raw.len() > limits::LARGE_PER_PLAYER || self.large_total + raw.len() > limits::LARGE_TOTAL {
                    self.reject(from_slot, "large package over the size limit");
                    return;
                }
                let d = self.data.entry(c.item).or_default();
                if d.large_guid != c.guid {
                    debug!(item = c.item, "large package chunk with unexpected guid; ignored");
                    return;
                }
                self.large_total += raw.len();
                if let Some(p) = from_slot.and_then(|s| self.slots.get_mut(s)).and_then(|p| p.as_mut()) {
                    p.large_bytes += raw.len();
                }
                let d = self.data.entry(c.item).or_default();
                d.large_from = from_slot;
                d.large = true;
                d.chunks.push(raw);
                let idx = d.chunks.len() - 1;
                let server_only = d.server_only;
                for p in self.slots.iter_mut().flatten() {
                    if p.dpnid == from || (server_only && p.dpnid != server_dpnid) {
                        continue;
                    }
                    match p.large_pending.iter_mut().find(|(i, _)| *i == c.item) {
                        Some((_, v)) => v.push(idx),
                        None => p.large_pending.push((c.item, vec![idx])),
                    }
                }
            }
            ClientMsg::Unknown { ty, data } => debug!(from = format!("{from:08x}"), ty, "ignored message type: {}", short(&data)),
        }
    }

    /// `ProcessGroupMessage`
    fn group_data(&mut self, from: u32, g: GroupData) {
        let from_slot = self.slot_of(from);
        if from_slot.is_none() {
            return;
        }
        if g.group as usize >= limits::MAX_GROUPS {
            self.reject(from_slot, "group number out of range");
            return;
        }
        for (id, value) in g.entries {
            let guid = id.checked_sub(1).and_then(|i| self.items.get(i as usize)).copied();
            if value.len() > limits::MAX_VALUE {
                self.reject(from_slot, "value too large");
                continue;
            }
            let access = self.access(from_slot, guid, Some(&value));
            if let Access::Deny(why) = access {
                let what = self.var_label(guid);
                self.reject(from_slot, &format!("{why} ({what})"));
                continue;
            }
            if let Some(lv) = &self.login {
                if let Some(row) = guid.and_then(|g| lv.password_rows.get(&g)).copied() {
                    if let Some(sym) = client_based_login(&value) {
                        // anything that could be a symbol (4 characters, or a glyph-set digit and 4, letters and
                        // digits; also symbols from before 0.5.0 that the game can't draw) must come from a web
                        // login; other texts (guest replies) can't impersonate anyone
                        let s: &[u8] = sym.strip_suffix(b"\r").unwrap_or(&sym);
                        let looks_like_symbol = (4..=5).contains(&s.len()) && s.iter().all(|c| c.is_ascii_alphanumeric());
                        let ok = !looks_like_symbol || self.symbol_check.as_ref().is_none_or(|check| check(s));
                        if ok {
                            self.publish_symbol(row, &sym);
                        } else {
                            warn!(slot = row, symbol = %String::from_utf8_lossy(s), "login symbol without a matching web login; not published");
                        }
                    }
                } else if let Some(row) = guid.and_then(|g| lv.login_rows.get(&g)).copied() {
                    let name = String::from_utf8_lossy(value.split(|&c| c == 0).next().unwrap_or(&[])).into_owned();
                    debug!(slot = row, name, "login name variable set");
                    if let Some(Some(p)) = self.slots.get_mut(row as usize) {
                        p.account = Some(name);
                    }
                }
            }
            if let Some(guid) = guid {
                // (only without the variable table; with it, world variables are server-owned)
                if self.world.contains_key(&guid) {
                    self.world_changes.push((guid, value.clone()));
                }
                // a player's first real position after joining = where players spawn (author deer go there)
                if let Some(&row) = self.deer_rows.get(&guid) {
                    if from_slot == Some(row) && plausible_position(&value) {
                        if let Some(p) = self.slots.get_mut(row).and_then(|p| p.as_mut()) {
                            if !p.spawn_seen {
                                p.spawn_seen = true;
                                let t = translation(&value);
                                info!(slot = row, x = t[0], y = t[1], z = t[2], "spawn point (where this player appeared)");
                                self.last_spawn = Some((row, value.clone()));
                            }
                        }
                    }
                }
            }
            self.item_mut(id).data = value;
            if access == Access::Private {
                continue;
            }
            for p in self.slots.iter_mut().flatten() {
                if p.dpnid == from {
                    continue;
                }
                let dirty = p.groups.entry(g.group).or_default();
                if dirty.set.insert(id) {
                    dirty.order.push(id);
                }
            }
        }
    }

    /// Login details of another player's row: never sent to anyone else.
    fn private_to_other(&self, to: u32, id: u16) -> bool {
        let Some(guid) = id.checked_sub(1).and_then(|i| self.items.get(i as usize)) else { return false };
        match self.player_rows.get(guid) {
            Some((col, row)) => matches!(col.as_str(), "login text" | "password text" | "Login Request Signal") && Some(*row) != self.slot_of(to),
            None => false,
        }
    }

    /// `SendPlayerDataStateUpdate`: current state of one item for one player.
    fn send_item_state(&mut self, to: u32, id: u16) {
        if self.private_to_other(to, id) {
            return;
        }
        let Some(d) = self.data.get(&id) else { return };
        if !d.large {
            let data = d.data.clone();
            let owner = d.owner;
            self.send(to, ServerMsg::ItemData { item: id, data }, true);
            if let (true, Some(owner)) = (self.cfg.player_control_updates, owner) {
                self.send(to, ServerMsg::ItemControl { owner, item: id }, true);
            }
        } else {
            let guid = d.large_guid;
            let n = d.chunks.len();
            self.send(to, ServerMsg::LargeBegin { item: id, guid }, true);
            if let Some(slot) = self.slot_of(to) {
                let p = self.slots[slot].as_mut().unwrap();
                match p.large_pending.iter_mut().find(|(i, _)| *i == id) {
                    Some((_, v)) => v.extend(0..n),
                    None => p.large_pending.push((id, (0..n).collect())),
                }
            }
        }
    }

    /// `SendPackagesToPlayers`, called every server tick. `now_secs` is the server clock;
    /// `queue_empty(dpnid)` mirrors CheckPlayerWaitTime (DirectPlay send queue empty).
    pub fn tick(&mut self, now_secs: f64, queue_empty: impl Fn(u32) -> bool) {
        let t = now_secs + self.cfg.time_offset;
        if self.last_time_sent.is_none_or(|last| (t - last).abs() > 0.5) {
            self.last_time_sent = Some(t);
            // too chatty for the dump
            self.out.push(Send { dpnid: 0, data: ServerMsg::Time(t).encode(), reliable: true });
        }
        for slot in 0..self.slots.len() {
            let Some(p) = self.slots[slot].as_mut() else { continue };
            if !queue_empty(p.dpnid) {
                continue;
            }
            let dpnid = p.dpnid;
            let mut batches: Vec<(u16, Vec<u16>)> = Vec::new();
            for (g, dirty) in p.groups.iter_mut() {
                if !dirty.order.is_empty() {
                    batches.push((*g, std::mem::take(&mut dirty.order)));
                    dirty.set.clear();
                }
            }
            batches.sort_by_key(|(g, _)| *g);
            let mut chunks: Vec<Vec<u8>> = Vec::new();
            let mut finished = Vec::new();
            for (k, (item, idxs)) in p.large_pending.iter_mut().enumerate() {
                if let Some(i) = idxs.pop() {
                    if let Some(c) = self.data.get(item).and_then(|d| d.chunks.get(i)) {
                        chunks.push(c.clone());
                    }
                }
                if idxs.is_empty() {
                    finished.push(k);
                }
            }
            for k in finished.into_iter().rev() {
                p.large_pending.remove(k);
            }
            for (g, ids) in batches {
                let entries: Vec<(u16, Vec<u8>)> =
                    ids.into_iter().filter_map(|id| self.data.get(&id).filter(|d| !d.large).map(|d| (id, d.data.clone()))).collect();
                if entries.is_empty() {
                    continue;
                }
                let reliable = self.groups.get(g as usize).is_some_and(|x| x.guaranteed);
                self.send(dpnid, ServerMsg::GroupData(GroupData { group: g, entries }), reliable);
            }
            for c in chunks {
                self.send(dpnid, ServerMsg::LargeChunk(c), true);
            }
        }
    }
}

fn short(d: &[u8]) -> String {
    if d.len() <= 48 {
        hex(d)
    } else {
        format!("{}... ({} bytes)", hex(&d[..48]), d.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs(out: &[Send]) -> Vec<(u32, ServerMsg)> {
        out.iter()
            .flat_map(|s| q3d::split(&s.data).into_iter().map(move |r| (s.dpnid, r.unwrap())))
            .map(|(d, (t, b))| (d, ServerMsg::decode(t, b).unwrap()))
            .collect()
    }

    fn g(n: u8) -> Guid {
        Guid([n; 16])
    }

    #[test]
    fn join_assigns_slots_and_broadcasts() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        s.player_joined(0xB, "b");
        let m = msgs(&s.take_output());
        // slot 0 is the server's: clients start at 1, and slot 0 is always reported active
        assert!(m.contains(&(0xA, ServerMsg::PlayerNumber { index: 1, dpnid: 0xA })));
        assert!(m.contains(&(0xB, ServerMsg::PlayerNumber { index: 2, dpnid: 0xB })));
        assert!(m.contains(&(0, ServerMsg::PlayerCount(63))));
        assert!(m.contains(&(0, ServerMsg::PlayerState { index: 0, active: true })));
        assert!(m.contains(&(0, ServerMsg::PlayerState { index: 2, active: true })));
        assert!(m.contains(&(0, ServerMsg::PlayerState { index: 62, active: false })));
        s.player_left(0xA);
        let m = msgs(&s.take_output());
        assert_eq!(m, vec![(0, ServerMsg::PlayerState { index: 1, active: false }), (0, ServerMsg::PlayerLeft(63))]);
        // the freed slot is reused, slot 0 never
        s.player_joined(0xC, "c");
        let m = msgs(&s.take_output());
        assert!(m.contains(&(0xC, ServerMsg::PlayerNumber { index: 1, dpnid: 0xC })));
        assert!(m.contains(&(0, ServerMsg::PlayerState { index: 0, active: true })));
    }

    /// Regression: the first player must be told about slots that later players will use (it only registers the
    /// network variables of announced slots when it joins).
    #[test]
    fn first_player_is_told_all_slots() {
        let mut s = Q3dServer::new(Q3dConfig { slots: 8, ..Q3dConfig::default() }, 1);
        s.player_joined(0xA, "a");
        let m = msgs(&s.take_output());
        assert!(m.contains(&(0, ServerMsg::PlayerCount(8))), "{m:?}");
        assert_eq!(m.iter().filter(|(_, x)| matches!(x, ServerMsg::PlayerState { .. })).count(), 8);
        // more than announced still works for the newcomer, but is clamped to the table size
        let mut s = Q3dServer::new(Q3dConfig { slots: 500, ..Q3dConfig::default() }, 1);
        s.player_joined(0xA, "a");
        assert!(msgs(&s.take_output()).contains(&(0, ServerMsg::PlayerCount(MAX_SLOTS))));
    }

    #[test]
    fn items_and_relay() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        s.player_joined(0xB, "b");
        s.take_output();
        // both register the same two GUIDs; ids are 1-based, in first-registration order
        let reg = |s: &mut Q3dServer, p: u32| {
            let mut b = ClientMsg::RequestItemId { guid: g(1) }.encode();
            b.extend(ClientMsg::RequestItemId { guid: g(2) }.encode());
            s.receive(p, &b);
        };
        reg(&mut s, 0xA);
        assert_eq!(msgs(&s.take_output()), vec![(0xA, ServerMsg::ItemId { guid: g(1), item: 1 }), (0xA, ServerMsg::ItemId { guid: g(2), item: 2 })]);
        // A publishes item 1 in group 0
        s.receive(0xA, &ClientMsg::GroupData(GroupData { group: 0, entries: vec![(1, vec![7, 7])] }).encode());
        s.tick(0.0, |_| true);
        let m = msgs(&s.take_output());
        assert!(m.contains(&(0xB, ServerMsg::GroupData(GroupData { group: 0, entries: vec![(1, vec![7, 7])] }))));
        assert!(!m.iter().any(|(d, x)| *d == 0xA && matches!(x, ServerMsg::GroupData(_))), "sender must not get its own data back");
        // B registers late and gets id + current value
        reg(&mut s, 0xB);
        let m = msgs(&s.take_output());
        assert_eq!(m[0], (0xB, ServerMsg::ItemId { guid: g(1), item: 1 }));
        assert_eq!(m[1], (0xB, ServerMsg::ItemData { item: 1, data: vec![7, 7] }));
        // nothing dirty any more
        s.tick(0.1, |_| true);
        assert!(msgs(&s.take_output()).iter().all(|(_, x)| matches!(x, ServerMsg::Time(_))));
    }

    #[test]
    fn dirty_waits_for_empty_queue_and_coalesces() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        s.player_joined(0xB, "b");
        s.receive(0xA, &ClientMsg::GroupData(GroupData { group: 2, entries: vec![(5, vec![1])] }).encode());
        s.tick(0.0, |_| false);
        s.take_output();
        s.receive(0xA, &ClientMsg::GroupData(GroupData { group: 2, entries: vec![(5, vec![2])] }).encode());
        s.tick(0.1, |_| true);
        let m: Vec<_> = msgs(&s.take_output()).into_iter().filter(|(_, x)| matches!(x, ServerMsg::GroupData(_))).collect();
        assert_eq!(m, vec![(0xB, ServerMsg::GroupData(GroupData { group: 2, entries: vec![(5, vec![2])] }))]);
    }

    #[test]
    fn groups_and_time() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        s.take_output();
        s.receive(0xA, &ClientMsg::GroupIdRequest { name: b"Players\0".to_vec() }.encode());
        s.receive(0xA, &ClientMsg::GroupIdRequest { name: b"players\0".to_vec() }.encode());
        s.receive(0xA, &ClientMsg::GroupIdRequest { name: b"other\0".to_vec() }.encode());
        let m = msgs(&s.take_output());
        assert_eq!(m[0].1, ServerMsg::GroupId { index: 0, name: b"Players\0".to_vec() });
        assert_eq!(m[1].1, ServerMsg::GroupId { index: 0, name: b"players\0".to_vec() });
        assert_eq!(m[2].1, ServerMsg::GroupId { index: 1, name: b"other\0".to_vec() });
        s.tick(1.0, |_| true);
        s.tick(1.2, |_| true);
        s.tick(1.6, |_| true);
        let times: Vec<_> = msgs(&s.take_output()).into_iter().filter(|(_, x)| matches!(x, ServerMsg::Time(_))).collect();
        assert_eq!(times.len(), 2);
    }

    #[test]
    fn control_and_large_packages() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        s.player_joined(0xB, "b");
        s.take_output();
        let ctl = |o: u32, i: u16| {
            let mut raw = o.to_le_bytes().to_vec();
            raw.extend(i.to_le_bytes());
            ClientMsg::ItemControl { owner: o, item: i, raw }.encode()
        };
        s.receive(0xA, &ctl(1, 3));
        s.receive(0xA, &ctl(1, 3));
        let m = msgs(&s.take_output());
        assert_eq!(m, vec![(0, ServerMsg::ItemControl { owner: 1, item: 3 })]);
        // large package from A reaches B only
        s.receive(0xA, &ClientMsg::LargeBegin { guid: g(9), item: 4, server_only: false }.encode());
        let chunk = deermuda_proto::q3d::LargeChunk { item: 4, total_len: 3, offset: 0, guid: g(9), chunk_len: 3, chunk_count: 1, data: vec![1, 2, 3] };
        let raw = chunk.encode();
        s.receive(0xA, &ClientMsg::LargeChunk(chunk, raw.clone()).encode());
        s.tick(0.0, |_| true);
        let m = msgs(&s.take_output());
        assert!(m.contains(&(0, ServerMsg::LargeBegin { item: 4, guid: g(9) })));
        assert!(m.contains(&(0xB, ServerMsg::LargeChunk(raw))));
        assert!(!m.iter().any(|(d, x)| *d == 0xA && matches!(x, ServerMsg::LargeChunk(_))));
        // A leaving drops the item it controlled
        s.player_left(0xA);
        assert!(!s.data.contains_key(&3));
    }

    #[test]
    fn web_login_publishes_symbol() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        let (pw0, pw1, sym0, sym1) = (g(10), g(11), g(20), g(21));
        s.set_login_vars(
            LoginVars::new([
                ("password text", 1, pw0, "LoginDetails"),
                ("password text", 2, pw1, "LoginDetails"),
                ("symbol text", 1, sym0, "Default"),
                ("symbol text", 2, sym1, "Default"),
            ])
            .unwrap(),
        );
        s.player_joined(0xA, "a");
        s.player_joined(0xB, "b");
        // both clients register the variables; group names first, like the game
        for p in [0xA, 0xB] {
            let mut m = ClientMsg::GroupIdRequest { name: b"Default\0".to_vec() }.encode();
            m.extend(ClientMsg::GroupIdRequest { name: b"LoginDetails\0".to_vec() }.encode());
            for x in [pw0, pw1, sym0, sym1] {
                m.extend(ClientMsg::RequestItemId { guid: x }.encode());
            }
            s.receive(p, &m);
        }
        s.take_output();
        // b (slot 2) logged in on the web as symbol FTiy
        let pw1_id = s.item_index[&pw1];
        s.receive(0xB, &ClientMsg::GroupData(GroupData { group: 1, entries: vec![(pw1_id, b"ClientBasedLogin\r\nFTiy\0".to_vec())] }).encode());
        s.tick(0.0, |_| true);
        let sym1_id = s.item_index[&sym1];
        let m = msgs(&s.take_output());
        for p in [0xA, 0xB] {
            assert!(
                m.contains(&(p, ServerMsg::GroupData(GroupData { group: 0, entries: vec![(sym1_id, b"FTiy\0".to_vec())] }))),
                "player {p:x} must get the symbol: {m:?}"
            );
        }
        // a late joiner sees it with the id
        s.player_joined(0xC, "c");
        s.take_output();
        s.receive(0xC, &ClientMsg::RequestItemId { guid: sym1 }.encode());
        assert!(msgs(&s.take_output()).contains(&(0xC, ServerMsg::ItemData { item: sym1_id, data: b"FTiy\0".to_vec() })));
        // b leaves: the slot's symbol is forgotten
        s.player_left(0xB);
        s.take_output();
        s.receive(0xC, &ClientMsg::RequestItemId { guid: sym1 }.encode());
        assert!(!msgs(&s.take_output()).iter().any(|(_, x)| matches!(x, ServerMsg::ItemData { .. })));
        // anything else in the password variable is just relayed
        assert_eq!(client_based_login(b"no pass\0"), None);
        assert_eq!(client_based_login(b"ClientBasedLogin\nAbCd\0"), Some(b"AbCd".to_vec()));
    }

    #[test]
    fn world_state_set_broadcast_and_record() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        let graves = g(40);
        s.set_world_vars(vec![WorldVar { name: "graves".into(), guid: graves, kind: ValueKind::Text, group: b"Default".to_vec() }]);
        s.restore_world(graves, b"old\0".to_vec());
        s.player_joined(0xA, "a");
        s.take_output();
        // a joining client registering the variable gets the restored value
        s.receive(0xA, &ClientMsg::RequestItemId { guid: graves }.encode());
        let id = s.item_index[&graves];
        assert!(msgs(&s.take_output()).contains(&(0xA, ServerMsg::ItemData { item: id, data: b"old\0".to_vec() })));
        assert!(s.take_world_changes().is_empty(), "restoring is not a change");
        // console set: pushed to players and recorded for persistence
        let v = ValueKind::Text.encode(r"a\r\nb").unwrap();
        assert_eq!(v, b"a\r\nb\0");
        assert!(s.set_world(graves, v.clone()));
        s.tick(0.0, |_| true);
        assert!(msgs(&s.take_output()).iter().any(|(d, m)| *d == 0xA && matches!(m, ServerMsg::GroupData(g) if g.entries == vec![(id, v.clone())])));
        assert_eq!(s.take_world_changes(), vec![(graves, v.clone())]);
        // a client may not write server-owned variables: ignored, not relayed, not recorded
        s.player_joined(0xB, "b");
        s.take_output();
        s.receive(0xA, &ClientMsg::GroupData(GroupData { group: 0, entries: vec![(id, b"c\0".to_vec())] }).encode());
        s.tick(1.0, |_| true);
        assert!(s.take_world_changes().is_empty());
        assert_eq!(s.value_of(&graves), Some(&v[..]));
        assert!(!msgs(&s.take_output()).iter().any(|(d, m)| *d == 0xB && matches!(m, ServerMsg::GroupData(_))));
        // value codecs
        assert_eq!(ValueKind::Value.display(&ValueKind::Value.encode("2").unwrap()), "2");
        assert!(ValueKind::Matrix.encode("1 2 3").is_err());
        assert_eq!(ValueKind::Matrix.encode(&["0"; 16].join(",")).unwrap().len(), 64);
    }

    #[test]
    fn clients_only_write_their_own_rows() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        let (deer1, deer2, login1, pw1, sym1) = (g(50), g(51), g(52), g(53), g(54));
        let vars: HashMap<(String, u32), Guid> = [
            (("Deer matrix".to_string(), 1), deer1),
            (("Deer matrix".to_string(), 2), deer2),
            (("login text".to_string(), 1), login1),
            (("password text".to_string(), 1), pw1),
            (("symbol text".to_string(), 1), sym1),
        ]
        .into_iter()
        .collect();
        s.set_player_vars(vars);
        s.set_login_vars(LoginVars::new([("password text", 1, pw1, "LoginDetails"), ("symbol text", 1, sym1, "Default"), ("login text", 1, login1, "LoginDetails")]).unwrap());
        // only symbols that a web login produced may be published
        s.set_symbol_check(std::sync::Arc::new(|sym: &[u8]| sym == b"GooD"));
        s.player_joined(0xA, "a"); // slot 1
        s.player_joined(0xB, "b"); // slot 2
        let mut reg = Vec::new();
        for x in [deer1, deer2, login1, pw1, sym1] {
            reg.extend(ClientMsg::RequestItemId { guid: x }.encode());
        }
        s.receive(0xA, &reg);
        s.receive(0xB, &reg);
        s.take_output();
        let ids: HashMap<Guid, u16> = s.item_index.clone();
        let write = |s: &mut Q3dServer, from: u32, item: u16, v: &[u8]| s.receive(from, &ClientMsg::GroupData(GroupData { group: 0, entries: vec![(item, v.to_vec())] }).encode());
        let to_b = |s: &mut Q3dServer| -> Vec<(u16, Vec<u8>)> {
            s.tick(1.0, |_| true);
            msgs(&s.take_output()).into_iter().filter_map(|(d, m)| if let (0xB, ServerMsg::GroupData(g)) = (d, m) { Some(g.entries) } else { None }).flatten().collect()
        };
        // own deer: relayed; another player's deer: refused
        write(&mut s, 0xA, ids[&deer1], &[1; 64]);
        assert_eq!(to_b(&mut s), vec![(ids[&deer1], vec![1; 64])]);
        write(&mut s, 0xA, ids[&deer2], &[2; 64]);
        assert!(to_b(&mut s).is_empty());
        assert_eq!(s.value_of(&deer2), None);
        // login details: read by the server, never relayed, not sent to late joiners
        write(&mut s, 0xA, ids[&login1], b"Deer\0");
        assert!(to_b(&mut s).is_empty());
        assert_eq!(s.who()[0].3.as_deref(), Some("Deer"));
        s.receive(0xB, &ClientMsg::RequestItemId { guid: login1 }.encode());
        assert!(!msgs(&s.take_output()).iter().any(|(_, m)| matches!(m, ServerMsg::ItemData { .. })));
        // a claimed symbol without a web login is not published; a real one is
        write(&mut s, 0xA, ids[&pw1], b"ClientBasedLogin\r\nFake\0");
        assert!(to_b(&mut s).is_empty());
        // also symbols with digits or a glyph-set digit in front (player-chosen ones)
        for fake in [&b"ClientBasedLogin\r\nAQe7\0"[..], b"ClientBasedLogin\r\n2AQet\0", b"ClientBasedLogin\r\n2AQet\r\0", b"ClientBasedLogin\nFake\r\0"] {
            write(&mut s, 0xA, ids[&pw1], fake);
            assert!(to_b(&mut s).is_empty(), "{}", String::from_utf8_lossy(fake));
        }
        write(&mut s, 0xA, ids[&pw1], b"ClientBasedLogin\r\nGooD\0");
        assert_eq!(to_b(&mut s), vec![(ids[&sym1], b"GooD\0".to_vec())]);
        // the client may not set its symbol itself, except back to the guest value
        write(&mut s, 0xA, ids[&sym1], b"Evil\0");
        assert!(to_b(&mut s).is_empty());
        write(&mut s, 0xA, ids[&sym1], b"no symbol\0");
        assert_eq!(to_b(&mut s), vec![(ids[&sym1], b"no symbol\0".to_vec())]);
        // ownership claims: only for itself, only its own variables
        let ctl = |o: u32, i: u16| {
            let mut raw = o.to_le_bytes().to_vec();
            raw.extend(i.to_le_bytes());
            ClientMsg::ItemControl { owner: o, item: i, raw }.encode()
        };
        s.receive(0xA, &ctl(2, ids[&deer2]));
        s.receive(0xA, &ctl(1, ids[&deer2]));
        assert!(!msgs(&s.take_output()).iter().any(|(_, m)| matches!(m, ServerMsg::ItemControl { .. })));
        s.receive(0xA, &ctl(1, ids[&deer1]));
        assert!(msgs(&s.take_output()).iter().any(|(_, m)| matches!(m, ServerMsg::ItemControl { owner: 1, .. })));
        // unknown GUIDs are budgeted per player
        let mut m = Vec::new();
        for i in 0..(limits::UNKNOWN_ITEMS_PER_PLAYER as u32 + 50) {
            let mut b = [0u8; 16];
            b[..4].copy_from_slice(&(1_000_000 + i).to_le_bytes());
            m.extend(ClientMsg::RequestItemId { guid: Guid(b) }.encode());
        }
        let before = s.item_count();
        s.receive(0xA, &m);
        assert_eq!(s.item_count() - before, limits::UNKNOWN_ITEMS_PER_PLAYER);
        // group names are capped
        for i in 0..(limits::MAX_GROUPS + 10) {
            s.receive(0xA, &ClientMsg::GroupIdRequest { name: format!("g{i}\0").into_bytes() }.encode());
        }
        assert!(s.groups.len() <= limits::MAX_GROUPS);
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let mut s = Q3dServer::new(Q3dConfig::default(), 1);
        s.player_joined(0xA, "a");
        let mut x: u32 = 99;
        for _ in 0..5000 {
            let mut b = Vec::new();
            for _ in 0..(x % 40) {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                b.push(x as u8);
            }
            // make some of them look like framed messages
            if x % 3 == 0 && b.len() > 5 {
                let l = (b.len() - 5) as u32;
                b[..4].copy_from_slice(&l.to_le_bytes());
                b[4] = (x % 17) as u8;
            }
            s.receive(0xA, &b);
            s.receive(0x77, &b); // unknown player
        }
        s.tick(0.0, |_| true);
    }
}
