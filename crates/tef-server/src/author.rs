//! Author powers: the effects Tale of Tales triggered live in the forest (engine/Management/AuthorPowerManager.cgr).
//!
//! How the client runs them: every frame it loops over player slots 1..PlayerCount (slot 0 = the server is skipped)
//! and reads that slot's row of the `Author Data` network table. If `Author Power Request val[row]` > 0 the slot is an
//! active author, and when its `Author Power Data val` changes (and is non-zero), its `Author Power Data matrix` moves,
//! or its trigger fires, every client executes power `trunc(request)` with that row's value / matrix / text
//! (Call Selected runs child `trunc(v) + 2`; 0 = "Nothing").
//! Persistent powers also set a state column; clients joining later read those columns from the CSV text
//! `Author Power State text[0]` (row "Server ID"), e.g. the default ",0,0,0,-1,0,...".
//!
//! The server acts as an author through a reserved slot no player gets (its row only, no deer). One-shot effects are
//! "pulsed": the row is reset a few seconds later so joining clients don't replay them.

use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::q3d_server::{Q3dServer, ValueKind};

/// What a power reads.
#[derive(Debug, Clone, Copy)]
pub struct Power {
    /// Power number = the `Author Power Request val` that runs it.
    pub id: u32,
    pub name: &'static str,
    /// Uses `Author Power Data matrix` as the place it happens.
    pub at_position: bool,
    /// Uses `Author Power Data text`.
    pub text: bool,
    /// State column in `Author Power State text` (persistent powers).
    pub state: Option<usize>,
    /// What the value means, as far as the graph shows.
    pub value: &'static str,
}

const fn p(id: u32, name: &'static str, at_position: bool, text: bool, state: Option<usize>, value: &'static str) -> Power {
    Power { id, name, at_position, text, state, value }
}

/// From the "Execute Power cc" Call Selected and each power's channels.
pub const POWERS: &[Power] = &[
    p(1, "rock", true, false, None, "type.size: 1 rock, 2 disco ball, 3 cage, 4 idol, 5 star, 6-9 drops; fraction = size (1.5)"),
    p(2, "ribbon", true, false, None, "1 blue, 2 fire, 3 party flags, 4 poppies, 5 fence, 6 stone, 7 rainbow, 8 symbols, 9 dandelions"),
    p(3, "night", false, false, Some(3), "0.01..0.99 = night intensity, only the fraction counts (0.8 deep night); -1 = normal (persistent)"),
    p(4, "news", false, true, None, "shows the text: power news text Hello"),
    p(5, "burst", true, false, None, "1 squirrel, 2 dove, 3 bat, 4 branch, 5 frog, 6-9 other bursts"),
    p(6, "rain", false, false, Some(6), "0..1 = rain (amount, 1 = full); 1.01..2 = snow (fraction = strength, 1.8); 0 = clear; 3 / -3 = moon on / off (persistent)"),
    p(7, "explosion", true, false, None, "flower.strength: 1 daisy, 2 iris, 3 rose, 4 water lily, 5 rose & stem, 6 dandelion puff, 7 reed, 8 fern, 9 poppy (3.5)"),
    p(8, "forest", false, false, Some(8), "digits: ones = alternative tube trees, tens = pine trees, hundreds = poplars (111 = all, 0 = normal) (persistent)"),
    p(9, "growring", true, false, None, "1 poppy grass, 2 running grass, 3 dandelions, 4 hyacinths, 5 tall grass"),
    p(10, "soul", true, false, None, "any non-zero: a soul at the place"),
    p(11, "title", false, false, None, "1 Abiogenesis, 2 credits, 3 Wereldvrede, 4 festival title"),
    p(12, "tint", false, false, Some(12), "0 neutral, 2 shaky hologram, 3 night vision, 4 old photo, 5 brown, 6 nuclear, 7 bright, 8 desaturated, 9 psychedelic (persistent)"),
    p(13, "shadow", true, false, None, "type (names not in the graph; try 1-9)"),
    p(14, "present", true, false, None, "any non-zero: a present that opens when a deer comes near"),
    p(15, "lightning", true, false, None, "1 blue, 2 stylized, 3-9 other kinds"),
    p(16, "avatar", false, false, None, "(does nothing in the shipped graph)"),
    p(17, "apparition", true, false, None, "1 girl, 2 idol, 3 small grave, 4 goldfish, 5 rainbow, 6 poppies, 7 bed grave, 8 ruin, 9 big dandelion, 10 fog grid, 11 candles"),
    p(18, "apparition2", true, false, None, "apparition type + 9: 1 fog grid, 2 candles"),
    p(19, "sound", true, false, None, "1 tarzan, 2 tiger, 3 wolf, 4 church bell, 5 ship horn, 6 wind"),
    p(20, "music", false, false, Some(20), "2 Do a Deer, 3 The Twin Gods, 4 Happy Flowers, 5 Silly Mushroom, 6 Sad Song, 7 Fear Stuff, 8 Snow, 9/10 Violent fast/slow, 11 New Fear, 12 Banjo, 13 Rest; -1 = stop? (persistent)"),
    p(21, "twingods", false, false, Some(21), "> 0 = the flying twin gods follow the last two authors (who need a deer; see docs/POWERS.md) (persistent)"),
    p(22, "music2", false, false, Some(20), "same as music (same state)"),
    p(23, "overlay", false, false, None, "1 black screen, 2 butterflies, 3 roaring deer"),
    p(24, "godsphere", false, false, None, "1 dove, 2 bubble, 3-9 spheres; drawn between the twin gods (see docs/POWERS.md)"),
    p(25, "moodloop", false, false, Some(25), "1-7 'Other World' sound loops (not replayed to late joiners)"),
];

