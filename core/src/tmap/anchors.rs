//! The road RN anchor table (`TMAP_FORMAT.md` §3.2): one 12-byte record per distinct usable RN code, at the
//! midpoint of its longest continuous same-RN run inside one chain.

use crate::tmap::format::ANCHOR_LEN;
use crate::tmap::layers::Roads;
use std::collections::{HashMap, HashSet};

/// One anchor record, as stored in a tile's anchors segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorRecord {
    pub x_rel: u16,
    pub y_rel: u16,
    /// Offset from the start of the roads segment of the RN bytes (past the length prefix).
    pub rn_off: u32,
    pub rn_len: u8,
    /// 0 expressway, 1 class 1–3, 2 other.
    pub class: u8,
    /// 0 G, 1 S, 2 X/Y, 3 Q, 4 Z, 5 other.
    pub prio: u8,
}

impl AnchorRecord {
    pub fn encode(&self) -> [u8; ANCHOR_LEN as usize] {
        let mut b = [0u8; ANCHOR_LEN as usize];
        b[0..2].copy_from_slice(&self.x_rel.to_le_bytes());
        b[2..4].copy_from_slice(&self.y_rel.to_le_bytes());
        b[4..8].copy_from_slice(&self.rn_off.to_le_bytes());
        b[8] = self.rn_len;
        b[9] = self.class;
        b[10] = self.prio;
        b
    }

    pub fn decode(b: &[u8]) -> Result<AnchorRecord, String> {
        if b.len() < ANCHOR_LEN as usize {
            return Err("anchor record: shorter than 12 bytes".into());
        }
        let rn_len = b[8];
        if !(1..=8).contains(&rn_len) {
            return Err(format!("anchor record: rn_len {rn_len} is not 1..=8"));
        }
        let class = b[9];
        if class > 2 {
            return Err(format!("anchor record: class {class} is not 0..=2"));
        }
        let prio = b[10];
        if prio > 5 {
            return Err(format!("anchor record: priority {prio} is not 0..=5"));
        }
        if b[11] != 0 {
            return Err("anchor record: reserved byte is not zero".into());
        }
        Ok(AnchorRecord {
            x_rel: u16::from_le_bytes([b[0], b[1]]),
            y_rel: u16::from_le_bytes([b[2], b[3]]),
            rn_off: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            rn_len,
            class,
            prio,
        })
    }
}

/// A tile's anchor table and the codes that got no record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchors {
    pub records: Vec<AnchorRecord>,
    pub skipped: Vec<String>,
}

/// Prefix priority: G, S, X/Y, Q, Z, then any other first byte.
pub fn prefix_prio(rn: &[u8]) -> u8 {
    match rn.first().copied() {
        Some(b'G') => 0,
        Some(b'S') => 1,
        Some(b'X' | b'Y') => 2,
        Some(b'Q') => 3,
        Some(b'Z') => 4,
        _ => 5,
    }
}

struct Best {
    length: f64,
    x_rel: u16,
    y_rel: u16,
    rn_off: u32,
    rn_len: u8,
    class: u8,
    prio: u8,
    bytes: Vec<u8>,
}

