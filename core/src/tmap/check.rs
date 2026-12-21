//! A standalone TMAP image validator (versions 1 and 2): header and directory CRCs, every segment's CRC, layout overlaps,
//! anchor uniqueness and ASCII RNs, text entries against the POI name table, and the glyph directory. It returns
//! the manifest it can read from the image.

use crate::firmware::crc32;
use crate::tmap::anchors::{prefix_prio, AnchorRecord};
use crate::tmap::blocks;
use crate::tmap::format::{
    align4, le16, le32, Header, Seg, ANCHORS, ANCHOR_LEN, DIR_OFF, GLYPH_MAGIC, HEADER_LEN, HYDA, POI, RAIL, RESA,
    ROADS, SEGMENTS, TEXT, TILE_LEN,
};
use crate::tmap::layers::{self, CANONICAL_CLASSES};
use crate::tmap::manifest::{
    Bbox, ClassMode, GlyphManifest, LayerLens, Manifest, SegInfo, SizeTable, TileManifest, TileSegments,
};
use crate::tmap::pinyin;
use std::collections::HashSet;

fn seg_info(s: Seg) -> SegInfo {
    SegInfo { off: s.off, len: s.len, crc: s.crc }
}

struct GlyphInfo {
    ascent: u16,
    descent: u16,
    advances: Vec<u8>,
}

/// Decodes one glyph bitmap row by row with the radio's `ferrite_ui::font4::rle_row` rules and refuses one
/// that runs out of data, leaves a row short, or has bytes left over.
fn check_glyph_rle(bits: &[u8], w: u8, h: u8, i: usize) -> Result<(), String> {
    let w = w as usize;
    let mut pos = 0usize;
    for row in 0..h as usize {
        let mut x = 0usize;
        while x < w {
            let Some(&t) = bits.get(pos) else {
                return Err(format!(
                    "glyph {i}: bitmap runs out of data or leaves row {row} short ({x} of {w} pixels)"
                ));
            };
            pos += 1;
            match t >> 6 {
                0 | 1 => {
                    let n = (t & 63) as usize + 1;
                    x += n.min(w - x);
                }
                _ => {
                    let n = (t & 127) as usize + 1;
                    let need = n.div_ceil(2);
                    if pos.checked_add(need).is_none_or(|end| end > bits.len()) {
                        return Err(format!("glyph {i}: bitmap literal runs out of data in row {row}"));
                    }
                    pos += need;
                    x += n.min(w - x);
                }
            }
        }
    }
    if pos != bits.len() {
        return Err(format!("glyph {i}: bitmap has {} bytes after its {h} rows", bits.len() - pos));
    }
    Ok(())
}

fn validate_glyphs(image: &[u8], header: &Header) -> Result<GlyphInfo, String> {
    let g = header.glyph;
    let bytes = &image[g.off as usize..(g.off as usize + g.len as usize)];
    if bytes.len() < 32 {
        return Err("glyph segment: shorter than 32 bytes".into());
    }
    if bytes[..4] != GLYPH_MAGIC {
        return Err("glyph segment: no TMGL magic".into());
    }
    if le16(bytes, 4) != 1 || le16(bytes, 10) != 0 || le32(bytes, 28) != 0 {
        return Err("glyph segment: bad version or reserved field".into());
    }
    let count = le32(bytes, 12);
    if count != header.glyph_count || count == 0 || count >= 0xFFFF {
        return Err(format!("glyph segment: count {count} does not match header {}", header.glyph_count));
    }
    if le32(bytes, 16) != 32 {
        return Err("glyph segment: dir_off is not 32".into());
    }
    let data_off = le32(bytes, 20);
    let data_len = le32(bytes, 24);
    let want_off = align4(32 + 12 * count);
    if data_off != want_off {
        return Err(format!("glyph segment: data_off {data_off} is not {want_off}"));
    }
    if data_off as usize + data_len as usize != bytes.len() {
        return Err(format!(
            "glyph segment: data {data_off}+{data_len} does not end at segment length {}",
            bytes.len()
        ));
    }
    let stored_ascent = le16(bytes, 6) as i32;
    let stored_descent = le16(bytes, 8) as i32;
    let mut expected = data_off;
    let mut ascent = 0i32;
    let mut descent = 0i32;
    let mut advances = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let d = &bytes[32 + i * 12..32 + (i + 1) * 12];
        let (w, h, y, adv) = (d[0], d[1], d[3] as i8, d[4]);
        let rle_len = le16(d, 6) as u32;
        let off = le32(d, 8);
        if w == 0 || w > 32 || h == 0 || h > 32 {
            return Err(format!("glyph {i}: size {w}×{h} is outside 1..=32"));
        }
        if adv == 0 || adv > 32 {
            return Err(format!("glyph {i}: advance {adv} is outside 1..=32"));
        }
        if d[5] != 0 {
            return Err(format!("glyph {i}: reserved byte is not zero"));
        }
        if rle_len == 0 || rle_len > 256 {
            return Err(format!("glyph {i}: RLE length {rle_len} is outside 1..=256"));
        }
        if off != expected || off as u64 + rle_len as u64 > bytes.len() as u64 {
            return Err(format!("glyph {i}: bitmap offset {off} is not {expected} or is past the segment"));
        }
        check_glyph_rle(&bytes[off as usize..(off + rle_len) as usize], w, h, i)?;
        advances.push(adv);
        expected += rle_len;
        ascent = ascent.max(-(y as i32));
        descent = descent.max(h as i32 + y as i32);
    }
    if expected != data_off + data_len {
        return Err("glyph segment: data length does not match the directory".into());
    }
    if stored_ascent != ascent.max(0) || stored_descent != descent.max(0) {
        return Err(format!(
            "glyph segment: metrics ascent {stored_ascent} descent {stored_descent} disagree with the glyphs"
        ));
    }
    Ok(GlyphInfo { ascent: stored_ascent as u16, descent: stored_descent as u16, advances })
}

struct TextCheck {
    fffd_names: Vec<String>,
}

