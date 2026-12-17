//! Channel names beyond CHAN-31 (the UTF-8 plan, `CHANNEL_UTF8.md`): the new limits, the v3 name-pool pointer,
//! and the old 16-byte rule kept for v2 records and old firmware.
//!
//! A v2 channel record stores up to 16 bytes of CHAN-31 text inline. A v3 record stores a [`NameRef`] in the same
//! 16 bytes and keeps the raw UTF-8 and the shaped glyphs in the name pool. The Console only builds the pointer
//! and the pool record here; the radio's font pack and the pool writer are separate steps.

use crate::link::crc16;
use serde::{Deserialize, Serialize};

/// The most raw UTF-8 bytes one channel name holds (the plan's single-name limit).
pub const NAME_RAW_MAX: usize = 256;
/// The most shaped glyphs one channel name holds.
pub const NAME_GLYPHS_MAX: usize = 128;
/// The name pool's size in the linked firmware layout (80 KB on `rs44-dev`/`ft8-dev`, 96 KB on `main`); a
/// pointer outside the pool the radio has is never valid.
pub const NAME_POOL_MAX: u32 = ferrite_core::layout::NAME_POOL.end - ferrite_core::layout::NAME_POOL.start;
/// The first byte of a v3 name field (`b[32]` of the channel record). CHAN-31 names never start with it.
pub const NAME_REF_TAG: u8 = 0xF1;
/// The pointer format version.
pub const NAME_REF_VERSION: u8 = 1;
/// A pool/font-pack chunk on the link (one `WRITE_MANY` record).
pub const NAME_CHUNK: usize = 200;
/// The link `what` for the name pool (the plan's section 9.3).
pub const WHAT_NAME_POOL: u8 = 20;
/// The link `what` for the font pack.
pub const WHAT_FONT_PACK: u8 = 21;
/// The link `what` for the name-pool maintenance mark.
pub const WHAT_NAME_MARK: u8 = 22;
/// `HELLO`'s caps bit: the radio understands v3 name pointers and `what` 20/21/22.
pub const CAP_CHAN_UTF8: u8 = 8;

/// The symbols a v2 channel name may hold besides letters, digits and space (CHAN-31).
pub const NAME_SYMBOLS: &str = "-./_#+&()'!";

/// A character a v2 channel name may hold (CHAN-31): A-Z, a-z, 0-9, space and [`NAME_SYMBOLS`].
pub fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == ' ' || NAME_SYMBOLS.contains(c)
}

/// A v2 name, as the radio keeps it (CHAN-31): each character outside the set becomes '-'.
pub fn map_name(s: &str) -> String {
    s.chars().map(|c| if name_char(c) { c } else { '-' }).collect()
}

/// The 16-byte name field of a v3 channel record: where the raw name and its glyphs are in the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameRef {
    /// Offset from the pool's start, 4-byte aligned.
    pub off: u32,
    /// Raw UTF-8 bytes at that record, 1 to [`NAME_RAW_MAX`].
    pub raw_len: u16,
    /// Shaped glyphs at that record, 1 to [`NAME_GLYPHS_MAX`].
    pub glyphs: u16,
    /// Bit 0: the glyph sequence is already in visual (RTL) order.
    pub flags: u8,
    /// The pool record's CRC-16, kept for a quick check before the record is read.
    pub crc: u16,
}

impl NameRef {
    /// A pointer from a channel record's 16-byte name field; None for a v2 inline name or a bad pointer.
    pub fn from_bytes(b: &[u8; 16]) -> Option<Self> {
        if b[0] != NAME_REF_TAG || b[1] != NAME_REF_VERSION {
            return None;
        }
        let off = u32::from_le_bytes([b[2], b[3], b[4], b[5]]);
        let raw_len = u16::from_le_bytes([b[6], b[7]]);
        let glyphs = u16::from_le_bytes([b[8], b[9]]);
        if !off.is_multiple_of(4)
            || off >= NAME_POOL_MAX
            || !(1..=NAME_RAW_MAX as u16).contains(&raw_len)
            || !(1..=NAME_GLYPHS_MAX as u16).contains(&glyphs)
        {
            return None;
        }
        Some(NameRef { off, raw_len, glyphs, flags: b[10], crc: u16::from_le_bytes([b[11], b[12]]) })
    }

    /// The 16 bytes a v3 channel record keeps.
    pub fn to_bytes(self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = NAME_REF_TAG;
        b[1] = NAME_REF_VERSION;
        b[2..6].copy_from_slice(&self.off.to_le_bytes());
        b[6..8].copy_from_slice(&self.raw_len.to_le_bytes());
        b[8..10].copy_from_slice(&self.glyphs.to_le_bytes());
        b[10] = self.flags;
        b[11..13].copy_from_slice(&self.crc.to_le_bytes());
        b
    }
}

