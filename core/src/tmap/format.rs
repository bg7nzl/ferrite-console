//! TMAP's constants, little-endian helpers, header and tile directory entry (`TMAP_FORMAT.md` §2).
//! The radio's reader is `ferrite_core::tmap::image`; this is the writer's matching codec.

use crate::firmware::crc32;

pub const MAGIC: [u8; 4] = *b"TMAP";
pub const GLYPH_MAGIC: [u8; 4] = *b"TMGL";
/// The format version the packer writes.
pub const VERSION: u16 = 2;
/// The oldest format version the packer and checker still read.
pub const VERSION_MIN: u16 = 1;
pub const HEADER_LEN: u32 = 64;
pub const DIR_OFF: u32 = 4096;
pub const TILE_LEN: u32 = 128;
pub const MAX_TILES: u16 = 64;
/// The whole `MAP` region: 904 KiB.
pub const IMAGE_MAX: u32 = 925_696;
/// Segments per tile: the five layers, the anchor table and the text table.
pub const SEGMENTS: usize = 7;
pub const ROADS: usize = 0;
pub const HYDA: usize = 1;
pub const RESA: usize = 2;
pub const RAIL: usize = 3;
pub const POI: usize = 4;
pub const ANCHORS: usize = 5;
pub const TEXT: usize = 6;
/// Bytes of one anchor record.
pub const ANCHOR_LEN: u32 = 12;

pub const fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub const fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// One segment in a tile directory entry or the header's glyph segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub off: u32,
    pub len: u32,
    pub crc: u32,
}

impl Seg {
    pub const NONE: Seg = Seg { off: 0, len: 0, crc: 0 };
}

/// The 64-byte header at offset 0 (`TMAP_FORMAT.md` §2.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub version: u16,
    pub total_len: u32,
    pub generation: u32,
    pub ntiles: u16,
    pub flags: u16,
    pub dir_crc32: u32,
    pub glyph: Seg,
    pub glyph_count: u32,
    /// Each POI class's text mode in canonical order: 0 pinyin, 1 UTF-8.
    pub class_mode: [u8; 10],
}

impl Header {
    /// Decodes and checks the 64 header bytes: magic, version, `VALID`, the header CRC and the sizes.
    pub fn decode(b: &[u8]) -> Result<Header, String> {
        if b.len() < HEADER_LEN as usize {
            return Err("header: shorter than 64 bytes".into());
        }
        if b[..4] != MAGIC {
            return Err("header: no TMAP magic".into());
        }
        let version = le16(b, 4);
        if !(VERSION_MIN..=VERSION).contains(&version) {
            return Err(format!("header: version {version} is not {VERSION_MIN}..={VERSION}"));
        }
        if le16(b, 6) != HEADER_LEN as u16 {
            return Err(format!("header: header_len {} is not 64", le16(b, 6)));
        }
        let flags = le16(b, 18);
        if flags != 1 {
            return Err(format!("header: flags {flags:#x} are not VALID alone"));
        }
        if crc32(&b[..60]) != le32(b, 60) {
            return Err("header: CRC mismatch".into());
        }
        let total_len = le32(b, 8);
        let ntiles = le16(b, 16);
        let dir_off = le32(b, 20);
        let dir_len = le32(b, 24);
        let glyph = Seg { off: le32(b, 32), len: le32(b, 36), crc: le32(b, 40) };
        let glyph_count = le32(b, 44);
        if ntiles > MAX_TILES {
            return Err(format!("header: {ntiles} tiles, at most {MAX_TILES}"));
        }
        if !total_len.is_multiple_of(4) || total_len > IMAGE_MAX || total_len < DIR_OFF + ntiles as u32 * TILE_LEN {
            return Err(format!("header: total_len {total_len} is out of range"));
        }
        if dir_off != DIR_OFF || dir_len != ntiles as u32 * TILE_LEN {
            return Err(format!("header: directory at {dir_off} len {dir_len} does not match {ntiles} tiles"));
        }
        if glyph.len == 0 {
            if glyph.off != total_len || glyph.crc != 0 || glyph_count != 0 {
                return Err(format!(
                    "header: empty glyph segment must sit at total_len with no CRC or glyphs (off {}, crc {}, count {glyph_count})",
                    glyph.off, glyph.crc
                ));
            }
        } else if !glyph.off.is_multiple_of(4)
            || glyph.off.checked_add(glyph.len).is_none_or(|end| end > total_len)
            || glyph_count == 0
            || glyph_count >= 0xFFFF
        {
            return Err(format!(
                "header: glyph segment off {} len {} count {glyph_count} is invalid",
                glyph.off, glyph.len
            ));
        }
        let mut class_mode = [0u8; 10];
        for (i, m) in class_mode.iter_mut().enumerate() {
            *m = b[48 + i];
            if *m > 1 {
                return Err(format!("header: class_mode[{i}] is {m}"));
            }
        }
        if le16(b, 58) != 0 {
            return Err("header: reserved field is not zero".into());
        }
        Ok(Header {
            version,
            total_len,
            generation: le32(b, 12),
            ntiles,
            flags,
            dir_crc32: le32(b, 28),
            glyph,
            glyph_count,
            class_mode,
        })
    }

