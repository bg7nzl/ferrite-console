//! Roads (`lrdl`): `build` and `encode_full` from `build_roads_final.py`.

use std::cmp::Ordering;
use std::collections::HashMap;

use super::shapefile;
use super::zip::TileZip;
use super::{
    border_mask, dp_indices, pairwise_sum, py_round, write_varint, Bounds, DegPoint, GridPoint, BORDER_EPS, SCALE,
};

pub const TOLERANCE: [f64; 3] = [0.0008, 0.0012, 0.002];
pub const MIN_LEN_OTHER: f64 = 0.003;
pub const FORMAT_VERSION: u8 = 3;

struct PreLine {
    cat: u8,
    rn: String,
    pts: Vec<GridPoint>,
}

struct Chain {
    cls: Vec<u8>,
    rns: Vec<String>,
    pts: Vec<GridPoint>,
}

/// `runs_of(seq)` for a non-empty sequence: `(start, end_inclusive, value)` runs.
fn runs_of<T: PartialEq>(seq: &[T]) -> Vec<(usize, usize, &T)> {
    if seq.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    let mut prev = &seq[0];
    let mut start = 0usize;
    for (k, v) in seq.iter().enumerate().skip(1) {
        if v != prev {
            runs.push((start, k - 1, prev));
            start = k;
            prev = v;
        }
    }
    runs.push((start, seq.len() - 1, prev));
    runs
}

/// `chain_length(pts)`: sum of Euclidean edge lengths on the integer grid; Python evaluates each
/// integer-square sum exactly and takes `** 0.5`, then adds left to right.
fn chain_length(pts: &[GridPoint]) -> f64 {
    let mut total = 0.0f64;
    for w in pts.windows(2) {
        let dx = (w[1].0 - w[0].0) as i128;
        let dy = (w[1].1 - w[0].1) as i128;
        let sum = dx * dx + dy * dy;
        total += (sum as f64).powf(0.5);
    }
    total
}

/// `chain_primary_class(cls)`: mixed chains use their highest class over `cls[1:]`.
fn chain_primary_class(cls: &[u8]) -> u8 {
    if cls.len() > 1 {
        *cls[1..].iter().min().unwrap()
    } else {
        cls[0]
    }
}

/// `np.sqrt((np.diff(pts, axis=0) ** 2).sum(1)).sum()`: the outer `.sum()` is pairwise in numpy.
fn polyline_length(pts: &[DegPoint]) -> f64 {
    let mut sq: Vec<f64> = Vec::with_capacity(pts.len().saturating_sub(1));
    for w in pts.windows(2) {
        let dx = w[1][0] - w[0][0];
        let dy = w[1][1] - w[0][1];
        sq.push(dx * dx + dy * dy);
    }
    let lens: Vec<f64> = sq.into_iter().map(f64::sqrt).collect();
    pairwise_sum(&lens)
}

