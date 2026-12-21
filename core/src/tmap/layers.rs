//! The five source layers (`BIN_FORMAT.md` §2, §4, §5, §6) and the packer's §5.1 checks.
//!
//! The image stores each layer byte for byte; decoding here is how the packer verifies the source contract
//! (svarints to the end, sort orders, run sums, ring/name limits, POI point order) and gets what it needs for
//! anchors, the bbox and the text table.

use std::ops::Range;

/// The ten canonical POI class codes, in the image's header `class_mode` order.
pub const CANONICAL_CLASSES: [[u8; 2]; 10] =
    [*b"AD", *b"AE", *b"AF", *b"CA", *b"DA", *b"DH", *b"HA", *b"HB", *b"IE", *b"IG"];

/// The order classes are offered UTF-8 in (`TMAP_FORMAT.md` §2.2), as canonical indices.
pub const PRIORITY_ORDER: [usize; 10] = [0, 1, 2, 4, 5, 6, 7, 9, 8, 3];

/// The source's road and rail chain point limit, matching the radio's `MAX_CHAIN`.
pub const MAX_CHAIN: usize = 128;

/// The canonical index of a two-letter class code.
pub fn class_index(code: [u8; 2]) -> Option<usize> {
    CANONICAL_CLASSES.iter().position(|c| *c == code)
}

struct Cursor<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(b: &'a [u8]) -> Self {
        Cursor { b, pos: 0 }
    }

    fn at(b: &'a [u8], pos: usize) -> Self {
        Cursor { b, pos }
    }

    fn left(&self) -> usize {
        self.b.len() - self.pos
    }

    fn u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.b.len() {
            return Err("unexpected end of layer".into());
        }
        let v = self.b[self.pos];
        self.pos += 1;
        Ok(v)
    }

    /// Zigzag + unsigned LEB128, exactly the radio's `stream::Reader::svarint`.
    fn svarint(&mut self) -> Result<i32, String> {
        let mut u = 0u32;
        let mut shift = 0u32;
        loop {
            let b = self.u8()?;
            if shift > 28 || (shift == 28 && b > 0x0F) {
                return Err("svarint overflows 32 bits".into());
            }
            u |= ((b & 0x7F) as u32) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        Ok(((u >> 1) as i32) ^ -((u & 1) as i32))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.left() {
            return Err(format!("layer ends {n} bytes early"));
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn count(&mut self, what: &str, min: i32, max: i32) -> Result<usize, String> {
        let v = self.svarint()?;
        if v < min || v > max {
            return Err(format!("{what} {v} is outside {min}..={max}"));
        }
        Ok(v as usize)
    }

    /// A POI name's length prefix: below 64 bytes and encoded in one byte (the text table locates the
    /// pinyin at `poi_off + 2 + zh_len`).
    fn name_len(&mut self, what: &str, idx: usize) -> Result<usize, String> {
        let start = self.pos;
        let v = self.svarint()?;
        if v < 0 {
            return Err(format!("name {idx} {what} {v} is negative"));
        }
        if v >= 64 {
            return Err(format!(
                "name {idx} {what} is {v} bytes, 64 or more (the source length prefix must fit one byte)"
            ));
        }
        if self.pos - start != 1 {
            return Err(format!(
                "name {idx} {what} length prefix is {} bytes, not one",
                self.pos - start
            ));
        }
        Ok(v as usize)
    }
}

/// One RN string table entry: its bytes and their offset from the start of the roads segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RnString {
    pub bytes: Vec<u8>,
    pub off: u32,
}

/// One road chain with per-edge class and RN index.
#[derive(Clone, Debug, PartialEq)]
pub struct RoadChain {
    pub points: Vec<(i32, i32)>,
    /// One class per edge: 0 expressway, 1 class 1–3, 2 other.
    pub classes: Vec<u8>,
    /// One RN string-table index per edge, or `None` for no RN.
    pub rn: Vec<Option<usize>>,
    pub primary_class: u8,
    /// Sum of Euclidean edge lengths in grid units.
    pub length: f64,
}

/// The decoded roads layer (version 3).
#[derive(Clone, Debug, PartialEq)]
pub struct Roads {
    pub strings: Vec<RnString>,
    pub chains: Vec<RoadChain>,
}

/// One polygon ring, implicitly closed (no repeated closing point).
#[derive(Clone, Debug, PartialEq)]
pub struct Polygons {
    pub features: Vec<Feature>,
}

/// A polygon feature: its rings and its sort key, the absolute sum of the rings' signed doubled areas.
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    pub rings: Vec<Vec<(i32, i32)>>,
    pub net_area: i128,
}

