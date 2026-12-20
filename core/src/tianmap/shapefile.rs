//! Shapefile/DBF readers mirroring `read_layer_from_zip` (roads) and `read_dbf_rows`.

use std::collections::HashMap;
use std::sync::OnceLock;

use encoding_rs::GBK;

use super::{Bounds, DegPoint};

/// One DBF record as field name -> GBK-decoded, replaced, stripped text.
pub type DbfRow = HashMap<String, String>;

/// Code points encoding_rs's GBK index maps that Python's strict `gbk` codec rejects (the non-PUA
/// part of the difference; encoding_rs's PUA mappings are rejected by range). Shared pairs have the
/// same code point, except U+3000 which Python also accepts at A1A1.
const NON_PYTHON_EXTRAS: [u16; 101] = [
    0x01F9, 0x1E3F, 0x20AC, 0x2E81, 0x2E84, 0x2E88, 0x2E8B, 0x2E8C, 0x2E97, 0x2EA7, 0x2EAA, 0x2EAE, 0x2EB3, 0x2EB6,
    0x2EB7, 0x2EBB, 0x2ECA, 0x2FF0, 0x2FF1, 0x2FF2, 0x2FF3, 0x2FF4, 0x2FF5, 0x2FF6, 0x2FF7, 0x2FF8, 0x2FF9, 0x2FFA,
    0x2FFB, 0x3000, 0x303E, 0x3447, 0x3473, 0x359E, 0x360E, 0x361A, 0x3918, 0x396E, 0x39CF, 0x39D0, 0x39DF, 0x3A73,
    0x3B4E, 0x3C6E, 0x3CE0, 0x4056, 0x415F, 0x4337, 0x43AC, 0x43B1, 0x43DD, 0x44D6, 0x464C, 0x4661, 0x4723, 0x4729,
    0x477C, 0x478D, 0x4947, 0x497A, 0x497D, 0x4982, 0x4983, 0x4985, 0x4986, 0x499B, 0x499F, 0x49B6, 0x49B7, 0x4C77,
    0x4C9F, 0x4CA0, 0x4CA1, 0x4CA2, 0x4CA3, 0x4D13, 0x4D14, 0x4D15, 0x4D16, 0x4D17, 0x4D18, 0x4D19, 0x4DAE, 0x9FB4,
    0x9FB5, 0x9FB6, 0x9FB7, 0x9FB8, 0x9FB9, 0x9FBA, 0x9FBB, 0xFE10, 0xFE11, 0xFE12, 0xFE13, 0xFE14, 0xFE15, 0xFE16,
    0xFE17, 0xFE18, 0xFE19,
];

/// Python's `gbk` two-byte mapping table; 0 marks a byte pair Python rejects. Built once from
/// encoding_rs's GBK index, removing the code points Python's CP936 codec does not map.
fn gbk_table() -> &'static [u16; 65536] {
    static TABLE: OnceLock<Box<[u16; 65536]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Box::new([0u16; 65536]);
        for lead in 0x81u16..=0xfe {
            for trail in 0x40u16..=0xfe {
                if trail == 0x7f {
                    continue;
                }
                let bytes = [lead as u8, trail as u8];
                let (s, had_errors) = GBK.decode_without_bom_handling(&bytes);
                if had_errors {
                    continue;
                }
                let mut chars = s.chars();
                let Some(c) = chars.next() else { continue };
                if chars.next().is_some() {
                    continue;
                }
                let cp = c as u32;
                if cp > 0xffff || (0xe000..=0xf8ff).contains(&cp) {
                    continue;
                }
                if !(lead == 0xa1 && trail == 0xa1) && NON_PYTHON_EXTRAS.contains(&(cp as u16)) {
                    continue;
                }
                table[((lead as usize) << 8) | trail as usize] = cp as u16;
            }
        }
        table
    })
}

/// Python `bytes.decode('gbk', errors='replace')`: valid two-byte GBK pairs map to one character;
/// every other non-ASCII byte becomes U+FFFD and advances one byte, as Python's codec does.
/// Returns the text and whether any invalid byte was replaced.
fn decode_gbk(bytes: &[u8]) -> (String, bool) {
    let table = gbk_table();
    let mut out = String::with_capacity(bytes.len());
    let mut bad = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if i + 1 < bytes.len() {
            let cp = table[((b as usize) << 8) | bytes[i + 1] as usize];
            if cp != 0 {
                if let Some(c) = char::from_u32(cp as u32) {
                    out.push(c);
                }
                i += 2;
            } else {
                out.push('\u{FFFD}');
                bad = true;
                i += 1;
            }
        } else {
            out.push('\u{FFFD}');
            bad = true;
            i += 1;
        }
    }
    (out, bad)
}