/// Value used when the console command gives none: something visible.
pub fn default_value(p: &Power) -> f32 {
    match p.name {
        "night" => 0.8,
        "sound" => 3.0,
        "rock" => 1.5,
        "explosion" => 3.5,
        _ => 1.0,
    }
}

/// The Author Data columns a power uses.
const COLUMNS: [&str; 5] = ["Author Power Request val", "Author Power Data val", "Author Power Data matrix", "Author Power Data text", "Author Power trigger"];

fn ranges(rows: &[usize]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let mut j = i;
        while j + 1 < rows.len() && rows[j + 1] == rows[j] + 1 {
            j += 1;
        }
        out.push(if i == j { rows[i].to_string() } else { format!("{}-{}", rows[i], rows[j]) });
        i = j + 1;
    }
    if out.is_empty() {
        "none".into()
    } else {
        out.join(",")
    }
}

pub fn find(name: &str) -> Option<&'static Power> {
    let n = name.to_ascii_lowercase().replace(['-', '_', ' '], "");
    POWERS.iter().find(|p| p.name == n || n.parse::<u32>().ok() == Some(p.id))
}

/// A pulse waiting to be sent (the god powers first touch the partner row, then fire).
struct Scheduled {
    at: Instant,
    row: usize,
    request: f32,
    value: f32,
}

/// The server's author persona: two reserved player slots. `row` fires the powers; `partner` exists for the god
/// powers, which are drawn around the last two authors (Previous / Before author ID in AuthorPowerManager.cgr).
pub struct Authoring {
    /// Author Data row the server writes (a reserved player slot): "god 1".
    pub row: usize,
    /// Second reserved slot: "god 2".
    pub partner: usize,
    /// Counter used to nudge the position matrix so repeated identical powers still register as a change.
    pulse: u32,
    resets: Vec<(Instant, usize)>,
    scheduled: Vec<Scheduled>,
    /// The two author deer are shown at the spawn point (needed by twin gods and the god sphere).
    embodied: bool,
    /// Hide them again at this time; `None` while embodied = until the twin gods are switched off.
    embodied_until: Option<Instant>,
    /// `[author] spawn` from the config; otherwise where the latest joining player appeared.
    spawn: Option<[f32; 3]>,
}

pub const PULSE: Duration = Duration::from_secs(4);
/// Time for clients to load the author deer before the gods are aimed at them.
pub const EMBODY_DELAY: Duration = Duration::from_secs(4);
/// Gap between touching the partner row and firing (so clients see them as two separate authors, in order).
const TOUCH_GAP: Duration = Duration::from_millis(800);
/// How long the author deer stay after a god sphere.
pub const SPHERE_STAY: Duration = Duration::from_secs(60);

/// Rows of the Author Data table.
const MAX_ROWS: usize = 121;

/// Request value of an idle author: > 0 (active) but truncating to 0, which Call Selected maps to "Nothing cc".
/// (Call Selected runs child `trunc(v) + 2`: child 0 is the selector, child 1 the out-of-range fallback; so request
/// n = power n.)
const IDLE: f32 = 0.25;