/// The decoded rail layer: one point list per chain.
#[derive(Clone, Debug, PartialEq)]
pub struct Rail {
    pub chains: Vec<Vec<(i32, i32)>>,
}

/// One POI name table entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoiName {
    pub zh: String,
    pub py: String,
    pub zh_len: usize,
    pub py_len: usize,
    /// Offset of this name record from the start of the POI segment.
    pub record_off: u32,
    /// Offset of the pinyin bytes from the start of the POI segment.
    pub pinyin_off: u32,
}

/// One POI point: its grid position and indices into the class and name tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoiPoint {
    pub x: i32,
    pub y: i32,
    pub class_id: usize,
    pub name_id: usize,
}

/// The decoded POI layer (version 2).
#[derive(Clone, Debug, PartialEq)]
pub struct Poi {
    pub classes: Vec<[u8; 2]>,
    pub names: Vec<PoiName>,
    pub points: Vec<PoiPoint>,
}

fn add(a: i32, b: i32) -> Result<i32, String> {
    a.checked_add(b).ok_or_else(|| "coordinate overflows i32".to_string())
}

/// Decodes the roads layer and checks the version, the string table, both run sets, the chain sort order and
/// the coordinates.
pub fn decode_roads(data: &[u8]) -> Result<Roads, String> {
    decode_roads_inner(data).map_err(|e| format!("roads: {e}"))
}

fn parse_road_strings(c: &mut Cursor<'_>) -> Result<Vec<RnString>, String> {
    let nstrings = c.count("RN string count", 0, 0xFFFF)?;
    let mut strings = Vec::new();
    for i in 0..nstrings {
        let len = c.count("RN string length", 0, 64)?;
        let off = u32::try_from(c.pos).map_err(|_| "segment longer than 4 GiB".to_string())?;
        let bytes = c.take(len)?.to_vec();
        std::str::from_utf8(&bytes).map_err(|_| format!("RN string {i} is not UTF-8"))?;
        strings.push(RnString { bytes, off });
    }
    Ok(strings)
}

/// Parses a road RN string table at `at` (without the source version byte); offsets are from the start of
/// `data`. Returns the strings and the offset just past the table.
pub(crate) fn parse_road_string_table(data: &[u8], at: usize) -> Result<(Vec<RnString>, usize), String> {
    if at > data.len() {
        return Err("string table starts past the end of the segment".into());
    }
    let mut c = Cursor::at(data, at);
    let strings = parse_road_strings(&mut c)?;
    Ok((strings, c.pos))
}

/// The raw record ranges of a valid source roads layer and the end of its string table.
pub struct RoadLayout {
    pub table_end: usize,
    pub ranges: Vec<Range<usize>>,
}

fn decode_roads_inner(data: &[u8]) -> Result<Roads, String> {
    decode_roads_layout_inner(data, None).map(|(roads, _)| roads)
}