/// Reads the `lrdl` DBF rows and road shapes, builds the merged chains and encodes the full format.
/// Returns `(full_bin, chains, points)`.
pub fn build(z: &mut TileZip, bounds: Bounds) -> Result<(Vec<u8>, usize, usize), String> {
    let dbf_bytes = z.read_layer("lrdl", "dbf")?;
    let shp_bytes = z.read_layer("lrdl", "shp")?;
    let rows = shapefile::read_dbf(&dbf_bytes)?;
    let shapes = shapefile::read_shp_roads(&shp_bytes)?;

    let xmin = py_round(bounds.0, 6);
    let ymin = py_round(bounds.1, 6);
    let xmax = py_round(bounds.2, 6);
    let ymax = py_round(bounds.3, 6);
    let bounds = (xmin, ymin, xmax, ymax);
    let x0 = (xmin * SCALE).round_ties_even() as i64;
    let x1 = (xmax * SCALE).round_ties_even() as i64;
    let y0 = (ymin * SCALE).round_ties_even() as i64;
    let y1 = (ymax * SCALE).round_ties_even() as i64;

    let mut pre_lines: Vec<PreLine> = Vec::new();
    for (row, parts) in rows.iter().zip(shapes.iter()) {
        let r = row.get("RTEG").map(String::as_str).unwrap_or("");
        let cat = if r == "高速" {
            0u8
        } else if matches!(r, "一级" | "二级" | "三级") {
            1
        } else {
            2
        };
        let rn = row.get("RN").map(|s| s.replace('\u{FFFD}', "")).unwrap_or_default();
        for pts in parts {
            let bm = border_mask(pts, bounds);
            let has_border = bm.iter().any(|&b| b);
            if cat == 2 && !has_border {
                let length = polyline_length(pts);
                if length < MIN_LEN_OTHER {
                    continue;
                }
            }
            let idx = dp_indices(pts, TOLERANCE[cat as usize], if has_border { Some(&bm) } else { None });
            let s: Vec<DegPoint> = idx.iter().map(|&i| pts[i]).collect();
            let mut coords: Vec<GridPoint> = s
                .iter()
                .map(|p| ((p[0] * SCALE).round_ties_even() as i64, (p[1] * SCALE).round_ties_even() as i64))
                .collect();
            for (k, p) in s.iter().enumerate() {
                if (p[0] - xmin).abs() < BORDER_EPS {
                    coords[k].0 = x0;
                }
                if (p[0] - xmax).abs() < BORDER_EPS {
                    coords[k].0 = x1;
                }
                if (p[1] - ymin).abs() < BORDER_EPS {
                    coords[k].1 = y0;
                }
                if (p[1] - ymax).abs() < BORDER_EPS {
                    coords[k].1 = y1;
                }
            }
            let mut q: Vec<GridPoint> = Vec::with_capacity(coords.len());
            for (k, c) in coords.iter().enumerate() {
                if k == 0 || *c != coords[k - 1] {
                    q.push(*c);
                }
            }
            if q.len() < 2 {
                continue;
            }
            pre_lines.push(PreLine { cat, rn: rn.clone(), pts: q });
        }
    }

    // Merge regardless of class, breaking at branch nodes (degree >= 3).
    let mut deg: HashMap<GridPoint, usize> = HashMap::new();
    for pl in &pre_lines {
        *deg.entry(pl.pts[0]).or_insert(0) += 1;
        *deg.entry(*pl.pts.last().unwrap()).or_insert(0) += 1;
    }
    let mut node_ends: HashMap<GridPoint, Vec<(usize, u8)>> = HashMap::new();
    for (idx, pl) in pre_lines.iter().enumerate() {
        node_ends.entry(pl.pts[0]).or_default().push((idx, 0));
        node_ends.entry(*pl.pts.last().unwrap()).or_default().push((idx, 1));
    }
    let mut used = vec![false; pre_lines.len()];
    let mut chains: Vec<Chain> = Vec::new();
    for idx in 0..pre_lines.len() {
        if used[idx] {
            continue;
        }
        used[idx] = true;
        let pl = &pre_lines[idx];
        let mut chain_pts: Vec<GridPoint> = pl.pts.clone();
        let mut cls: Vec<u8> = vec![pl.cat; pl.pts.len()];
        let mut rns: Vec<String> = vec![pl.rn.clone(); pl.pts.len()];

        loop {
            let end = *chain_pts.last().unwrap();
            let cand: Vec<(usize, u8)> =
                node_ends.get(&end).map(|v| v.iter().copied().filter(|(i, _)| !used[*i]).collect()).unwrap_or_default();
            if cand.len() != 1 || deg.get(&end).copied().unwrap_or(0) != 2 {
                break;
            }
            let (j, e) = cand[0];
            used[j] = true;
            let cj = pre_lines[j].cat;
            let rnj = &pre_lines[j].rn;
            let pj = &pre_lines[j].pts;
            if e == 0 {
                chain_pts.extend_from_slice(&pj[1..]);
            } else {
                chain_pts.extend(pj[..pj.len() - 1].iter().rev().copied());
            }
            for _ in 0..pj.len() - 1 {
                cls.push(cj);
                rns.push(rnj.clone());
            }
        }
        loop {
            let st = chain_pts[0];
            let cand: Vec<(usize, u8)> =
                node_ends.get(&st).map(|v| v.iter().copied().filter(|(i, _)| !used[*i]).collect()).unwrap_or_default();
            if cand.len() != 1 || deg.get(&st).copied().unwrap_or(0) != 2 {
                break;
            }
            let (j, e) = cand[0];
            used[j] = true;
            let cj = pre_lines[j].cat;
            let rnj = &pre_lines[j].rn;
            let pj = &pre_lines[j].pts;
            let mut new_pts: Vec<GridPoint> = Vec::with_capacity(pj.len() - 1 + chain_pts.len());
            if e == 1 {
                new_pts.extend_from_slice(&pj[..pj.len() - 1]);
            } else {
                new_pts.extend(pj[1..].iter().rev().copied());
            }
            new_pts.extend_from_slice(&chain_pts);
            chain_pts = new_pts;
            let mut new_cls: Vec<u8> = vec![cj; pj.len()];
            new_cls.extend_from_slice(&cls[1..]);
            cls = new_cls;
            let mut new_rns: Vec<String> = vec![rnj.clone(); pj.len()];
            new_rns.extend_from_slice(&rns[1..]);
            rns = new_rns;
        }
        chains.push(Chain { cls, rns, pts: chain_pts });
    }

    // Stable sort by (highest class in the chain, -length).
    chains.sort_by(|a, b| {
        let ca = chain_primary_class(&a.cls);
        let cb = chain_primary_class(&b.cls);
        if ca != cb {
            return ca.cmp(&cb);
        }
        let la = chain_length(&a.pts);
        let lb = chain_length(&b.pts);
        lb.partial_cmp(&la).unwrap_or(Ordering::Equal)
    });

    let out = encode_full(&chains);
    let npts: usize = chains.iter().map(|c| c.pts.len()).sum();
    Ok((out, chains.len(), npts))
}