/// PlayerData columns copied from a real player to the author deer, so they look like ordinary deer.
const LOOK_COLUMNS: [&str; 9] =
    ["Deer State val", "Body Type val", "Antlers Type net val", "Mask Type net val", "Age netval", "Account mx", "Client Version netval", "Framerate netval", "Action ID val"];

fn identity_at(x: f32, y: f32, z: f32) -> Vec<u8> {
    let m: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 1.0];
    m.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn add_to(m: &mut [u8], index: usize, d: f32) {
    let v = f32::from_le_bytes([m[index * 4], m[index * 4 + 1], m[index * 4 + 2], m[index * 4 + 3]]) + d;
    m[index * 4..index * 4 + 4].copy_from_slice(&v.to_le_bytes());
}

fn var(q3d: &Q3dServer, column: &str, row: usize) -> Option<tef_proto::Guid> {
    q3d.world_var(&format!("author:{column}[{row}]")).map(|v| v.guid)
}

impl Authoring {
    pub fn new(row: usize, partner: usize) -> Authoring {
        Authoring { row, partner, pulse: 0, resets: Vec::new(), scheduled: Vec::new(), embodied: false, embodied_until: None, spawn: None }
    }

    /// A fixed place for the author deer instead of where players appear.
    pub fn with_spawn(mut self, spawn: Option<[f32; 3]>) -> Authoring {
        self.spawn = spawn;
        self
    }

    /// Make the server's rows idle active authors (request 0.25 = "Nothing"), like a real author whose row stays
    /// active while they author. Clients only register a row's data/matrix/text once its request is > 0, so an
    /// inactive row makes the first power after it race the registration (seen in game: powers arrived one late).
    pub fn activate(&self, q3d: &mut Q3dServer) {
        for row in [self.row, self.partner] {
            if let Some(req) = var(q3d, "Author Power Request val", row) {
                q3d.set_world_transient(req, IDLE.to_le_bytes().to_vec());
            }
        }
    }

    pub fn is_embodied(&self) -> bool {
        self.embodied
    }

    /// The spawn point as a deer matrix, and the player it was seen on (to copy their look from).
    fn spawn_matrix(&self, q3d: &Q3dServer) -> Option<(Vec<u8>, Option<usize>)> {
        if let Some([x, y, z]) = self.spawn {
            return Some((identity_at(x, y, z), None));
        }
        q3d.last_spawn().map(|(slot, m)| (m, Some(slot)))
    }

    /// Where the author deer stand (god 1's position), if known.
    pub fn deer_position(&self, q3d: &Q3dServer) -> Option<[f32; 3]> {
        self.spawn_matrix(q3d).map(|(m, _)| crate::q3d_server::translation(&m))
    }

    /// Show the two author deer side by side at the spawn point.
    fn embody(&mut self, q3d: &mut Q3dServer) -> Result<[f32; 3], String> {
        let (spawn, seen_on) =
            self.spawn_matrix(q3d).ok_or("no spawn point known yet: no player has appeared since the server started (or set [author] spawn)")?;
        // copy the look of a connected player (the one whose spawn this is, else anyone)
        let occupied = q3d.occupied_slots();
        let model = seen_on.filter(|s| occupied.contains(s)).or_else(|| occupied.first().copied());
        let look: Vec<(&str, Vec<u8>)> = match model {
            Some(m) => LOOK_COLUMNS.iter().filter_map(|c| q3d.player_value(c, m).map(|v| (*c, v.to_vec()))).collect(),
            None => Vec::new(),
        };
        for (r, dx) in [(self.row, 0.9f32), (self.partner, -0.9)] {
            let mut m = spawn.clone();
            add_to(&mut m, 12, dx);
            for col in ["Deer matrix", "Look at matrix"] {
                if let Some(g) = q3d.player_var(col, r) {
                    q3d.set_value(g, b"Default", m.clone());
                }
            }
            for (col, v) in &look {
                if let Some(g) = q3d.player_var(col, r) {
                    q3d.set_value(g, b"Default", v.clone());
                }
            }
            if let Some(g) = q3d.player_var("symbol text", r) {
                q3d.set_value(g, b"Default", b"no symbol\0".to_vec());
            }
            q3d.set_virtual_player(r, true);
        }
        self.embodied = true;
        let t = crate::q3d_server::translation(&spawn);
        info!(x = t[0], y = t[1], z = t[2], "author deer shown at the spawn point (slots {} and {})", self.row, self.partner);
        Ok(t)
    }

