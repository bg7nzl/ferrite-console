//! Channel-name shaping and rasterisation (`CHANNEL_UTF8.md` sections 7 and 8).
//!
//! ASCII CHAN-31 names use the radio's own fonts. Everything else is shaped with `rustybuzz` and rasterised to
//! 4-bit masks with `ab_glyph`, then packed into the `FFP1` font pack. Font fallback follows the plan: Noto Sans,
//! Noto Sans CJK SC, the other Noto Sans scripts, then Noto Emoji, then `?`.

use crate::fontpack::{self, GlyphMask, PackedGlyph};
use crate::names::{self, GlyphRef};
use std::collections::HashMap;
use std::path::Path;

/// The three sizes a channel name is drawn at.
pub const SIZES: [u8; 3] = [26, 22, 12];
/// The weight of every name glyph (26/22/12 use Bold).
pub const WEIGHT: f32 = 700.0;

/// The fonts and their fallback order. The files live in `console/fonts/`.
pub const FILES: [(&str, bool); 7] = [
    ("NotoSans-Bold.ttf", false),
    ("NotoSansSC-Bold.otf", false),
    ("NotoSansArabic-Bold.ttf", false),
    ("NotoSansHebrew-Bold.ttf", false),
    ("NotoSansThai-Bold.ttf", false),
    ("NotoSansDevanagari-Bold.ttf", false),
    ("NotoEmoji-VF.ttf", true),
];

/// One loaded font.
#[derive(Clone, Debug)]
pub struct FontFace {
    pub name: String,
    pub bytes: Vec<u8>,
    /// A variable font whose `wght` axis is set to [`WEIGHT`].
    pub variable: bool,
}

/// The ordered fonts the shaper falls back through.
#[derive(Clone, Debug)]
pub struct FontBook {
    pub faces: Vec<FontFace>,
}

impl FontBook {
    /// Loads [`FILES`] from `dir`.
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let mut faces = Vec::new();
        for (file, variable) in FILES {
            let bytes = std::fs::read(dir.join(file)).map_err(|e| format!("font {file}: {e}"))?;
            faces.push(FontFace { name: file.into(), bytes, variable });
        }
        Self::from_faces(faces)
    }

    /// Builds the book from seven faces in [`FILES`] order (validating each).
    pub fn from_faces(faces: Vec<FontFace>) -> Result<Self, String> {
        if faces.len() != FILES.len() {
            return Err(format!("fonts: {} loaded, {} expected", faces.len(), FILES.len()));
        }
        for (face, (file, variable)) in faces.iter().zip(FILES) {
            if face.name != file || face.variable != variable {
                return Err(format!("font {}: out of order (expected {file})", face.name));
            }
            if ab_glyph::FontRef::try_from_slice(&face.bytes).is_err() || rustybuzz::Face::from_slice(&face.bytes, 0).is_none() {
                return Err(format!("font {file}: not a usable font"));
            }
        }
        Ok(FontBook { faces })
    }

    /// The default file names and variables, in fallback order.
    pub fn expected_files() -> &'static [(&'static str, bool)] {
        &FILES
    }

    /// Whether any loaded font has a glyph for `c`.
    pub fn has_glyph(&self, c: char) -> bool {
        self.faces.iter().any(|f| {
            let Ok(af) = ab_glyph::FontRef::try_from_slice(&f.bytes) else {
                return false;
            };
            use ab_glyph::Font;
            af.glyph_id(c).0 != 0
        })
    }
}

/// One 12 px glyph of a map label, shaped with the Noto fallback whatever the text contains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelGlyph {
    pub mask: GlyphMask,
    pub adv: u8,
}

/// A shaped name: the glyphs in visual order and whether the sequence is RTL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedName {
    pub glyphs: Vec<GlyphRef>,
    pub rtl: bool,
}

type FontPackKey = (usize, u16, i8, i8, i8, i8, i8, i8);

/// Collects the deduplicated glyphs a set of names needs for the font pack.
#[derive(Clone, Debug, Default)]
pub struct FontPackBuilder {
    glyphs: Vec<PackedGlyph>,
    index: HashMap<FontPackKey, u16>,
}

impl FontPackBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn glyphs(&self) -> &[PackedGlyph] {
        &self.glyphs
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    pub fn build(&self) -> Result<Vec<u8>, String> {
        fontpack::build(&self.glyphs)
    }

