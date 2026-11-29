use std::fmt;

/// A Windows GUID in its in-memory (wire) byte order: Data1/2/3 little-endian, Data4 as bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    pub const ZERO: Guid = Guid([0; 16]);

    /// Parse "XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX" (braces optional).
    pub fn parse(s: &str) -> Option<Guid> {
        let s = s.trim().trim_start_matches('{').trim_end_matches('}');
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 5 || [8, 4, 4, 4, 12] != [parts[0].len(), parts[1].len(), parts[2].len(), parts[3].len(), parts[4].len()] {
            return None;
        }
        let d1 = u32::from_str_radix(parts[0], 16).ok()?;
        let d2 = u16::from_str_radix(parts[1], 16).ok()?;
        let d3 = u16::from_str_radix(parts[2], 16).ok()?;
        let tail = crate::wire::unhex(&format!("{}{}", parts[3], parts[4]))?;
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&d1.to_le_bytes());
        b[4..6].copy_from_slice(&d2.to_le_bytes());
        b[6..8].copy_from_slice(&d3.to_le_bytes());
        b[8..16].copy_from_slice(&tail);
        Some(Guid(b))
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            u16::from_le_bytes([b[4], b[5]]),
            u16::from_le_bytes([b[6], b[7]]),
            b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
        )
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{self}}}")
    }
}

/// The Endless Forest application GUID (DirectPlay `guidApplication`), from `engine/network/Common/Session ID.cgr`
/// and seen in every enum query.
pub const TEF_APP_GUID: Guid = Guid([0x21, 0x42, 0x49, 0x8e, 0x59, 0xd9, 0x2f, 0x4b, 0xbe, 0xdd, 0x88, 0x12, 0xf8, 0xd0, 0xb0, 0x5e]);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_parse() {
        assert_eq!(TEF_APP_GUID.to_string(), "8E494221-D959-4B2F-BEDD-8812F8D0B05E");
        assert_eq!(Guid::parse("{8E494221-D959-4B2F-BEDD-8812F8D0B05E}"), Some(TEF_APP_GUID));
        assert_eq!(Guid::parse("nope"), None);
    }
}