    fn disembody(&mut self, q3d: &mut Q3dServer) {
        for r in [self.row, self.partner] {
            q3d.set_virtual_player(r, false);
        }
        self.embodied = false;
        self.embodied_until = None;
        info!("author deer hidden");
    }

    /// Send one pulse on an author row: request + a nudged matrix + value (+ text).
    fn pulse_row(&mut self, q3d: &mut Q3dServer, now: Instant, row: usize, request: f32, value: f32, text: Option<&str>, matrix: Option<Vec<u8>>) -> Result<(), String> {
        let (Some(req), Some(val), Some(mx)) = (var(q3d, "Author Power Request val", row), var(q3d, "Author Power Data val", row), var(q3d, "Author Power Data matrix", row)) else {
            return Err(format!("no Author Data variables for row {row} (is the game's networkValues.cgr loaded?)"));
        };
        // the position: nudge it a little every time so the clients see a change even for identical requests
        self.pulse = self.pulse.wrapping_add(1);
        let mut m = matrix.filter(|m| m.len() == 64).unwrap_or_else(|| identity_at(0.0, 0.0, 0.0));
        add_to(&mut m, 13, (self.pulse % 50) as f32 * 0.001);
        q3d.set_world_transient(req, request.to_le_bytes().to_vec());
        q3d.set_world_transient(mx, m);
        if let Some(t) = text {
            if let Some(tv) = var(q3d, "Author Power Data text", row) {
                q3d.set_world_transient(tv, ValueKind::Text.encode(t)?);
            }
        }
        q3d.set_world_transient(val, value.to_le_bytes().to_vec());
        self.resets.retain(|(_, r)| *r != row);
        self.resets.push((now + PULSE, row));
        Ok(())
    }

    /// Fire a power. `matrix`: 64-byte position (a player's deer matrix), defaults to the world origin.
    /// `as_row`: write another slot's author row instead of the server's (makes that player the author).
    pub fn fire(&mut self, q3d: &mut Q3dServer, now: Instant, power: &Power, value: f32, text: Option<&str>, matrix: Option<Vec<u8>>, as_row: Option<usize>) -> Result<String, String> {
        if value == 0.0 && power.state.is_none() {
            return Err("the value must be non-zero for the clients to notice the change".into());
        }
        let gods = matches!(power.name, "godsphere" | "twingods") && as_row.is_none();
        if gods {
            return self.fire_gods(q3d, now, power, value);
        }
        let row = as_row.unwrap_or(self.row);
        self.pulse_row(q3d, now, row, power.id as f32, value, text, matrix)?;
        let mut msg = format!("{} ({}) fired with value {value} as author row {row}", power.name, power.id);
        // the rain power's Call Selected sends trunc(|value|) = 3 to the moon, which leaves the weather state alone
        let persistent = power.state.filter(|_| !(power.name == "rain" && (3.0..4.0).contains(&value.abs())));
        if let Some(col) = persistent {
            self.set_state(q3d, col, value)?;
            msg.push_str(&format!("; state column {col} saved for late joiners"));
        }
        Ok(msg)
    }

    /// Twin gods / god sphere: they are drawn around the last two authors' deer, so show the two author deer at
    /// the spawn point, act once through `partner`, then fire through `row` (Previous = row, Before = partner).
    fn fire_gods(&mut self, q3d: &mut Q3dServer, now: Instant, power: &Power, value: f32) -> Result<String, String> {
        let twin = power.name == "twingods";
        let mut start = now;
        let mut where_ = String::new();
        if !self.embodied {
            if twin && value <= 0.0 {
                // nothing to show: just switch the gods off
                self.set_state(q3d, 21, 0.0)?;
                self.scheduled.push(Scheduled { at: now, row: self.row, request: power.id as f32, value: 0.0 });
                return Ok("twin gods off".into());
            }
            let t = self.embody(q3d)?;
            where_ = format!("; author deer appear at the spawn point ({:.1}, {:.1}, {:.1})", t[0], t[1], t[2]);
            start = now + EMBODY_DELAY;
        }
        // twin gods: the joiners' state names the two gods' slots (FLOOR = Previous, FRAC*100 = Before)
        let value = if twin && value > 0.0 { self.row as f32 + self.partner as f32 / 100.0 } else { value };
        self.scheduled.push(Scheduled { at: start, row: self.partner, request: IDLE, value: 1.0 });
        self.scheduled.push(Scheduled { at: start + TOUCH_GAP, row: self.row, request: power.id as f32, value });
        if twin {
            self.set_state(q3d, 21, value)?;
            // on: stay until switched off; off: let the gods fly home, then hide the deer
            self.embodied_until = if value > 0.0 { None } else { Some(start + TOUCH_GAP + Duration::from_secs(10)) };
        } else if let Some(t) = self.embodied_until {
            self.embodied_until = Some(t.max(start + TOUCH_GAP + SPHERE_STAY));
        } else if !twingods_on(q3d) {
            self.embodied_until = Some(start + TOUCH_GAP + SPHERE_STAY);
        }
        let secs = (start + TOUCH_GAP).duration_since(now).as_secs_f32();
        Ok(format!("{} ({}) with value {value} fires in {secs:.1} s through author rows {} and {}{where_}", power.name, power.id, self.partner, self.row))
    }

