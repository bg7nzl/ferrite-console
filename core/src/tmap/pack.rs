//! The TMAP packer (`TMAP_FORMAT.md` §5): bytes of five source layers in, one complete image and its manifest
//! out. Version 2 (the default) stores roads, hyda and resa in blocks; version 1 keeps them verbatim. No
//! filesystem, so it runs in the browser or native apps alike.

use crate::firmware::crc32;
use crate::shape::{FontBook, Shaper};
use crate::tmap::anchors;
use crate::tmap::blocks;
use crate::tmap::format::{
    Header, Seg, Tile, ANCHORS, DIR_OFF, HEADER_LEN, HYDA, IMAGE_MAX, MAX_TILES, POI, RAIL, RESA, ROADS, SEGMENTS,
    TEXT, TILE_LEN, VERSION, VERSION_MIN,
};
use crate::tmap::glyphs::{GlyphData, GlyphTable, MAX_NAME_GLYPHS};
use crate::tmap::layers::{self, CANONICAL_CLASSES, PRIORITY_ORDER};
use crate::tmap::manifest::{
    Bbox, ClassMode, GlyphManifest, LayerLens, Manifest, SegInfo, SizeTable, TileBlocks, TileManifest, TileSegments,
};
use crate::tmap::pinyin;
use std::collections::{BTreeSet, HashMap, HashSet};

/// One tile's five source layer files, byte for byte.
#[derive(Clone, Debug)]
pub struct TileInput {
    pub id: String,
    pub roads: Vec<u8>,
    pub hyda: Vec<u8>,
    pub resa: Vec<u8>,
    pub rail: Vec<u8>,
    pub poi: Vec<u8>,
}

/// Packer options: the Console fonts, the writer's generation counter and the image format version
/// (2 by default; 1 keeps the v1 verbatim layer segments).
#[derive(Clone, Debug)]
pub struct PackOptions {
    pub fonts: Option<FontBook>,
    pub generation: u32,
    pub format: u16,
}

/// The packed image bytes and the manifest describing them.
#[derive(Clone, Debug)]
pub struct Packed {
    pub image: Vec<u8>,
    pub manifest: Manifest,
}

struct BlockLayerBytes {
    roads: Vec<u8>,
    hyda: Vec<u8>,
    resa: Vec<u8>,
}

struct DecodedTile {
    id: String,
    bbox: Bbox,
    poi: layers::Poi,
    layer_len: LayerLens,
    anchor_count: usize,
    anchor_bytes: Vec<u8>,
    skipped_rn: Vec<String>,
    initials: Vec<Vec<u8>>,
    fffd_names: Vec<String>,
    block_layers: Option<BlockLayerBytes>,
    blocks: Option<TileBlocks>,
}

struct RenderedName {
    glyphs: Vec<GlyphData>,
    adv: u16,
}

struct Plan {
    total_len: u64,
    tile_segs: Vec<[Seg; SEGMENTS]>,
    glyph_seg: Seg,
    text_segs: Vec<Vec<u8>>,
    glyph_bytes: Vec<u8>,
    glyph_count: u32,
    ascent: u16,
    descent: u16,
}

fn align4_u64(n: u64) -> u64 {
    (n + 3) & !3
}

fn seg_info(s: Seg) -> SegInfo {
    SegInfo { off: s.off, len: s.len, crc: s.crc }
}

fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 12 {
        return Err(format!("tile id {id:?} must be 1..=12 bytes"));
    }
    if !id.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Err(format!("tile id {id:?} is not printable ASCII"));
    }
    Ok(())
}

fn pad_id(id: &str) -> Result<[u8; 12], String> {
    check_id(id)?;
    let mut out = [0u8; 12];
    out[..id.len()].copy_from_slice(id.as_bytes());
    Ok(out)
}

fn include(bbox: &mut Option<(i32, i32, i32, i32)>, p: (i32, i32)) {
    *bbox = Some(match *bbox {
        None => (p.0, p.1, p.0, p.1),
        Some((x0, y0, x1, y1)) => (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1)),
    });
}

fn render_with_shaper(zh: &str, shaper: &mut Shaper<'_>) -> Result<RenderedName, String> {
    let text = zh.replace('\u{FFFD}', "?");
    for c in text.chars() {
        if !shaper.has_glyph(c) {
            return Err(format!("missing glyph U+{:04X} in \"{zh}\"", c as u32));
        }
    }
    let label = shaper.shape_label(&text)?;
    if label.len() > MAX_NAME_GLYPHS {
        return Err(format!("{} glyphs in \"{zh}\" is more than {MAX_NAME_GLYPHS}", label.len()));
    }
    let mut glyphs = Vec::with_capacity(label.len());
    let mut adv = 0u16;
    for g in label {
        let data = GlyphData::from_label(g)?;
        adv = adv.checked_add(data.adv as u16).ok_or_else(|| format!("advance of \"{zh}\" overflows u16"))?;
        glyphs.push(data);
    }
    Ok(RenderedName { glyphs, adv })
}

fn ensure_rendered<'a>(
    zh: &str,
    shaper: &mut Option<Shaper<'a>>,
    cache: &mut HashMap<String, Result<RenderedName, String>>,
) {
    if cache.contains_key(zh) {
        return;
    }
    let res = match shaper.as_mut() {
        Some(s) => render_with_shaper(zh, s),
        None => Err("no fonts loaded".into()),
    };
    cache.insert(zh.to_string(), res);
}

fn class_render_failure(
    ci: usize,
    class_names: &[BTreeSet<(usize, usize)>; 10],
    decoded: &[DecodedTile],
    shaper: &mut Option<Shaper<'_>>,
    cache: &mut HashMap<String, Result<RenderedName, String>>,
) -> Option<String> {
    for &(ti, nid) in &class_names[ci] {
        let zh = &decoded[ti].poi.names[nid].zh;
        ensure_rendered(zh, shaper, cache);
        if let Some(Err(e)) = cache.get(zh) {
            return Some(format!("{zh}: {e}"));
        }
    }
    None
}

