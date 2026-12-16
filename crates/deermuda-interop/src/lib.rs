//! Interface facts for compatibility with The Endless Forest 3 (v3.41) client.
//!
//! Everything Deermuda has to know about the client it talks to lives here, apart from the server's own code: the
//! identifiers, table and column names, file paths, reply texts and value meanings the client expects. They were
//! learned by observing the client's network traffic and by reading the user's own installed copy, only as far as
//! needed for interoperability. This crate contains no game code and no game assets; the rest of Deermuda is an
//! original, generic implementation that takes its game-specific values from here.

#![forbid(unsafe_code)]

/// The DirectPlay session the client looks for.
pub mod session {
    /// DirectPlay `guidApplication` the client enumerates and connects with, in wire byte order
    /// (8E494221-D959-4B2F-BEDD-8812F8D0B05E).
    pub const APP_GUID: [u8; 16] = [0x21, 0x42, 0x49, 0x8e, 0x59, 0xd9, 0x2f, 0x4b, 0xbe, 0xdd, 0x88, 0x12, 0xf8, 0xd0, 0xb0, 0x5e];
    /// UDP port the client sends its game traffic to (fixed in the client).
    pub const GAME_PORT: u16 = 25857;
    /// Player slots the original server announced to every client.
    pub const DEFAULT_SLOTS: u32 = 63;
}

/// Where the client is installed, and the one file of it the server reads (from the user's own copy).
pub mod install {
    /// Default install folder on Windows.
    pub const DEFAULT_DIR: &str = r"C:\Program Files (x86)\Tale of Tales\The Endless Forest 3";
    /// The network variable table, relative to the install folder.
    pub const NETWORK_VALUES: [&str; 4] = ["engine", "network", "Common", "networkValues.cgr"];
}

/// The client's network variable tables (Array Tables in `networkValues.cgr`; row = player slot).
pub mod tables {
    /// Per-player variables, plus the server-owned world columns at row 0.
    pub const PLAYER_DATA: &str = "PlayerData";
    /// The authors' power variables.
    pub const AUTHOR_DATA: &str = "Author Data";
    /// Rows of the PlayerData table: the hard upper bound for player slots.
    pub const PLAYER_ROWS: u32 = 122;
    /// Rows of the Author Data table.
    pub const AUTHOR_ROWS: usize = 121;
    /// Network group of ordinary variables.
    pub const GROUP_DEFAULT: &[u8] = b"Default";

    /// The symbol a player wears (published by the server after a web login).
    pub const SYMBOL: &str = "symbol text";
    /// Set by the client to `ClientBasedLogin\r\n<symbol>` after a web login.
    pub const PASSWORD: &str = "password text";
    /// The name the player typed when logging in.
    pub const LOGIN: &str = "login text";
    pub const DEER_MATRIX: &str = "Deer matrix";
    pub const LOOK_AT_MATRIX: &str = "Look at matrix";

    /// PlayerData columns that describe how a deer looks (copied to the server's author deer).
    pub const LOOK_COLUMNS: [&str; 9] =
        ["Deer State val", "Body Type val", "Antlers Type net val", "Mask Type net val", "Age netval", "Account mx", "Client Version netval", "Framerate netval", "Action ID val"];

    /// PlayerData columns the server owns, read by every client at row 0, with Deermuda's console names.
    pub const WORLD_COLUMNS: &[(&str, &str)] = &[
        ("Graves Configuration", "graves"),
        ("Stones Configuration", "stones"),
        ("Message from Server", "message"),
        ("Souls Released", "souls-released"),
        ("Souls Converted", "souls-converted"),
    ];

    /// Author Data columns.
    pub const AUTHOR_REQUEST: &str = "Author Power Request val";
    pub const AUTHOR_VALUE: &str = "Author Power Data val";
    pub const AUTHOR_MATRIX: &str = "Author Power Data matrix";
    pub const AUTHOR_TEXT: &str = "Author Power Data text";
    pub const AUTHOR_TRIGGER: &str = "Author Power trigger";
    /// The persistent power state CSV, read by joining clients at row 0.
    pub const AUTHOR_STATE: &str = "Author Power State text";

    /// Network channel type names and how their values look on the wire.
    pub const CHANNEL_TEXT: &str = "Network Text";
    pub const CHANNEL_VALUE: &str = "Network Value";
    pub const CHANNEL_MATRIX: [&str; 2] = ["Network Matrix", "NetworkMatrix"];
}