    fn add(&mut self, face: usize, gid: u16, masks: [GlyphMask; 3], offsets: [i8; 6]) -> Result<u16, String> {
        let key = (face, gid, offsets[0], offsets[1], offsets[2], offsets[3], offsets[4], offsets[5]);
        if let Some(&id) = self.index.get(&key) {
            return Ok(id);
        }
        let id = u16::try_from(self.glyphs.len()).map_err(|_| "font pack: too many glyphs".to_string())?;
        let [s26, s22, s12] = masks;
        self.glyphs.push(PackedGlyph { id, s26: Some(s26), s22: Some(s22), s12: Some(s12) });
        self.index.insert(key, id);
        Ok(id)
    }
}

/// Shapes names and fills its [`FontPackBuilder`] with the glyphs they use.
pub struct Shaper<'a> {
    pub book: &'a FontBook,
    pub pack: FontPackBuilder,
}

impl<'a> Shaper<'a> {
    pub fn new(book: &'a FontBook) -> Self {
        Shaper { book, pack: FontPackBuilder::new() }
    }

    /// Shapes one name. A pure CHAN-31 name uses the radio's own fonts (no pack glyphs); any other name is shaped
    /// with the Noto fallback and adds its glyphs to [`Self::pack`].
    pub fn shape_name(&mut self, text: &str) -> Result<ShapedName, String> {
        if text.is_empty() {
            return Err("name: empty".into());
        }
        if text.chars().all(names::name_char) {
            return Ok(ShapedName { glyphs: names::builtin_glyphs(text)?, rtl: false });
        }
        if self.book.faces.is_empty() {
            return Err("name: no fonts loaded".into());
        }
        let rtl = text.chars().any(is_rtl);
        let runs = self.runs(text)?;
        let mut glyphs = Vec::new();
        for run in runs {
            let face = &self.book.faces[run.face];
            let mut rb = rustybuzz::Face::from_slice(&face.bytes, 0).ok_or_else(|| format!("font {}: unreadable", face.name))?;
            if face.variable {
                rb.set_variations(&[rustybuzz::Variation { tag: rustybuzz::ttf_parser::Tag::from_bytes(b"wght"), value: WEIGHT }]);
            }
            let upem = rb.units_per_em() as f32;
            let mut buf = rustybuzz::UnicodeBuffer::new();
            buf.push_str(&run.text);
            buf.guess_segment_properties();
            let out = rustybuzz::shape(&rb, &[], buf);
            let infos = out.glyph_infos();
            let positions = out.glyph_positions();
            let mut af = ab_glyph::FontRef::try_from_slice(&face.bytes).map_err(|_| format!("font {}: unreadable", face.name))?;
            if face.variable {
                use ab_glyph::VariableFont;
                af.set_variation(b"wght", WEIGHT);
            }
            for (info, pos) in infos.iter().zip(positions) {
                let gid = u16::try_from(info.glyph_id).map_err(|_| "name: glyph id out of range".to_string())?;
                let mut adv = [0u8; 3];
                let mut masks: [GlyphMask; 3] = [
                    empty_mask(0, 0),
                    empty_mask(0, 0),
                    empty_mask(0, 0),
                ];
                let mut offs = [0i8; 6];
                for (k, px) in SIZES.iter().enumerate() {
                    let f = *px as f32;
                    let a = (pos.x_advance as f32 * f / upem).round().max(0.0);
                    adv[k] = a.clamp(0.0, 255.0) as u8;
                    let dx = (pos.x_offset as f32 * f / upem).round() as i32;
                    let dy = -(pos.y_offset as f32 * f / upem).round() as i32;
                    offs[k * 2] = dx.clamp(-128, 127) as i8;
                    offs[k * 2 + 1] = dy.clamp(-128, 127) as i8;
                    masks[k] = rasterize(&af, gid, *px, dx, dy).map_err(|e| format!("name: {e}"))?;
                }
                let id = self.pack.add(run.face, gid, masks, offs)?;
                glyphs.push(GlyphRef { id, adv26: adv[0], adv22: adv[1], adv12: adv[2], flags: 0 });
            }
        }
        if glyphs.is_empty() || glyphs.len() > names::NAME_GLYPHS_MAX {
            return Err(format!("name: 1 to {} glyphs", names::NAME_GLYPHS_MAX));
        }
        Ok(ShapedName { glyphs, rtl })
    }

    /// Whether any loaded font has a glyph for `c`.
    pub fn has_glyph(&self, c: char) -> bool {
        self.book.has_glyph(c)
    }