fn validate_text(
    text: &[u8],
    poi: &layers::Poi,
    n_names: usize,
    glyph_count: u32,
    glyph_advances: &[u8],
    class_mode: &[u8; 10],
    tile_label: &str,
) -> Result<TextCheck, String> {
    let mut utf8_names = vec![false; n_names];
    for p in &poi.points {
        let code = poi.classes[p.class_id];
        let ci = layers::class_index(code).ok_or_else(|| format!("{tile_label}: POI class is not canonical"))?;
        if class_mode[ci] == 1 {
            utf8_names[p.name_id] = true;
        }
    }
    let table_len = 2 * (n_names + 1);
    if text.len() < table_len || table_len > u16::MAX as usize {
        return Err(format!("{tile_label}: text segment of {} bytes cannot hold {n_names} offsets", text.len()));
    }
    let mut offs = Vec::with_capacity(n_names + 1);
    for i in 0..=n_names {
        offs.push(le16(text, i * 2));
    }
    if offs[0] as usize != table_len {
        return Err(format!("{tile_label}: first text entry starts at {}, not {table_len}", offs[0]));
    }
    if offs.windows(2).any(|w| w[0] > w[1]) || offs[n_names] as usize != text.len() {
        return Err(format!("{tile_label}: text offsets are not ordered or do not end at segment end"));
    }
    let mut fffd_names = Vec::new();
    for i in 0..n_names {
        let start = offs[i] as usize;
        let end = offs[i + 1] as usize;
        if end < start + 12 {
            return Err(format!("{tile_label}: text entry {i} is shorter than 12 bytes"));
        }
        let e = &text[start..end];
        let n_init = e[0] as usize;
        let n_glyph = e[1] as usize;
        let flags = e[2];
        if e[5] != 0 {
            return Err(format!("{tile_label}: text entry {i} reserved byte is not zero"));
        }
        if flags & !3 != 0 {
            return Err(format!("{tile_label}: text entry {i} has unknown flags {flags:#x}"));
        }
        if n_init > 16 || n_glyph > 32 {
            return Err(format!("{tile_label}: text entry {i} has n_init {n_init}, n_glyph {n_glyph}"));
        }
        let want_len = 12 + n_init + 2 * n_glyph;
        if e.len() != want_len {
            return Err(format!("{tile_label}: text entry {i} is {} bytes, not {want_len}", e.len()));
        }
        let adv = le16(e, 6);
        let poi_off = le32(e, 8);
        let name = &poi.names[i];
        if e[3] as usize != name.zh_len || e[4] as usize != name.py_len {
            return Err(format!("{tile_label}: text entry {i} lengths disagree with the POI name table"));
        }
        if e[3] >= 64 || e[4] >= 64 {
            return Err(format!(
                "{tile_label}: text entry {i} name lengths {} and {} must be below 64 (one-byte source prefixes)",
                e[3], e[4]
            ));
        }
        if poi_off != name.record_off {
            return Err(format!("{tile_label}: text entry {i} poi_off {poi_off} is not {}", name.record_off));
        }
        let expected_pinyin = poi_off as u64 + 2 + e[3] as u64;
        if name.pinyin_off as u64 != expected_pinyin {
            return Err(format!(
                "{tile_label}: text entry {i} pinyin is at {}, not poi_off + 2 + zh_len = {expected_pinyin}",
                name.pinyin_off
            ));
        }
        let has_fffd = name.zh.contains('\u{FFFD}');
        if has_fffd != (flags & 2 != 0) {
            return Err(format!("{tile_label}: text entry {i} U+FFFD flag disagrees with the name"));
        }
        if has_fffd {
            fffd_names.push(name.zh.clone());
        }
        if n_glyph == 0 {
            if flags & 1 != 0 {
                return Err(format!("{tile_label}: text entry {i} says glyphs are present but has none"));
            }
            if adv != 0 {
                return Err(format!("{tile_label}: text entry {i} has advance {adv} without glyphs"));
            }
        } else {
            if flags & 1 == 0 {
                return Err(format!("{tile_label}: text entry {i} has glyphs but the present bit is clear"));
            }
            if adv == 0 {
                return Err(format!("{tile_label}: text entry {i} has glyphs but advance 0"));
            }
        }
        let initials = &e[12..12 + n_init];
        if !initials.iter().all(|b| b.is_ascii_uppercase()) {
            return Err(format!("{tile_label}: text entry {i} initials are not upper-case ASCII"));
        }
        if initials != pinyin::initials(&name.py) {
            return Err(format!("{tile_label}: text entry {i} initials disagree with the pinyin"));
        }
        let mut glyph_adv = 0u32;
        for k in 0..n_glyph {
            let at = 12 + n_init + 2 * k;
            let id = le16(e, at);
            if id == 0xFFFF || id as u32 >= glyph_count {
                return Err(format!("{tile_label}: text entry {i} glyph {id} is outside 0..{glyph_count}"));
            }
            glyph_adv += glyph_advances[id as usize] as u32;
        }
        if glyph_adv != adv as u32 {
            return Err(format!(
                "{tile_label}: text entry {i} advance {adv} is not the sum of its glyphs' advances {glyph_adv}"
            ));
        }
        if utf8_names[i] && n_glyph == 0 {
            return Err(format!("{tile_label}: text entry {i} is used by a UTF-8 class but has no glyphs"));
        }
    }
    Ok(TextCheck { fffd_names })
}