/// The login exchange.
pub mod login {
    /// Prefix of the `password text` value the client sets after a web login: `ClientBasedLogin\r\n<symbol>`.
    pub const CLIENT_BASED_LOGIN: &[u8] = b"ClientBasedLogin";
    /// The symbol a guest's client sets for itself.
    pub const NO_SYMBOL: &[u8] = b"no symbol";
    /// First row of the login reply when the password is wrong / the name is unknown (compared literally).
    pub const WRONG_PASSWORD: &str = "Wrong password.";
    pub const PLEASE_REGISTER: &str = "Please register.";
    /// Age row of the login reply (4 = adult).
    pub const DEFAULT_AGE: i64 = 4;
    /// Age row value that makes the client a fawn. LoginRequest.cgr ("Set Age cc") copies the row into both
    /// `Age val` (what is drawn, and sent to the other players as `Age netval`) and `Real Age val`; the body, antlers,
    /// sounds and motion sets pick their fawn variant for age 2 (Call Selected runs child `age + 2`: `2-Fawn cc`,
    /// e.g. PlayerAvatar.cgr "Deer Body cs") and the adult one for 4. With a real age below 4 the game's own Options
    /// has no "Fawn?" checkbox, so a fawn stays one until the server sends 4.
    pub const FAWN_AGE: i64 = 2;
    /// How long a new account is a fawn by default (`[accounts] fawn_days`).
    pub const DEFAULT_FAWN_DAYS: u32 = 30;
    /// Spell data row ([`crate::spells`]): no spells (antlers, mask, pelt, shapeshift).
    pub const DEFAULT_SPELLS: &str = "0,0,0,0";
    /// Ticket row: no festival ticket.
    pub const NO_TICKET: &str = "0";
}

/// A player's symbol (the pictogram other players see): an optional glyph-set digit, then four characters, each
/// from its own range. The client accepts a login whose symbol row is 4 or 5 characters long.
pub mod symbol {
    /// Optional first character: which generation (set) of glyphs is drawn. Without it, generation 1.
    pub const GENERATIONS: &[u8] = b"1234";
    /// The characters with a glyph, for each of the four positions.
    pub const POSITIONS: [&[u8]; 4] = [b"ABCDEFGHIJKLMNO", b"PQRSTUVWXYZabcd", b"efghijklmnopqrs", b"tuvwxyz01234567"];

    /// The four glyph characters and the generation (1-4), if `s` is a symbol the client can draw.
    pub fn parse(s: &[u8]) -> Option<(u8, [u8; 4])> {
        let (generation, glyphs) = match s {
            [g, rest @ ..] if rest.len() == 4 && GENERATIONS.contains(g) => (g - b'0', rest),
            _ if s.len() == 4 => (1, s),
            _ => return None,
        };
        let ok = glyphs.iter().zip(POSITIONS).all(|(c, set)| set.contains(c));
        ok.then(|| (generation, [glyphs[0], glyphs[1], glyphs[2], glyphs[3]]))
    }

    pub fn is_valid(s: &[u8]) -> bool {
        parse(s).is_some()
    }

    /// The shortest spelling of a valid symbol: generation 1 is the default, so `1ABCD` is `ABCD`.
    pub fn canonical(s: &[u8]) -> Option<String> {
        let (g, glyphs) = parse(s)?;
        let glyphs = String::from_utf8_lossy(&glyphs).into_owned();
        Some(if g == 1 { glyphs } else { format!("{g}{glyphs}") })
    }

    /// How to write a symbol, for messages.
    pub const FORMAT_HELP: &str = "a symbol is 4 characters, one from each group: A-O, then P-Z or a-d, then e-s, then t-z or 0-7 \
         (e.g. AQet); a glyph set 2, 3 or 4 may come first (e.g. 2AQet)";

    /// How many different symbols exist per glyph set.
    pub const PER_GENERATION: usize = 15 * 15 * 15 * 15;
}