fn decode_roads_layout_inner(
    data: &[u8],
    mut ranges: Option<&mut Vec<Range<usize>>>,
) -> Result<(Roads, usize), String> {
    let mut c = Cursor::new(data);
    if c.u8()? != 3 {
        return Err("not version 3".into());
    }
    let strings = parse_road_strings(&mut c)?;
    let table_end = c.pos;
    let mut chains: Vec<RoadChain> = Vec::new();
    while c.pos < c.b.len() {
        let start = c.pos;
        let nv = c.svarint()?;
        if nv > MAX_CHAIN as i32 {
            return Err(format!("chain has {nv} points, more than the radio's limit of {MAX_CHAIN}"));
        }
        if !(2..=MAX_CHAIN as i32).contains(&nv) {
            return Err(format!("chain point count {nv} is outside 2..={MAX_CHAIN}"));
        }
        let n = nv as usize;
        let edges = n - 1;
        let tag = c.u8()?;
        let mut classes = Vec::with_capacity(edges);
        match tag {
            0..=2 => classes.resize(edges, tag),
            3 => {
                let nruns = c.count("class run count", 1, MAX_CHAIN as i32)?;
                for _ in 0..nruns {
                    let len = c.count("class run length minus one", 0, MAX_CHAIN as i32 - 1)? + 1;
                    let cls = c.u8()?;
                    if cls > 2 {
                        return Err(format!("class run class {cls} is not 0..=2"));
                    }
                    if classes.len() + len > edges {
                        return Err("class runs exceed the chain's edges".into());
                    }
                    classes.resize(classes.len() + len, cls);
                }
                if classes.len() != edges {
                    return Err(format!("class runs cover {} edges, chain has {edges}", classes.len()));
                }
            }
            other => return Err(format!("class tag {other} is not 0..=3")),
        }
        let rncode = c.svarint()?;
        let mut rn: Vec<Option<usize>> = Vec::with_capacity(edges);
        let ns = strings.len() as i32;
        if rncode == ns + 1 {
            let nruns = c.count("RN run count", 1, MAX_CHAIN as i32)?;
            for _ in 0..nruns {
                let len = c.count("RN run length minus one", 0, MAX_CHAIN as i32 - 1)? + 1;
                let idx = c.svarint()?;
                if !(0..=ns).contains(&idx) {
                    return Err(format!("RN index {idx} is outside 0..={ns}"));
                }
                if rn.len() + len > edges {
                    return Err("RN runs exceed the chain's edges".into());
                }
                rn.resize(rn.len() + len, if idx == 0 { None } else { Some((idx - 1) as usize) });
            }
            if rn.len() != edges {
                return Err(format!("RN runs cover {} edges, chain has {edges}", rn.len()));
            }
        } else if rncode < 0 || rncode > ns + 1 {
            return Err(format!("RN code {rncode} is outside 0..={}", ns + 1));
        } else if rncode == 0 {
            rn.resize(edges, None);
        } else {
            rn.resize(edges, Some((rncode - 1) as usize));
        }
        let mut points = Vec::with_capacity(n);
        let (mut x, mut y) = (0i32, 0i32);
        let mut length = 0.0f64;
        for k in 0..n {
            let dx = c.svarint()?;
            let dy = c.svarint()?;
            x = add(x, dx)?;
            y = add(y, dy)?;
            if k > 0 {
                let (px, py) = points[k - 1];
                let ddx = x as f64 - px as f64;
                let ddy = y as f64 - py as f64;
                length += (ddx * ddx + ddy * ddy).sqrt();
            }
            points.push((x, y));
        }
        let primary_class = *classes.iter().min().ok_or_else(|| "chain has no edges".to_string())?;
        chains.push(RoadChain { points, classes, rn, primary_class, length });
        if let Some(output) = ranges.as_deref_mut() {
            output.push(start..c.pos);
        }
    }
    for (i, pair) in chains.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        if a.primary_class > b.primary_class {
            return Err(format!(
                "chains {} and {} out of class order ({} then {})",
                i,
                i + 1,
                a.primary_class,
                b.primary_class
            ));
        }
        if a.primary_class == b.primary_class {
            let eps = 1e-9 * a.length.abs().max(b.length.abs());
            if a.length < b.length - eps {
                return Err(format!(
                    "chains {} and {} out of length order ({:.3} then {:.3})",
                    i,
                    i + 1,
                    a.length,
                    b.length
                ));
            }
        }
    }
    if c.pos != data.len() {
        return Err("trailing bytes".into());
    }
    Ok((Roads { strings, chains }, table_end))
}