/// Python `str.strip()`: Unicode whitespace plus the ASCII control separators Python also strips.
fn py_strip(s: &str) -> String {
    let is_space = |c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}');
    s.trim_matches(is_space).to_string()
}

fn py_slice(buf: &[u8], start: usize, end: usize) -> &[u8] {
    let n = buf.len();
    let s = start.min(n);
    let e = end.min(n);
    if s >= e {
        &[]
    } else {
        &buf[s..e]
    }
}

/// Reads all DBF records: fields from the header, text decoded as GBK with invalid bytes replaced by
/// U+FFFD, then trimmed, exactly like `decode('gbk', errors='replace').strip()`.
pub fn read_dbf(dbf: &[u8]) -> Result<Vec<DbfRow>, String> {
    if dbf.len() < 32 {
        return Err("dbf shorter than its header".into());
    }
    let nrec = u32::from_le_bytes(dbf[4..8].try_into().unwrap()) as usize;
    let hlen = u16::from_le_bytes(dbf[8..10].try_into().unwrap()) as usize;
    let rlen = u16::from_le_bytes(dbf[10..12].try_into().unwrap()) as usize;

    let mut fields: Vec<(String, usize)> = Vec::new();
    let mut pos = 32usize;
    while pos < dbf.len() && dbf[pos] != 0x0D {
        if pos + 32 > dbf.len() {
            return Err("dbf field descriptor ends early".into());
        }
        let raw_name = &dbf[pos..pos + 11];
        let name_len = raw_name.iter().position(|&b| b == 0).unwrap_or(raw_name.len());
        let (fn_name, bad) = decode_gbk(&raw_name[..name_len]);
        if bad {
            return Err("dbf field name is not valid GBK".into());
        }
        // Field type at pos+11 is read in Python but never used.
        let fl = dbf[pos + 16] as usize;
        fields.push((fn_name, fl));
        pos += 32;
    }

    let mut offs: HashMap<String, (usize, usize)> = HashMap::new();
    let mut o = 1usize;
    for (fn_name, fl) in &fields {
        offs.insert(fn_name.clone(), (o, *fl));
        o += *fl;
    }

    let mut rows: Vec<DbfRow> = Vec::with_capacity(nrec);
    for i in 0..nrec {
        let base = hlen + i * rlen;
        let mut row = DbfRow::new();
        for (fn_name, _) in &fields {
            let (off, ln) = offs[fn_name];
            let bytes = py_slice(dbf, base + off, base + off + ln);
            let (decoded, _) = decode_gbk(bytes);
            row.insert(fn_name.clone(), py_strip(&decoded));
        }
        rows.push(row);
    }
    Ok(rows)
}

/// The shapefile header bbox `(xmin, ymin, xmax, ymax)` (`shp[36:68]`).
pub fn read_shp_bbox(shp: &[u8]) -> Result<Bounds, String> {
    if shp.len() < 68 {
        return Err("shp shorter than its header".into());
    }
    let f = |off: usize| f64::from_le_bytes(shp[off..off + 8].try_into().unwrap());
    Ok((f(36), f(44), f(52), f(60)))
}

fn parse_poly_record(rec: &[u8], filter_short_parts: bool) -> Result<Vec<Vec<DegPoint>>, String> {
    if rec.len() < 44 {
        return Err("shp polygon record is short".into());
    }
    let numparts = i32::from_le_bytes(rec[36..40].try_into().unwrap());
    let numpts = i32::from_le_bytes(rec[40..44].try_into().unwrap());
    if numparts < 0 || numpts < 0 {
        return Err("shp polygon record has a negative count".into());
    }
    let numparts = numparts as usize;
    let numpts = numpts as usize;
    let pidx_end = 44 + 4 * numparts;
    if rec.len() < pidx_end {
        return Err("shp parts index ends early".into());
    }
    let mut pidx = Vec::with_capacity(numparts);
    for i in 0..numparts {
        let v = i32::from_le_bytes(rec[44 + 4 * i..48 + 4 * i].try_into().unwrap());
        if v < 0 {
            return Err("shp part index is negative".into());
        }
        pidx.push(v as usize);
    }
    let pts_end = pidx_end + 16 * numpts;
    if rec.len() < pts_end {
        return Err("shp points end early".into());
    }
    let mut pts: Vec<DegPoint> = Vec::with_capacity(numpts);
    for i in 0..numpts {
        let off = pidx_end + 16 * i;
        let x = f64::from_le_bytes(rec[off..off + 8].try_into().unwrap());
        let y = f64::from_le_bytes(rec[off + 8..off + 16].try_into().unwrap());
        pts.push([x, y]);
    }
    let mut parts = Vec::new();
    for i in 0..numparts {
        let a = pidx[i];
        let b = if i + 1 < numparts { pidx[i + 1] } else { numpts };
        if filter_short_parts {
            // build_roads_final.read_layer_from_zip: `if b - a >= 2: parts.append(pts[a:b])`.
            if b >= a + 2 {
                let s = a.min(pts.len());
                let e = b.min(pts.len());
                if e >= s + 2 {
                    parts.push(pts[s..e].to_vec());
                }
            }
        } else {
            // build_water_res.read_layer_from_zip appends every ring slice.
            let s = a.min(pts.len());
            let e = b.min(pts.len());
            parts.push(if e >= s { pts[s..e].to_vec() } else { Vec::new() });
        }
    }
    Ok(parts)
}