/// A player's set: the spells their deer wears. It is the login reply's spell row and what the client's "Save set to
/// server" sends (`saveplayerdata.php?..&spellData=`): `antlers,mask,pelt,shapeshift`, one number each. The client
/// saves the top spell of each of its four spell stacks (antlers with their decimals, the others as whole numbers),
/// and at login it empties the stacks and puts these four in (only the first `;` entry is read). Each number is looked
/// up in the client's own drawing tables:
/// - antlers and masks: types 0-31 and 40 (the client draws `FLOOR(value)`); antler type 1 carries a decoration in
///   hundredths (`ROUND(FRAC(value)*100)`): 1.01, 1.02, 1.03;
/// - pelts: the client draws pelt texture `ROUND(value)`, 0 to its "Number of Skins" (41); a fraction (a pelt part
///   way through fading in, such as 9.0625) is part of some players' sets and kept;
/// - shapeshifts (body types): 0-30.
///
/// [`check_set`] accepts exactly these, so a stored set is always one the client can draw.
pub mod spells {
    /// The four values of a set, in the order of the spell row.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Slot {
        Antlers,
        Mask,
        Pelt,
        Shapeshift,
    }

    impl Slot {
        pub const ALL: [Slot; 4] = [Slot::Antlers, Slot::Mask, Slot::Pelt, Slot::Shapeshift];

        pub fn name(self) -> &'static str {
            match self {
                Slot::Antlers => "antlers",
                Slot::Mask => "mask",
                Slot::Pelt => "pelt",
                Slot::Shapeshift => "shapeshift",
            }
        }

        /// What the slot accepts, for messages.
        pub fn allowed(self) -> &'static str {
            match self {
                Slot::Antlers => "antlers are 0 to 31 or 40, or 1.01, 1.02 or 1.03 (decorated antlers)",
                Slot::Mask => "masks are 0 to 31 or 40",
                Slot::Pelt => "pelts are 0 to 41, with at most 4 decimals",
                Slot::Shapeshift => "shapeshifts are 0 to 30",
            }
        }
    }

    /// Antler and mask types the client has a drawing for.
    fn drawn_type(t: u32) -> bool {
        t <= 31 || t == 40
    }

    /// The highest pelt texture ("Number of Skins").
    pub const MAX_PELT: u32 = 41;
    /// The highest body type.
    pub const MAX_SHAPESHIFT: u32 = 30;

    /// A plain decimal number (digits, at most one point, no sign or exponent), rounded to 4 decimals: the whole part
    /// and the decimals without trailing zeros. The client writes antlers with C's `sprintf` (so `2.` or a long float
    /// such as `1.0299999713897705` are possible); both come out as what they mean (`2`, `1.03`).
    fn number(v: &str) -> Option<(u32, String)> {
        let (int, frac) = v.split_once('.').unwrap_or((v, ""));
        if int.is_empty() || int.len() > 3 || frac.len() > 17 || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        // in ten-thousandths, rounded half up on the fifth decimal
        let digit = |i: usize| frac.as_bytes().get(i).map_or(0, |b| u32::from(b - b'0'));
        let first4 = (0..4).fold(0u32, |a, i| a * 10 + digit(i));
        let total = int.parse::<u32>().ok()? * 10_000 + first4 + u32::from(digit(4) >= 5);
        let decimals = format!("{:04}", total % 10_000);
        Some((total / 10_000, decimals.trim_end_matches('0').to_string()))
    }

    /// One value of a set: its shortest spelling (`2.` is `2`, `1.030` is `1.03`), or why the client can't draw it.
    pub fn check(slot: Slot, v: &str) -> Result<String, String> {
        let bad = || {
            let shown: String = v.chars().take(24).collect();
            format!("{} {shown:?} can't be drawn by the game ({})", slot.name(), slot.allowed())
        };
        // spaces only: a line break (or anything else) is never part of a set
        let (int, dec) = number(v.trim_matches(' ')).ok_or_else(bad)?;
        let ok = match slot {
            Slot::Antlers => (dec.is_empty() && drawn_type(int)) || (int == 1 && matches!(dec.as_str(), "01" | "02" | "03")),
            Slot::Mask => dec.is_empty() && drawn_type(int),
            Slot::Pelt => int < MAX_PELT || (int == MAX_PELT && dec.is_empty()),
            Slot::Shapeshift => dec.is_empty() && int <= MAX_SHAPESHIFT,
        };
        if !ok {
            return Err(bad());
        }
        Ok(if dec.is_empty() { int.to_string() } else { format!("{int}.{dec}") })
    }

    /// A whole set, `antlers,mask,pelt,shapeshift` (e.g. `30,30,40,0`): its shortest spelling, or why not.
    pub fn check_set(s: &str) -> Result<String, String> {
        if s.len() > 96 {
            return Err("a set is four numbers: antlers,mask,pelt,shapeshift".into());
        }
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() != 4 {
            return Err("a set is four numbers: antlers,mask,pelt,shapeshift (e.g. 30,30,40,0)".into());
        }
        let mut out = Vec::with_capacity(4);
        for (slot, v) in Slot::ALL.iter().zip(parts) {
            out.push(check(*slot, v)?);
        }
        Ok(out.join(","))
    }

    /// How to write a set, for messages.
    pub const FORMAT_HELP: &str = "a set is antlers,mask,pelt,shapeshift (e.g. 30,30,40,0): antlers and masks 0-31 or 40 \
         (antlers also 1.01-1.03), pelts 0-41 (up to 4 decimals), shapeshifts 0-30";
}