/// Validates a source roads layer and returns its record byte ranges and the end of its string table.
pub fn road_layout(data: &[u8]) -> Result<RoadLayout, String> {
    let mut ranges = Vec::new();
    let (_, table_end) = decode_roads_layout_inner(data, Some(&mut ranges)).map_err(|e| format!("roads: {e}"))?;
    Ok(RoadLayout { table_end, ranges })
}

/// Signed doubled shoelace area of a ring (implicit closing edge), in grid units squared.
pub fn ring_signed_double_area(points: &[(i32, i32)]) -> i128 {
    let mut sum = 0i128;
    for i in 0..points.len() {
        let (x0, y0) = points[i];
        let (x1, y1) = points[(i + 1) % points.len()];
        sum += x0 as i128 * y1 as i128 - x1 as i128 * y0 as i128;
    }
    sum
}

/// Decodes a polygon layer and checks rings (>= 3 points, no repeated closing point) and feature area order.
pub fn decode_polygons(data: &[u8]) -> Result<Polygons, String> {
    decode_polygons_inner(data).map_err(|e| format!("polygons: {e}"))
}

/// Decodes a polygon layer with the `hyda` error prefix.
pub fn decode_hyda(data: &[u8]) -> Result<Polygons, String> {
    decode_polygons(data).map_err(|e| format!("hyda: {e}"))
}

/// Decodes a polygon layer with the `resa` error prefix.
pub fn decode_resa(data: &[u8]) -> Result<Polygons, String> {
    decode_polygons(data).map_err(|e| format!("resa: {e}"))
}

fn decode_polygons_inner(data: &[u8]) -> Result<Polygons, String> {
    decode_polygons_layout_inner(data, None)
}

fn decode_polygons_layout_inner(
    data: &[u8],
    mut ranges: Option<&mut Vec<Range<usize>>>,
) -> Result<Polygons, String> {
    let mut c = Cursor::new(data);
    let mut features: Vec<Feature> = Vec::new();
    while c.pos < c.b.len() {
        let start = c.pos;
        let nrings = c.count("feature ring count", 1, i32::MAX)?;
        if nrings > c.left() {
            return Err(format!("{nrings} rings cannot fit in {} remaining bytes", c.left()));
        }
        let mut rings = Vec::with_capacity(nrings);
        let mut signed = 0i128;
        for _ in 0..nrings {
            let npoints = c.count("ring point count", 3, i32::MAX)?;
            if npoints > c.left() / 2 {
                return Err(format!("{npoints} points cannot fit in {} remaining bytes", c.left()));
            }
            let mut points = Vec::with_capacity(npoints);
            let (mut x, mut y) = (0i32, 0i32);
            for _ in 0..npoints {
                let dx = c.svarint()?;
                let dy = c.svarint()?;
                x = add(x, dx)?;
                y = add(y, dy)?;
                points.push((x, y));
            }
            if points[0] == points[npoints - 1] {
                return Err("ring repeats its closing point".into());
            }
            signed += ring_signed_double_area(&points);
            rings.push(points);
        }
        features.push(Feature { rings, net_area: signed.abs() });
        if let Some(output) = ranges.as_deref_mut() {
            output.push(start..c.pos);
        }
    }
    for (i, pair) in features.windows(2).enumerate() {
        if pair[0].net_area < pair[1].net_area {
            return Err(format!(
                "features {} and {} out of area order ({} then {})",
                i,
                i + 1,
                pair[0].net_area,
                pair[1].net_area
            ));
        }
    }
    Ok(Polygons { features })
}

/// Validates a source polygon layer and returns its feature byte ranges.
pub fn polygon_ranges(data: &[u8]) -> Result<Vec<Range<usize>>, String> {
    let mut ranges = Vec::new();
    decode_polygons_layout_inner(data, Some(&mut ranges)).map_err(|e| format!("polygons: {e}"))?;
    Ok(ranges)
}