    /// Shapes `text` with the Noto fallback whatever it contains: map labels need Noto glyphs for ASCII too.
    /// Returns each glyph's 12 px mask and advance. A character no font has becomes `?` here; callers that need
    /// missing characters flagged check [`Self::has_glyph`] first.
    pub fn shape_label(&mut self, text: &str) -> Result<Vec<LabelGlyph>, String> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        if self.book.faces.is_empty() {
            return Err("name: no fonts loaded".into());
        }
        let runs = self.runs(text)?;
        let mut glyphs = Vec::new();
        for run in runs {
            let face = &self.book.faces[run.face];
            let mut rb =
                rustybuzz::Face::from_slice(&face.bytes, 0).ok_or_else(|| format!("font {}: unreadable", face.name))?;
            if face.variable {
                rb.set_variations(&[rustybuzz::Variation {
                    tag: rustybuzz::ttf_parser::Tag::from_bytes(b"wght"),
                    value: WEIGHT,
                }]);
            }
            let upem = rb.units_per_em() as f32;
            let mut buf = rustybuzz::UnicodeBuffer::new();
            buf.push_str(&run.text);
            buf.guess_segment_properties();
            let out = rustybuzz::shape(&rb, &[], buf);
            let infos = out.glyph_infos();
            let positions = out.glyph_positions();
            let mut af = ab_glyph::FontRef::try_from_slice(&face.bytes)
                .map_err(|_| format!("font {}: unreadable", face.name))?;
            if face.variable {
                use ab_glyph::VariableFont;
                af.set_variation(b"wght", WEIGHT);
            }
            for (info, pos) in infos.iter().zip(positions) {
                let gid = u16::try_from(info.glyph_id).map_err(|_| "name: glyph id out of range".to_string())?;
                let f = 12.0f32;
                let adv = (pos.x_advance as f32 * f / upem).round().clamp(0.0, 255.0) as u8;
                let dx = (pos.x_offset as f32 * f / upem).round() as i32;
                let dy = -(pos.y_offset as f32 * f / upem).round() as i32;
                let mask = rasterize(&af, gid, 12, dx, dy).map_err(|e| format!("name: {e}"))?;
                glyphs.push(LabelGlyph { mask, adv });
            }
        }
        Ok(glyphs)
    }

    /// Splits the text into runs of one fallback face. Characters no font has become `?` in the first font;
    /// joiners, variation selectors and combining marks stay with the previous face.
    fn runs(&self, text: &str) -> Result<Vec<Run>, String> {
        let mut faces = Vec::with_capacity(self.book.faces.len());
        for f in &self.book.faces {
            faces.push(ab_glyph::FontRef::try_from_slice(&f.bytes).map_err(|_| format!("font {}: unreadable", f.name))?);
        }
        use ab_glyph::Font;
        let mut out: Vec<Run> = Vec::new();
        let mut prev: Option<usize> = None;
        for c in text.chars() {
            let mut face = None;
            if is_joiner_or_vs(c) || is_combining(c) {
                if let Some(p) = prev {
                    face = Some(p);
                }
            }
            if face.is_none() {
                face = faces.iter().position(|f| f.glyph_id(c).0 != 0);
            }
            if face.is_none() {
                // A character no font has becomes '?' in the first face (Latin), so it always has a glyph.
                push_char(&mut out, 0, '?');
                prev = Some(0);
                continue;
            }
            let f = face.unwrap_or(0);
            push_char(&mut out, f, c);
            prev = Some(f);
        }
        Ok(out)
    }
}

fn push_char(runs: &mut Vec<Run>, face: usize, c: char) {
    if let Some(last) = runs.last_mut() {
        if last.face == face {
            last.text.push(c);
            return;
        }
    }
    runs.push(Run { face, text: c.to_string() });
}

struct Run {
    face: usize,
    text: String,
}

