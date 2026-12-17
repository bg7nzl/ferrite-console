//! The user glyph pack (`CHANNEL_UTF8.md` section 8): the `FFP1` header, the 32-byte directory and the
//! 4-bit run-length encoded bitmaps.
//!
//! The Console shapes and rasterises the name; this module only packs the resulting masks. The radio reads the
//! directory by glyph id and draws the three sizes (26/22/12 px) from the data area.

use crate::firmware::crc32;

/// The Fonts region the radio reserves for the pack (layout 3: `0x280000`–`0x2C0000`).
pub const FONT_PACK_MAX: usize = 0x4_0000;
/// The radio's per-glyph limits (`ferrite_core::name`: GLYPH_W_MAX/H_MAX/BITS_MAX).
pub const MASK_W_MAX: u8 = 48;
pub const MASK_H_MAX: u8 = 48;
pub const MASK_BITS_MAX: usize = 1024;
/// Header length.
pub const HEADER: usize = 32;
/// One directory entry: glyph id, bearings and size, and the three bitmap offsets.
pub const DIR_ENTRY: usize = 32;

/// A 4-bit mask, row-major, values 0–15. `x` and `y` are the left and top bearings in pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphMask {
    pub w: u8,
    pub h: u8,
    pub x: i8,
    pub y: i8,
    pub pixels: Vec<u8>,
}

/// One glyph in the pack: its id and the masks for 26, 22 and 12 px. A size left out is stored as a zero-size
/// entry (the radio draws `?` at that size).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedGlyph {
    pub id: u16,
    pub s26: Option<GlyphMask>,
    pub s22: Option<GlyphMask>,
    pub s12: Option<GlyphMask>,
}

/// Encode 4-bit rows exactly as the radio's `font4::rle_row` decodes them: bytes `00nnnnnn`/`01nnnnnn` are
/// 1–64 pixels of 0/15; `1nnnnnnn` is 1–128 literal pixels, two per byte, high nibble first. The shortest of a
/// few run thresholds wins, as `ferrite/tools/mkassets.py`.
pub fn rle(pixels: &[u8], w: usize, h: usize) -> Vec<u8> {
    fn flush(lit: &mut Vec<u8>, out: &mut Vec<u8>) {
        let mut i = 0;
        while i < lit.len() {
            let n = (lit.len() - i).min(128);
            out.push(0x80 | (n - 1) as u8);
            let mut j = 0;
            while j < n {
                let hi = lit[i + j];
                let lo = if j + 1 < n { lit[i + j + 1] } else { 0 };
                out.push((hi << 4) | lo);
                j += 2;
            }
            i += n;
        }
        lit.clear();
    }

    fn encode(pixels: &[u8], w: usize, h: usize, zmin: usize, fmin: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..h {
            let row = &pixels[y * w..(y + 1) * w];
            let mut lit = Vec::new();
            let mut i = 0;
            while i < w {
                let v = row[i];
                let mut j = i + 1;
                while j < w && row[j] == v {
                    j += 1;
                }
                if (v == 0 && j - i >= zmin) || (v == 15 && j - i >= fmin) {
                    flush(&mut lit, &mut out);
                    let mut run = j - i;
                    while run > 0 {
                        let n = run.min(64);
                        out.push((if v == 15 { 0x40 } else { 0 }) | (n - 1) as u8);
                        run -= n;
                    }
                    i = j;
                } else {
                    lit.push(v);
                    i += 1;
                }
            }
            flush(&mut lit, &mut out);
        }
        out
    }

    (1..=5)
        .flat_map(|z| (1..=7).map(move |f| (z, f)))
        .map(|(z, f)| encode(pixels, w, h, z, f))
        .min_by_key(Vec::len)
        .unwrap_or_default()
}

