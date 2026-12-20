//! Map-label glyphs: 12 px Bold masks from the Noto fallback, RLE-encoded and deduplicated for the `TMGL`
//! segment (`TMAP_FORMAT.md` §3.4). Shaping itself goes through [`crate::shape::Shaper`].

use crate::fontpack::{self, GlyphMask};
use crate::shape::LabelGlyph;
use crate::tmap::format::GLYPH_MAGIC;
use std::collections::HashMap;

pub const MAX_NAME_GLYPHS: usize = 32;
pub const MAX_GLYPH_DIM: u8 = 32;
pub const MAX_GLYPH_RLE: usize = 256;
pub const MAX_GLYPHS: usize = 65_534;
const HEADER_LEN: usize = 32;
const DIR_ENTRY: usize = 12;

/// One shaped, RLE-encoded 12 px glyph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphData {
    pub mask: GlyphMask,
    pub adv: u8,
    pub rle: Vec<u8>,
}

impl GlyphData {
    /// Converts a shaped label glyph to RLE form, checking the image's glyph limits.
    pub fn from_label(g: LabelGlyph) -> Result<GlyphData, String> {
        let mask = g.mask;
        if mask.w == 0 || mask.h == 0 || mask.w > MAX_GLYPH_DIM || mask.h > MAX_GLYPH_DIM {
            return Err(format!("glyph is {}×{}, must be 1..={MAX_GLYPH_DIM} px", mask.w, mask.h));
        }
        if mask.pixels.len() != mask.w as usize * mask.h as usize {
            return Err(format!("glyph mask has {} pixels, not {}×{}", mask.pixels.len(), mask.w, mask.h));
        }
        if g.adv == 0 || g.adv > MAX_GLYPH_DIM {
            return Err(format!("glyph advance {} is outside 1..={MAX_GLYPH_DIM}", g.adv));
        }
        let rle = fontpack::rle(&mask.pixels, mask.w as usize, mask.h as usize);
        if rle.is_empty() || rle.len() > MAX_GLYPH_RLE {
            return Err(format!("glyph RLE is {} bytes, must be 1..={MAX_GLYPH_RLE}", rle.len()));
        }
        Ok(GlyphData { mask, adv: g.adv, rle })
    }
}

/// One glyph as stored in the segment (its mask for the dedup key, advance and RLE bitmap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphEntry {
    pub mask: GlyphMask,
    pub adv: u8,
    pub rle: Vec<u8>,
}

type Key = (u8, u8, i8, i8, u8, Vec<u8>);

/// Deduplicated glyphs in index order.
#[derive(Clone, Debug, Default)]
pub struct GlyphTable {
    entries: Vec<GlyphEntry>,
    index: HashMap<Key, u16>,
}

impl GlyphTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[GlyphEntry] {
        &self.entries
    }

    /// Adds a glyph, deduplicating by `(w, h, x, y, adv, pixels)`; returns its index.
    pub fn insert(&mut self, g: &GlyphData) -> Result<u16, String> {
        let key: Key = (g.mask.w, g.mask.h, g.mask.x, g.mask.y, g.adv, g.mask.pixels.clone());
        if let Some(&id) = self.index.get(&key) {
            return Ok(id);
        }
        if self.entries.len() >= MAX_GLYPHS {
            return Err(format!("more than {MAX_GLYPHS} glyphs"));
        }
        let id = u16::try_from(self.entries.len()).map_err(|_| "glyph index out of range".to_string())?;
        self.entries.push(GlyphEntry { mask: g.mask.clone(), adv: g.adv, rle: g.rle.clone() });
        self.index.insert(key, id);
        Ok(id)
    }

    /// The encoded `TMGL` segment; empty when there are no glyphs.
    pub fn encode(&self) -> Result<EncodedGlyphs, String> {
        if self.entries.is_empty() {
            return Ok(EncodedGlyphs { bytes: Vec::new(), count: 0, ascent: 0, descent: 0 });
        }
        let count = self.entries.len();
        let mut ascent = 0i32;
        let mut descent = 0i32;
        let mut data = Vec::new();
        let mut offsets = Vec::with_capacity(count);
        for (i, e) in self.entries.iter().enumerate() {
            if e.mask.w == 0
                || e.mask.h == 0
                || e.mask.w > MAX_GLYPH_DIM
                || e.mask.h > MAX_GLYPH_DIM
                || e.adv == 0
                || e.adv > MAX_GLYPH_DIM
                || e.rle.is_empty()
                || e.rle.len() > MAX_GLYPH_RLE
            {
                return Err(format!("glyph {i} is outside the image's limits"));
            }
            ascent = ascent.max(-(e.mask.y as i32));
            descent = descent.max(e.mask.h as i32 + e.mask.y as i32);
            offsets.push(data.len() as u32);
            data.extend_from_slice(&e.rle);
        }
        let data_off = (HEADER_LEN + DIR_ENTRY * count + 3) & !3;
        let total = data_off + data.len();
        let mut bytes = vec![0u8; total];
        bytes[0..4].copy_from_slice(&GLYPH_MAGIC);
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[6..8].copy_from_slice(&(ascent.max(0) as u16).to_le_bytes());
        bytes[8..10].copy_from_slice(&(descent.max(0) as u16).to_le_bytes());
        bytes[12..16].copy_from_slice(&(count as u32).to_le_bytes());
        bytes[16..20].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        bytes[20..24].copy_from_slice(&(data_off as u32).to_le_bytes());
        bytes[24..28].copy_from_slice(&(data.len() as u32).to_le_bytes());
        for (i, (e, rel)) in self.entries.iter().zip(offsets).enumerate() {
            let d = &mut bytes[HEADER_LEN + i * DIR_ENTRY..HEADER_LEN + (i + 1) * DIR_ENTRY];
            d[0] = e.mask.w;
            d[1] = e.mask.h;
            d[2] = e.mask.x as u8;
            d[3] = e.mask.y as u8;
            d[4] = e.adv;
            d[6..8].copy_from_slice(&(e.rle.len() as u16).to_le_bytes());
            d[8..12].copy_from_slice(&((data_off as u32) + rel).to_le_bytes());
        }
        bytes[data_off..].copy_from_slice(&data);
        Ok(EncodedGlyphs { bytes, count: count as u32, ascent: ascent.max(0) as u16, descent: descent.max(0) as u16 })
    }
}

