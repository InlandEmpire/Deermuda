//! Reads the one thing Deermuda needs from the user's own installed copy of the game: the network variable table
//! (`engine/network/Common/networkValues.cgr`, a Quest3D `.cgr` file), so the server knows which GUID belongs to
//! which player slot and may check client writes. It is read at runtime, for interoperability only; nothing from the
//! game is copied into this repository, and this crate can only read files, not write them.
//!
//! File = `__3_NEWP` + header chunks (`tag len value`: NFCT, NPDS, NPMS, NPNE, NPE3...) + body. With `NPE3` set, the
//! body bytes are substituted through a 256-entry permutation: a Fisher-Yates shuffle driven by the MSVC CRT
//! `rand()` seeded with the body length. The plain body (and plain files, which start with `QVRS`) is a stream of
//! 4-character tags, most followed by a u32 length and the value, some (A3DG, CHAL, ...) bare markers.

#![forbid(unsafe_code)]

use std::path::Path;
use deermuda_proto::Guid;

#[derive(Debug)]
pub enum CgrError {
    Io(std::io::Error),
    Format(&'static str),
}

impl std::fmt::Display for CgrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CgrError::Io(e) => write!(f, "{e}"),
            CgrError::Format(s) => write!(f, "bad .cgr: {s}"),
        }
    }
}

impl std::error::Error for CgrError {}

/// MSVC CRT `rand()`.
struct MsRand(u32);
impl MsRand {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
        (self.0 >> 16) & 0x7fff
    }
}

/// The substitution table for a body of `len` bytes (`stored = table[plain]`).
fn permutation(len: u32) -> [u8; 256] {
    let mut r = MsRand(len);
    let mut a: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut b = [0u8; 256];
    for i in 0..256usize {
        let top = 255 - i;
        if i <= 0xFD {
            let x = (r.next() % top as u32) as usize;
            b[i] = a[x];
            a[x] = a[top];
        } else {
            b[i] = a[top];
        }
    }
    b
}

fn invert(t: &[u8; 256]) -> [u8; 256] {
    let mut inv = [0u8; 256];
    for (i, &v) in t.iter().enumerate() {
        inv[v as usize] = i as u8;
    }
    inv
}

/// Return the plain chunk stream of a .cgr file.
pub fn decrypt(file: &[u8]) -> Result<Vec<u8>, CgrError> {
    if file.starts_with(b"QVRS") {
        return Ok(file.to_vec());
    }
    if !file.starts_with(b"__3_NEWP") {
        return Err(CgrError::Format("unknown magic"));
    }
    let mut o = 8usize;
    let scrambled;
    loop {
        let hdr = file.get(o..o + 8).ok_or(CgrError::Format("truncated header"))?;
        let tag = &hdr[..4];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        let val = file.get(o + 8..o + 8 + len).ok_or(CgrError::Format("truncated header value"))?;
        o += 8 + len;
        match tag {
            b"NPE3" => {
                scrambled = val.first().copied().unwrap_or(0) != 0;
                break;
            }
            b"NPE2" | b"NPEN" | b"NPCD" => return Err(CgrError::Format("unsupported encryption variant")),
            _ => {}
        }
    }
    let body = &file[o..];
    if !scrambled {
        return Ok(body.to_vec());
    }
    let inv = invert(&permutation(body.len() as u32));
    Ok(body.iter().map(|&b| inv[b as usize]).collect())
}

/// Store a body the way the engine does (only to build test inputs; not part of the API).
#[cfg(test)]
fn encrypt_body(body: &[u8]) -> Vec<u8> {
    let t = permutation(body.len() as u32);
    let mut out = b"__3_NEWP".to_vec();
    for (tag, val) in [(&b"NFCT"[..], 0u32.to_le_bytes().to_vec()), (b"NPDS", (body.len() as u32).to_le_bytes().to_vec()), (b"NPMS", vec![0; 4]), (b"NPNE", vec![1]), (b"NPE3", vec![1])] {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(val.len() as u32).to_le_bytes());
        out.extend_from_slice(&val);
    }
    out.extend(body.iter().map(|&b| t[b as usize]));
    out
}

fn is_tag(b: &[u8]) -> bool {
    b.len() == 4 && b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

/// One chunk: `value` is None for bare markers.
#[derive(Debug, Clone, Copy)]
pub struct Chunk<'a> {
    pub tag: [u8; 4],
    pub offset: usize,
    pub value: Option<&'a [u8]>,
}

impl Chunk<'_> {
    pub fn is(&self, t: &[u8; 4]) -> bool {
        &self.tag == t
    }
    pub fn u32(&self) -> Option<u32> {
        self.value.filter(|v| v.len() == 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
    }
    pub fn text(&self) -> Option<String> {
        self.value.map(|v| String::from_utf8_lossy(v.split(|&c| c == 0).next().unwrap_or(&[])).into_owned())
    }
    pub fn guid(&self) -> Option<Guid> {
        self.value.filter(|v| v.len() == 16).map(|v| {
            let mut g = [0u8; 16];
            g.copy_from_slice(v);
            Guid(g)
        })
    }
}

/// Walk the chunk stream. A tag is treated as a length chunk when its length fits and is followed by another tag
/// (or the end); otherwise it is a bare marker. Never panics.
pub fn chunks(body: &[u8]) -> Vec<Chunk<'_>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let n = body.len();
    while i + 4 <= n {
        let tag = &body[i..i + 4];
        if !is_tag(tag) {
            i += 1;
            continue;
        }
        let t = [tag[0], tag[1], tag[2], tag[3]];
        if i + 8 <= n {
            let len = u32::from_le_bytes([body[i + 4], body[i + 5], body[i + 6], body[i + 7]]) as usize;
            if let Some(j) = (i + 8).checked_add(len) {
                if len < n && j <= n && (j == n || (j + 4 <= n && is_tag(&body[j..j + 4]))) {
                    out.push(Chunk { tag: t, offset: i, value: Some(&body[i + 8..j]) });
                    i = j;
                    continue;
                }
            }
        }
        out.push(Chunk { tag: t, offset: i, value: None });
        i += 4;
    }
    out
}