/// Validates a TMAP image (version 1 or 2) and returns the manifest it reads.
pub fn check(image: &[u8]) -> Result<Manifest, String> {
    if image.len() < HEADER_LEN as usize {
        return Err("check: image is shorter than the 64-byte header".into());
    }
    let header = Header::decode(&image[..HEADER_LEN as usize]).map_err(|e| format!("check: {e}"))?;
    let total = header.total_len as usize;
    if image.len() < total {
        return Err(format!("check: image is {} bytes, header says total_len {total}", image.len()));
    }
    let dir_len = header.ntiles as usize * TILE_LEN as usize;
    let dir_at = DIR_OFF as usize;
    let dir_bytes = &image[dir_at..dir_at + dir_len];
    let dir_crc = crc32(dir_bytes);
    if dir_crc != header.dir_crc32 {
        return Err(format!("check: directory CRC {dir_crc:#010x} != header {:#010x}", header.dir_crc32));
    }
    let mut seen: Vec<(u32, u32)> = vec![(0, HEADER_LEN), (DIR_OFF, dir_len as u32)];
    if header.glyph.len > 0 {
        let g = header.glyph;
        if seen.iter().any(|&(o, l)| l > 0 && g.off < o.saturating_add(l) && o < g.off.saturating_add(g.len)) {
            return Err("check: glyph segment overlaps the header or directory".into());
        }
        seen.push((g.off, g.len));
    }
    let mut tiles = Vec::with_capacity(header.ntiles as usize);
    for i in 0..header.ntiles as usize {
        let t = crate::tmap::format::Tile::decode(&dir_bytes[i * 128..(i + 1) * 128])
            .map_err(|e| format!("check: tile {i}: {e}"))?;
        for k in 0..SEGMENTS {
            let s = t.seg[k];
            if !s.off.is_multiple_of(4) || s.off > header.total_len || s.off as u64 + s.len as u64 > total as u64 {
                return Err(format!(
                    "check: tile {}: segment {k} off {} len {} is out of bounds",
                    t.id_str(),
                    s.off,
                    s.len
                ));
            }
            if s.len == 0 {
                continue;
            }
            if k == ANCHORS && s.len != t.n_anchors as u32 * ANCHOR_LEN {
                return Err(format!(
                    "check: tile {}: anchors length {} != {} × {ANCHOR_LEN}",
                    t.id_str(),
                    s.len,
                    t.n_anchors
                ));
            }
            if seen.iter().any(|&(o, l)| l > 0 && s.off < o.saturating_add(l) && o < s.off.saturating_add(s.len)) {
                return Err(format!("check: tile {}: segment {k} overlaps another segment", t.id_str()));
            }
            seen.push((s.off, s.len));
        }
        tiles.push(t);
    }
    let glyph_info = if header.glyph.len > 0 {
        validate_glyphs(&image[..total], &header)?
    } else {
        GlyphInfo { ascent: 0, descent: 0, advances: Vec::new() }
    };
    // Validate the glyph segment CRC too.
    if header.glyph.len > 0 {
        let g = header.glyph;
        let crc = crc32(&image[g.off as usize..(g.off as usize + g.len as usize)]);
        if crc != g.crc {
            return Err(format!("check: glyph segment CRC {crc:#010x} != {:#010x}", g.crc));
        }
    }
    let mut tile_manifests = Vec::with_capacity(tiles.len());
    let mut size = SizeTable {
        header_dir: DIR_OFF + dir_len as u32,
        roads: 0,
        hyda: 0,
        resa: 0,
        rail: 0,
        poi: 0,
        layers: 0,
        block_index: 0,
        anchors: 0,
        text: 0,
        glyphs: header.glyph.len,
        padding: 0,
        total: header.total_len,
    };
    for t in &tiles {
        let id = t.id_str();
        let mut bytes: Vec<&[u8]> = Vec::with_capacity(SEGMENTS);
        for k in 0..SEGMENTS {
            let s = t.seg[k];
            let b = &image[s.off as usize..(s.off as usize + s.len as usize)];
            let crc = crc32(b);
            if crc != s.crc {
                return Err(format!("check: tile {id}: segment {k} CRC {crc:#010x} != {:#010x}", s.crc));
            }
            bytes.push(b);
        }
        let bbox = Bbox { x0: t.x0, y0: t.y0, x1: t.x1, y1: t.y1 };
        let (roads, block_info, layer_len) = if header.version == 2 {
            let (roads, road_counts, road_i) =
                blocks::decode_roads_blocks(bytes[ROADS], &bbox, "roads").map_err(|e| format!("check: tile {id}: {e}"))?;
            let (_, hyda_counts, hyda_i) =
                blocks::decode_polygon_blocks(bytes[HYDA], &bbox, "hyda").map_err(|e| format!("check: tile {id}: {e}"))?;
            let (_, resa_counts, resa_i) =
                blocks::decode_polygon_blocks(bytes[RESA], &bbox, "resa").map_err(|e| format!("check: tile {id}: {e}"))?;
            let info = blocks::tile_blocks(road_counts, hyda_counts, resa_counts, road_i, hyda_i, resa_i);
            size.block_index += info.index_bytes;
            let source_len = |seg_len: u32, index_bytes: u32| -> u32 { seg_len - index_bytes };
            let lens = LayerLens {
                roads: t.seg[ROADS].len - road_i + 1,
                hyda: source_len(t.seg[HYDA].len, hyda_i),
                resa: source_len(t.seg[RESA].len, resa_i),
                rail: t.seg[RAIL].len,
                poi: t.seg[POI].len,
            };
            (roads, Some(info), lens)
        } else {
            let roads = layers::decode_roads(bytes[ROADS]).map_err(|e| format!("check: tile {id}: {e}"))?;
            layers::decode_hyda(bytes[HYDA]).map_err(|e| format!("check: tile {id}: {e}"))?;
            layers::decode_resa(bytes[RESA]).map_err(|e| format!("check: tile {id}: {e}"))?;
            let lens = LayerLens {
                roads: t.seg[ROADS].len,
                hyda: t.seg[HYDA].len,
                resa: t.seg[RESA].len,
                rail: t.seg[RAIL].len,
                poi: t.seg[POI].len,
            };
            (roads, None, lens)
        };
        layers::decode_rail(bytes[RAIL]).map_err(|e| format!("check: tile {id}: {e}"))?;
        let poi = layers::decode_poi(bytes[POI]).map_err(|e| format!("check: tile {id}: {e}"))?;
        if poi.names.len() != t.n_names as usize {
            return Err(format!("check: tile {id}: text entries {} != POI names {}", t.n_names, poi.names.len()));
        }
        let anchors_bytes = bytes[ANCHORS];
        if anchors_bytes.len() != t.n_anchors as usize * ANCHOR_LEN as usize {
            return Err(format!("check: tile {id}: anchor table length mismatch"));
        }
        let mut used_ascii: HashSet<Vec<u8>> = HashSet::new();
        for ch in &roads.chains {
            for rn in ch.rn.iter().flatten() {
                let b = &roads.strings[*rn].bytes;
                if !b.is_empty() && b.len() <= 8 && b.is_ascii() {
                    used_ascii.insert(b.clone());
                }
            }
        }
        let mut seen_rn: HashSet<Vec<u8>> = HashSet::new();
        let mut prev_key: Option<(u8, u8, Vec<u8>, u16, u16)> = None;
        let bw = t.x1 as i64 - t.x0 as i64;
        let bh = t.y1 as i64 - t.y0 as i64;
        for j in 0..t.n_anchors as usize {
            let r = AnchorRecord::decode(&anchors_bytes[j * 12..(j + 1) * 12])
                .map_err(|e| format!("check: tile {id}: anchor {j}: {e}"))?;
            let len = r.rn_len as usize;
            if r.rn_off as u64 + len as u64 > bytes[ROADS].len() as u64 {
                return Err(format!("check: tile {id}: anchor {j} RN offset is outside the roads segment"));
            }
            let off = r.rn_off as usize;
            let rn = &bytes[ROADS][off..off + len];
            if !rn.is_ascii() {
                return Err(format!("check: tile {id}: anchor {j} RN is not ASCII"));
            }
            if !seen_rn.insert(rn.to_vec()) {
                return Err(format!("check: tile {id}: duplicate anchor RN \"{}\"", String::from_utf8_lossy(rn)));
            }
            if !roads.strings.iter().any(|s| s.off as usize == off && s.bytes == rn) {
                return Err(format!("check: tile {id}: anchor {j} does not point at an RN string"));
            }
            let want_prio = prefix_prio(rn);
            if r.prio != want_prio {
                return Err(format!(
                    "check: tile {id}: anchor {j} priority {} does not match RN \"{}\" ({want_prio})",
                    r.prio,
                    String::from_utf8_lossy(rn)
                ));
            }
            let key = (r.class, r.prio, rn.to_vec(), r.x_rel, r.y_rel);
            if let Some(prev) = &prev_key {
                if *prev > key {
                    return Err(format!(
                        "check: tile {id}: anchor {j} is out of (class, prio, RN, x, y) order"
                    ));
                }
            }
            prev_key = Some(key);
            if r.x_rel as i64 > bw || r.y_rel as i64 > bh {
                return Err(format!("check: tile {id}: anchor {j} lies outside the tile bbox"));
            }
        }
        if let Some(rn) = used_ascii.difference(&seen_rn).next() {
            return Err(format!(
                "check: tile {id}: no anchor record for ASCII RN \"{}\"",
                String::from_utf8_lossy(rn)
            ));
        }
        if let Some(rn) = seen_rn.difference(&used_ascii).next() {
            return Err(format!(
                "check: tile {id}: anchor RN \"{}\" is not an ASCII RN used by the tile's roads",
                String::from_utf8_lossy(rn)
            ));
        }
        let text_check = validate_text(
            bytes[TEXT],
            &poi,
            t.n_names as usize,
            header.glyph_count,
            &glyph_info.advances,
            &header.class_mode,
            &id,
        )?;
        let mut skipped: Vec<String> = Vec::new();
        let mut skipped_seen: HashSet<Vec<u8>> = HashSet::new();
        for ch in &roads.chains {
            for rn in ch.rn.iter().flatten() {
                let s = &roads.strings[*rn];
                if (s.bytes.is_empty() || s.bytes.len() > 8 || !s.bytes.is_ascii())
                    && skipped_seen.insert(s.bytes.clone())
                {
                    skipped.push(String::from_utf8_lossy(&s.bytes).into_owned());
                }
            }
        }
        let segments = TileSegments {
            roads: seg_info(t.seg[ROADS]),
            hyda: seg_info(t.seg[HYDA]),
            resa: seg_info(t.seg[RESA]),
            rail: seg_info(t.seg[RAIL]),
            poi: seg_info(t.seg[POI]),
            anchors: seg_info(t.seg[ANCHORS]),
            text: seg_info(t.seg[TEXT]),
        };
        size.roads += t.seg[ROADS].len;
        size.hyda += t.seg[HYDA].len;
        size.resa += t.seg[RESA].len;
        size.rail += t.seg[RAIL].len;
        size.poi += t.seg[POI].len;
        size.anchors += t.seg[ANCHORS].len;
        size.text += t.seg[TEXT].len;
        tile_manifests.push(TileManifest {
            id,
            bbox,
            layer_len,
            n_anchors: t.n_anchors,
            n_names: t.n_names,
            skipped_rn: skipped,
            fffd_names: text_check.fffd_names,
            segments,
            blocks: block_info,
        });
    }
    size.layers = size.roads + size.hyda + size.resa + size.rail + size.poi;
    let listed =
        size.header_dir as u64 + size.layers as u64 + size.anchors as u64 + size.text as u64 + size.glyphs as u64;
    size.padding = (header.total_len as u64).saturating_sub(listed) as u32;
    let class_modes = (0..10)
        .map(|ci| ClassMode {
            class: std::str::from_utf8(&CANONICAL_CLASSES[ci]).expect("two ASCII bytes").into(),
            mode: header.class_mode[ci],
            utf8: header.class_mode[ci] == 1,
            reason: if header.class_mode[ci] == 0 { Some("header class mode 0".into()) } else { None },
        })
        .collect();
    Ok(Manifest {
        version: header.version,
        generation: header.generation,
        total_len: header.total_len,
        image_crc32: crc32(&image[..total]),
        class_mode: header.class_mode,
        class_modes,
        glyphs: GlyphManifest {
            count: header.glyph_count,
            ascent: glyph_info.ascent,
            descent: glyph_info.descent,
            seg: seg_info(header.glyph),
        },
        tiles: tile_manifests,
        size_table: size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmap::pack::{pack, PackOptions, TileInput};

    fn empty_roads() -> Vec<u8> {
        vec![3, 0]
    }

    fn empty_poi() -> Vec<u8> {
        vec![2, 0, 0, 0]
    }

    fn simple_image() -> Vec<u8> {
        let t = TileInput {
            id: "t1".into(),
            roads: empty_roads(),
            hyda: Vec::new(),
            resa: Vec::new(),
            rail: Vec::new(),
            poi: empty_poi(),
        };
        pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap().image
    }

    fn reseal_header(img: &mut [u8]) {
        let crc = crc32(&img[..60]);
        img[60..64].copy_from_slice(&crc.to_le_bytes());
    }

    fn reseal_dir(img: &mut [u8]) {
        let ntiles = u16::from_le_bytes([img[16], img[17]]) as usize;
        let crc = crc32(&img[4096..4096 + ntiles * 128]);
        img[28..32].copy_from_slice(&crc.to_le_bytes());
        reseal_header(img);
    }

    fn put_svarint(buf: &mut Vec<u8>, v: i32) {
        let mut u = ((v << 1) ^ (v >> 31)) as u32;
        loop {
            let b = (u & 0x7F) as u8;
            u >>= 7;
            if u == 0 {
                buf.push(b);
                return;
            }
            buf.push(b | 0x80);
        }
    }

    fn tile0(img: &[u8]) -> crate::tmap::format::Tile {
        crate::tmap::format::Tile::decode(&img[4096..4224]).expect("tile 0")
    }

    fn reseal_tile_seg(img: &mut [u8], k: usize) {
        let s = tile0(img).seg[k];
        let crc = crc32(&img[s.off as usize..(s.off + s.len) as usize]);
        img[4096 + 32 + k * 12 + 8..4096 + 32 + k * 12 + 12].copy_from_slice(&crc.to_le_bytes());
        reseal_dir(img);
    }

    fn reseal_glyph(img: &mut [u8]) {
        let off = u32::from_le_bytes(img[32..36].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(img[36..40].try_into().unwrap()) as usize;
        let crc = crc32(&img[off..off + len]);
        img[40..44].copy_from_slice(&crc.to_le_bytes());
        reseal_header(img);
    }

    fn fonts() -> crate::shape::FontBook {
        crate::shape::FontBook::from_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts"))
            .expect("fonts")
    }

    fn pack_one(
        roads: Vec<u8>,
        hyda: Vec<u8>,
        resa: Vec<u8>,
        rail: Vec<u8>,
        poi: Vec<u8>,
        with_fonts: bool,
    ) -> Vec<u8> {
        let t = TileInput { id: "t1".into(), roads, hyda, resa, rail, poi };
        let opts = PackOptions { fonts: if with_fonts { Some(fonts()) } else { None }, generation: 1, format: 2 };
        pack(&[t], &opts).unwrap().image
    }

    fn square_polygon() -> Vec<u8> {
        let mut b = Vec::new();
        put_svarint(&mut b, 1);
        put_svarint(&mut b, 4);
        let pts = [(0, 0), (0, 10), (10, 10), (10, 0)];
        let (mut x, mut y) = (0, 0);
        for (nx, ny) in pts {
            put_svarint(&mut b, nx - x);
            put_svarint(&mut b, ny - y);
            x = nx;
            y = ny;
        }
        b
    }

    fn poi_with_one_name(code: &str, zh: &str, py: &str) -> Vec<u8> {
        let mut b = vec![2u8];
        put_svarint(&mut b, 1);
        put_svarint(&mut b, 2);
        b.extend_from_slice(code.as_bytes());
        put_svarint(&mut b, 1);
        put_svarint(&mut b, zh.len() as i32);
        b.extend_from_slice(zh.as_bytes());
        put_svarint(&mut b, py.len() as i32);
        b.extend_from_slice(py.as_bytes());
        put_svarint(&mut b, 1);
        put_svarint(&mut b, 0);
        put_svarint(&mut b, 0);
        put_svarint(&mut b, 10);
        put_svarint(&mut b, 10);
        b
    }

    #[test]
    fn a_packed_image_checks_and_returns_its_manifest() {
        let img = simple_image();
        let m = check(&img).unwrap();
        assert_eq!(m.total_len, img.len() as u32);
        assert_eq!(m.tiles.len(), 1);
        assert_eq!(m.tiles[0].id, "t1");
        assert_eq!(m.class_mode, [0; 10]);
        assert_eq!(m.generation, 1);
    }

    #[test]
    fn header_validity_bits_and_crcs_are_checked() {
        let good = simple_image();
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(check(&bad).unwrap_err().contains("magic"));
        let mut bad = good.clone();
        bad[4] = 3;
        assert!(check(&bad).unwrap_err().contains("version"));
        let mut bad = good.clone();
        bad[18] = 0;
        assert!(check(&bad).unwrap_err().contains("flags"));
        let mut bad = good.clone();
        bad[12] ^= 1;
        assert!(check(&bad).unwrap_err().contains("CRC"));
        let mut bad = good.clone();
        bad[4096] ^= 1;
        assert!(check(&bad).unwrap_err().contains("directory CRC"));
        let mut bad = good;
        bad.truncate(100);
        assert!(check(&bad).is_err());
    }

    #[test]
    fn overlaps_out_of_bounds_and_damaged_segments_are_refused() {
        let good = simple_image();
        let mut bad = good.clone();
        // Tile 0 roads segment starts inside the directory.
        bad[4096 + 32..4096 + 36].copy_from_slice(&(4096u32 + 64).to_le_bytes());
        reseal_dir(&mut bad);
        assert!(check(&bad).is_err());
        let mut bad = good.clone();
        // Past total_len.
        bad[4096 + 36..4096 + 40].copy_from_slice(&(good.len() as u32).to_le_bytes());
        reseal_dir(&mut bad);
        assert!(check(&bad).unwrap_err().contains("out of bounds"));
        let mut bad = good.clone();
        bad[4096 + 36..4096 + 40].copy_from_slice(&2u32.to_le_bytes());
        let off = u32::from_le_bytes(bad[4096 + 32..4096 + 36].try_into().unwrap()) as usize;
        bad[off] ^= 1;
        let err = check(&bad).unwrap_err();
        assert!(err.contains("CRC"), "{err}");
    }

    #[test]
    fn anchor_duplicates_and_non_ascii_rns_are_refused() {
        // Build a tile with two RN chains to get two anchors, then duplicate the RN or change one to non-ASCII.
        let mut roads = vec![3u8];
        let put = |b: &mut Vec<u8>, v: i32| {
            let mut u = ((v << 1) ^ (v >> 31)) as u32;
            loop {
                let x = (u & 0x7F) as u8;
                u >>= 7;
                if u == 0 {
                    b.push(x);
                    return;
                }
                b.push(x | 0x80);
            }
        };
        let strings = ["G1", "S2"];
        put(&mut roads, strings.len() as i32);
        for s in strings {
            put(&mut roads, s.len() as i32);
            roads.extend_from_slice(s.as_bytes());
        }
        for (idx, y) in [(0i32, 0i32), (1, 100)] {
            put(&mut roads, 2);
            roads.push(0);
            put(&mut roads, idx + 1);
            put(&mut roads, 0);
            put(&mut roads, y);
            put(&mut roads, 1);
            put(&mut roads, 0);
        }
        let poi = {
            let mut b = vec![2u8];
            put(&mut b, 1);
            put(&mut b, 2);
            b.extend_from_slice(b"AE");
            put(&mut b, 1);
            put(&mut b, 6);
            b.extend_from_slice("三水".as_bytes());
            put(&mut b, 7);
            b.extend_from_slice(b"Sanshui");
            put(&mut b, 1);
            put(&mut b, 0);
            put(&mut b, 0);
            put(&mut b, 50);
            put(&mut b, 50);
            b
        };
        let t = TileInput { id: "t1".into(), roads, hyda: Vec::new(), resa: Vec::new(), rail: Vec::new(), poi };
        let img = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap().image;
        assert!(check(&img).is_ok());
        let anchors_off = {
            let t = crate::tmap::format::Tile::decode(&img[4096..4224]).unwrap();
            t.seg[ANCHORS].off as usize
        };
        // Duplicate the first RN into the second record; recompute anchors CRC and directory/header.
        let mut bad = img.clone();
        let first = bad[anchors_off..anchors_off + 12].to_vec();
        bad[anchors_off + 12..anchors_off + 24].copy_from_slice(&first);
        // First fix the anchors segment CRC in directory, then directory CRC/header.
        let seg = crate::tmap::format::Tile::decode(&bad[4096..4224]).unwrap().seg[ANCHORS];
        let crc = crc32(&bad[seg.off as usize..(seg.off + seg.len) as usize]);
        bad[4096 + 32 + ANCHORS * 12 + 8..4096 + 32 + ANCHORS * 12 + 12].copy_from_slice(&crc.to_le_bytes());
        reseal_dir(&mut bad);
        assert!(check(&bad).unwrap_err().contains("duplicate"), "{}", check(&bad).unwrap_err());
        // Non-ASCII RN bytes in an anchor record (with both segment CRCs re-sealed).
        let mut bad = img;
        let decoded = crate::tmap::format::Tile::decode(&bad[4096..4224]).unwrap();
        let rn_off = u32::from_le_bytes(bad[anchors_off + 4..anchors_off + 8].try_into().unwrap()) as usize;
        let at = decoded.seg[ROADS].off as usize + rn_off;
        bad[at] = 0xC3;
        bad[at + 1] = 0xA9; // "é", valid UTF-8 source RN but not ASCII
        for k in [ROADS, ANCHORS] {
            let seg = decoded.seg[k];
            let crc = crc32(&bad[seg.off as usize..(seg.off + seg.len) as usize]);
            bad[4096 + 32 + k * 12 + 8..4096 + 32 + k * 12 + 12].copy_from_slice(&crc.to_le_bytes());
        }
        reseal_dir(&mut bad);
        assert!(check(&bad).unwrap_err().contains("ASCII"));
    }

    #[test]
    fn text_count_and_glyph_directory_are_checked() {
        let good = simple_image();
        let mut bad = good.clone();
        // Say there are two text entries though the POI table has none.
        bad[4096 + 118..4096 + 120].copy_from_slice(&2u16.to_le_bytes());
        reseal_dir(&mut bad);
        assert!(check(&bad).unwrap_err().contains("text entries"));
        // A glyph segment with a bad directory entry.
        let mut bad = good;
        let len = bad.len() as u32;
        bad[32..36].copy_from_slice(&len.to_le_bytes());
        bad[36..40].copy_from_slice(&32u32.to_le_bytes());
        bad[40..44].copy_from_slice(&0u32.to_le_bytes());
        reseal_header(&mut bad);
        assert!(check(&bad).is_err());
    }

    #[test]
    fn malformed_hyda_resa_and_rail_are_refused() {
        for (k, name) in [(HYDA, "hyda"), (RESA, "resa")] {
            let hyda = if k == HYDA { square_polygon() } else { Vec::new() };
            let resa = if k == RESA { square_polygon() } else { Vec::new() };
            let img = pack_one(empty_roads(), hyda, resa, Vec::new(), empty_poi(), false);
            assert!(check(&img).is_ok(), "{name} base");
            let mut bad = img;
            let s = tile0(&bad).seg[k];
            let at = s.off as usize;
            let rec = u32::from_le_bytes(bad[at + 8..at + 12].try_into().unwrap()) as usize;
            bad[at + rec] = 0; // feature ring count 0
            reseal_tile_seg(&mut bad, k);
            let err = check(&bad).unwrap_err();
            assert!(err.contains(name), "{err}");
        }

        let mut rail = Vec::new();
        put_svarint(&mut rail, 2);
        put_svarint(&mut rail, 0);
        put_svarint(&mut rail, 0);
        put_svarint(&mut rail, 1);
        put_svarint(&mut rail, 1);
        let img = pack_one(empty_roads(), Vec::new(), Vec::new(), rail, empty_poi(), false);
        assert!(check(&img).is_ok());
        let mut bad = img;
        let s = tile0(&bad).seg[RAIL];
        bad[s.off as usize] = 2; // chain point count 1
        reseal_tile_seg(&mut bad, RAIL);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("rail"), "{err}");
    }

    #[test]
    fn malformed_text_name_prefix_and_pinyin_location_are_refused() {
        let mut poi = vec![2u8];
        put_svarint(&mut poi, 0);
        put_svarint(&mut poi, 1);
        put_svarint(&mut poi, 3);
        poi.extend_from_slice("三".as_bytes());
        put_svarint(&mut poi, 3);
        poi.extend_from_slice(b"A B");
        put_svarint(&mut poi, 0);
        let img = pack_one(empty_roads(), Vec::new(), Vec::new(), Vec::new(), poi, false);
        assert!(check(&img).is_ok());

        let mut bad = img.clone();
        let p = tile0(&bad).seg[POI];
        let new_poi = [2u8, 0, 2, 0x86, 0x00, 0xE4, 0xB8, 0x89, 0x04, b'A', b'B', 0];
        assert_eq!(p.len as usize, new_poi.len());
        bad[p.off as usize..(p.off + p.len) as usize].copy_from_slice(&new_poi);
        // The text entry now says py_len 2 ("AB") instead of 3 ("A B").
        let text = tile0(&bad).seg[TEXT];
        let at = text.off as usize;
        let entry = at + u16::from_le_bytes([bad[at], bad[at + 1]]) as usize;
        bad[entry + 4] = 2;
        reseal_tile_seg(&mut bad, POI);
        reseal_tile_seg(&mut bad, TEXT);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("not one") || err.contains("pinyin"), "{err}");
    }

    #[test]
    fn a_glyph_bitmap_that_runs_out_of_data_is_refused() {
        let poi = poi_with_one_name("AD", "三水", "Sanshui");
        let img = pack_one(empty_roads(), Vec::new(), Vec::new(), Vec::new(), poi, true);
        assert!(check(&img).is_ok());
        let mut bad = img;
        let goff = u32::from_le_bytes(bad[32..36].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(bad[44..48].try_into().unwrap()) as usize;
        let mut chosen = None;
        for i in 0..count {
            let d = &bad[goff + 32 + i * 12..goff + 44 + i * 12];
            let w = d[0] as usize;
            let h = d[1] as usize;
            let rle_len = le16(d, 6) as usize;
            let off = le32(d, 8) as usize;
            if w * h > rle_len {
                chosen = Some((off, rle_len));
                break;
            }
        }
        let (off, rle_len) = chosen.expect("a glyph bitmap with fewer bytes than pixels");
        // 00nnnnnn tokens are one-pixel empty runs: they cannot fill w×h pixels in fewer bytes than pixels.
        for b in &mut bad[goff + off..goff + off + rle_len] {
            *b = 0;
        }
        reseal_glyph(&mut bad);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("glyph"), "{err}");
    }

    fn two_road_chains_and_unused() -> Vec<u8> {
        let mut roads = vec![3u8];
        put_svarint(&mut roads, 3);
        for s in ["G1", "G2", "G9"] {
            put_svarint(&mut roads, s.len() as i32);
            roads.extend_from_slice(s.as_bytes());
        }
        for (idx, y) in [(0i32, 0i32), (1, 10)] {
            put_svarint(&mut roads, 2);
            roads.push(0);
            put_svarint(&mut roads, idx + 1);
            put_svarint(&mut roads, 0);
            put_svarint(&mut roads, y);
            put_svarint(&mut roads, 1);
            put_svarint(&mut roads, 0);
        }
        roads
    }

    #[test]
    fn anchor_order_priority_class_and_coverage_are_checked() {
        let img = pack_one(two_road_chains_and_unused(), Vec::new(), Vec::new(), Vec::new(), empty_poi(), false);
        assert!(check(&img).is_ok());
        let ao = tile0(&img).seg[ANCHORS].off as usize;

        let mut bad = img.clone();
        bad[ao + 10] = 1; // G1's priority is 0
        reseal_tile_seg(&mut bad, ANCHORS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("priority"), "{err}");

        let mut bad = img.clone();
        let mut a = [0u8; 12];
        a.copy_from_slice(&bad[ao..ao + 12]);
        bad.copy_within(ao + 12..ao + 24, ao);
        bad[ao + 12..ao + 24].copy_from_slice(&a);
        reseal_tile_seg(&mut bad, ANCHORS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("order"), "{err}");

        let mut bad = img.clone();
        bad[ao + 9] = 3;
        reseal_tile_seg(&mut bad, ANCHORS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("class"), "{err}");

        let mut bad = img;
        let t = tile0(&bad);
        let roads_seg = t.seg[ROADS];
        let bbox = Bbox { x0: t.x0, y0: t.y0, x1: t.x1, y1: t.y1 };
        let (roads, _, _) = crate::tmap::blocks::decode_roads_blocks(
            &bad[roads_seg.off as usize..(roads_seg.off + roads_seg.len) as usize],
            &bbox,
            "roads",
        )
        .unwrap();
        let g9 = roads.strings.iter().find(|s| s.bytes == b"G9").unwrap().off;
        let rec = ao + 12; // G2's record now points at the unused G9
        bad[rec + 4..rec + 8].copy_from_slice(&g9.to_le_bytes());
        bad[rec + 8] = 2;
        bad[rec + 10] = 0;
        reseal_tile_seg(&mut bad, ANCHORS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("no anchor") || err.contains("G2"), "{err}");
    }

    #[test]
    fn advances_and_utf8_glyph_presence_are_checked() {
        let poi = poi_with_one_name("AD", "三水", "Sanshui");
        let img = pack_one(empty_roads(), Vec::new(), Vec::new(), Vec::new(), poi, true);
        assert!(check(&img).is_ok());
        let mut bad = img;
        let text = tile0(&bad).seg[TEXT];
        let at = text.off as usize;
        let entry = at + u16::from_le_bytes([bad[at], bad[at + 1]]) as usize;
        let adv = u16::from_le_bytes([bad[entry + 6], bad[entry + 7]]);
        bad[entry + 6..entry + 8].copy_from_slice(&(adv + 1).to_le_bytes());
        reseal_tile_seg(&mut bad, TEXT);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("advance"), "{err}");

        // AE fell back to pinyin (missing glyph), so its names have no glyphs; saying AE is UTF-8 must be refused.
        let poi = poi_with_one_name("AE", "三\u{10FFFF}", "San");
        let mut bad = pack_one(empty_roads(), Vec::new(), Vec::new(), Vec::new(), poi, true);
        assert!(check(&bad).is_ok());
        bad[48 + 1] = 1; // canonical class 1 is AE
        reseal_header(&mut bad);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("UTF-8") || err.contains("glyphs"), "{err}");
    }

    #[test]
    fn version_1_still_packs_and_checks_with_verbatim_layers() {
        let roads = two_road_chains_and_unused();
        let hyda = square_polygon();
        let t = TileInput {
            id: "t1".into(),
            roads: roads.clone(),
            hyda: hyda.clone(),
            resa: Vec::new(),
            rail: Vec::new(),
            poi: empty_poi(),
        };
        let img = pack(&[t], &PackOptions { fonts: None, generation: 3, format: 1 }).unwrap().image;
        assert_eq!(le16(&img, 4), 1);
        let tile = tile0(&img);
        let seg = |k: usize| {
            let s = tile.seg[k];
            &img[s.off as usize..(s.off + s.len) as usize]
        };
        assert_eq!(seg(ROADS), &roads[..]);
        assert_eq!(seg(HYDA), &hyda[..]);
        assert!(seg(RESA).is_empty());
        let m = check(&img).unwrap();
        assert_eq!(m.version, 1);
        assert_eq!(m.tiles[0].blocks, None);
        assert_eq!(m.size_table.block_index, 0);
        let fh = ferrite_core::tmap::image::Header::parse(&img[..64]).expect("radio reads version 1");
        assert_eq!(fh.ntiles, 1);
    }

    #[test]
    fn wrong_block_offsets_counts_keys_and_reach_are_refused() {
        let mut roads = vec![3u8];
        put_svarint(&mut roads, 1);
        put_svarint(&mut roads, 2);
        roads.extend_from_slice(b"G1");
        put_svarint(&mut roads, 2);
        roads.push(0);
        put_svarint(&mut roads, 1);
        put_svarint(&mut roads, 0);
        put_svarint(&mut roads, 100);
        put_svarint(&mut roads, 500);
        put_svarint(&mut roads, 0);
        let img = pack_one(roads, Vec::new(), Vec::new(), Vec::new(), empty_poi(), false);
        assert!(check(&img).is_ok());
        let s = tile0(&img).seg[ROADS];
        let e = s.off as usize + 8;
        let off = u32::from_le_bytes(img[e..e + 4].try_into().unwrap());
        let reach = u16::from_le_bytes(img[e + 6..e + 8].try_into().unwrap());
        assert_eq!(reach, 125, "the 500-wide chain extends 125 past its 375-wide block");

        let mut bad = img.clone();
        bad[e..e + 4].copy_from_slice(&(off + 1).to_le_bytes());
        reseal_tile_seg(&mut bad, ROADS);
        assert!(check(&bad).is_err(), "wrong offset");

        let mut bad = img.clone();
        bad[e + 4..e + 6].copy_from_slice(&0u16.to_le_bytes());
        reseal_tile_seg(&mut bad, ROADS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("count"), "{err}");

        let mut bad = img.clone();
        bad[e + 8..e + 12].copy_from_slice(&1u32.to_le_bytes());
        reseal_tile_seg(&mut bad, ROADS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("key"), "{err}");

        let mut bad = img.clone();
        bad[e + 6..e + 8].copy_from_slice(&(reach - 1).to_le_bytes());
        reseal_tile_seg(&mut bad, ROADS);
        let err = check(&bad).unwrap_err();
        assert!(err.contains("reach"), "{err}");

        // A larger reach is safe (the reader only needs at least the real reach).
        let mut ok = img;
        ok[e + 6..e + 8].copy_from_slice(&(reach + 1).to_le_bytes());
        reseal_tile_seg(&mut ok, ROADS);
        assert!(check(&ok).is_ok());
    }

    #[test]
    fn empty_version_2_layer_segment_has_one_empty_block() {
        let t = TileInput {
            id: "t1".into(),
            roads: empty_roads(),
            hyda: Vec::new(),
            resa: Vec::new(),
            rail: Vec::new(),
            poi: empty_poi(),
        };
        let img = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap().image;
        let m = check(&img).unwrap();
        assert_eq!(m.version, 2);
        let tile = tile0(&img);
        for (k, name) in [(ROADS, "roads"), (HYDA, "hyda"), (RESA, "resa")] {
            let s = tile.seg[k];
            let seg = &img[s.off as usize..(s.off + s.len) as usize];
            assert_eq!(le16(seg, 0), 1, "{name} nbx");
            assert_eq!(le16(seg, 2), 1, "{name} nby");
            assert_eq!(le32(seg, 4), 0, "{name} reserved");
            let e = crate::tmap::blocks::Entry::decode(&seg[8..20]);
            assert_eq!(e.off as usize, seg.len(), "{name} off");
            assert_eq!(e.count, 0, "{name} count");
            assert_eq!(e.reach, 0, "{name} reach");
            assert_eq!(e.key, 0, "{name} key");
            if k == ROADS {
                assert_eq!(seg.len(), 21, "roads also holds the empty RN string table");
                assert_eq!(seg[20], 0, "zero RN strings");
            } else {
                assert_eq!(seg.len(), 20, "{name} is only header and entry");
            }
        }
        let blocks = m.tiles[0].blocks.unwrap();
        assert_eq!((blocks.roads.nbx, blocks.roads.nby), (1, 1));
        assert_eq!((blocks.hyda.nbx, blocks.hyda.nby), (1, 1));
        assert_eq!((blocks.resa.nbx, blocks.resa.nby), (1, 1));
        assert_eq!(blocks.index_bytes, 3 * 20);
    }
}
