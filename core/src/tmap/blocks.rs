//! TMAP version 2's block-segmented `roads`, `hyda` and `resa` layers (`TMAP_FORMAT.md` §3.1).
//!
//! A block segment is an 8-byte header (`nbx`, `nby`, reserved), `nbx × nby` 12-byte entries in block order,
//! the copied RN string table for roads (without the source version byte), and the source-encoded records block
//! after block. The block index's `off` points at the block's first record.

use crate::tmap::format::{le16, le32};
use crate::tmap::layers::{self, Feature, Polygons, RoadChain, Roads};
use crate::tmap::manifest::{Bbox, BlockCounts, TileBlocks};
use std::ops::Range;

pub const BLOCK: i64 = 375;
pub const HEADER_LEN: usize = 8;
pub const ENTRY_LEN: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub off: u32,
    pub count: u16,
    pub reach: u16,
    pub key: u32,
}

impl Entry {
    fn encode(&self) -> [u8; ENTRY_LEN] {
        let mut b = [0u8; ENTRY_LEN];
        b[0..4].copy_from_slice(&self.off.to_le_bytes());
        b[4..6].copy_from_slice(&self.count.to_le_bytes());
        b[6..8].copy_from_slice(&self.reach.to_le_bytes());
        b[8..12].copy_from_slice(&self.key.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Entry {
        Entry { off: le32(b, 0), count: le16(b, 4), reach: le16(b, 6), key: le32(b, 8) }
    }
}

/// An encoded version 2 block segment and its manifest figures.
pub struct EncodedBlocks {
    pub bytes: Vec<u8>,
    pub counts: BlockCounts,
    pub index_bytes: u32,
    /// For roads, the offset in this segment of the copied RN string table (no version byte). Otherwise equal
    /// to the end of the entry table.
    pub table_off: u32,
}

/// `nbx` and `nby` for a tile's bbox: `ceil(extent / BLOCK)`, at least 1.
pub fn grid_dims(bbox: &Bbox) -> (u16, u16) {
    let w = bbox.x1 as i64 - bbox.x0 as i64;
    let h = bbox.y1 as i64 - bbox.y0 as i64;
    let nbx = ((w + BLOCK - 1) / BLOCK).max(1) as u16;
    let nby = ((h + BLOCK - 1) / BLOCK).max(1) as u16;
    (nbx, nby)
}

/// Block `(bx, by)`'s rectangle `(x0, y0, x1, y1)`, clipped to the tile bbox.
pub fn block_rect(tile: &Bbox, bx: u16, by: u16) -> (i64, i64, i64, i64) {
    let x0 = tile.x0 as i64 + bx as i64 * BLOCK;
    let y0 = tile.y0 as i64 + by as i64 * BLOCK;
    let x1 = (x0 + BLOCK).min(tile.x1 as i64);
    let y1 = (y0 + BLOCK).min(tile.y1 as i64);
    (x0, y0, x1, y1)
}

/// The block holding the centre of `rec`'s bbox, clamped into the grid.
fn block_of(tile: &Bbox, rec: &Bbox, nbx: u16, nby: u16) -> (u16, u16) {
    let cx2 = rec.x0 as i64 + rec.x1 as i64;
    let cy2 = rec.y0 as i64 + rec.y1 as i64;
    let bx = ((cx2 - 2 * tile.x0 as i64).div_euclid(2 * BLOCK)).clamp(0, nbx as i64 - 1) as u16;
    let by = ((cy2 - 2 * tile.y0 as i64).div_euclid(2 * BLOCK)).clamp(0, nby as i64 - 1) as u16;
    (bx, by)
}

/// How far `rec`'s bbox extends outside the rectangle `rect`, in grid units.
fn reach_beyond(rec: &Bbox, rect: (i64, i64, i64, i64)) -> u32 {
    let (rx0, ry0, rx1, ry1) = rect;
    let d = (rx0 - rec.x0 as i64)
        .max(rec.x1 as i64 - rx1)
        .max(ry0 - rec.y0 as i64)
        .max(rec.y1 as i64 - ry1)
        .max(0);
    u32::try_from(d).unwrap_or(u32::MAX)
}

fn chain_bbox(ch: &RoadChain) -> Bbox {
    let (mut x0, mut y0) = ch.points[0];
    let (mut x1, mut y1) = (x0, y0);
    for &(x, y) in &ch.points[1..] {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Bbox { x0, y0, x1, y1 }
}

fn feature_bbox(feature: &Feature) -> Bbox {
    let mut it = feature.rings.iter().flat_map(|r| r.iter());
    let &(x0, y0) = it.next().expect("rings have points");
    let (mut x0, mut y0, mut x1, mut y1) = (x0, y0, x0, y0);
    for &(x, y) in it {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Bbox { x0, y0, x1, y1 }
}

struct Meta {
    bbox: Bbox,
    key: u32,
    range: Range<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Roads,
    Polygons,
}

fn encode_blocks(
    tile: &Bbox,
    metas: &[Meta],
    source: &[u8],
    table: &[u8],
    kind: Kind,
    label: &str,
) -> Result<EncodedBlocks, String> {
    let (nbx, nby) = grid_dims(tile);
    let nblocks = nbx as usize * nby as usize;
    let entries_len = nblocks.checked_mul(ENTRY_LEN).ok_or_else(|| format!("{label}: block index overflows"))?;
    let index_len = HEADER_LEN.checked_add(entries_len).ok_or_else(|| format!("{label}: block index overflows"))?;
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for (i, m) in metas.iter().enumerate() {
        let (bx, by) = block_of(tile, &m.bbox, nbx, nby);
        buckets[by as usize * nbx as usize + bx as usize].push(i);
    }
    let table_off = u32::try_from(index_len).map_err(|_| format!("{label}: block index overflows u32"))?;
    let mut data_off = index_len
        .checked_add(table.len())
        .ok_or_else(|| format!("{label}: segment overflows usize"))?;
    let mut entries: Vec<Entry> = Vec::with_capacity(nblocks);
    let mut records: Vec<u8> = Vec::new();
    for by in 0..nby as usize {
        for bx in 0..nbx as usize {
            let bucket = &buckets[by * nbx as usize + bx];
            let off = u32::try_from(data_off).map_err(|_| format!("{label}: segment overflows u32"))?;
            let count = u16::try_from(bucket.len())
                .map_err(|_| format!("{label}: {} records in one block, more than 65,535", bucket.len()))?;
            let rect = block_rect(tile, bx as u16, by as u16);
            let mut reach = 0u32;
            let mut key: Option<u32> = None;
            for &mi in bucket {
                let m = &metas[mi];
                let raw = source
                    .get(m.range.clone())
                    .ok_or_else(|| format!("{label}: record range is outside the source layer"))?;
                records.extend_from_slice(raw);
                data_off = data_off
                    .checked_add(raw.len())
                    .ok_or_else(|| format!("{label}: segment overflows usize"))?;
                reach = reach.max(reach_beyond(&m.bbox, rect));
                key = Some(match kind {
                    Kind::Polygons => key.map_or(m.key, |k| k.max(m.key)),
                    Kind::Roads => key.map_or(m.key, |k| k.min(m.key)),
                });
            }
            let reach = u16::try_from(reach).map_err(|_| format!("{label}: reach {reach} exceeds 65,535"))?;
            entries.push(Entry { off, count, reach, key: key.unwrap_or(0) });
        }
    }
    let total = index_len
        .checked_add(table.len())
        .and_then(|n| n.checked_add(records.len()))
        .ok_or_else(|| format!("{label}: segment overflows usize"))?;
    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(&nbx.to_le_bytes());
    bytes.extend_from_slice(&nby.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    for e in &entries {
        bytes.extend_from_slice(&e.encode());
    }
    bytes.extend_from_slice(table);
    bytes.extend_from_slice(&records);
    debug_assert_eq!(bytes.len(), total);
    Ok(EncodedBlocks {
        bytes,
        counts: BlockCounts { nbx, nby },
        index_bytes: u32::try_from(index_len).map_err(|_| format!("{label}: block index overflows u32"))?,
        table_off,
    })
}

/// Encodes a decoded roads layer into a version 2 block segment.
pub fn encode_roads(
    bbox: &Bbox,
    roads: &Roads,
    source: &[u8],
    layout: &layers::RoadLayout,
    label: &str,
) -> Result<EncodedBlocks, String> {
    if roads.chains.len() != layout.ranges.len() {
        return Err(format!("{label}: chain ranges do not match the decoded chains"));
    }
    if layout.table_end > source.len() || layout.table_end == 0 {
        return Err(format!("{label}: string table end {} is outside the source", layout.table_end));
    }
    let metas: Vec<Meta> = roads
        .chains
        .iter()
        .zip(&layout.ranges)
        .map(|(ch, range)| Meta { bbox: chain_bbox(ch), key: u32::from(ch.primary_class), range: range.clone() })
        .collect();
    encode_blocks(bbox, &metas, source, &source[1..layout.table_end], Kind::Roads, label)
}

/// Encodes a decoded polygon layer (`hyda` or `resa`) into a version 2 block segment.
pub fn encode_polygons(
    bbox: &Bbox,
    polygons: &Polygons,
    source: &[u8],
    ranges: &[Range<usize>],
    label: &str,
) -> Result<EncodedBlocks, String> {
    if polygons.features.len() != ranges.len() {
        return Err(format!("{label}: feature ranges do not match the decoded features"));
    }
    let mut metas = Vec::with_capacity(polygons.features.len());
    for (feature, range) in polygons.features.iter().zip(ranges) {
        let key = u32::try_from(feature.net_area)
            .map_err(|_| format!("{label}: net area {} does not fit a u32 key", feature.net_area))?;
        metas.push(Meta { bbox: feature_bbox(feature), key, range: range.clone() });
    }
    encode_blocks(bbox, &metas, source, &[], Kind::Polygons, label)
}

struct Index {
    nbx: u16,
    nby: u16,
    entries: Vec<Entry>,
    entries_end: usize,
}

fn parse_index(seg: &[u8], bbox: &Bbox, label: &str) -> Result<Index, String> {
    if seg.len() < HEADER_LEN {
        return Err(format!("{label}: block segment is shorter than 8 bytes"));
    }
    let nbx = le16(seg, 0);
    let nby = le16(seg, 2);
    if nbx == 0 || nby == 0 {
        return Err(format!("{label}: block grid {nbx}×{nby} must have at least 1 block each way"));
    }
    if le32(seg, 4) != 0 {
        return Err(format!("{label}: block header reserved field is not zero"));
    }
    let (want_x, want_y) = grid_dims(bbox);
    if nbx != want_x || nby != want_y {
        return Err(format!(
            "{label}: block grid {nbx}×{nby} does not match the tile bbox's {want_x}×{want_y}"
        ));
    }
    let nblocks = nbx as usize * nby as usize;
    let entries_end = HEADER_LEN
        .checked_add(nblocks.checked_mul(ENTRY_LEN).ok_or_else(|| format!("{label}: block index overflows"))?)
        .ok_or_else(|| format!("{label}: block index overflows"))?;
    if entries_end > seg.len() {
        return Err(format!("{label}: {nblocks} block entries ({entries_end} bytes) do not fit in {} bytes", seg.len()));
    }
    let entries =
        (0..nblocks).map(|i| Entry::decode(&seg[HEADER_LEN + i * ENTRY_LEN..HEADER_LEN + (i + 1) * ENTRY_LEN])).collect();
    Ok(Index { nbx, nby, entries, entries_end })
}

fn block_ranges(seg: &[u8], index: &Index, data_start: usize, label: &str) -> Result<Vec<Range<usize>>, String> {
    let n = index.entries.len();
    for (i, e) in index.entries.iter().enumerate() {
        let off = e.off as usize;
        if off > seg.len() {
            return Err(format!("{label}: block {i} offset {off} is outside the {}-byte segment", seg.len()));
        }
        if i > 0 && e.off < index.entries[i - 1].off {
            return Err(format!(
                "{label}: block {i} offset {} is before block {}'s {}",
                e.off,
                i - 1,
                index.entries[i - 1].off
            ));
        }
    }
    if index.entries[0].off as usize != data_start {
        return Err(format!(
            "{label}: first block offset {} is not the end of the index/table {data_start}",
            index.entries[0].off
        ));
    }
    let mut ranges = Vec::with_capacity(n);
    for i in 0..n {
        let start = index.entries[i].off as usize;
        let end = if i + 1 < n { index.entries[i + 1].off as usize } else { seg.len() };
        if start > end || end > seg.len() {
            return Err(format!("{label}: block {i} records {start}..{end} are outside the segment"));
        }
        ranges.push(start..end);
    }
    Ok(ranges)
}

fn check_reach_key(
    label: &str,
    block: usize,
    entry: &Entry,
    real_reach: u32,
    want_key: u32,
) -> Result<(), String> {
    if entry.key != want_key {
        return Err(format!("{label}: block {block} key {} is not {want_key}", entry.key));
    }
    if (entry.reach as u32) < real_reach {
        return Err(format!(
            "{label}: block {block} reach {} is smaller than the records' reach {real_reach}",
            entry.reach
        ));
    }
    Ok(())
}

fn check_centre(label: &str, block: usize, bx: u16, by: u16, tile: &Bbox, rec: &Bbox, index: &Index) -> Result<(), String> {
    let (cbx, cby) = block_of(tile, rec, index.nbx, index.nby);
    if cbx != bx || cby != by {
        return Err(format!(
            "{label}: block {block} holds a record whose bbox centre belongs to block ({cbx},{cby})"
        ));
    }
    Ok(())
}

/// Validates a version 2 roads block segment and decodes all its chains (in block order).
pub fn decode_roads_blocks(seg: &[u8], bbox: &Bbox, label: &str) -> Result<(Roads, BlockCounts, u32), String> {
    let index = parse_index(seg, bbox, label)?;
    let table_off = index.entries_end;
    let (strings, table_end) =
        layers::parse_road_string_table(seg, table_off).map_err(|e| format!("{label}: {e}"))?;
    let ranges = block_ranges(seg, &index, table_end, label)?;
    let raw_table = &seg[table_off..table_end];
    let nbx = index.nbx as usize;
    let mut synthetic = Vec::new();
    let mut chains: Vec<RoadChain> = Vec::new();
    let mut total_count = 0usize;
    for (i, e) in index.entries.iter().enumerate() {
        synthetic.clear();
        synthetic.push(3);
        synthetic.extend_from_slice(raw_table);
        synthetic.extend_from_slice(&seg[ranges[i].clone()]);
        let decoded = layers::decode_roads(&synthetic).map_err(|e| format!("{label}: block {i}: {e}"))?;
        if decoded.chains.len() != e.count as usize {
            return Err(format!(
                "{label}: block {i} count {} does not match its {} records",
                e.count,
                decoded.chains.len()
            ));
        }
        let bx = (i % nbx) as u16;
        let by = (i / nbx) as u16;
        let rect = block_rect(bbox, bx, by);
        let mut real_reach = 0u32;
        let mut key: Option<u32> = None;
        for ch in &decoded.chains {
            let pb = chain_bbox(ch);
            check_centre(label, i, bx, by, bbox, &pb, &index)?;
            real_reach = real_reach.max(reach_beyond(&pb, rect));
            let k = u32::from(ch.primary_class);
            key = Some(key.map_or(k, |v| v.min(k)));
        }
        check_reach_key(label, i, e, real_reach, key.unwrap_or(0))?;
        total_count = total_count
            .checked_add(e.count as usize)
            .ok_or_else(|| format!("{label}: block counts sum overflows"))?;
        chains.extend(decoded.chains);
    }
    if total_count != chains.len() {
        return Err(format!("{label}: block counts sum to {total_count}, but the segment holds {} records", chains.len()));
    }
    let index_bytes = u32::try_from(index.entries_end).map_err(|_| format!("{label}: block index overflows u32"))?;
    Ok((Roads { strings, chains }, BlockCounts { nbx: index.nbx, nby: index.nby }, index_bytes))
}

/// Validates a version 2 polygon block segment (`hyda` or `resa`) and decodes all its features (in block order).
pub fn decode_polygon_blocks(
    seg: &[u8],
    bbox: &Bbox,
    label: &str,
) -> Result<(Polygons, BlockCounts, u32), String> {
    let index = parse_index(seg, bbox, label)?;
    let ranges = block_ranges(seg, &index, index.entries_end, label)?;
    let nbx = index.nbx as usize;
    let mut features: Vec<Feature> = Vec::new();
    let mut total_count = 0usize;
    for (i, e) in index.entries.iter().enumerate() {
        let decoded = layers::decode_polygons(&seg[ranges[i].clone()])
            .map_err(|e| format!("{label}: block {i}: {e}"))?;
        if decoded.features.len() != e.count as usize {
            return Err(format!(
                "{label}: block {i} count {} does not match its {} records",
                e.count,
                decoded.features.len()
            ));
        }
        let bx = (i % nbx) as u16;
        let by = (i / nbx) as u16;
        let rect = block_rect(bbox, bx, by);
        let mut real_reach = 0u32;
        let mut key = 0u32;
        for f in &decoded.features {
            let area = u32::try_from(f.net_area)
                .map_err(|_| format!("{label}: block {i}: net area {} does not fit a u32 key", f.net_area))?;
            key = key.max(area);
            let pb = feature_bbox(f);
            check_centre(label, i, bx, by, bbox, &pb, &index)?;
            real_reach = real_reach.max(reach_beyond(&pb, rect));
        }
        check_reach_key(label, i, e, real_reach, key)?;
        total_count = total_count
            .checked_add(e.count as usize)
            .ok_or_else(|| format!("{label}: block counts sum overflows"))?;
        features.extend(decoded.features);
    }
    if total_count != features.len() {
        return Err(format!(
            "{label}: block counts sum to {total_count}, but the segment holds {} records",
            features.len()
        ));
    }
    let index_bytes = u32::try_from(index.entries_end).map_err(|_| format!("{label}: block index overflows u32"))?;
    Ok((Polygons { features }, BlockCounts { nbx: index.nbx, nby: index.nby }, index_bytes))
}

/// Sums three layers' index bytes and counts into a tile's manifest block section.
pub fn tile_blocks(roads: BlockCounts, hyda: BlockCounts, resa: BlockCounts, roads_i: u32, hyda_i: u32, resa_i: u32) -> TileBlocks {
    TileBlocks {
        roads,
        hyda,
        resa,
        index_bytes: roads_i.saturating_add(hyda_i).saturating_add(resa_i),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_block_geometry_cover_the_bbox() {
        let b = Bbox { x0: -100, y0: 200, x1: 400, y1: 200 };
        assert_eq!(grid_dims(&b), (2, 1));
        assert_eq!(block_rect(&b, 0, 0), (-100, 200, 275, 200));
        assert_eq!(block_rect(&b, 1, 0), (275, 200, 400, 200));
        let empty = Bbox { x0: 0, y0: 0, x1: 0, y1: 0 };
        assert_eq!(grid_dims(&empty), (1, 1));
        assert_eq!(block_rect(&empty, 0, 0), (0, 0, 0, 0));
        // Centre at the boundary goes into the later block; clamping keeps points at x1 in the grid.
        let r = Bbox { x0: 275, y0: 200, x1: 275, y1: 200 };
        assert_eq!(block_of(&b, &r, 2, 1), (1, 0));
        let r = Bbox { x0: 400, y0: 200, x1: 400, y1: 200 };
        assert_eq!(block_of(&b, &r, 2, 1), (1, 0));
        let r = Bbox { x0: 0, y0: 200, x1: 500, y1: 200 };
        let d = reach_beyond(&r, block_rect(&b, 0, 0));
        assert_eq!(d, 225);
    }
}