/// A network channel stored in an Array Table cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetVar {
    pub table: String,
    pub column: String,
    /// Table row (position of the cell in its column) = player slot for the PlayerData table.
    pub row: u32,
    /// NDPN: the cell's default controlling player number (not the row: 0 for every server-owned cell).
    pub owner: u32,
    pub guid: Guid,
    /// Network group name (NDNA), e.g. "Default" or "LoginDetails".
    pub group: String,
    /// Channel kind from its name: "Network Text", "Network Value", "Network Matrix" (also spelled
    /// "NetworkMatrix"), "Network Trigger", "Network Buffer".
    pub kind: String,
}

/// All Array Table network variables in a decrypted chunk stream.
pub fn network_vars(body: &[u8]) -> Vec<NetVar> {
    let mut out = Vec::new();
    let (mut table, mut column) = (None::<String>, None::<String>);
    let mut guid: Option<Guid> = None;
    let mut owner: Option<u32> = None;
    let mut kind = String::new();
    let mut next_row = 0u32;
    let mut rows_in_column = u32::MAX;
    for c in chunks(body) {
        match &c.tag {
            b"ATTN" => {
                table = c.text();
                column = None;
            }
            b"ATCN" => {
                column = c.text();
                next_row = 0;
                rows_in_column = u32::MAX;
            }
            b"ATRC" => rows_in_column = c.u32().unwrap_or(u32::MAX),
            b"CINA" => {
                table = None;
                column = None;
            }
            b"NDIG" => {
                guid = c.guid();
                owner = None;
            }
            b"NDPN" => owner = c.u32(),
            b"CHNA" => kind = c.text().unwrap_or_default(),
            b"NDNA" => {
                if let (Some(t), Some(col), Some(g), true) = (&table, &column, guid, next_row < rows_in_column) {
                    out.push(NetVar { table: t.clone(), column: col.clone(), row: next_row, owner: owner.unwrap_or(0), guid: g, group: c.text().unwrap_or_default(), kind: kind.clone() });
                    next_row += 1;
                }
                guid = None;
            }
            _ => {}
        }
    }
    out
}

/// Read the network variable table from a game install.
pub fn load_network_vars(game_dir: &Path) -> Result<Vec<NetVar>, CgrError> {
    let p = deermuda_interop::install::NETWORK_VALUES.iter().fold(game_dir.to_path_buf(), |p, part| p.join(part));
    let data = std::fs::read(&p).map_err(CgrError::Io)?;
    Ok(network_vars(&decrypt(&data)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(tag: &[u8; 4], v: &[u8]) -> Vec<u8> {
        let mut o = tag.to_vec();
        o.extend_from_slice(&(v.len() as u32).to_le_bytes());
        o.extend_from_slice(v);
        o
    }

    #[test]
    fn known_plaintext() {
        // a known 443-byte file: 0x00 is stored as 0xD2, "S" as 0x1F, "e" as 0x2B.
        let t = permutation(443);
        assert_eq!((t[0x00], t[b'S' as usize], t[b'e' as usize], t[b's' as usize]), (0xD2, 0x1F, 0x2B, 0x8E));
    }

    #[test]
    fn roundtrip_and_table() {
        let mut body = b"QVRS".to_vec();
        body.extend_from_slice(&63u32.to_le_bytes());
        body.extend_from_slice(b"A3DG");
        body.extend(chunk(b"ATTN", b"PlayerData\0"));
        body.extend(chunk(b"ATCN", b"symbol text\0"));
        for r in 0..3u32 {
            body.extend(chunk(b"CHNA", b"Network Text\0"));
            body.extend(chunk(b"NDIG", &[r as u8 + 1; 16]));
            body.extend(chunk(b"NDPN", &r.to_le_bytes()));
            body.extend(chunk(b"NDSG", b""));
            body.extend(chunk(b"NDNA", b"Default\0"));
        }
        body.extend(chunk(b"CINA", b"networkValues\0"));
        let file = encrypt_body(&body);
        assert_eq!(decrypt(&file).unwrap(), body);
        let v = network_vars(&body);
        assert_eq!(v.len(), 3);
        assert_eq!(v[2], NetVar { table: "PlayerData".into(), column: "symbol text".into(), row: 2, owner: 2, guid: Guid([3; 16]), group: "Default".into(), kind: "Network Text".into() });
    }

    #[test]
    fn garbage_is_total() {
        let mut x = 7u32;
        for n in 0..2000 {
            let b: Vec<u8> = (0..n % 97)
                .map(|_| {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (x >> 16) as u8
                })
                .collect();
            let _ = decrypt(&b);
            let _ = network_vars(&b);
            let mut f = b"__3_NEWP".to_vec();
            f.extend_from_slice(&b);
            let _ = decrypt(&f);
        }
    }

    /// Against the installed game, when present (not in CI).
    #[test]
    fn installed_game_if_present() {
        let dir = Path::new(deermuda_interop::install::DEFAULT_DIR);
        let Ok(v) = load_network_vars(dir) else { return };
        let count = |col: &str| v.iter().filter(|x| x.table == "PlayerData" && x.column == col).count();
        assert!(count("symbol text") >= 100, "{}", count("symbol text"));
        assert!(count("password text") >= 100);
        assert!(v.iter().any(|x| x.column == "password text" && x.group == "LoginDetails"));
    }
}