/// The encoded glyph segment and its header metrics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedGlyphs {
    pub bytes: Vec<u8>,
    pub count: u32,
    pub ascent: u16,
    pub descent: u16,
}

/// Encodes glyphs, deduplicating them; used by tests and callers that already have masks.
pub fn encode_table(glyphs: &[GlyphData]) -> Result<(EncodedGlyphs, Vec<u16>), String> {
    let mut table = GlyphTable::new();
    let mut ids = Vec::with_capacity(glyphs.len());
    for g in glyphs {
        ids.push(table.insert(g)?);
    }
    Ok((table.encode()?, ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware::crc32;

    fn data(pixels: &[u8], w: u8, h: u8, adv: u8) -> GlyphData {
        GlyphData {
            mask: GlyphMask { w, h, x: 0, y: -2, pixels: pixels.to_vec() },
            adv,
            rle: fontpack::rle(pixels, w as usize, h as usize),
        }
    }

    #[test]
    fn glyph_table_deduplicates_and_encodes_the_header() {
        let a = data(&[15, 0], 2, 1, 2);
        let b = data(&[15, 0], 2, 1, 2);
        let c = data(&[0, 15], 2, 1, 2);
        let mut t = GlyphTable::new();
        assert_eq!(t.insert(&a).unwrap(), 0);
        assert_eq!(t.insert(&b).unwrap(), 0, "same pixels and metrics dedup");
        assert_eq!(t.insert(&c).unwrap(), 1);
        assert_eq!(t.len(), 2);
        let enc = t.encode().unwrap();
        assert_eq!(enc.count, 2);
        assert_eq!(&enc.bytes[..4], b"TMGL");
        assert_eq!(u16::from_le_bytes([enc.bytes[4], enc.bytes[5]]), 1);
        assert_eq!(u16::from_le_bytes([enc.bytes[6], enc.bytes[7]]), 2);
        assert_eq!(u16::from_le_bytes([enc.bytes[8], enc.bytes[9]]), 0);
        assert_eq!(u32::from_le_bytes(enc.bytes[12..16].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(enc.bytes[16..20].try_into().unwrap()), 32);
        let data_off = u32::from_le_bytes(enc.bytes[20..24].try_into().unwrap()) as usize;
        assert_eq!(data_off, 32 + 24);
        let data_len = u32::from_le_bytes(enc.bytes[24..28].try_into().unwrap()) as usize;
        assert_eq!(enc.bytes.len(), data_off + data_len);
        let d0 = &enc.bytes[32..44];
        assert_eq!((d0[0], d0[1], d0[4], d0[5]), (2, 1, 2, 0));
        let rle_len = u16::from_le_bytes([d0[6], d0[7]]) as usize;
        assert_eq!(u32::from_le_bytes(d0[8..12].try_into().unwrap()) as usize, data_off);
        assert_eq!(rle_len, a.rle.len());
        let d1 = &enc.bytes[44..56];
        assert_eq!(u32::from_le_bytes(d1[8..12].try_into().unwrap()) as usize, data_off + rle_len);
    }

    #[test]
    fn an_empty_table_encodes_to_no_segment() {
        let e = GlyphTable::new().encode().unwrap();
        assert!(e.bytes.is_empty());
        assert_eq!((e.count, e.ascent, e.descent), (0, 0, 0));
    }

    #[test]
    fn bad_glyph_metrics_are_refused() {
        let bad = GlyphData { mask: GlyphMask { w: 33, h: 1, x: 0, y: 0, pixels: vec![0; 33] }, adv: 2, rle: vec![0] };
        let mut t = GlyphTable::new();
        assert!(t.insert(&bad).is_ok());
        assert!(t.encode().is_err());
        let bad = LabelGlyph { mask: GlyphMask { w: 1, h: 1, x: 0, y: 0, pixels: vec![0] }, adv: 0 };
        assert!(GlyphData::from_label(bad).is_err());
        // The segment CRC is computed by the image writer; here just check fontpack's RLE agrees with a mask.
        let a = data(&[15, 15, 0, 0], 4, 1, 4);
        assert_eq!(a.rle, fontpack::rle(&a.mask.pixels, 4, 1));
        assert_ne!(crc32(&a.rle), u32::MAX);
    }
}