/// The HTTP side: paths a patched client requests from the server it was pointed at.
pub mod web {
    /// Folder the client's paths start with.
    pub const ROOT: &str = "TheEndlessForest";
    /// Login scripts under `register/` (lowercased; the client also uses a DEV variant).
    pub const LOGIN_SCRIPTS: [&str; 2] = ["logingetdata.php", "logingetdatadev.php"];
    /// Spell saving script under `register/`.
    pub const SAVE_SCRIPT: &str = "saveplayerdata.php";
}

/// Author powers: what each `Author Power Request val` number does in the client, and how it reads its value.
pub mod powers {
    /// What a power reads.
    #[derive(Debug, Clone, Copy)]
    pub struct Power {
        /// Power number = the `Author Power Request val` that runs it.
        pub id: u32,
        /// Deermuda's console name.
        pub name: &'static str,
        /// Uses `Author Power Data matrix` as the place it happens.
        pub at_position: bool,
        /// Uses `Author Power Data text`.
        pub text: bool,
        /// State column in `Author Power State text` (persistent powers).
        pub state: Option<usize>,
        /// What the value means.
        pub value: &'static str,
    }

    const fn p(id: u32, name: &'static str, at_position: bool, text: bool, state: Option<usize>, value: &'static str) -> Power {
        Power { id, name, at_position, text, state, value }
    }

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
        p(13, "shadow", true, false, None, "type (names unknown; try 1-9)"),
        p(14, "present", true, false, None, "any non-zero: a present that opens when a deer comes near"),
        p(15, "lightning", true, false, None, "1 blue, 2 stylized, 3-9 other kinds"),
        p(16, "avatar", false, false, None, "(does nothing in the 3.41 client)"),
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

    /// State column of the twin gods (power 21).
    pub const TWIN_GODS_STATE: usize = 21;

    /// Request value of an idle author: > 0 (an active author) but truncating to 0, which runs nothing.
    /// (The client runs power `trunc(request)`; 0 = nothing.)
    pub const IDLE_REQUEST: f32 = 0.25;