/// One glyph of a pool record: the font pack index (or a built-in code point), and its advance at each size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphRef {
    /// Font-pack glyph index, or the code point when [`Self::BUILTIN`] is set.
    pub id: u16,
    /// Advance at 26 px.
    pub adv26: u8,
    /// Advance at 22 px.
    pub adv22: u8,
    /// Advance at 12 px.
    pub adv12: u8,
    /// Flags: [`Self::BUILTIN`] for the radio's own `NAME_26`/`NAME_22`/`UI_12B`.
    pub flags: u8,
}

impl GlyphRef {
    /// The glyph is in the radio's own fonts; `id` is its code point.
    pub const BUILTIN: u8 = 1;

    pub fn builtin(id: u16, adv26: u8, adv22: u8, adv12: u8) -> Self {
        GlyphRef { id, adv26, adv22, adv12, flags: Self::BUILTIN }
    }

    pub fn packed(id: u16, adv26: u8, adv22: u8, adv12: u8) -> Self {
        GlyphRef { id, adv26, adv22, adv12, flags: 0 }
    }
}

/// Whether a name needs the v3 pool: it is not a v2 CHAN-31 name, or it is longer than 16 bytes.
pub fn needs_pool(s: &str) -> bool {
    s.len() > 16 || !s.chars().all(name_char)
}

/// A conservative glyph count until shaping is wired in: one per Unicode scalar, which is never less than the
/// shaped count for the scripts the plan covers.
pub fn glyph_estimate(s: &str) -> usize {
    s.chars().count()
}

/// The glyph references for a CHAN-31 name drawn from the radio's own `NAME_26`, `NAME_22` and `UI_12B`. This
/// needs no font pack: a long English name uses the pool only for its raw bytes and these pointers.
pub fn builtin_glyphs(s: &str) -> Result<Vec<GlyphRef>, String> {
    let adv = |f: &ferrite_ui::font4::Font4, ch: char| -> Result<u8, String> {
        f.glyph(ch as u32)
            .filter(|g| g.adv != 0)
            .map(|g| g.adv)
            .ok_or_else(|| format!("name: the radio's font has no {ch:?}"))
    };
    let mut out = Vec::new();
    for ch in s.chars() {
        if !name_char(ch) {
            return Err("name: the built-in font holds only CHAN-31 characters".into());
        }
        let id = u16::try_from(ch as u32).map_err(|_| "name: a character outside the BMP".to_string())?;
        out.push(GlyphRef::builtin(
            id,
            adv(&ferrite_ui::assets::NAME_26, ch)?,
            adv(&ferrite_ui::assets::NAME_22, ch)?,
            adv(&ferrite_ui::assets::UI_12B, ch)?,
        ));
    }
    if out.is_empty() || out.len() > NAME_GLYPHS_MAX {
        return Err(format!("name: 1 to {NAME_GLYPHS_MAX} glyphs"));
    }
    Ok(out)
}

/// Why a name can't be written, or None. `legacy` is the old firmware's rule (CHAN-31, 16 bytes); otherwise the
/// UTF-8 rule (256 bytes, 128 glyphs, no control characters).
pub fn validate(s: &str, legacy: bool) -> Option<String> {
    let name = s.trim_end();
    if legacy {
        if name.len() > 16 || !name.chars().all(name_char) {
            return Some("name: up to 16 letters, digits, spaces and - . / _ # + & ( ) ' !".into());
        }
        return None;
    }
    if name.len() > NAME_RAW_MAX {
        return Some(format!("name: up to {NAME_RAW_MAX} UTF-8 bytes"));
    }
    if name.chars().count() > NAME_GLYPHS_MAX {
        return Some(format!("name: up to {NAME_GLYPHS_MAX} glyphs"));
    }
    if name.chars().any(char::is_control) {
        return Some("name: no control characters".into());
    }
    None
}