/// Decodes the rail layer: chains of 2..=128 points until the end.
pub fn decode_rail(data: &[u8]) -> Result<Rail, String> {
    let mut c = Cursor::new(data);
    let mut chains = Vec::new();
    let wrap = |e: String| format!("rail: {e}");
    while c.pos < c.b.len() {
        let nv = c.svarint().map_err(wrap)?;
        if nv > MAX_CHAIN as i32 {
            return Err(wrap(format!("chain has {nv} points, more than the radio's limit of {MAX_CHAIN}")));
        }
        if !(2..=MAX_CHAIN as i32).contains(&nv) {
            return Err(wrap(format!("chain point count {nv} is outside 2..={MAX_CHAIN}")));
        }
        let n = nv as usize;
        let mut points = Vec::with_capacity(n);
        let (mut x, mut y) = (0i32, 0i32);
        for _ in 0..n {
            let dx = c.svarint().map_err(wrap)?;
            let dy = c.svarint().map_err(wrap)?;
            x = add(x, dx).map_err(wrap)?;
            y = add(y, dy).map_err(wrap)?;
            points.push((x, y));
        }
        chains.push(points);
    }
    Ok(Rail { chains })
}

/// Decodes the POI layer and checks version 2, the class subset, names and point order.
pub fn decode_poi(data: &[u8]) -> Result<Poi, String> {
    decode_poi_inner(data).map_err(|e| format!("poi: {e}"))
}