fn plan_layout(
    tiles: &[TileInput],
    decoded: &[DecodedTile],
    modes: &[u8; 10],
    class_names: &[BTreeSet<(usize, usize)>; 10],
    renders: &HashMap<String, Result<RenderedName, String>>,
) -> Result<Plan, String> {
    let mut utf8_names: HashSet<String> = HashSet::new();
    for ci in 0..10 {
        if modes[ci] == 1 {
            for &(ti, nid) in &class_names[ci] {
                utf8_names.insert(decoded[ti].poi.names[nid].zh.clone());
            }
        }
    }
    let mut glyph_table = GlyphTable::new();
    let mut text_segs: Vec<Vec<u8>> = Vec::with_capacity(decoded.len());
    for dt in decoded {
        let names = &dt.poi.names;
        let mut entries: Vec<Vec<u8>> = Vec::with_capacity(names.len());
        for (nid, name) in names.iter().enumerate() {
            let initials = &dt.initials[nid];
            let mut n_glyph = 0u8;
            let mut flags = 0u8;
            let mut adv = 0u16;
            let mut ids: Vec<u16> = Vec::new();
            if utf8_names.contains(&name.zh) {
                let rendered = match renders.get(&name.zh) {
                    Some(Ok(r)) => r,
                    Some(Err(e)) => {
                        return Err(format!("tile {}: name \"{}\" failed after UTF-8 acceptance: {e}", dt.id, name.zh));
                    }
                    None => return Err(format!("tile {}: name \"{}\" was not rendered", dt.id, name.zh)),
                };
                for g in &rendered.glyphs {
                    ids.push(glyph_table.insert(g)?);
                }
                if ids.len() > MAX_NAME_GLYPHS {
                    return Err(format!("tile {}: name \"{}\" has {} glyphs", dt.id, name.zh, ids.len()));
                }
                n_glyph = ids.len() as u8;
                adv = rendered.adv;
                if n_glyph > 0 {
                    flags |= 1;
                }
            }
            if name.zh.contains('\u{FFFD}') {
                flags |= 2;
            }
            let zh_len = u8::try_from(name.zh_len).map_err(|_| format!("tile {}: zh_len too large", dt.id))?;
            let py_len = u8::try_from(name.py_len).map_err(|_| format!("tile {}: py_len too large", dt.id))?;
            let n_init = u8::try_from(initials.len()).map_err(|_| format!("tile {}: initials too long", dt.id))?;
            let mut e = Vec::with_capacity(12 + initials.len() + ids.len() * 2);
            e.push(n_init);
            e.push(n_glyph);
            e.push(flags);
            e.push(zh_len);
            e.push(py_len);
            e.push(0);
            e.extend_from_slice(&adv.to_le_bytes());
            e.extend_from_slice(&name.record_off.to_le_bytes());
            e.extend_from_slice(initials);
            for id in ids {
                e.extend_from_slice(&id.to_le_bytes());
            }
            entries.push(e);
        }
        let n = names.len();
        let table_len = 2 * (n + 1);
        if table_len > u16::MAX as usize {
            return Err(format!("tile {}: text table header too long", dt.id));
        }
        let mut offsets: Vec<u16> = Vec::with_capacity(n + 1);
        let mut cur = table_len;
        offsets.push(cur as u16);
        for e in &entries {
            cur = cur.checked_add(e.len()).ok_or_else(|| format!("tile {}: text table overflows", dt.id))?;
            if cur > u16::MAX as usize {
                return Err(format!("tile {}: text table is {cur} bytes, offsets are u16", dt.id));
            }
            offsets.push(cur as u16);
        }
        let mut seg = Vec::with_capacity(cur);
        for off in offsets {
            seg.extend_from_slice(&off.to_le_bytes());
        }
        for e in entries {
            seg.extend_from_slice(&e);
        }
        text_segs.push(seg);
    }
    let encoded = glyph_table.encode()?;
    let mut tile_segs: Vec<[Seg; SEGMENTS]> = Vec::with_capacity(decoded.len());
    let mut off: u64 = DIR_OFF as u64 + decoded.len() as u64 * TILE_LEN as u64;
    for (ti, dt) in decoded.iter().enumerate() {
        let bl = dt.block_layers.as_ref();
        let lens = [
            bl.map_or(tiles[ti].roads.len(), |b| b.roads.len()),
            bl.map_or(tiles[ti].hyda.len(), |b| b.hyda.len()),
            bl.map_or(tiles[ti].resa.len(), |b| b.resa.len()),
            tiles[ti].rail.len(),
            tiles[ti].poi.len(),
            dt.anchor_bytes.len(),
            text_segs[ti].len(),
        ];
        let mut segs = [Seg::NONE; SEGMENTS];
        for (k, len) in lens.into_iter().enumerate() {
            off = align4_u64(off);
            let off32 = u32::try_from(off).map_err(|_| format!("tile {}: image offset overflows u32", dt.id))?;
            let len32 = u32::try_from(len).map_err(|_| format!("tile {}: segment overflows u32", dt.id))?;
            segs[k] = Seg { off: off32, len: len32, crc: 0 };
            off += len as u64;
        }
        tile_segs.push(segs);
    }
    let glyph_off = align4_u64(off);
    let glyph_len = encoded.bytes.len();
    let total_len = align4_u64(glyph_off + glyph_len as u64);
    let glyph_seg = Seg {
        off: u32::try_from(glyph_off).map_err(|_| "glyph offset overflows u32".to_string())?,
        len: u32::try_from(glyph_len).map_err(|_| "glyph segment overflows u32".to_string())?,
        crc: 0,
    };
    Ok(Plan {
        total_len,
        tile_segs,
        glyph_seg,
        text_segs,
        glyph_bytes: encoded.bytes,
        glyph_count: encoded.count,
        ascent: encoded.ascent,
        descent: encoded.descent,
    })
}