    /// Update one column of the persistent `Author Power State text[0]` CSV (persisted).
    pub fn set_state(&self, q3d: &mut Q3dServer, column: usize, value: f32) -> Result<(), String> {
        let Some(st) = q3d.world_var("author:Author Power State text[0]") else { return Err("no Author Power State text variable".into()) };
        let cur = q3d.value_of(&st.guid).map(|v| String::from_utf8_lossy(v.split(|&c| c == 0).next().unwrap_or(&[])).into_owned());
        let new = set_csv(cur.as_deref().unwrap_or(DEFAULT_STATE), column, value);
        q3d.set_world(st.guid, ValueKind::Text.encode(&new)?);
        Ok(())
    }

    /// Restore the graph's default persistent state (normal day, no weather, ...) for everyone.
    pub fn reset_state(&self, q3d: &mut Q3dServer) -> Result<String, String> {
        let Some(st) = q3d.world_var("author:Author Power State text[0]") else { return Err("no Author Power State text variable".into()) };
        q3d.set_world(st.guid, ValueKind::Text.encode(DEFAULT_STATE)?);
        Ok(format!("persistent state reset to {DEFAULT_STATE:?} (players see it when they next join)"))
    }

    /// Which Author Data variables the connected clients registered: a client only applies values of variables
    /// it registered, so this shows whether a power can reach it at all.
    pub fn status(&self, q3d: &Q3dServer) -> String {
        let players = q3d.occupied_slots();
        let mut s = format!("server author rows {} and {}; connected player slots {players:?}\n", self.row, self.partner);
        s.push_str(&match (self.embodied, self.deer_position(q3d)) {
            (true, Some(t)) => format!("  author deer shown at ({:.1}, {:.1}, {:.1})\n", t[0], t[1], t[2]),
            (false, Some(t)) => format!("  author deer hidden; spawn point ({:.1}, {:.1}, {:.1})\n", t[0], t[1], t[2]),
            (_, None) => "  author deer hidden; no spawn point known yet\n".to_string(),
        });
        for col in COLUMNS {
            let Some(v) = q3d.world_var(&format!("author:{col}[{}]", self.row)) else { continue };
            let by = q3d.registered_by(&v.guid);
            let val = q3d.value_of(&v.guid).map(|x| v.kind.display(x)).unwrap_or_else(|| "-".into());
            s.push_str(&format!("  {:<40} registered by {:?}  value {}\n", v.name, by, val));
        }
        if let Some(v) = q3d.world_var("author:Author Power State text[0]") {
            let val = q3d.value_of(&v.guid).map(|x| v.kind.display(x)).unwrap_or_else(|| format!("(default) {DEFAULT_STATE:?}"));
            s.push_str(&format!("  {:<40} registered by {:?}  value {}\n", v.name, q3d.registered_by(&v.guid), val));
        }
        for &p in &players {
            for col in ["Author Power Request val", "Author Power Data val"] {
                let rows: Vec<usize> = (0..MAX_ROWS).filter(|&r| q3d.world_var(&format!("author:{col}[{r}]")).is_some_and(|v| q3d.registered_by(&v.guid).contains(&p))).collect();
                s.push_str(&format!("  slot {p} registered {col} rows: {}\n", ranges(&rows)));
            }
        }
        s.push_str("(a client ignores values of variables it has not registered)");
        s
    }