fn decode_poi_inner(data: &[u8]) -> Result<Poi, String> {
    let mut c = Cursor::new(data);
    if c.u8()? != 2 {
        return Err("not version 2".into());
    }
    let nclasses = c.count("class count", 0, CANONICAL_CLASSES.len() as i32)?;
    let mut classes: Vec<[u8; 2]> = Vec::with_capacity(nclasses);
    for _ in 0..nclasses {
        let len = c.count("class code length", 2, 2)?;
        let b = c.take(len)?;
        let code = [b[0], b[1]];
        if class_index(code).is_none() {
            return Err(format!("class {:?} is not one of the canonical ten", String::from_utf8_lossy(&code)));
        }
        if classes.contains(&code) {
            return Err(format!("duplicate class {:?}", String::from_utf8_lossy(&code)));
        }
        classes.push(code);
    }
    let nnames = c.count("name count", 0, 0xFFFF)?;
    let mut names = Vec::with_capacity(nnames);
    for i in 0..nnames {
        let record_off = u32::try_from(c.pos).map_err(|_| "segment longer than 4 GiB".to_string())?;
        let zh_len = c.name_len("Chinese name (zh_len)", i)?;
        let zh_bytes = c.take(zh_len)?;
        let zh = std::str::from_utf8(zh_bytes).map_err(|_| format!("name {i} is not UTF-8"))?.to_string();
        let py_len = c.name_len("pinyin (py_len)", i)?;
        let pinyin_off = u32::try_from(c.pos).map_err(|_| "segment longer than 4 GiB".to_string())?;
        let py_bytes = c.take(py_len)?;
        if !py_bytes.is_ascii() {
            return Err(format!("name {i} pinyin is not ASCII"));
        }
        let py = String::from_utf8(py_bytes.to_vec()).map_err(|_| format!("name {i} pinyin is not ASCII"))?;
        names.push(PoiName { zh, py, zh_len, py_len, record_off, pinyin_off });
    }
    let npoints = c.count("point count", 0, 0xFFFF)?;
    let mut points = Vec::with_capacity(npoints);
    let (mut x, mut y) = (0i32, 0i32);
    for i in 0..npoints {
        let class_id = c.svarint()?;
        if class_id < 0 || class_id as usize >= classes.len() {
            return Err(format!("point {i} class_id {class_id} is outside 0..{}", classes.len()));
        }
        let name_id = c.svarint()?;
        if name_id < 0 || name_id as usize >= names.len() {
            return Err(format!("point {i} name_id {name_id} is outside 0..{}", names.len()));
        }
        let dx = c.svarint()?;
        let dy = c.svarint()?;
        x = add(x, dx)?;
        y = add(y, dy)?;
        if let Some(prev) = points.last() {
            let p: &PoiPoint = prev;
            if (x, y) < (p.x, p.y) {
                return Err(format!("point {i} ({x}, {y}) sorts before the previous point ({}, {})", p.x, p.y));
            }
        }
        points.push(PoiPoint { x, y, class_id: class_id as usize, name_id: name_id as usize });
    }
    if c.pos != data.len() {
        return Err("trailing bytes".into());
    }
    Ok(Poi { classes, names, points })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    type ChainSpec<'a> = (&'a str, u8, &'a [(i32, i32)]);

    fn roads(chains: &[ChainSpec<'_>]) -> Vec<u8> {
        let mut b = vec![3u8];
        let mut strings: Vec<&str> = Vec::new();
        for (rn, _, _) in chains {
            if !rn.is_empty() && !strings.contains(rn) {
                strings.push(rn);
            }
        }
        put(&mut b, strings.len() as i32);
        for s in &strings {
            put(&mut b, s.len() as i32);
            b.extend_from_slice(s.as_bytes());
        }
        for (rn, cls, pts) in chains {
            put(&mut b, pts.len() as i32);
            b.push(*cls);
            if rn.is_empty() {
                put(&mut b, 0);
            } else {
                put(&mut b, strings.iter().position(|s| s == rn).unwrap() as i32 + 1);
            }
            let (mut x, mut y) = (0, 0);
            for &(nx, ny) in *pts {
                put(&mut b, nx - x);
                put(&mut b, ny - y);
                x = nx;
                y = ny;
            }
        }
        b
    }

    fn polygon(rings: &[&[(i32, i32)]]) -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, rings.len() as i32);
        for pts in rings {
            put(&mut b, pts.len() as i32);
            let (mut x, mut y) = (0, 0);
            for &(nx, ny) in *pts {
                put(&mut b, nx - x);
                put(&mut b, ny - y);
                x = nx;
                y = ny;
            }
        }
        b
    }

    #[test]
    fn roads_decode_offsets_runs_and_lengths() {
        let data = roads(&[("G105", 0, &[(0, 0), (3, 4), (3, 10)]), ("S111", 1, &[(10, 10), (10, 11)])]);
        let r = decode_roads(&data).unwrap();
        assert_eq!(r.strings.len(), 2);
        assert_eq!(&r.strings[0].bytes, b"G105");
        assert_eq!(&data[r.strings[0].off as usize..r.strings[0].off as usize + 4], b"G105");
        assert_eq!(r.chains.len(), 2);
        assert_eq!(r.chains[0].points, vec![(0, 0), (3, 4), (3, 10)]);
        assert_eq!(r.chains[0].classes, vec![0, 0]);
        assert_eq!(r.chains[0].rn, vec![Some(0), Some(0)]);
        assert_eq!(r.chains[0].length, 11.0);
        assert_eq!(r.chains[1].primary_class, 1);
    }

    #[test]
    fn roads_mixed_runs_and_errors_are_checked() {
        // 4 points, 3 edges: class runs 2 class 0 + 1 class 2; RN runs 1 none + 2 S111.
        let mut b = vec![3u8];
        put(&mut b, 1);
        put(&mut b, 4);
        b.extend_from_slice(b"S111");
        put(&mut b, 4);
        b.push(3);
        put(&mut b, 2);
        put(&mut b, 1);
        b.push(0);
        put(&mut b, 0);
        b.push(2);
        put(&mut b, 2);
        put(&mut b, 2);
        put(&mut b, 0);
        put(&mut b, 0);
        put(&mut b, 1);
        put(&mut b, 1);
        for (x, y) in [(0, 0), (1, 0), (2, 0), (3, 0)] {
            put(&mut b, x);
            put(&mut b, y);
        }
        let r = decode_roads(&b).unwrap();
        assert_eq!(r.chains[0].classes, vec![0, 0, 2]);
        assert_eq!(r.chains[0].rn, vec![None, Some(0), Some(0)]);
        assert_eq!(r.chains[0].primary_class, 0);

        // class runs wrong sum
        let mut bad = vec![3u8];
        put(&mut bad, 0);
        put(&mut bad, 3);
        bad.push(3);
        put(&mut bad, 1);
        put(&mut bad, 1);
        bad.push(0);
        put(&mut bad, 1);
        assert!(decode_roads(&bad).is_err());
        // wrong version
        let mut bad = roads(&[("G1", 0, &[(0, 0), (1, 1)])]);
        bad[0] = 2;
        assert!(decode_roads(&bad).unwrap_err().contains("version"));
        // trailing partial chain
        let mut bad = roads(&[("G1", 0, &[(0, 0), (1, 1)])]);
        bad.push(0);
        assert!(decode_roads(&bad).is_err());
    }

    #[test]
    fn roads_sort_order_is_class_then_descending_length_with_tolerance() {
        // class 0 then class 1: fine; reversed order: error.
        let good = roads(&[("G1", 0, &[(0, 0), (1, 0)]), ("S1", 1, &[(0, 0), (1, 0)])]);
        assert!(decode_roads(&good).is_ok());
        let bad = roads(&[("S1", 1, &[(0, 0), (1, 0)]), ("G1", 0, &[(0, 0), (1, 0)])]);
        assert!(decode_roads(&bad).unwrap_err().contains("class order"));
        let bad = roads(&[("G1", 0, &[(0, 0), (1, 0)]), ("G2", 0, &[(0, 0), (1, 0), (1, 1)])]);
        assert!(decode_roads(&bad).unwrap_err().contains("length order"));
        // equal lengths in either order are fine.
        let good = roads(&[("G1", 0, &[(0, 0), (1, 0)]), ("G2", 0, &[(5, 5), (6, 5)])]);
        assert!(decode_roads(&good).is_ok());
    }

    #[test]
    fn polygons_check_rings_net_area_and_order() {
        let outer = [(0, 0), (0, 10), (10, 10), (10, 0)]; // clockwise: negative doubled area
        let hole = [(2, 2), (8, 2), (8, 8), (2, 8)]; // counter-clockwise: positive
        let big = polygon(&[&outer, &hole]);
        let mut data = big.clone();
        data.extend_from_slice(&polygon(&[&[(20, 20), (20, 25), (25, 25), (25, 20)]]));
        let p = decode_polygons(&data).unwrap();
        assert_eq!(p.features.len(), 2);
        assert_eq!(p.features[0].net_area, 128);
        assert!(p.features[0].net_area > p.features[1].net_area);

        let mut rev = polygon(&[&[(20, 20), (20, 25), (25, 25), (25, 20)]]);
        rev.extend_from_slice(&big);
        assert!(decode_polygons(&rev).unwrap_err().contains("area order"));
        // closing point repeated
        let bad = polygon(&[&[(0, 0), (0, 5), (5, 5), (0, 0)]]);
        assert!(decode_polygons(&bad).unwrap_err().contains("closing"));
        // fewer than 3 points
        let bad = polygon(&[&[(0, 0), (1, 1)]]);
        assert!(decode_polygons(&bad).is_err());
    }

    #[test]
    fn rail_and_poi_decode() {
        let mut rail = Vec::new();
        put(&mut rail, 2);
        put(&mut rail, 5);
        put(&mut rail, 0);
        put(&mut rail, 1);
        put(&mut rail, 1);
        let r = decode_rail(&rail).unwrap();
        assert_eq!(r.chains, vec![vec![(5, 0), (6, 1)]]);
        assert!(decode_rail(&[2]).is_err());

        let mut poi = vec![2u8];
        put(&mut poi, 1);
        put(&mut poi, 2);
        poi.extend_from_slice(b"AD");
        put(&mut poi, 1);
        put(&mut poi, 9);
        poi.extend_from_slice("三水区".as_bytes());
        put(&mut poi, 5);
        poi.extend_from_slice(b"Sansh");
        put(&mut poi, 2);
        put(&mut poi, 0);
        put(&mut poi, 0);
        put(&mut poi, 100);
        put(&mut poi, 200);
        put(&mut poi, 0);
        put(&mut poi, 0);
        put(&mut poi, 100);
        put(&mut poi, 200);
        let p = decode_poi(&poi).unwrap();
        assert_eq!(p.classes, vec![*b"AD"]);
        assert_eq!(p.names[0].zh, "三水区");
        assert_eq!(p.names[0].py, "Sansh");
        assert_eq!(p.names[0].record_off, 6);
        assert_eq!(p.points.len(), 2);
        assert_eq!(p.points[0], PoiPoint { x: 100, y: 200, class_id: 0, name_id: 0 });

        // unsorted points
        let mut bad = poi.clone();
        // last point x is 100 after delta 0, so make it smaller via negative delta? simpler build separate
        bad.truncate(bad.len() - 4);
        put(&mut bad, -10);
        put(&mut bad, 0);
        assert!(decode_poi(&bad).unwrap_err().contains("sorts before"));
        // non-canonical class
        let mut bad = vec![2u8];
        put(&mut bad, 1);
        put(&mut bad, 2);
        bad.extend_from_slice(b"ZZ");
        put(&mut bad, 0);
        put(&mut bad, 0);
        assert!(decode_poi(&bad).unwrap_err().contains("canonical"));
        // non-ASCII pinyin
        let mut bad = vec![2u8];
        put(&mut bad, 0);
        put(&mut bad, 1);
        put(&mut bad, 3);
        bad.extend_from_slice(b"abc");
        put(&mut bad, 1);
        bad.push(0xC3);
        put(&mut bad, 0);
        assert!(decode_poi(&bad).unwrap_err().contains("ASCII"));
    }

    #[test]
    fn overlong_chains_and_long_names_are_refused() {
        let pts: Vec<(i32, i32)> = (0..=128).map(|i| (i, 0)).collect();
        let bad = roads(&[("G1", 0, &pts)]);
        let err = decode_roads(&bad).unwrap_err();
        assert!(err.contains("128") && err.contains("129"), "{err}");

        let mut rail = Vec::new();
        put(&mut rail, 129);
        let (mut x, mut y) = (0, 0);
        for i in 0..129 {
            put(&mut rail, i - x);
            put(&mut rail, -y);
            x = i;
            y = 0;
        }
        let err = decode_rail(&rail).unwrap_err();
        assert!(err.contains("128") && err.contains("129"), "{err}");

        for (zh, py) in [("a".repeat(64), "A".to_string()), ("三".to_string(), "a".repeat(64))] {
            let mut bad = vec![2u8];
            put(&mut bad, 0);
            put(&mut bad, 1);
            put(&mut bad, zh.len() as i32);
            bad.extend_from_slice(zh.as_bytes());
            put(&mut bad, py.len() as i32);
            bad.extend_from_slice(py.as_bytes());
            put(&mut bad, 0);
            let err = decode_poi(&bad).unwrap_err();
            assert!(err.contains("64 or more"), "{err}");
        }

        // A length prefix that is not one byte is refused even when its value is small.
        let mut bad = vec![2u8];
        put(&mut bad, 0);
        put(&mut bad, 1);
        bad.extend_from_slice(&[0x86, 0x00]); // zh_len 3 in two bytes
        bad.extend_from_slice("三".as_bytes());
        put(&mut bad, 1);
        bad.push(b'A');
        put(&mut bad, 0);
        let err = decode_poi(&bad).unwrap_err();
        assert!(err.contains("not one"), "{err}");
    }
}