/// Computes a tile's anchors and skipped codes from its decoded roads and bbox origin.
pub fn build(roads: &Roads, x0: i32, y0: i32) -> Anchors {
    let mut best: HashMap<Vec<u8>, Best> = HashMap::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut skipped_seen: HashSet<Vec<u8>> = HashSet::new();
    for chain in &roads.chains {
        let edges = chain.classes.len();
        let mut k = 0;
        while k < edges {
            let rn_idx = chain.rn[k];
            let mut j = k + 1;
            while j < edges && chain.rn[j] == rn_idx {
                j += 1;
            }
            if let Some(idx) = rn_idx {
                let s = &roads.strings[idx];
                if s.bytes.is_empty() || s.bytes.len() > 8 || !s.bytes.is_ascii() {
                    if skipped_seen.insert(s.bytes.clone()) {
                        skipped.push(String::from_utf8_lossy(&s.bytes).into_owned());
                    }
                } else {
                    let mut length = 0.0f64;
                    for e in k..j {
                        let (x1, y1) = chain.points[e];
                        let (x2, y2) = chain.points[e + 1];
                        let dx = x2 as f64 - x1 as f64;
                        let dy = y2 as f64 - y1 as f64;
                        length += (dx * dx + dy * dy).sqrt();
                    }
                    let replace = match best.get(&s.bytes) {
                        Some(b) => length > b.length,
                        None => true,
                    };
                    if replace {
                        let half = length / 2.0;
                        let mut acc = 0.0f64;
                        let mut mid_edge = k;
                        let mut fx = chain.points[k].0 as f64;
                        let mut fy = chain.points[k].1 as f64;
                        for e in k..j {
                            let (x1, y1) = chain.points[e];
                            let (x2, y2) = chain.points[e + 1];
                            let dx = x2 as f64 - x1 as f64;
                            let dy = y2 as f64 - y1 as f64;
                            let d = (dx * dx + dy * dy).sqrt();
                            if acc + d >= half {
                                let t = if d > 0.0 { (half - acc) / d } else { 0.0 };
                                fx = x1 as f64 + t * dx;
                                fy = y1 as f64 + t * dy;
                                mid_edge = e;
                                break;
                            }
                            acc += d;
                        }
                        let xr = (fx.round() as i64 - x0 as i64).clamp(0, 0xFFFF) as u16;
                        let yr = (fy.round() as i64 - y0 as i64).clamp(0, 0xFFFF) as u16;
                        let class = chain.classes[mid_edge];
                        best.insert(
                            s.bytes.clone(),
                            Best {
                                length,
                                x_rel: xr,
                                y_rel: yr,
                                rn_off: s.off,
                                rn_len: s.bytes.len() as u8,
                                class,
                                prio: prefix_prio(&s.bytes),
                                bytes: s.bytes.clone(),
                            },
                        );
                    }
                }
            }
            k = j;
        }
    }
    let mut entries: Vec<Best> = best.into_values().collect();
    entries.sort_by(|a, b| {
        (a.class, a.prio, &a.bytes, a.x_rel, a.y_rel).cmp(&(b.class, b.prio, &b.bytes, b.x_rel, b.y_rel))
    });
    let records = entries
        .into_iter()
        .map(|b| AnchorRecord {
            x_rel: b.x_rel,
            y_rel: b.y_rel,
            rn_off: b.rn_off,
            rn_len: b.rn_len,
            class: b.class,
            prio: b.prio,
        })
        .collect();
    Anchors { records, skipped }
}

/// Alias for [`build`].
pub fn compute(roads: &Roads, x0: i32, y0: i32) -> Anchors {
    build(roads, x0, y0)
}