/// Packs a set of tiles into a TMAP image (version `opts.format`) and its manifest (`TMAP_FORMAT.md` §5).
pub fn pack(tiles: &[TileInput], opts: &PackOptions) -> Result<Packed, String> {
    if !(VERSION_MIN..=VERSION).contains(&opts.format) {
        return Err(format!("format {} is not {VERSION_MIN}..={VERSION}", opts.format));
    }
    if tiles.len() > MAX_TILES as usize {
        return Err(format!("{} tiles, at most {MAX_TILES}", tiles.len()));
    }
    let mut decoded: Vec<DecodedTile> = Vec::with_capacity(tiles.len());
    for t in tiles {
        check_id(&t.id)?;
        let id = t.id.clone();
        let roads = layers::decode_roads(&t.roads).map_err(|e| format!("tile {id}: {e}"))?;
        let hyda = layers::decode_hyda(&t.hyda).map_err(|e| format!("tile {id}: {e}"))?;
        let resa = layers::decode_resa(&t.resa).map_err(|e| format!("tile {id}: {e}"))?;
        let rail = layers::decode_rail(&t.rail).map_err(|e| format!("tile {id}: {e}"))?;
        let poi = layers::decode_poi(&t.poi).map_err(|e| format!("tile {id}: {e}"))?;
        let mut bbox_opt: Option<(i32, i32, i32, i32)> = None;
        for chain in &roads.chains {
            for &p in &chain.points {
                include(&mut bbox_opt, p);
            }
        }
        for poly in [&hyda, &resa] {
            for f in &poly.features {
                for ring in &f.rings {
                    for &p in ring {
                        include(&mut bbox_opt, p);
                    }
                }
            }
        }
        for chain in &rail.chains {
            for &p in chain {
                include(&mut bbox_opt, p);
            }
        }
        for p in &poi.points {
            include(&mut bbox_opt, (p.x, p.y));
        }
        let bbox = match bbox_opt {
            Some((x0, y0, x1, y1)) => Bbox { x0, y0, x1, y1 },
            None => Bbox { x0: 0, y0: 0, x1: 0, y1: 0 },
        };
        if (bbox.x1 as i64 - bbox.x0 as i64) > 0xFFFF || (bbox.y1 as i64 - bbox.y0 as i64) > 0xFFFF {
            return Err(format!(
                "tile {id}: bbox ({},{})..({},{}) exceeds 65,535 grid units",
                bbox.x0, bbox.y0, bbox.x1, bbox.y1
            ));
        }
        for (i, name) in poi.names.iter().enumerate() {
            let expected = name.record_off as usize + 2 + name.zh_len;
            if name.pinyin_off as usize != expected {
                return Err(format!(
                    "tile {id}: POI name {i} ({:?}) length prefixes are not one byte each (zh_len {}, pinyin at {}, expected {expected})",
                    name.zh, name.zh_len, name.pinyin_off
                ));
            }
        }
        let anchor_result = anchors::build(&roads, bbox.x0, bbox.y0);
        let anchor_count = anchor_result.records.len();
        u16::try_from(anchor_count).map_err(|_| format!("tile {id}: too many anchors"))?;
        let mut anchor_records = anchor_result.records;
        let mut block_layers: Option<BlockLayerBytes> = None;
        let mut block_info: Option<TileBlocks> = None;
        if opts.format == 2 {
            let road_layout = layers::road_layout(&t.roads).map_err(|e| format!("tile {id}: {e}"))?;
            let road_blocks = blocks::encode_roads(&bbox, &roads, &t.roads, &road_layout, "roads")
                .map_err(|e| format!("tile {id}: {e}"))?;
            let hyda_ranges = layers::polygon_ranges(&t.hyda).map_err(|e| format!("tile {id}: hyda: {e}"))?;
            let hyda_blocks = blocks::encode_polygons(&bbox, &hyda, &t.hyda, &hyda_ranges, "hyda")
                .map_err(|e| format!("tile {id}: {e}"))?;
            let resa_ranges = layers::polygon_ranges(&t.resa).map_err(|e| format!("tile {id}: resa: {e}"))?;
            let resa_blocks = blocks::encode_polygons(&bbox, &resa, &t.resa, &resa_ranges, "resa")
                .map_err(|e| format!("tile {id}: {e}"))?;
            for r in &mut anchor_records {
                let old = r.rn_off.checked_sub(1).ok_or_else(|| format!("tile {id}: anchor RN offset is zero"))?;
                r.rn_off = road_blocks
                    .table_off
                    .checked_add(old)
                    .ok_or_else(|| format!("tile {id}: anchor RN offset overflows u32"))?;
            }
            block_info = Some(blocks::tile_blocks(
                road_blocks.counts,
                hyda_blocks.counts,
                resa_blocks.counts,
                road_blocks.index_bytes,
                hyda_blocks.index_bytes,
                resa_blocks.index_bytes,
            ));
            block_layers = Some(BlockLayerBytes {
                roads: road_blocks.bytes,
                hyda: hyda_blocks.bytes,
                resa: resa_blocks.bytes,
            });
        }
        let anchor_bytes = anchors::encode_records(&anchor_records);
        let initials = poi.names.iter().map(|n| pinyin::initials(&n.py)).collect();
        let fffd_names = poi.names.iter().filter(|n| n.zh.contains('\u{FFFD}')).map(|n| n.zh.clone()).collect();
        let layer_len = LayerLens {
            roads: u32::try_from(t.roads.len()).map_err(|_| format!("tile {id}: roads too long"))?,
            hyda: u32::try_from(t.hyda.len()).map_err(|_| format!("tile {id}: hyda too long"))?,
            resa: u32::try_from(t.resa.len()).map_err(|_| format!("tile {id}: resa too long"))?,
            rail: u32::try_from(t.rail.len()).map_err(|_| format!("tile {id}: rail too long"))?,
            poi: u32::try_from(t.poi.len()).map_err(|_| format!("tile {id}: poi too long"))?,
        };
        decoded.push(DecodedTile {
            id,
            bbox,
            poi,
            layer_len,
            anchor_count,
            anchor_bytes,
            skipped_rn: anchor_result.skipped,
            initials,
            fffd_names,
            block_layers,
            blocks: block_info,
        });
    }

    let mut class_names: [BTreeSet<(usize, usize)>; 10] = std::array::from_fn(|_| BTreeSet::new());
    let mut has_poi = [false; 10];
    for (ti, dt) in decoded.iter().enumerate() {
        for p in &dt.poi.points {
            let ci = layers::class_index(dt.poi.classes[p.class_id]).expect("checked by decode_poi");
            has_poi[ci] = true;
            class_names[ci].insert((ti, p.name_id));
        }
    }
    let mut shaper = opts.fonts.as_ref().map(Shaper::new);
    let mut renders: HashMap<String, Result<RenderedName, String>> = HashMap::new();
    let mut modes = [0u8; 10];
    let mut reasons: [Option<String>; 10] = std::array::from_fn(|_| None);
    for (ci, has) in has_poi.iter().enumerate() {
        if !has {
            reasons[ci] = Some("no POI".into());
        }
    }
    for &ci in &PRIORITY_ORDER {
        if !has_poi[ci] {
            continue;
        }
        let mut fail = class_render_failure(ci, &class_names, &decoded, &mut shaper, &mut renders);
        if fail.is_none() {
            modes[ci] = 1;
            match plan_layout(tiles, &decoded, &modes, &class_names, &renders) {
                Ok(plan) if plan.total_len <= IMAGE_MAX as u64 => {}
                Ok(plan) => {
                    modes[ci] = 0;
                    fail = Some(format!("image would be {} bytes, over {IMAGE_MAX}", plan.total_len));
                }
                Err(e) => {
                    modes[ci] = 0;
                    fail = Some(format!("layout: {e}"));
                }
            }
        }
        if let Some(r) = fail {
            modes[ci] = 0;
            if ci == 0 {
                return Err(format!("AD must be UTF-8: {r}"));
            }
            reasons[ci] = Some(r);
        }
    }
    let plan = plan_layout(tiles, &decoded, &modes, &class_names, &renders).map_err(|e| format!("layout: {e}"))?;
    if plan.total_len > IMAGE_MAX as u64 {
        return Err(format!("image would be {} bytes, over {IMAGE_MAX}", plan.total_len));
    }
    let total = plan.total_len as u32;
    let dir_len = decoded.len() as u32 * TILE_LEN;
    let glyph_crc = crc32(&plan.glyph_bytes);
    let glyph_seg = Seg { off: plan.glyph_seg.off, len: plan.glyph_bytes.len() as u32, crc: glyph_crc };
    let mut image = vec![0xFFu8; total as usize];
    let mut tile_entries = Vec::with_capacity(decoded.len());
    let mut tile_manifests = Vec::with_capacity(decoded.len());
    let mut size = SizeTable {
        header_dir: DIR_OFF + dir_len,
        roads: 0,
        hyda: 0,
        resa: 0,
        rail: 0,
        poi: 0,
        layers: 0,
        block_index: 0,
        anchors: 0,
        text: 0,
        glyphs: 0,
        padding: 0,
        total,
    };
    for (ti, dt) in decoded.iter().enumerate() {
        let mut segs = plan.tile_segs[ti];
        let bl = dt.block_layers.as_ref();
        let srcs: [&[u8]; 5] = [
            bl.map_or(&tiles[ti].roads[..], |b| &b.roads[..]),
            bl.map_or(&tiles[ti].hyda[..], |b| &b.hyda[..]),
            bl.map_or(&tiles[ti].resa[..], |b| &b.resa[..]),
            &tiles[ti].rail[..],
            &tiles[ti].poi[..],
        ];
        for (k, src) in srcs.iter().enumerate() {
            let s = segs[k];
            let start = s.off as usize;
            image[start..start + src.len()].copy_from_slice(src);
            segs[k].crc = crc32(src);
        }
        {
            let s = segs[ANCHORS];
            let start = s.off as usize;
            image[start..start + dt.anchor_bytes.len()].copy_from_slice(&dt.anchor_bytes);
            segs[ANCHORS].crc = crc32(&dt.anchor_bytes);
        }
        {
            let s = segs[TEXT];
            let text = &plan.text_segs[ti];
            let start = s.off as usize;
            image[start..start + text.len()].copy_from_slice(text);
            segs[TEXT].crc = crc32(text);
        }
        let n_anchors = u16::try_from(dt.anchor_count).map_err(|_| format!("tile {}: too many anchors", dt.id))?;
        let n_names = u16::try_from(dt.poi.names.len()).map_err(|_| format!("tile {}: too many names", dt.id))?;
        tile_entries.push(Tile {
            id: pad_id(&dt.id)?,
            x0: dt.bbox.x0,
            y0: dt.bbox.y0,
            x1: dt.bbox.x1,
            y1: dt.bbox.y1,
            seg: segs,
            n_anchors,
            n_names,
        });
        size.roads += segs[ROADS].len;
        size.hyda += segs[HYDA].len;
        size.resa += segs[RESA].len;
        size.rail += segs[RAIL].len;
        size.poi += segs[POI].len;
        size.anchors += segs[ANCHORS].len;
        size.text += segs[TEXT].len;
        let blocks_info = dt.blocks;
        if let Some(b) = blocks_info {
            size.block_index += b.index_bytes;
        }
        let segments = TileSegments {
            roads: seg_info(segs[ROADS]),
            hyda: seg_info(segs[HYDA]),
            resa: seg_info(segs[RESA]),
            rail: seg_info(segs[RAIL]),
            poi: seg_info(segs[POI]),
            anchors: seg_info(segs[ANCHORS]),
            text: seg_info(segs[TEXT]),
        };
        tile_manifests.push(TileManifest {
            id: dt.id.clone(),
            bbox: dt.bbox,
            layer_len: dt.layer_len,
            n_anchors,
            n_names,
            skipped_rn: dt.skipped_rn.clone(),
            fffd_names: dt.fffd_names.clone(),
            segments,
            blocks: blocks_info,
        });
    }
    if !plan.glyph_bytes.is_empty() {
        let start = glyph_seg.off as usize;
        image[start..start + plan.glyph_bytes.len()].copy_from_slice(&plan.glyph_bytes);
    }
    let mut dir = Vec::with_capacity(dir_len as usize);
    for t in &tile_entries {
        dir.extend_from_slice(&t.encode());
    }
    let dir_crc = crc32(&dir);
    let dir_at = DIR_OFF as usize;
    image[dir_at..dir_at + dir.len()].copy_from_slice(&dir);
    let header = Header {
        version: opts.format,
        total_len: total,
        generation: opts.generation,
        ntiles: decoded.len() as u16,
        flags: 1,
        dir_crc32: dir_crc,
        glyph: glyph_seg,
        glyph_count: plan.glyph_count,
        class_mode: modes,
    };
    image[..HEADER_LEN as usize].copy_from_slice(&header.encode());
    let image_crc32 = crc32(&image[..total as usize]);
    size.layers = size.roads + size.hyda + size.resa + size.rail + size.poi;
    size.glyphs = glyph_seg.len;
    let listed =
        size.header_dir as u64 + size.layers as u64 + size.anchors as u64 + size.text as u64 + size.glyphs as u64;
    size.padding = (total as u64).saturating_sub(listed) as u32;
    let class_modes = (0..10)
        .map(|ci| ClassMode {
            class: std::str::from_utf8(&CANONICAL_CLASSES[ci]).expect("two ASCII bytes").into(),
            mode: modes[ci],
            utf8: modes[ci] == 1,
            reason: reasons[ci].clone(),
        })
        .collect();
    let manifest = Manifest {
        version: opts.format,
        generation: opts.generation,
        total_len: total,
        image_crc32,
        class_mode: modes,
        class_modes,
        glyphs: GlyphManifest {
            count: plan.glyph_count,
            ascent: plan.ascent,
            descent: plan.descent,
            seg: seg_info(glyph_seg),
        },
        tiles: tile_manifests,
        size_table: size,
    };
    Ok(Packed { image, manifest })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmap::check::check;
    use std::path::{Path, PathBuf};

    fn put(buf: &mut Vec<u8>, v: i32) {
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

    pub(crate) fn empty_roads() -> Vec<u8> {
        vec![3, 0]
    }

    pub(crate) fn empty_poi() -> Vec<u8> {
        vec![2, 0, 0, 0]
    }

    fn poi(classes: &[&str], names: &[(&str, &str)], points: &[(usize, usize, i32, i32)]) -> Vec<u8> {
        let mut b = vec![2u8];
        put(&mut b, classes.len() as i32);
        for c in classes {
            put(&mut b, 2);
            b.extend_from_slice(c.as_bytes());
        }
        put(&mut b, names.len() as i32);
        for (zh, py) in names {
            put(&mut b, zh.len() as i32);
            b.extend_from_slice(zh.as_bytes());
            put(&mut b, py.len() as i32);
            b.extend_from_slice(py.as_bytes());
        }
        put(&mut b, points.len() as i32);
        let (mut px, mut py) = (0, 0);
        for &(cid, nid, x, y) in points {
            put(&mut b, cid as i32);
            put(&mut b, nid as i32);
            put(&mut b, x - px);
            put(&mut b, y - py);
            px = x;
            py = y;
        }
        b
    }

    fn tile(id: &str, poi: Vec<u8>) -> TileInput {
        TileInput { id: id.into(), roads: empty_roads(), hyda: Vec::new(), resa: Vec::new(), rail: Vec::new(), poi }
    }

    fn fonts() -> FontBook {
        FontBook::from_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts")).expect("fonts")
    }

    #[test]
    fn an_empty_tile_list_is_a_valid_empty_image() {
        let packed = pack(&[], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap();
        assert_eq!(packed.image.len(), 4096);
        assert!(packed.image[64..].iter().all(|&b| b == 0xFF));
        assert_eq!(packed.manifest.total_len, 4096);
        assert_eq!(packed.manifest.glyphs.count, 0);
        assert_eq!(packed.manifest.glyphs.seg.off, 4096);
        assert_eq!(packed.manifest.glyphs.seg.len, 0);
        assert_eq!(packed.manifest.class_modes.len(), 10);
        assert!(packed.manifest.class_modes.iter().all(|c| c.mode == 0));
        let m = check(&packed.image).unwrap();
        assert_eq!(m.total_len, 4096);
        assert!(m.tiles.is_empty());
    }

    #[test]
    fn a_tile_without_poi_packs_without_fonts_and_round_trips() {
        let packed = pack(&[tile("t1", empty_poi())], &PackOptions { fonts: None, generation: 7, format: 2 }).unwrap();
        assert!(packed.image.len() <= IMAGE_MAX as usize);
        assert_eq!(check(&packed.image).unwrap().tiles.len(), 1);
        assert_eq!(packed.manifest.glyphs.count, 0);
        assert_eq!(packed.manifest.glyphs.seg.off, packed.manifest.total_len);
    }

    #[test]
    fn ad_must_be_utf8_and_a_missing_glyph_refuses() {
        // No fonts: AD has a POI, so every class fails to be UTF-8 and AD is fatal.
        let t = tile("t1", poi(&["AD"], &[("三水", "Sanshui")], &[(0, 0, 10, 10)]));
        let err = pack(std::slice::from_ref(&t), &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("AD"), "{err}");
        // With fonts, a character no font has (U+10FFFF) is a missing glyph, so AD fails too.
        let bad = tile("t1", poi(&["AD"], &[("三水\u{10FFFF}", "Sanshui")], &[(0, 0, 10, 10)]));
        let err = pack(&[bad], &PackOptions { fonts: Some(fonts()), generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("AD"), "{err}");
        assert!(err.contains("missing glyph"), "{err}");
        // AD with real names is UTF-8.
        let ok = pack(&[t], &PackOptions { fonts: Some(fonts()), generation: 1, format: 2 }).unwrap();
        assert_eq!(ok.manifest.class_modes[0].mode, 1);
        assert!(check(&ok.image).is_ok());
    }

    #[test]
    fn a_non_ad_class_falls_back_to_pinyin_as_a_whole_with_a_reason() {
        // Two names of class AE: one renders, one has a missing glyph. Whole class becomes pinyin.
        let t = tile(
            "t1",
            poi(&["AE"], &[("三水", "Sanshui"), ("坏\u{10FFFF}", "Huai")], &[(0, 0, 10, 10), (0, 1, 11, 11)]),
        );
        let p = pack(&[t], &PackOptions { fonts: Some(fonts()), generation: 1, format: 2 }).unwrap();
        let ae = p.manifest.class_modes.iter().find(|c| c.class == "AE").unwrap();
        assert_eq!((ae.mode, ae.utf8), (0, false));
        assert!(ae.reason.as_deref().unwrap().contains("missing glyph"), "{:?}", ae.reason);
        assert_eq!(p.manifest.glyphs.count, 0);
        assert!(check(&p.image).is_ok());
    }

    #[test]
    fn u_fffd_is_replaced_by_a_question_mark_and_flagged() {
        let t = tile("t1", poi(&["AE"], &[("卡子\u{FFFD}", "Kazi")], &[(0, 0, 10, 10)]));
        let p = pack(&[t], &PackOptions { fonts: Some(fonts()), generation: 1, format: 2 }).unwrap();
        let ae = p.manifest.class_modes.iter().find(|c| c.class == "AE").unwrap();
        assert_eq!(ae.mode, 1, "{:?}", ae.reason);
        assert_eq!(p.manifest.tiles[0].fffd_names, vec!["卡子\u{FFFD}".to_string()]);
        assert!(check(&p.image).is_ok());
        // The text entry has flags bit 1 set and glyphs present.
        let seg = p.manifest.tiles[0].segments.text;
        let text = &p.image[seg.off as usize..(seg.off + seg.len) as usize];
        let off0 = u16::from_le_bytes([text[0], text[1]]) as usize;
        assert_eq!(text[off0 + 2] & 2, 2);
        assert_eq!(text[off0 + 2] & 1, 1);
    }

    #[test]
    fn pack_rejects_bad_inputs() {
        // non-ASCII RN is skipped by anchors, not refused; but bad layers, bbox and ids are refused.
        let mut t = tile("t1", empty_poi());
        t.roads = vec![2, 0];
        assert!(pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err().contains("roads"));
        let t = tile("this-id-is-too-long", empty_poi());
        assert!(pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).is_err());
        let mut t = tile("t1", empty_poi());
        t.hyda = {
            let mut b = Vec::new();
            put(&mut b, 1);
            put(&mut b, 3);
            for _ in 0..3 {
                put(&mut b, 70000);
                put(&mut b, 0);
            }
            b
        };
        assert!(pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err().contains("65,535"));
        let too_many: Vec<TileInput> = (0..65).map(|i| tile(&format!("t{i}"), empty_poi())).collect();
        assert!(pack(&too_many, &PackOptions { fonts: None, generation: 1, format: 2 }).is_err());
    }

    #[test]
    fn overlong_chains_and_long_names_are_refused() {
        let mut roads = vec![3u8];
        put(&mut roads, 1);
        put(&mut roads, 2);
        roads.extend_from_slice(b"G1");
        put(&mut roads, 129);
        roads.push(0);
        put(&mut roads, 1);
        let (mut x, mut y) = (0, 0);
        for i in 0..129 {
            put(&mut roads, i - x);
            put(&mut roads, -y);
            x = i;
            y = 0;
        }
        let mut t = tile("t1", empty_poi());
        t.roads = roads;
        let err = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("128") && err.contains("roads"), "{err}");

        let mut rail = Vec::new();
        put(&mut rail, 129);
        let (mut x, mut y) = (0, 0);
        for i in 0..129 {
            put(&mut rail, i - x);
            put(&mut rail, -y);
            x = i;
            y = 0;
        }
        let mut t = tile("t1", empty_poi());
        t.rail = rail;
        let err = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("128") && err.contains("rail"), "{err}");

        let long = "a".repeat(64);
        let t = tile("t1", poi(&[], &[(&long, "A")], &[]));
        let err = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("64 or more") && err.contains("poi"), "{err}");
        let t = tile("t1", poi(&[], &[("三", &long)], &[]));
        let err = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("64 or more") && err.contains("poi"), "{err}");
    }

    #[test]
    fn budget_overflow_is_an_error_not_a_truncation() {
        // One valid 3-point ring? No: a ring with ~500k alternating points is a valid ~1 MB polygon layer.
        let n = 500_000i32;
        let mut resa = Vec::with_capacity(1_000_000);
        put(&mut resa, 1);
        put(&mut resa, n);
        put(&mut resa, 0);
        put(&mut resa, 0);
        let mut x = 0i32;
        for _ in 1..n {
            let nx = 1 - x;
            put(&mut resa, nx - x);
            put(&mut resa, 0);
            x = nx;
        }
        assert!(resa.len() > IMAGE_MAX as usize);
        let mut t = tile("t1", empty_poi());
        t.resa = resa;
        let err = pack(&[t], &PackOptions { fonts: None, generation: 1, format: 2 }).unwrap_err();
        assert!(err.contains("over"), "{err}");
    }

    fn read_real_tile(dir: &Path, id: &str) -> TileInput {
        let prefix = dir.join(id);
        let prefix = prefix.to_string_lossy();
        TileInput {
            id: id.into(),
            roads: std::fs::read(format!("{prefix}_roads_best.bin")).expect("roads"),
            hyda: std::fs::read(format!("{prefix}_water_res_hyda.bin")).expect("hyda"),
            resa: std::fs::read(format!("{prefix}_water_res_resa.bin")).expect("resa"),
            rail: std::fs::read(format!("{prefix}_rail.bin")).expect("rail"),
            poi: std::fs::read(format!("{prefix}_poi.bin")).expect("poi"),
        }
    }

    fn seg<'a>(image: &'a [u8], tile: &crate::tmap::manifest::TileManifest, s: SegInfo) -> &'a [u8] {
        let _ = tile;
        &image[s.off as usize..(s.off + s.len) as usize]
    }

    fn same_multiset<T: PartialEq>(a: &[T], b: &[T]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut used = vec![false; b.len()];
        for x in a {
            let Some(i) = b.iter().enumerate().position(|(i, y)| !used[i] && x == y) else {
                return false;
            };
            used[i] = true;
        }
        true
    }

    fn chain_record(b: &mut Vec<u8>, class: u8, rn: i32, pts: &[(i32, i32)]) {
        put(b, pts.len() as i32);
        b.push(class);
        put(b, rn);
        let (mut x, mut y) = (0, 0);
        for &(nx, ny) in pts {
            put(b, nx - x);
            put(b, ny - y);
            x = nx;
            y = ny;
        }
    }

    fn polygon_record(b: &mut Vec<u8>, rings: &[&[(i32, i32)]]) {
        put(b, rings.len() as i32);
        for ring in rings {
            put(b, ring.len() as i32);
            let (mut x, mut y) = (0, 0);
            for &(nx, ny) in *ring {
                put(b, nx - x);
                put(b, ny - y);
                x = nx;
                y = ny;
            }
        }
    }

    #[test]
    fn version_2_round_trip_keeps_every_record_as_a_multiset() {
        // Two class-0 roads: the long one sits in a later block than the short one, so block order differs.
        let mut roads = vec![3u8];
        put(&mut roads, 2);
        for s in ["G1", "S1"] {
            put(&mut roads, s.len() as i32);
            roads.extend_from_slice(s.as_bytes());
        }
        chain_record(&mut roads, 0, 1, &[(0, 800), (1000, 800)]);
        chain_record(&mut roads, 0, 1, &[(0, 100), (500, 100)]);
        chain_record(&mut roads, 1, 2, &[(0, 0), (0, 200)]);

        // Hyda: large feature in the north block, small feature in the south block, area-descending in source.
        let mut hyda = Vec::new();
        polygon_record(&mut hyda, &[&[(0, 800), (0, 1000), (300, 1000), (300, 800)]]);
        polygon_record(&mut hyda, &[&[(0, 0), (0, 100), (100, 100), (100, 0)]]);

        let mut resa = Vec::new();
        polygon_record(&mut resa, &[&[(600, 600), (600, 700), (700, 700), (700, 600)]]);

        let t = TileInput { id: "t1".into(), roads, hyda, resa, rail: Vec::new(), poi: empty_poi() };
        let packed = pack(std::slice::from_ref(&t), &PackOptions { fonts: None, generation: 5, format: 2 }).unwrap();
        let m = check(&packed.image).unwrap();
        assert_eq!(m.version, 2);
        assert_eq!(m.generation, 5);

        let tm = &m.tiles[0];
        let seg = |s: SegInfo| &packed.image[s.off as usize..(s.off + s.len) as usize];
        let src_roads = layers::decode_roads(&t.roads).unwrap();
        let src_hyda = layers::decode_hyda(&t.hyda).unwrap();
        let src_resa = layers::decode_resa(&t.resa).unwrap();

        let (img_roads, rc, ri) = blocks::decode_roads_blocks(seg(tm.segments.roads), &tm.bbox, "roads").unwrap();
        assert_eq!(
            img_roads.strings.iter().map(|s| s.bytes.clone()).collect::<Vec<_>>(),
            src_roads.strings.iter().map(|s| s.bytes.clone()).collect::<Vec<_>>()
        );
        assert!(same_multiset(&img_roads.chains, &src_roads.chains));
        assert_ne!(
            img_roads.chains.iter().map(|c| c.points.clone()).collect::<Vec<_>>(),
            src_roads.chains.iter().map(|c| c.points.clone()).collect::<Vec<_>>(),
            "the block order actually changes the record order"
        );
        let (img_hyda, hc, hi) = blocks::decode_polygon_blocks(seg(tm.segments.hyda), &tm.bbox, "hyda").unwrap();
        assert!(same_multiset(&img_hyda.features, &src_hyda.features));
        assert_ne!(
            img_hyda.features.iter().map(|f| f.rings.clone()).collect::<Vec<_>>(),
            src_hyda.features.iter().map(|f| f.rings.clone()).collect::<Vec<_>>()
        );
        let (img_resa, sc, si) = blocks::decode_polygon_blocks(seg(tm.segments.resa), &tm.bbox, "resa").unwrap();
        assert!(same_multiset(&img_resa.features, &src_resa.features));
        let blocks = tm.blocks.unwrap();
        assert_eq!((blocks.roads, blocks.hyda, blocks.resa), (rc, hc, sc));
        assert_eq!(blocks.index_bytes, ri + hi + si);
        // rail and poi stay verbatim in version 2.
        assert_eq!(seg(tm.segments.rail), &t.rail[..]);
        assert_eq!(seg(tm.segments.poi), &t.poi[..]);
    }

    #[test]
    fn four_real_tiles_pack_check_and_match_their_sources() {
        let dir = std::env::var_os("TIANMAP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/home/ubuntu/bt9000/tianmap"));
        if !dir.is_dir() {
            return;
        }
        let ids = ["f49c001004", "f49c002004", "f50c001001", "f50c002001"];
        let tiles: Vec<TileInput> = ids.iter().map(|id| read_real_tile(&dir, id)).collect();
        let packed = pack(&tiles, &PackOptions { fonts: Some(fonts()), generation: 1, format: 2 }).expect("pack four tiles");
        assert_eq!(crate::tmap::format::le16(&packed.image, 4), 2);
        let m = check(&packed.image).expect("check accepts the packed image");
        assert_eq!(m.version, 2);
        assert_eq!(m.tiles.len(), 4);
        assert!(m.total_len <= IMAGE_MAX);
        assert!(packed.image.len() <= IMAGE_MAX as usize, "the four tiles stay in the map budget");
        assert_eq!(m.total_len as usize, packed.image.len());
        assert_eq!(m.class_modes[0].class, "AD");
        assert!(m.class_modes[0].utf8, "AD must be UTF-8");

        let mut total_fffd = 0usize;
        let mut skipped_non_ascii = false;
        for (tile, tm) in tiles.iter().zip(&m.tiles) {
            let src_roads = layers::decode_roads(&tile.roads).unwrap();
            let src_hyda = layers::decode_hyda(&tile.hyda).unwrap();
            let src_resa = layers::decode_resa(&tile.resa).unwrap();
            let src_poi = layers::decode_poi(&tile.poi).unwrap();
            // Anchors equal the number of distinct ASCII RN codes (1..=8 bytes).
            let mut ascii_codes: HashSet<Vec<u8>> = HashSet::new();
            let mut non_ascii_used: HashSet<Vec<u8>> = HashSet::new();
            for ch in &src_roads.chains {
                for rn in ch.rn.iter().flatten() {
                    let s = &src_roads.strings[*rn].bytes;
                    if !s.is_empty() && s.len() <= 8 && s.is_ascii() {
                        ascii_codes.insert(s.clone());
                    } else if !s.is_ascii() {
                        non_ascii_used.insert(s.clone());
                    }
                }
            }
            assert_eq!(tm.n_anchors as usize, ascii_codes.len(), "tile {}", tm.id);
            assert_eq!(tm.n_names as usize, src_poi.names.len(), "tile {}", tm.id);
            if non_ascii_used.contains("红梅谷".as_bytes()) {
                assert!(tm.skipped_rn.iter().any(|s| s == "红梅谷"), "tile {} skipped {:?}", tm.id, tm.skipped_rn);
                skipped_non_ascii = true;
            }
            let roads_seg = seg(&packed.image, tm, tm.segments.roads);
            let hyda_seg = seg(&packed.image, tm, tm.segments.hyda);
            let resa_seg = seg(&packed.image, tm, tm.segments.resa);
            let rail_seg = seg(&packed.image, tm, tm.segments.rail);
            let poi_seg = seg(&packed.image, tm, tm.segments.poi);
            // Version 2 keeps rail and poi verbatim.
            assert_eq!(rail_seg, &tile.rail[..]);
            assert_eq!(poi_seg, &tile.poi[..]);

            let (img_roads, rc, ri) = blocks::decode_roads_blocks(roads_seg, &tm.bbox, "roads").unwrap();
            assert_eq!(
                img_roads.strings.iter().map(|s| s.bytes.clone()).collect::<Vec<_>>(),
                src_roads.strings.iter().map(|s| s.bytes.clone()).collect::<Vec<_>>(),
                "tile {} string table",
                tm.id
            );
            assert!(same_multiset(&img_roads.chains, &src_roads.chains), "tile {} roads", tm.id);
            let (img_hyda, hc, hi) = blocks::decode_polygon_blocks(hyda_seg, &tm.bbox, "hyda").unwrap();
            assert!(same_multiset(&img_hyda.features, &src_hyda.features), "tile {} hyda", tm.id);
            let (img_resa, sc, si) = blocks::decode_polygon_blocks(resa_seg, &tm.bbox, "resa").unwrap();
            assert!(same_multiset(&img_resa.features, &src_resa.features), "tile {} resa", tm.id);
            let blocks = tm.blocks.unwrap();
            assert_eq!((blocks.roads, blocks.hyda, blocks.resa), (rc, hc, sc), "tile {} block counts", tm.id);
            assert_eq!(blocks.index_bytes, ri + hi + si, "tile {} index bytes", tm.id);

            // Inspect the raw block index of every layer: grid matches the bbox, offsets are ordered and the
            // counts sum to the source record count.
            for (k, s, want) in [
                (ROADS, tm.segments.roads, src_roads.chains.len()),
                (HYDA, tm.segments.hyda, src_hyda.features.len()),
                (RESA, tm.segments.resa, src_resa.features.len()),
            ] {
                let seg_bytes = seg(&packed.image, tm, s);
                let nbx = crate::tmap::format::le16(seg_bytes, 0);
                let nby = crate::tmap::format::le16(seg_bytes, 2);
                let w = tm.bbox.x1 as i64 - tm.bbox.x0 as i64;
                let h = tm.bbox.y1 as i64 - tm.bbox.y0 as i64;
                assert_eq!(nbx as i64, ((w + 374) / 375).max(1), "tile {} layer {k} nbx", tm.id);
                assert_eq!(nby as i64, ((h + 374) / 375).max(1), "tile {} layer {k} nby", tm.id);
                let n = nbx as usize * nby as usize;
                assert!(8 + n * 12 <= seg_bytes.len(), "tile {} layer {k} index fits", tm.id);
                let mut sum = 0usize;
                let mut prev = 0u32;
                for i in 0..n {
                    let e = blocks::Entry::decode(&seg_bytes[8 + i * 12..20 + i * 12]);
                    assert!(e.off as usize <= seg_bytes.len(), "tile {} layer {k} off", tm.id);
                    if i > 0 {
                        assert!(e.off >= prev, "tile {} layer {k} offsets ordered", tm.id);
                    }
                    prev = e.off;
                    if k == ROADS {
                        assert!(e.key <= 2, "tile {} roads key is a class", tm.id);
                    }
                    sum += e.count as usize;
                }
                assert_eq!(sum, want, "tile {} layer {k} counts sum to records", tm.id);
            }

            // Every source record is present, and every name with U+FFFD has the placeholder flag.
            let text = seg(&packed.image, tm, tm.segments.text);
            let n_names = src_poi.names.len();
            for (i, name) in src_poi.names.iter().enumerate() {
                let off = u16::from_le_bytes([text[i * 2], text[i * 2 + 1]]) as usize;
                let flags = text[off + 2];
                let want = name.zh.contains('\u{FFFD}');
                assert_eq!(flags & 2 != 0, want, "tile {} name {i}", tm.id);
                if want {
                    total_fffd += 1;
                }
            }
            assert_eq!(n_names, tm.n_names as usize);
        }
        assert!(skipped_non_ascii, "红梅谷 must be listed as skipped");
        assert_eq!(total_fffd, 13, "9 + 4 U+FFFD names in the real tiles");
        let printed_fffd: usize = m.tiles.iter().map(|t| t.fffd_names.len()).sum();
        assert_eq!(printed_fffd, total_fffd);

        println!("TMAP v2 size table (four real tiles):");
        let s = &m.size_table;
        println!("  header+directory {:>8}", s.header_dir);
        println!("  roads            {:>8}", s.roads);
        println!("  hyda             {:>8}", s.hyda);
        println!("  resa             {:>8}", s.resa);
        println!("  rail             {:>8}", s.rail);
        println!("  poi              {:>8}", s.poi);
        println!("  five layers      {:>8}", s.layers);
        println!("  block index      {:>8}", s.block_index);
        println!("  anchors          {:>8}", s.anchors);
        println!("  text             {:>8}", s.text);
        println!("  glyphs           {:>8}", s.glyphs);
        println!("  padding          {:>8}", s.padding);
        println!("  total            {:>8}", s.total);
        println!("  glyph count      {:>8}", m.glyphs.count);
        println!("  U+FFFD names     {:>8}", total_fffd);
        for tm in &m.tiles {
            let b = tm.blocks.unwrap();
            println!(
                "  tile {} anchors {} names {} blocks roads {}x{} hyda {}x{} resa {}x{} index {} skipped {:?} fffd {}",
                tm.id,
                tm.n_anchors,
                tm.n_names,
                b.roads.nbx,
                b.roads.nby,
                b.hyda.nbx,
                b.hyda.nby,
                b.resa.nbx,
                b.resa.nby,
                b.index_bytes,
                tm.skipped_rn,
                tm.fffd_names.len()
            );
        }
        for c in &m.class_modes {
            println!(
                "  class {} {} {}",
                c.class,
                if c.utf8 { "utf-8" } else { "pinyin" },
                c.reason.as_deref().unwrap_or("")
            );
        }
    }
}