    /// Default persistent state text: an empty field, then the state of powers 0..20 (field i+1 = state i;
    /// joining clients read fields 1..22 into states 0..21). Night (3) defaults to -1.
    pub const DEFAULT_STATE: &str = ",0,0,0,-1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_consistent() {
        assert_eq!(powers::POWERS.len(), 25);
        assert!(powers::POWERS.iter().enumerate().all(|(i, p)| p.id as usize == i + 1));
        assert!(web::LOGIN_SCRIPTS.iter().all(|s| s.ends_with(".php")));
        assert_eq!(session::APP_GUID[0..4], 0x8E494221u32.to_le_bytes());
        assert!(symbol::POSITIONS.iter().all(|p| p.len() == 15));
        // the four position ranges don't overlap, and the first position has no digits (so a leading digit is
        // always the glyph set)
        assert!(!symbol::POSITIONS[0].iter().any(u8::is_ascii_digit));
        let all: Vec<u8> = symbol::POSITIONS.concat();
        let mut dedup = all.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), 60);
        assert_eq!(symbol::PER_GENERATION, 15usize.pow(4));
    }

    #[test]
    fn symbols() {
        use symbol::*;
        for ok in ["AQet", "Ods7", "APet", "1AQet", "2AQet", "3Ods7", "4APe0", "NPft", "FTiy"] {
            assert!(is_valid(ok.as_bytes()), "{ok}");
        }
        for bad in ["", "AQe", "AQetx", "aQet", "PQet", "AAet", "AQtt", "AQee", "AQe8", "OdS7", "5AQet", "0AQet", "12AQet", "AQe ", "AQ\u{e9}t", "1AQe", "AQet\r"] {
            assert!(!is_valid(bad.as_bytes()), "{bad:?}");
        }
        assert_eq!(canonical(b"1AQet").as_deref(), Some("AQet"));
        assert_eq!(canonical(b"AQet").as_deref(), Some("AQet"));
        assert_eq!(canonical(b"3AQet").as_deref(), Some("3AQet"));
        assert_eq!(canonical(b"zzzz"), None);
        assert_eq!(parse(b"4Ods7"), Some((4, *b"Ods7")));
    }

    #[test]
    fn sets() {
        use spells::*;
        // what the game sends and saves, in their shortest spelling
        assert_eq!(check_set("2.,6,19,18").as_deref(), Ok("2,6,19,18"));
        assert_eq!(check_set(login::DEFAULT_SPELLS).as_deref(), Ok("0,0,0,0"));
        assert_eq!(check_set("1.0299999713897705,31,9.6875,4").as_deref(), Ok("1.03,31,9.6875,4"), "a float printed long");
        assert_eq!(check_set("1.030,040,9.06250,30").as_deref(), Ok("1.03,40,9.0625,30"));
        assert_eq!(check_set(" 9 , 9 ,7,0").as_deref(), Ok("9,9,7,0"));
        // the sets in players' SpellData files (as the launcher reads them): all drawable
        for s in ["9,10,20,0", "10,1,14,0", "9,20,20,0", "12,27,9.6875,4", "9,9,17,0", "9,9,7,0", "9,9,14,0", "9,9,2,0", "10,1,9,0", "9,10,9,0", "17,17,9.0625,17", "14,10,2,4", "31,3,9,0", "31,17,2,0", "31,31,41,0", "21,21,31,17", "0,19,40,0", "9,9,30,0", "30,17,7,0", "30,30,40,0", "1.01,1,1,1", "1.02,1,1,1"] {
            assert_eq!(check_set(s).as_deref(), Ok(s));
        }
        // rounded to 4 decimals first, so the stored value is always a drawable one
        assert_eq!(check(Slot::Pelt, "41.00004").as_deref(), Ok("41"));
        assert_eq!(check(Slot::Pelt, "40.99995").as_deref(), Ok("41"));
        assert_eq!(check(Slot::Antlers, "1.02999").as_deref(), Ok("1.03"));
        assert_eq!(check(Slot::Antlers, "1.030000").as_deref(), Ok("1.03"));
        // the edges of each slot
        for (slot, ok, bad) in [
            (Slot::Antlers, &["0", "31", "40", "1.01", "1.02", "1.03", "1.", "1.0"][..], &["32", "39", "41", "1.04", "1.1", "2.01", "0.5", "31.99995", "-1", "1e1", "+1", "", ".5", "1.2.3", "nan", "inf", "0x1", "1,0", "１", "1.0000000000000000001"][..]),
            (Slot::Mask, &["0", "31", "40", "007"], &["32", "41", "1.01", "31.5", "1000", "9999"]),
            (Slot::Pelt, &["0", "41", "40.9999", "9.0625", "9.6875", "0.5"], &["41.5", "42", "99", "41.00005", "-0.5"]),
            (Slot::Shapeshift, &["0", "4", "17", "30"], &["31", "40", "17.5", "4.01"]),
        ] {
            for v in ok {
                assert!(check(slot, v).is_ok(), "{slot:?} {v:?}");
            }
            for v in bad {
                let e = check(slot, v).unwrap_err();
                assert!(e.starts_with(slot.name()) && e.contains(slot.allowed()), "{e}");
            }
        }
        // exactly four values, one set
        for bad in ["", "1,2,3", "1,2,3,4,5", "1,2,3,4;5,6,7,8", "1,2,3,4\n", "1,2,3,4\r\nEvil", "1;2;3;4", &"1".repeat(200)] {
            assert!(check_set(bad).is_err(), "{bad:?}");
        }
        assert!(check_set("1,2,3,99").unwrap_err().contains("shapeshift"));
        assert!(check_set("1,2,3").unwrap_err().contains("antlers,mask,pelt,shapeshift"));
    }
}