fn parse_shp_records(shp: &[u8], roads_style: bool) -> Result<Vec<Vec<Vec<DegPoint>>>, String> {
    let n = shp.len();
    let mut pos = 100usize;
    let mut shapes: Vec<Vec<Vec<DegPoint>>> = Vec::new();
    while pos + 8 <= n {
        let clen = i32::from_be_bytes(shp[pos + 4..pos + 8].try_into().unwrap());
        pos += 8;
        if clen < 0 {
            return Err("shp record has a negative length".into());
        }
        let bytes = (clen as usize) * 2;
        let rec = py_slice(shp, pos, pos.saturating_add(bytes));
        pos = pos.saturating_add(bytes);
        if rec.len() < 4 {
            return Err("shp record is short".into());
        }
        let st = i32::from_le_bytes(rec[0..4].try_into().unwrap());
        if matches!(st, 3 | 5 | 13 | 15 | 23 | 25) {
            let parts = parse_poly_record(rec, roads_style)?;
            shapes.push(parts);
        } else if !roads_style && matches!(st, 1 | 11 | 21) {
            if rec.len() < 20 {
                return Err("shp point record is short".into());
            }
            let x = f64::from_le_bytes(rec[4..12].try_into().unwrap());
            let y = f64::from_le_bytes(rec[12..20].try_into().unwrap());
            shapes.push(vec![vec![[x, y]]]);
        } else {
            shapes.push(Vec::new());
        }
    }
    Ok(shapes)
}

/// `build_roads_final.read_layer_from_zip`'s shapes: multipart parts keep only parts with >= 2 points;
/// other shape types are empty part lists.
pub fn read_shp_roads(shp: &[u8]) -> Result<Vec<Vec<Vec<DegPoint>>>, String> {
    parse_shp_records(shp, true)
}

/// `build_water_res.read_layer_from_zip`'s shapes: rings keep every part; point records become one
/// single-point part.
pub fn read_shp_water(shp: &[u8]) -> Result<Vec<Vec<Vec<DegPoint>>>, String> {
    parse_shp_records(shp, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dbf_with_records(fields: &[(&str, u8)], records: &[&[u8]]) -> Vec<u8> {
        let mut d = vec![0u8; 32];
        let hlen = 32 + fields.len() * 32 + 1;
        let rlen: usize = 1 + fields.iter().map(|(_, l)| *l as usize).sum::<usize>();
        d[0] = 0x03;
        d[4..8].copy_from_slice(&(records.len() as u32).to_le_bytes());
        d[8..10].copy_from_slice(&(hlen as u16).to_le_bytes());
        d[10..12].copy_from_slice(&(rlen as u16).to_le_bytes());
        for (name, len) in fields {
            let mut desc = [0u8; 32];
            desc[..name.len()].copy_from_slice(name.as_bytes());
            desc[11] = b'C';
            desc[16] = *len;
            d.extend_from_slice(&desc);
        }
        d.push(0x0D);
        for rec in records {
            d.push(b' ');
            d.extend_from_slice(rec);
        }
        d
    }

    #[test]
    fn invalid_gbk_byte_becomes_replacement_char() {
        // 0xB4 0xF3 is a valid GBK character; a lone 0x80 is invalid in Python's gbk codec.
        let dbf = dbf_with_records(&[("NAME", 10)], &[&[0xB4, 0xF3, b' ', 0x80, b' ', b'Z', b' ', b' ', b' ', b' ']]);
        let rows = read_dbf(&dbf).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("NAME").unwrap(), "\u{5927} \u{FFFD} Z");
    }
}