/// Encodes a table's records back to back.
pub fn encode_records(records: &[AnchorRecord]) -> Vec<u8> {
    let mut out = Vec::with_capacity(records.len() * ANCHOR_LEN as usize);
    for r in records {
        out.extend_from_slice(&r.encode());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmap::layers::decode_roads;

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

    struct Chain<'a> {
        classes: &'a [u8],
        rn: &'a [Option<usize>],
        points: &'a [(i32, i32)],
    }

    fn full_roads(strings: &[&str], chains: &[Chain<'_>]) -> Vec<u8> {
        let mut b = vec![3u8];
        put(&mut b, strings.len() as i32);
        for s in strings {
            put(&mut b, s.len() as i32);
            b.extend_from_slice(s.as_bytes());
        }
        for ch in chains {
            let n = ch.points.len();
            assert_eq!(ch.classes.len(), n - 1);
            assert_eq!(ch.rn.len(), n - 1);
            put(&mut b, n as i32);
            if ch.classes.iter().all(|&c| c == ch.classes[0]) {
                b.push(ch.classes[0]);
            } else {
                b.push(3);
                let mut runs: Vec<(usize, u8)> = Vec::new();
                for &c in ch.classes {
                    if let Some(last) = runs.last_mut() {
                        if last.1 == c {
                            last.0 += 1;
                            continue;
                        }
                    }
                    runs.push((1, c));
                }
                put(&mut b, runs.len() as i32);
                for (len, c) in runs {
                    put(&mut b, len as i32 - 1);
                    b.push(c);
                }
            }
            if ch.rn.iter().all(|r| r.is_none()) {
                put(&mut b, 0);
            } else if ch.rn.iter().all(|&r| r == ch.rn[0]) {
                put(&mut b, ch.rn[0].unwrap() as i32 + 1);
            } else {
                put(&mut b, strings.len() as i32 + 1);
                let mut runs: Vec<(usize, Option<usize>)> = Vec::new();
                for &r in ch.rn {
                    if let Some(last) = runs.last_mut() {
                        if last.1 == r {
                            last.0 += 1;
                            continue;
                        }
                    }
                    runs.push((1, r));
                }
                put(&mut b, runs.len() as i32);
                for (len, r) in runs {
                    put(&mut b, len as i32 - 1);
                    put(&mut b, r.map(|i| i as i32 + 1).unwrap_or(0));
                }
            }
            let (mut px, mut py) = (0, 0);
            for &(x, y) in ch.points {
                put(&mut b, x - px);
                put(&mut b, y - py);
                px = x;
                py = y;
            }
        }
        b
    }

    #[test]
    fn anchor_records_round_trip() {
        let r = AnchorRecord { x_rel: 300, y_rel: 400, rn_off: 99, rn_len: 4, class: 1, prio: 2 };
        let b = r.encode();
        assert_eq!(AnchorRecord::decode(&b).unwrap(), r);
        let mut bad = b;
        bad[11] = 1;
        assert!(AnchorRecord::decode(&bad).is_err());
        let mut bad = b;
        bad[8] = 9;
        assert!(AnchorRecord::decode(&bad).is_err());
    }

    #[test]
    fn priority_mapping() {
        assert_eq!(prefix_prio(b"G105"), 0);
        assert_eq!(prefix_prio(b"S111"), 1);
        assert_eq!(prefix_prio(b"X01"), 2);
        assert_eq!(prefix_prio(b"Y01"), 2);
        assert_eq!(prefix_prio(b"Q1"), 3);
        assert_eq!(prefix_prio(b"Z1"), 4);
        assert_eq!(prefix_prio(b"C1"), 5);
    }

    #[test]
    fn longest_run_midpoint_uses_the_midpoint_edge_class() {
        // One chain: edge 0 RT G1 (length 4), edges 1..2 RN S2 (length 2 + 4 = 6).
        // S2's midpoint is 3 units from (14,20), on the second edge (length 4), class 2.
        let pts = [(10, 20), (14, 20), (14, 22), (14, 26)];
        let data =
            full_roads(&["G1", "S2"], &[Chain { classes: &[0, 1, 2], rn: &[Some(0), Some(1), Some(1)], points: &pts }]);
        let roads = decode_roads(&data).unwrap();
        let a = build(&roads, 10, 20);
        assert!(a.skipped.is_empty());
        assert_eq!(a.records.len(), 2);
        let s2 = a.records.iter().find(|r| r.class == 2).unwrap();
        assert_eq!((s2.x_rel, s2.y_rel, s2.prio), (4, 3, 1));
        let g1 = a.records.iter().find(|r| r.class == 0).unwrap();
        assert_eq!((g1.x_rel, g1.y_rel, g1.prio), (2, 0, 0));
        assert_eq!(a.records[0].class, 0);
        assert_eq!(a.records[1].class, 2);
        assert_eq!(s2.rn_off, roads.strings.iter().find(|s| s.bytes == b"S2").unwrap().off);
    }

    #[test]
    fn ties_keep_the_first_run_and_bad_codes_are_skipped() {
        let strings = ["G1", "S2", "红梅谷", "G12345678"];
        let p1 = [(0, 0), (4, 0)];
        let p2 = [(100, 50), (104, 50)];
        let p3 = [(0, 0), (10, 0), (10, 1), (10, 2), (10, 3)];
        let data = full_roads(
            &strings,
            &[
                Chain { classes: &[0], rn: &[Some(0)], points: &p1 },
                Chain { classes: &[0], rn: &[Some(0)], points: &p2 },
                Chain { classes: &[1, 1, 1, 1], rn: &[Some(1), Some(2), Some(3), None], points: &p3 },
            ],
        );
        let roads = decode_roads(&data).unwrap();
        let a = build(&roads, 0, 0);
        let g1 = a.records.iter().find(|r| r.prio == 0).unwrap();
        assert_eq!((g1.x_rel, g1.y_rel), (2, 0), "the first of two equal-length G1 runs wins");
        let skipped_set: HashSet<String> = a.skipped.iter().cloned().collect();
        assert!(skipped_set.contains("红梅谷"));
        assert!(skipped_set.contains("G12345678"));
        assert_eq!(a.records.len(), 2, "G1 and S2 only");
    }
}