/// The bytes of a v3 pool record and its pointer. `off` must be 4-byte aligned and leave room for the record in
/// the pool; the caller owns the pool layout. `rtl` sets the visual-order flag.
pub fn name_record(off: u32, raw: &str, glyphs: &[GlyphRef], rtl: bool) -> Result<(Vec<u8>, NameRef), String> {
    if !off.is_multiple_of(4) {
        return Err("name pool: the offset is not 4-byte aligned".into());
    }
    if raw.is_empty() || raw.len() > NAME_RAW_MAX {
        return Err(format!("name: 1 to {NAME_RAW_MAX} UTF-8 bytes"));
    }
    if glyphs.is_empty() || glyphs.len() > NAME_GLYPHS_MAX {
        return Err(format!("name: 1 to {NAME_GLYPHS_MAX} glyphs"));
    }
    let mut rec = Vec::with_capacity(16 + glyphs.len() * 6 + raw.len() + 3);
    rec.extend_from_slice(b"NAR1");
    rec.push(1); // record format
    rec.push(rtl as u8); // flags: bit 0 RTL
    rec.extend_from_slice(&0u16.to_le_bytes()); // size, filled below
    rec.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    rec.extend_from_slice(&(glyphs.len() as u16).to_le_bytes());
    rec.extend_from_slice(&0xFFFFu16.to_le_bytes()); // CRC, filled below (0xFFFF while computing)
    rec.extend_from_slice(&0u16.to_le_bytes());
    for g in glyphs {
        rec.extend_from_slice(&g.id.to_le_bytes());
        rec.extend_from_slice(&[g.adv26, g.adv22, g.adv12, g.flags]);
    }
    rec.extend_from_slice(raw.as_bytes());
    while rec.len() % 4 != 0 {
        rec.push(0);
    }
    if rec.len() > u16::MAX as usize {
        return Err("name: the record is too long".into());
    }
    let size = rec.len() as u16;
    rec[6..8].copy_from_slice(&size.to_le_bytes());
    let crc = crc16(&rec);
    rec[12..14].copy_from_slice(&crc.to_le_bytes());
    let r = NameRef { off, raw_len: raw.len() as u16, glyphs: glyphs.len() as u16, flags: rtl as u8, crc };
    Ok((rec, r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_ref_roundtrip() {
        let r = NameRef { off: 32, raw_len: 6, glyphs: 2, flags: 1, crc: 0x1234 };
        assert_eq!(NameRef::from_bytes(&r.to_bytes()), Some(r));
        let mut b = r.to_bytes();
        b[0] = 0;
        assert_eq!(NameRef::from_bytes(&b), None, "a v2 inline name has no pointer");
        b = r.to_bytes();
        b[2] = 2;
        assert_eq!(NameRef::from_bytes(&b), None, "not 4-byte aligned");
        b = r.to_bytes();
        b[6..8].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(NameRef::from_bytes(&b), None, "an empty name");
        b = r.to_bytes();
        b[8..10].copy_from_slice(&(NAME_GLYPHS_MAX as u16 + 1).to_le_bytes());
        assert_eq!(NameRef::from_bytes(&b), None, "too many glyphs");
    }

    #[test]
    fn utf8_limits() {
        assert_eq!(validate("Tower 1", false), None);
        assert_eq!(validate("北京", false), None);
        assert_eq!(validate("🛰️", false), None);
        assert!(validate(&"a".repeat(NAME_RAW_MAX + 1), false).is_some());
        assert!(validate(&"北".repeat(NAME_GLYPHS_MAX + 1), false).is_some());
        assert!(validate("a\nb", false).is_some());
        assert_eq!(validate("Tower 1", true), None);
        assert!(validate("Café", true).is_some());
        assert!(validate(&"a".repeat(17), true).is_some());
    }

    #[test]
    fn a_name_needs_the_pool_when_it_is_not_v2() {
        assert!(!needs_pool("Tower 1"));
        assert!(!needs_pool("A".repeat(16).as_str()));
        assert!(needs_pool("A".repeat(17).as_str()));
        assert!(needs_pool("北京"));
        assert!(needs_pool("Café"));
    }

    #[test]
    fn builtin_glyphs_cover_the_chan31_set() {
        let g = builtin_glyphs("Tower 1").expect("glyphs");
        assert_eq!(g.len(), 7);
        assert!(g.iter().all(|g| g.flags == GlyphRef::BUILTIN && g.adv26 > 0 && g.adv22 > 0 && g.adv12 > 0));
        assert_eq!(g[0].id, 'T' as u16);
        assert!(builtin_glyphs("北京").is_err(), "the built-in fonts are English only");
        assert!(builtin_glyphs("").is_err());
        assert!(builtin_glyphs(&"A".repeat(NAME_GLYPHS_MAX + 1)).is_err());
    }

    #[test]
    fn a_pool_record_has_its_magic_size_and_crc() {
        let glyphs = [GlyphRef::packed(7, 26, 22, 12), GlyphRef::builtin('A' as u16, 16, 13, 7)];
        let (rec, r) = name_record(32, "北京", &glyphs, false).expect("record");
        assert_eq!(&rec[0..4], b"NAR1");
        assert_eq!(u16::from_le_bytes([rec[6], rec[7]]) as usize, rec.len());
        assert_eq!(u16::from_le_bytes([rec[8], rec[9]]), 6);
        assert_eq!(u16::from_le_bytes([rec[10], rec[11]]), 2);
        assert_eq!(r.off, 32);
        assert_eq!(r.raw_len, 6);
        assert_eq!(r.glyphs, 2);
        assert_eq!(r.crc, u16::from_le_bytes([rec[12], rec[13]]));
        let mut check = rec.clone();
        check[12..14].copy_from_slice(&0xFFFFu16.to_le_bytes());
        assert_eq!(crc16(&check), r.crc);
        assert!(name_record(31, "x", &glyphs, false).is_err(), "not aligned");
        assert!(name_record(32, "", &glyphs, false).is_err(), "empty");
        assert!(name_record(32, "x", &[], false).is_err(), "no glyphs");
    }
}