    /// Scheduled pulses, end of pulses (request back to idle for the server's rows, 0 for a player's row used
    /// with `as`, so clients joining later don't replay a one-shot power), and the author deer's lifetime.
    pub fn tick(&mut self, q3d: &mut Q3dServer, now: Instant) {
        let (due, keep): (Vec<_>, Vec<_>) = self.scheduled.drain(..).partition(|s| s.at <= now);
        self.scheduled = keep;
        for s in due {
            let matrix = q3d.player_value("Deer matrix", s.row).map(|m| m.to_vec());
            if let Err(e) = self.pulse_row(q3d, now, s.row, s.request, s.value, None, matrix) {
                warn!("author pulse on row {}: {e}", s.row);
            }
        }
        let (due, keep): (Vec<_>, Vec<_>) = self.resets.drain(..).partition(|(t, _)| *t <= now);
        self.resets = keep;
        for (_, row) in due {
            if let Some(req) = var(q3d, "Author Power Request val", row) {
                let v = if row == self.row || row == self.partner { IDLE } else { 0.0 };
                q3d.set_world_transient(req, v.to_le_bytes().to_vec());
            }
        }
        if self.embodied && self.scheduled.is_empty() {
            if let Some(t) = self.embodied_until {
                if now >= t && !twingods_on(q3d) {
                    self.disembody(q3d);
                }
            }
        } else if !self.embodied && twingods_on(q3d) && self.deer_position(q3d).is_some() {
            // twin gods were left on (e.g. before a restart): bring the deer back once a spawn point is known
            if self.embody(q3d).is_ok() {
                self.embodied_until = None;
            }
        }
    }
}

/// The persistent twin gods state (power 21) is on.
fn twingods_on(q3d: &Q3dServer) -> bool {
    let Some(st) = q3d.world_var("author:Author Power State text[0]") else { return false };
    let line = q3d.value_of(&st.guid).map(|v| String::from_utf8_lossy(v.split(|&c| c == 0).next().unwrap_or(&[])).into_owned()).unwrap_or_default();
    line.split(',').nth(22).and_then(|f| f.trim().parse::<f32>().ok()).is_some_and(|v| v > 0.0)
}

/// The graph's default world status text: an empty field, then the state of powers 0..20 (field i+1 = state i;
/// joining clients read fields 1..22 into states 0..21). Night (3) defaults to -1.
pub const DEFAULT_STATE: &str = ",0,0,0,-1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0";

fn fmt(v: f32) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Set the state of power `state` in the CSV line: field `state + 1` (field 0 is the empty one before the first
/// comma; AuthorPowerManager's loader reads column `i + 1` into `Author Power State val[i]`).
pub fn set_csv(line: &str, state: usize, value: f32) -> String {
    let col = state + 1;
    let mut f: Vec<String> = line.split(',').map(|s| s.to_string()).collect();
    while f.len() <= col {
        f.push("0".into());
    }
    f[col] = fmt(value);
    f.join(",")
}

pub fn help() -> String {
    let mut s = String::from("power <name|number> [value] [at <slot>] [as <slot>] [text ...]\n");
    s.push_str("power status: which author variables the clients registered; power reset: default persistent state\n");
    s.push_str("  at <slot>: happen at that player's deer (default: world origin)\n");
    s.push_str("  as <slot>: act as that player (their author row) instead of the server\n");
    s.push_str("  values are as the game graphs read them; unverified in game, experiment\n");
    for p in POWERS {
        s.push_str(&format!(
            "  {:>2} {:<12} {}{}{}\n",
            p.id,
            p.name,
            p.value,
            if p.at_position { "  [position]" } else { "" },
            if p.text { "  [text]" } else { "" }
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_columns() {
        // night (3) is the -1 field
        assert_eq!(set_csv(DEFAULT_STATE, 3, 0.8), ",0,0,0,0.8,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0");
        assert_eq!(set_csv(DEFAULT_STATE, 6, 1.0), ",0,0,0,-1,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0");
        assert_eq!(set_csv(",1", 3, 0.5), ",1,0,0,0.5");
        assert_eq!(set_csv(DEFAULT_STATE, 25, 2.0).split(',').count(), 27);
    }

    #[test]
    fn lookup() {
        assert_eq!(find("Night").unwrap().id, 3);
        assert_eq!(find("20").unwrap().name, "music");
        assert_eq!(find("twin-gods").unwrap().id, 21);
        assert!(find("nope").is_none());
        assert_eq!(POWERS.len(), 25);
    }
}