fn put_mask(d: &mut [u8], wh: usize, off_at: usize, m: Option<&GlyphMask>, data: &mut Vec<u8>, id: u16) -> Result<(), String> {
    let Some(m) = m else {
        return Ok(());
    };
    let w = m.w as usize;
    let h = m.h as usize;
    if w == 0 || h == 0 {
        return Err(format!("font pack: glyph {id} has an empty mask"));
    }
    if m.w > MASK_W_MAX || m.h > MASK_H_MAX {
        return Err(format!("font pack: glyph {id} is {}×{}, larger than {MASK_W_MAX}×{MASK_H_MAX}", m.w, m.h));
    }
    if m.pixels.len() != w * h {
        return Err(format!("font pack: glyph {id} mask is {} pixels, not {w}×{h}", m.pixels.len()));
    }
    if m.pixels.iter().any(|&p| p > 15) {
        return Err(format!("font pack: glyph {id} has a pixel above 15"));
    }
    let bits = rle(&m.pixels, w, h);
    if bits.len() > MASK_BITS_MAX {
        return Err(format!("font pack: glyph {id} RLE is {} bytes, more than {MASK_BITS_MAX}", bits.len()));
    }
    let off = u32::try_from(data.len()).map_err(|_| "font pack: too big".to_string())?;
    d[wh] = m.w;
    d[wh + 1] = m.h;
    d[wh + 2] = m.x as u8;
    d[wh + 3] = m.y as u8;
    d[off_at..off_at + 4].copy_from_slice(&off.to_le_bytes());
    data.extend_from_slice(&bits);
    Ok(())
}