    /// Reader-style alias for [`Header::decode`].
    pub fn parse(b: &[u8]) -> Result<Header, String> {
        Self::decode(b)
    }

    /// Encodes the header with `VALID` set and its CRC at bytes 60..64.
    pub fn encode(&self) -> [u8; HEADER_LEN as usize] {
        let mut b = [0u8; HEADER_LEN as usize];
        b[..4].copy_from_slice(&MAGIC);
        b[4..6].copy_from_slice(&self.version.to_le_bytes());
        b[6..8].copy_from_slice(&(HEADER_LEN as u16).to_le_bytes());
        b[8..12].copy_from_slice(&self.total_len.to_le_bytes());
        b[12..16].copy_from_slice(&self.generation.to_le_bytes());
        b[16..18].copy_from_slice(&self.ntiles.to_le_bytes());
        b[18..20].copy_from_slice(&(self.flags | 1).to_le_bytes());
        b[20..24].copy_from_slice(&DIR_OFF.to_le_bytes());
        b[24..28].copy_from_slice(&(self.ntiles as u32 * TILE_LEN).to_le_bytes());
        b[28..32].copy_from_slice(&self.dir_crc32.to_le_bytes());
        b[32..36].copy_from_slice(&self.glyph.off.to_le_bytes());
        b[36..40].copy_from_slice(&self.glyph.len.to_le_bytes());
        b[40..44].copy_from_slice(&self.glyph.crc.to_le_bytes());
        b[44..48].copy_from_slice(&self.glyph_count.to_le_bytes());
        b[48..58].copy_from_slice(&self.class_mode);
        let crc = crc32(&b[..60]);
        b[60..64].copy_from_slice(&crc.to_le_bytes());
        b
    }
}

/// One 128-byte tile directory entry (`TMAP_FORMAT.md` §2.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub id: [u8; 12],
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub seg: [Seg; SEGMENTS],
    pub n_anchors: u16,
    pub n_names: u16,
}

impl Tile {
    /// Decodes a 128-byte entry and checks the structural fields the radio relies on.
    pub fn decode(b: &[u8]) -> Result<Tile, String> {
        if b.len() < TILE_LEN as usize {
            return Err("tile entry: shorter than 128 bytes".into());
        }
        let mut id = [0u8; 12];
        id.copy_from_slice(&b[..12]);
        if let Some(nul) = id.iter().position(|&c| c == 0) {
            if id[nul..].iter().any(|&c| c != 0) {
                return Err("tile entry: id is not NUL-padded".into());
            }
            if !id[..nul].is_ascii() {
                return Err("tile entry: id is not ASCII".into());
            }
            if id[..nul].iter().any(|&c| c < 0x20 || c == 0x7F) {
                return Err("tile entry: id has a control byte".into());
            }
        } else if !id.is_ascii() || id.iter().any(|&c| c < 0x20 || c == 0x7F) {
            return Err("tile entry: id is not printable ASCII".into());
        }
        if le32(b, 28) != 0 || le32(b, 120) != 0 || le32(b, 124) != 0 {
            return Err("tile entry: reserved field is not zero".into());
        }
        let x0 = le32(b, 12) as i32;
        let y0 = le32(b, 16) as i32;
        let x1 = le32(b, 20) as i32;
        let y1 = le32(b, 24) as i32;
        if x0 > x1 || y0 > y1 || (x1 as i64 - x0 as i64) > 0xFFFF || (y1 as i64 - y0 as i64) > 0xFFFF {
            return Err(format!("tile entry: bbox ({x0},{y0})..({x1},{y1}) is invalid"));
        }
        let seg = std::array::from_fn(|i| Seg {
            off: le32(b, 32 + i * 12),
            len: le32(b, 36 + i * 12),
            crc: le32(b, 40 + i * 12),
        });
        Ok(Tile { id, x0, y0, x1, y1, seg, n_anchors: le16(b, 116), n_names: le16(b, 118) })
    }

    /// Reader-style alias for [`Tile::decode`].
    pub fn parse(b: &[u8]) -> Result<Tile, String> {
        Self::decode(b)
    }

