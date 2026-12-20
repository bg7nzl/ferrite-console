//! A standalone TMAP v1 image validator: header and directory CRCs, every segment's CRC, layout overlaps,
//! anchor uniqueness and ASCII RNs, text entries against the POI name table, and the glyph directory. It returns
//! the manifest it can read from the image.

use crate::firmware::crc32;
use crate::tmap::anchors::AnchorRecord;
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

fn validate_glyphs(image: &[u8], header: &Header) -> Result<(u16, u16), String> {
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
    Ok((stored_ascent as u16, stored_descent as u16))
}

struct TextCheck {
    fffd_names: Vec<String>,
}

fn validate_text(
    text: &[u8],
    poi: &layers::Poi,
    n_names: usize,
    glyph_count: u32,
    tile_label: &str,
) -> Result<TextCheck, String> {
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
        if poi_off != name.record_off {
            return Err(format!("{tile_label}: text entry {i} poi_off {poi_off} is not {}", name.record_off));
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
        for k in 0..n_glyph {
            let at = 12 + n_init + 2 * k;
            let id = le16(e, at);
            if id == 0xFFFF || id as u32 >= glyph_count {
                return Err(format!("{tile_label}: text entry {i} glyph {id} is outside 0..{glyph_count}"));
            }
        }
    }
    Ok(TextCheck { fffd_names })
}

/// Validates a TMAP v1 image and returns the manifest it reads.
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
    let (glyph_ascent, glyph_descent) =
        if header.glyph.len > 0 { validate_glyphs(&image[..total], &header)? } else { (0, 0) };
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
        let roads = layers::decode_roads(bytes[ROADS]).map_err(|e| format!("check: tile {id}: {e}"))?;
        let poi = layers::decode_poi(bytes[POI]).map_err(|e| format!("check: tile {id}: {e}"))?;
        if poi.names.len() != t.n_names as usize {
            return Err(format!("check: tile {id}: text entries {} != POI names {}", t.n_names, poi.names.len()));
        }
        let anchors_bytes = bytes[ANCHORS];
        if anchors_bytes.len() != t.n_anchors as usize * ANCHOR_LEN as usize {
            return Err(format!("check: tile {id}: anchor table length mismatch"));
        }
        let mut seen_rn: HashSet<Vec<u8>> = HashSet::new();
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
            if r.x_rel as i64 > bw || r.y_rel as i64 > bh {
                return Err(format!("check: tile {id}: anchor {j} lies outside the tile bbox"));
            }
        }
        let text_check = validate_text(bytes[TEXT], &poi, t.n_names as usize, header.glyph_count, &id)?;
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
            bbox: Bbox { x0: t.x0, y0: t.y0, x1: t.x1, y1: t.y1 },
            layer_len: LayerLens {
                roads: t.seg[ROADS].len,
                hyda: t.seg[HYDA].len,
                resa: t.seg[RESA].len,
                rail: t.seg[RAIL].len,
                poi: t.seg[POI].len,
            },
            n_anchors: t.n_anchors,
            n_names: t.n_names,
            skipped_rn: skipped,
            fffd_names: text_check.fffd_names,
            segments,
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
        generation: header.generation,
        total_len: header.total_len,
        image_crc32: crc32(&image[..total]),
        class_mode: header.class_mode,
        class_modes,
        glyphs: GlyphManifest {
            count: header.glyph_count,
            ascent: glyph_ascent,
            descent: glyph_descent,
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
        pack(&[t], &PackOptions { fonts: None, generation: 1 }).unwrap().image
    }

    fn reseal_header(img: &mut [u8]) {
        let crc = crc32(&img[..60]);
        img[60..64].copy_from_slice(&crc.to_le_bytes());
    }

    fn reseal_dir(img: &mut [u8]) {
        let crc = crc32(&img[4096..4096 + 128]);
        img[28..32].copy_from_slice(&crc.to_le_bytes());
        reseal_header(img);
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
        bad[4] = 2;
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
        let img = pack(&[t], &PackOptions { fonts: None, generation: 1 }).unwrap().image;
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
}
