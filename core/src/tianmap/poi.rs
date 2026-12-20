//! POI layer (`aanp` and `agnp`): `build_poi` in `build_tile_final.py`.

use std::collections::{HashMap, HashSet};

use super::shapefile;
use super::write_varint;
use super::zip::TileZip;

pub const AANP_CLASSES: [&str; 6] = ["DH", "HB", "HA", "IG", "IE", "DA"];
pub const AGNP_CLASSES: [&str; 4] = ["AF", "AD", "CA", "AE"];
pub const POI_FORMAT_VERSION: u8 = 2;
const SCALE: f64 = 3000.0;

struct RawPoint {
    x: i64,
    y: i64,
    code: String,
    name: String,
    pinyin: String,
}

struct NamePair {
    name: String,
    pinyin: String,
    name_b: Vec<u8>,
    pinyin_b: Vec<u8>,
}

/// Python `s.encode('ascii', 'ignore')`: drops every non-ASCII character.
fn ascii_ignore(s: &str) -> Vec<u8> {
    s.chars().filter(|c| (*c as u32) < 128).map(|c| c as u8).collect()
}

/// Returns `(poi_bin, points, names, classes)`.
pub fn build(z: &mut TileZip) -> Result<(Vec<u8>, usize, usize, usize), String> {
    let mut pts: Vec<RawPoint> = Vec::new();
    for (layer, selected) in [("aanp", &AANP_CLASSES[..]), ("agnp", &AGNP_CLASSES[..])] {
        let dbf_bytes = z.read_layer(layer, "dbf")?;
        let rows = shapefile::read_dbf(&dbf_bytes)?;
        let shp_bytes = z.read_layer(layer, "shp")?;
        let shapes = shapefile::read_shp_water(&shp_bytes)?;
        for (row, parts) in rows.iter().zip(shapes.iter()) {
            let code = row.get("CLASS").map(String::as_str).unwrap_or("");
            if !selected.contains(&code) || parts.is_empty() {
                continue;
            }
            let Some(&p) = parts.first().and_then(|part| part.first()) else {
                continue;
            };
            let qx = (p[0] * SCALE).round_ties_even() as i64;
            let qy = (p[1] * SCALE).round_ties_even() as i64;
            let name = row.get("NAME").cloned().unwrap_or_default();
            let pinyin = row.get("PINYIN").cloned().unwrap_or_default();
            pts.push(RawPoint { x: qx, y: qy, code: code.to_string(), name, pinyin });
        }
    }

    let mut classes: Vec<String> = pts.iter().map(|p| p.code.clone()).collect();
    classes.sort();
    classes.dedup();
    let cid: HashMap<&str, usize> = classes.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut name_pairs: Vec<NamePair> = Vec::new();
    for p in &pts {
        let key = (p.name.clone(), p.pinyin.clone());
        if seen.insert(key) {
            name_pairs.push(NamePair {
                name: p.name.clone(),
                pinyin: p.pinyin.clone(),
                name_b: p.name.as_bytes().to_vec(),
                pinyin_b: ascii_ignore(&p.pinyin),
            });
        }
    }
    name_pairs.sort_by(|a, b| a.name_b.cmp(&b.name_b).then_with(|| a.pinyin_b.cmp(&b.pinyin_b)));
    let mut nid: HashMap<(String, String), usize> = HashMap::new();
    for (i, np) in name_pairs.iter().enumerate() {
        nid.insert((np.name.clone(), np.pinyin.clone()), i);
    }

    pts.sort_by(|a, b| a.x.cmp(&b.x).then_with(|| a.y.cmp(&b.y)).then_with(|| a.code.cmp(&b.code)));

    let mut raw = vec![POI_FORMAT_VERSION];
    write_varint(&mut raw, classes.len() as i64);
    for c in &classes {
        let b = c.as_bytes();
        write_varint(&mut raw, b.len() as i64);
        raw.extend_from_slice(b);
    }
    write_varint(&mut raw, name_pairs.len() as i64);
    for np in &name_pairs {
        write_varint(&mut raw, np.name_b.len() as i64);
        raw.extend_from_slice(&np.name_b);
        write_varint(&mut raw, np.pinyin_b.len() as i64);
        raw.extend_from_slice(&np.pinyin_b);
    }
    write_varint(&mut raw, pts.len() as i64);
    let mut px = 0i64;
    let mut py = 0i64;
    for p in &pts {
        write_varint(&mut raw, cid[p.code.as_str()] as i64);
        let nid_v = *nid.get(&(p.name.clone(), p.pinyin.clone())).unwrap() as i64;
        write_varint(&mut raw, nid_v);
        write_varint(&mut raw, p.x - px);
        write_varint(&mut raw, p.y - py);
        px = p.x;
        py = p.y;
    }
    Ok((raw, pts.len(), name_pairs.len(), classes.len()))
}