fn is_joiner_or_vs(c: char) -> bool {
    matches!(c as u32, 0x200C | 0x200D | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06ED | 0x0711 | 0x0730..=0x074A
        | 0x07A6..=0x07B0 | 0x07EB..=0x07F3 | 0x0900..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F
        | 0x0951..=0x0957 | 0x0962..=0x0963 | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09CD | 0x09D7
        | 0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A4D | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75
        | 0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B57 | 0x0B82 | 0x0BBE..=0x0BCD | 0x0BD7
        | 0x0C00..=0x0C04 | 0x0C3E..=0x0C56 | 0x0C81..=0x0C83 | 0x0CBC | 0x0CBE..=0x0CD6
        | 0x0D00..=0x0D03 | 0x0D3B..=0x0D4D | 0x0D57 | 0x0D82..=0x0D83 | 0x0DCA | 0x0DCF..=0x0DDF
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39 | 0x0F3E..=0x0F3F | 0x0F71..=0x0F84
        | 0x0F86..=0x0F87 | 0x0F8D..=0x0FBC | 0x102B..=0x103E | 0x1056..=0x1059 | 0x1712..=0x1714
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

fn is_rtl(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x05FF | 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

fn empty_mask(x: i8, y: i8) -> GlyphMask {
    GlyphMask { w: 1, h: 1, x, y, pixels: vec![0] }
}

fn rasterize(font: &ab_glyph::FontRef<'_>, gid: u16, px: u8, dx: i32, dy: i32) -> Result<GlyphMask, String> {
    use ab_glyph::{Font, Glyph, GlyphId, PxScale, point};
    let glyph = Glyph { id: GlyphId(gid), scale: PxScale::from(px as f32), position: point(0.0, 0.0) };
    let Some(out) = font.outline_glyph(glyph) else {
        return Ok(empty_mask(dx.clamp(-128, 127) as i8, dy.clamp(-128, 127) as i8));
    };
    let b = out.px_bounds();
    let w = b.width().ceil().max(0.0) as usize;
    let h = b.height().ceil().max(0.0) as usize;
    if w == 0 || h == 0 {
        return Ok(empty_mask(dx.clamp(-128, 127) as i8, dy.clamp(-128, 127) as i8));
    }
    if w > 255 || h > 255 {
        return Err("glyph larger than 255 px".into());
    }
    let mut pixels = vec![0u8; w * h];
    out.draw(|x, y, a| {
        let i = y as usize * w + x as usize;
        if i < pixels.len() {
            pixels[i] = (a * 15.0).round().clamp(0.0, 15.0) as u8;
        }
    });
    let x = (b.min.x.round() as i32 + dx).clamp(-128, 127) as i8;
    let y = (b.min.y.round() as i32 + dy).clamp(-128, 127) as i8;
    Ok(GlyphMask { w: w as u8, h: h as u8, x, y, pixels })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> FontBook {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts");
        FontBook::from_dir(&dir).expect("console/fonts")
    }

    #[test]
    fn a_channel31_name_uses_the_builtin_glyphs_and_no_pack() {
        let b = book();
        let mut s = Shaper::new(&b);
        let n = s.shape_name("Tower 1").expect("shape");
        assert_eq!(n.glyphs.len(), 7);
        assert!(n.glyphs.iter().all(|g| g.flags == GlyphRef::BUILTIN));
        assert!(s.pack.is_empty());
    }

    #[test]
    fn cjk_latin_and_rtl_shape_into_pack_glyphs() {
        let b = book();
        let mut s = Shaper::new(&b);
        let cjk = s.shape_name("北京中继").expect("CJK");
        assert_eq!(cjk.glyphs.len(), 4);
        assert!(cjk.glyphs.iter().all(|g| g.flags == 0 && g.adv22 > 0));
        assert!(!s.pack.is_empty());
        let latin = s.shape_name("Café").expect("Latin");
        assert_eq!(latin.glyphs.len(), 4);
        let arabic = s.shape_name("مرحبا").expect("Arabic");
        assert!(arabic.rtl);
        assert!(arabic.glyphs.len() >= 4);
        let emoji = s.shape_name("🛰️").expect("emoji");
        assert!(!emoji.glyphs.is_empty());
        let pack = s.pack.build().expect("pack");
        assert_eq!(&pack[0..4], b"FFP1");
        assert!(pack.len() <= fontpack::FONT_PACK_MAX);
    }

    #[test]
    fn a_name_with_a_missing_character_gets_a_question_mark() {
        let b = book();
        let mut s = Shaper::new(&b);
        let n = s.shape_name("\u{10FFFF}").expect("shape");
        assert!(!n.glyphs.is_empty());
    }

    /// The capacity check in `CHANNEL_UTF8.md` section 8.3: 500 distinct CJK glyphs at 26/22/12 px fit the
    /// 256 KB font pack (with the 32-byte directory per glyph), so no layout change is needed.
    #[test]
    fn five_hundred_cjk_glyphs_fit_the_font_pack() {
        let b = book();
        let mut s = Shaper::new(&b);
        let text: String = (0..500u32).filter_map(|i| char::from_u32(0x4E00 + i)).collect();
        for chunk in text.chars().collect::<Vec<_>>().chunks(100) {
            let name: String = chunk.iter().collect();
            let shaped = s.shape_name(&name).expect("CJK shape");
            assert_eq!(shaped.glyphs.len(), chunk.len());
        }
        let pack = s.pack.build().expect("pack fits");
        assert!(pack.len() <= fontpack::FONT_PACK_MAX, "500 CJK glyphs: {} bytes", pack.len());
        // And a reasonable margin: 500 glyphs should use well under the 256 KB region.
        assert!(pack.len() < fontpack::FONT_PACK_MAX * 3 / 4, "500 CJK glyphs: {} bytes", pack.len());
    }
}