/// `encode_full(chains)`: string table, class/RN runs and coordinate deltas.
fn encode_full(chains: &[Chain]) -> Vec<u8> {
    let mut run_counts: HashMap<String, usize> = HashMap::new();
    for ch in chains {
        for (_, _, r) in runs_of(&ch.rns[1..]) {
            if !r.is_empty() {
                *run_counts.entry(r.clone()).or_insert(0) += 1;
            }
        }
    }
    let mut strings: Vec<(String, usize)> = run_counts.into_iter().collect();
    strings.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut sid: HashMap<String, usize> = HashMap::new();
    for (i, (s, _)) in strings.iter().enumerate() {
        sid.insert(s.clone(), i + 1);
    }
    let nstr = strings.len();

    let mut out = vec![FORMAT_VERSION];
    write_varint(&mut out, nstr as i64);
    for (s, _) in &strings {
        let b = s.as_bytes();
        write_varint(&mut out, b.len() as i64);
        out.extend_from_slice(b);
    }

    for ch in chains {
        let n = ch.pts.len();
        write_varint(&mut out, n as i64);

        let cr = runs_of(&ch.cls[1..]);
        if cr.len() == 1 {
            out.push(*cr[0].2);
        } else {
            out.push(3);
            write_varint(&mut out, cr.len() as i64);
            for (a, b, c) in cr {
                write_varint(&mut out, (b - a) as i64);
                out.push(*c);
            }
        }

        let rr = runs_of(&ch.rns[1..]);
        if rr.is_empty() || (rr.len() == 1 && rr[0].2.is_empty()) {
            write_varint(&mut out, 0);
        } else if rr.len() == 1 {
            write_varint(&mut out, *sid.get(rr[0].2.as_str()).unwrap() as i64);
        } else {
            write_varint(&mut out, (nstr + 1) as i64);
            write_varint(&mut out, rr.len() as i64);
            for (a, b, r) in rr {
                write_varint(&mut out, (b - a) as i64);
                let v = if r.is_empty() { 0i64 } else { *sid.get(r.as_str()).unwrap() as i64 };
                write_varint(&mut out, v);
            }
        }

        let mut px = 0i64;
        let mut py = 0i64;
        for &(x, y) in &ch.pts {
            write_varint(&mut out, x - px);
            write_varint(&mut out, y - py);
            px = x;
            py = y;
        }
    }
    out
}