/// Packs the glyphs into the `FFP1` format: header, then the directory (ascending ids), then the RLE data.
/// Duplicate ids, a bad mask length, a pixel above 15 or a pack larger than [`FONT_PACK_MAX`] are errors.
pub fn build(glyphs: &[PackedGlyph]) -> Result<Vec<u8>, String> {
    let mut sorted: Vec<&PackedGlyph> = glyphs.iter().collect();
    sorted.sort_by_key(|g| g.id);
    if sorted.windows(2).any(|w| w[0].id == w[1].id) {
        return Err("font pack: two glyphs have the same id".into());
    }
    if sorted.len() > u16::MAX as usize {
        return Err("font pack: too many glyphs".into());
    }
    let mut data = Vec::new();
    let mut dir = vec![0u8; sorted.len().saturating_mul(DIR_ENTRY)];
    for (i, g) in sorted.iter().enumerate() {
        let d = &mut dir[i * DIR_ENTRY..(i + 1) * DIR_ENTRY];
        d[0..2].copy_from_slice(&g.id.to_le_bytes());
        // Directory layout: id (0..2), flags (2), 26 px (3..12), 22 px (12..20), 12 px (20..32).
        put_mask(d, 3, 8, g.s26.as_ref(), &mut data, g.id)?;
        put_mask(d, 12, 16, g.s22.as_ref(), &mut data, g.id)?;
        put_mask(d, 20, 24, g.s12.as_ref(), &mut data, g.id)?;
    }
    let data_off = HEADER + dir.len();
    let total = data_off + data.len();
    if total > FONT_PACK_MAX {
        return Err(format!("font pack: full ({total} bytes, more than {FONT_PACK_MAX})"));
    }
    let mut out = vec![0u8; total];
    out[0..4].copy_from_slice(b"FFP1");
    out[4] = 1;
    out[6..8].copy_from_slice(&(sorted.len() as u16).to_le_bytes());
    out[8..12].copy_from_slice(&(HEADER as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(data_off as u32).to_le_bytes());
    out[16..20].copy_from_slice(&(data.len() as u32).to_le_bytes());
    let crc = crc32(&[dir.as_slice(), data.as_slice()].concat());
    out[20..24].copy_from_slice(&crc.to_le_bytes());
    out[HEADER..HEADER + dir.len()].copy_from_slice(&dir);
    out[data_off..].copy_from_slice(&data);
    let hc = crate::link::crc16(&out[..28]);
    out[28..30].copy_from_slice(&hc.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(w: u8, h: u8, pixels: &[u8]) -> GlyphMask {
        GlyphMask { w, h, x: 0, y: 0, pixels: pixels.to_vec() }
    }

    #[test]
    fn rle_round_trips_through_the_radios_decoder() {
        let pixels = vec![
            0, 0, 15, 15, 0, 0, 0, 0,
            0, 15, 15, 15, 15, 0, 0, 3,
            0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let enc = rle(&pixels, 8, 3);
        let mut pos = 0;
        let mut got = Vec::new();
        for _ in 0..3 {
            let mut row = [0u8; 8];
            ferrite_ui::font4::rle_row(&enc, &mut pos, 8, &mut row);
            got.extend_from_slice(&row);
        }
        assert_eq!(got, pixels);
    }

    /// Every shape of row (long zero/ink runs, literals past 128 pixels, mixed) decodes back exactly through the
    /// radio's decoder, within the 1024-byte glyph limit for a 48×48 mask.
    #[test]
    fn rle_round_trips_hard_masks() {
        let (w, h) = (48usize, 48usize);
        let mut x = 0x1234_5678u32;
        let mut pixels = Vec::with_capacity(w * h);
        for i in 0..w * h {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let v = match i % 11 {
                0..=4 => 0,
                5..=8 => 15,
                _ => ((x >> 24) & 15) as u8,
            };
            pixels.push(v);
        }
        let enc = rle(&pixels, w, h);
        assert!(enc.len() <= MASK_BITS_MAX, "{} bytes", enc.len());
        let mut pos = 0;
        let mut got = Vec::new();
        for _ in 0..h {
            let mut row = [0u8; 48];
            ferrite_ui::font4::rle_row(&enc, &mut pos, w, &mut row);
            got.extend_from_slice(&row);
        }
        assert_eq!(got, pixels);
        assert!(pos <= enc.len());
    }

    #[test]
    fn a_pack_has_its_header_and_directory() {
        let g = PackedGlyph {
            id: 7,
            s26: Some(mask(2, 1, &[0, 15])),
            s22: Some(mask(2, 1, &[15, 15])),
            s12: Some(mask(1, 1, &[15])),
        };
        let pack = build(&[g]).expect("pack");
        assert_eq!(&pack[0..4], b"FFP1");
        assert_eq!(pack[4], 1);
        assert_eq!(u16::from_le_bytes([pack[6], pack[7]]), 1);
        assert_eq!(u32::from_le_bytes(pack[8..12].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(pack[12..16].try_into().unwrap()), 64);
        assert_eq!(pack.len(), 64 + u32::from_le_bytes(pack[16..20].try_into().unwrap()) as usize);
        assert_eq!(u16::from_le_bytes([pack[28], pack[29]]), crate::link::crc16(&pack[..28]));
        let d = &pack[32..64];
        assert_eq!(u16::from_le_bytes([d[0], d[1]]), 7);
        assert_eq!((d[3], d[4], d[5], d[6]), (2, 1, 0, 0));
        assert_eq!(u32::from_le_bytes(d[8..12].try_into().unwrap()), 0);
        assert_eq!((d[12], d[13]), (2, 1));
        assert_eq!(u32::from_le_bytes(d[16..20].try_into().unwrap()), 2);
        assert_eq!((d[20], d[21]), (1, 1));
        assert_eq!(u32::from_le_bytes(d[24..28].try_into().unwrap()), 3);
        assert_eq!(crc32(&pack[32..]), u32::from_le_bytes(pack[20..24].try_into().unwrap()));
    }

    #[test]
    fn bad_glyphs_are_refused() {
        let good = mask(1, 1, &[15]);
        let g = PackedGlyph { id: 1, s26: Some(good.clone()), s22: None, s12: None };
        assert!(build(&[g.clone(), g]).is_err(), "duplicate id");
        assert!(build(&[PackedGlyph { id: 2, s26: Some(mask(2, 1, &[15])), s22: None, s12: None }]).is_err());
        assert!(build(&[PackedGlyph { id: 3, s26: Some(mask(1, 1, &[16])), s22: None, s12: None }]).is_err());
        let big = mask(48, 48, &vec![15; 48 * 48]);
        let glyphs: Vec<PackedGlyph> = (0..4096).map(|id| PackedGlyph { id, s26: Some(big.clone()), s22: None, s12: None }).collect();
        let err = build(&glyphs).unwrap_err();
        assert!(err.contains("font pack: full"), "{err}");
    }
}