    /// Encodes the entry with zeroed reserved bytes.
    pub fn encode(&self) -> [u8; TILE_LEN as usize] {
        let mut b = [0u8; TILE_LEN as usize];
        b[..12].copy_from_slice(&self.id);
        b[12..16].copy_from_slice(&self.x0.to_le_bytes());
        b[16..20].copy_from_slice(&self.y0.to_le_bytes());
        b[20..24].copy_from_slice(&self.x1.to_le_bytes());
        b[24..28].copy_from_slice(&self.y1.to_le_bytes());
        for (i, s) in self.seg.iter().enumerate() {
            b[32 + i * 12..36 + i * 12].copy_from_slice(&s.off.to_le_bytes());
            b[36 + i * 12..40 + i * 12].copy_from_slice(&s.len.to_le_bytes());
            b[40 + i * 12..44 + i * 12].copy_from_slice(&s.crc.to_le_bytes());
        }
        b[116..118].copy_from_slice(&self.n_anchors.to_le_bytes());
        b[118..120].copy_from_slice(&self.n_names.to_le_bytes());
        b
    }

    pub fn id_str(&self) -> String {
        let end = self.id.iter().position(|&c| c == 0).unwrap_or(self.id.len());
        String::from_utf8_lossy(&self.id[..end]).into_owned()
    }
}

/// Rounds `n` up to a 4-byte boundary.
pub const fn align4(n: u32) -> u32 {
    (n + 3) & !3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            version: VERSION,
            total_len: 4096,
            generation: 3,
            ntiles: 0,
            flags: 1,
            dir_crc32: 0,
            glyph: Seg { off: 4096, len: 0, crc: 0 },
            glyph_count: 0,
            class_mode: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        }
    }

    #[test]
    fn header_round_trips_and_checks_its_crc() {
        let h = header();
        let bytes = h.encode();
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[..4], b"TMAP");
        assert_eq!(Header::decode(&bytes).unwrap(), h);
        assert_eq!(crust(&bytes), crc32(&bytes[..60]));

        let mut bad = bytes;
        bad[12] ^= 1;
        assert!(Header::decode(&bad).unwrap_err().contains("CRC"));
        let mut bad = bytes;
        bad[18] = 0;
        assert!(Header::decode(&bad).unwrap_err().contains("flags"));
        let mut h1 = header();
        h1.version = 1;
        let b1 = h1.encode();
        assert_eq!(&b1[4..6], &1u16.to_le_bytes());
        assert_eq!(Header::decode(&b1).unwrap(), h1);
        let mut bad = bytes;
        bad[4] = 3;
        assert!(Header::decode(&bad).unwrap_err().contains("version"));
        let mut bad = bytes;
        bad[4] = 0;
        assert!(Header::decode(&bad).unwrap_err().contains("version"));
        let mut bad = bytes;
        bad[48] = 2;
        let mut hb = bad;
        let crc = crc32(&hb[..60]);
        hb[60..64].copy_from_slice(&crc.to_le_bytes());
        assert!(Header::decode(&hb).unwrap_err().contains("class_mode"));
    }

    fn crust(b: &[u8]) -> u32 {
        le32(b, 60)
    }

    #[test]
    fn an_empty_glyph_segment_must_sit_at_total_len() {
        let mut h = header();
        h.glyph.off = 4092;
        assert!(Header::decode(&h.encode()).unwrap_err().contains("empty glyph"));
        h.glyph.off = 4096;
        assert!(Header::decode(&h.encode()).is_ok());
    }

    #[test]
    fn tile_round_trips_with_all_seven_segments() {
        let mut t = Tile {
            id: [0; 12],
            x0: -10,
            y0: 20,
            x1: 65525,
            y1: 65555,
            seg: std::array::from_fn(|i| Seg { off: 4096 + i as u32 * 16, len: i as u32, crc: i as u32 * 3 }),
            n_anchors: 2,
            n_names: 5,
        };
        t.id[..4].copy_from_slice(b"tile");
        let bytes = t.encode();
        assert_eq!(bytes.len(), 128);
        assert_eq!(Tile::decode(&bytes).unwrap(), t);

        let mut bad = bytes;
        bad[20..24].copy_from_slice(&(-11i32).to_le_bytes());
        assert!(Tile::decode(&bad).unwrap_err().contains("bbox"));
        let mut bad = bytes;
        bad[12..16].copy_from_slice(&100_000i32.to_le_bytes());
        assert!(Tile::decode(&bad).unwrap_err().contains("bbox"));
        let mut bad = bytes;
        bad[5] = 0;
        bad[6] = b'x';
        assert!(Tile::decode(&bad).unwrap_err().contains("NUL"));
        let mut bad = bytes;
        bad[28] = 1;
        assert!(Tile::decode(&bad).unwrap_err().contains("reserved"));
    }

    #[test]
    fn align4_rounds_up() {
        assert_eq!(align4(0), 0);
        assert_eq!(align4(1), 4);
        assert_eq!(align4(4), 4);
        assert_eq!(align4(5), 8);
    }
}
