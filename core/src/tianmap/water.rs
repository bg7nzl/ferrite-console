//! Water/residential polygons and line layers (`hyda`, `resa`, `lrrl`): `build_water_res.py`.

use std::cmp::Ordering;
use std::collections::HashMap;

use super::shapefile;
use super::zip::TileZip;
use super::{border_mask, dp_indices, pairwise_sum, write_varint, Bounds, DegPoint, GridPoint, BORDER_EPS, SCALE};

pub const TOL_HYDA: f64 = 0.0015;
pub const MIN_AREA_HYDA: f64 = 2e-5;
pub const TOL_RESA: f64 = 0.0015;
pub const MIN_AREA_RESA: f64 = 2e-5;
pub const TOL_HYDL: f64 = 0.0015;
pub const MIN_LEN_HYDL: f64 = 0.003;

/// `ring_area(pts)` on original floating-point coordinates.
fn ring_area_float(pts: &[DegPoint]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut terms: Vec<f64> = Vec::with_capacity(pts.len() - 1);
    for i in 0..pts.len() - 1 {
        let a = pts[i][0] * pts[i + 1][1];
        let b = pts[i + 1][0] * pts[i][1];
        terms.push(a - b);
    }
    (0.5 * pairwise_sum(&terms)).abs()
}

/// `ring_area(np.vstack([q, q[:1]]))`: integer grid coordinates, summed as numpy int64, then 0.5*.
fn ring_area_grid_closed(q: &[GridPoint]) -> f64 {
    let n = q.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0i128;
    for i in 0..n {
        let (x1, y1) = q[i];
        let (x2, y2) = q[(i + 1) % n];
        sum += (x1 as i128) * (y2 as i128) - (x2 as i128) * (y1 as i128);
    }
    (0.5 * (sum as f64)).abs()
}

/// `quantize(s, bounds)`: ties-to-even scaling, boundary snapping, consecutive-duplicate removal.
pub(crate) fn quantize(s: &[DegPoint], bounds: Bounds) -> Vec<GridPoint> {
    let (xmin, ymin, xmax, ymax) = bounds;
    let x0 = (xmin * SCALE).round_ties_even() as i64;
    let x1 = (xmax * SCALE).round_ties_even() as i64;
    let y0 = (ymin * SCALE).round_ties_even() as i64;
    let y1 = (ymax * SCALE).round_ties_even() as i64;
    let mut coords: Vec<GridPoint> =
        s.iter().map(|p| ((p[0] * SCALE).round_ties_even() as i64, (p[1] * SCALE).round_ties_even() as i64)).collect();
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
    let mut out: Vec<GridPoint> = Vec::with_capacity(coords.len());
    for (k, c) in coords.iter().enumerate() {
        if k == 0 || *c != coords[k - 1] {
            out.push(*c);
        }
    }
    out
}

fn encode_points(out: &mut Vec<u8>, coords: &[GridPoint]) {
    let mut px = 0i64;
    let mut py = 0i64;
    for &(x, y) in coords {
        write_varint(out, x - px);
        write_varint(out, y - py);
        px = x;
        py = y;
    }
}

struct Feature {
    area: f64,
    order: usize,
    rings: Vec<Vec<GridPoint>>,
}

/// `build_polygons(zip, layer, tol, min_area, bounds)`: returns `(bytes, features, rings, points, maxring)`.
pub fn build_polygons(
    z: &mut TileZip,
    layer: &str,
    tol: f64,
    min_area: f64,
    bounds: Bounds,
) -> Result<(Vec<u8>, usize, usize, usize, usize), String> {
    let shp = z.read_layer(layer, "shp")?;
    let shapes = shapefile::read_shp_water(&shp)?;
    let mut features: Vec<Feature> = Vec::new();
    for (order, parts) in shapes.iter().enumerate() {
        let areas: Vec<f64> = parts.iter().map(|p| ring_area_float(p)).collect();
        let mut total = 0.0f64;
        for a in &areas {
            total += *a;
        }
        if total < min_area {
            continue;
        }
        let mut rings_out: Vec<Vec<GridPoint>> = Vec::new();
        for p in parts {
            let bm = border_mask(p, bounds);
            let has_border = bm.iter().any(|&b| b);
            let idx = dp_indices(p, tol, if has_border { Some(&bm) } else { None });
            let s: Vec<DegPoint> = idx.iter().map(|&i| p[i]).collect();
            if s.len() < 4 {
                continue;
            }
            let mut q = quantize(&s, bounds);
            if q.len() < 4 {
                continue;
            }
            if q[0] == *q.last().unwrap() {
                q.pop();
            }
            if q.len() < 3 || ring_area_grid_closed(&q) < min_area * 0.25 {
                continue;
            }
            rings_out.push(q);
        }
        if rings_out.is_empty() {
            continue;
        }
        let mut signed = 0.0f64;
        for q in &rings_out {
            let n = q.len();
            let mut terms: Vec<f64> = Vec::with_capacity(n);
            for i in 0..n {
                let j = (i + 1) % n;
                let x_i = q[i].0 as f64;
                let y_i = q[i].1 as f64;
                let x_j = q[j].0 as f64;
                let y_j = q[j].1 as f64;
                let a = x_i * y_j;
                let b = x_j * y_i;
                terms.push(a - b);
            }
            signed += 0.5 * pairwise_sum(&terms);
        }
        features.push(Feature { area: signed.abs(), order, rings: rings_out });
    }
    features.sort_by(|a, b| {
        let ord = b.area.partial_cmp(&a.area).unwrap_or(Ordering::Equal);
        ord.then_with(|| a.order.cmp(&b.order))
    });

    let mut out: Vec<u8> = Vec::new();
    let mut nfeat = 0usize;
    let mut nrings = 0usize;
    let mut npts = 0usize;
    let mut maxring = 0usize;
    for f in &features {
        nfeat += 1;
        nrings += f.rings.len();
        write_varint(&mut out, f.rings.len() as i64);
        for q in &f.rings {
            npts += q.len();
            maxring = maxring.max(q.len());
            write_varint(&mut out, q.len() as i64);
            encode_points(&mut out, q);
        }
    }
    Ok((out, nfeat, nrings, npts, maxring))
}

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

/// `build_lines(zip, layer, tol, min_len, bounds)`: returns `(bytes, pre_lines, chains, points, branches)`.
pub fn build_lines(
    z: &mut TileZip,
    layer: &str,
    tol: f64,
    min_len: f64,
    bounds: Bounds,
) -> Result<(Vec<u8>, usize, usize, usize, usize), String> {
    let shp = z.read_layer(layer, "shp")?;
    let shapes = shapefile::read_shp_water(&shp)?;
    let mut pre: Vec<Vec<GridPoint>> = Vec::new();
    for parts in &shapes {
        for p in parts {
            let bm = border_mask(p, bounds);
            let has_border = bm.iter().any(|&b| b);
            if !has_border {
                let length = polyline_length(p);
                if length < min_len {
                    continue;
                }
            }
            let idx = dp_indices(p, tol, if has_border { Some(&bm) } else { None });
            let s: Vec<DegPoint> = idx.iter().map(|&i| p[i]).collect();
            let q = quantize(&s, bounds);
            if q.len() < 2 {
                continue;
            }
            pre.push(q);
        }
    }

    let mut deg: HashMap<GridPoint, usize> = HashMap::new();
    for pts in &pre {
        *deg.entry(pts[0]).or_insert(0) += 1;
        *deg.entry(*pts.last().unwrap()).or_insert(0) += 1;
    }
    let mut node_ends: HashMap<GridPoint, Vec<(usize, u8)>> = HashMap::new();
    for (idx, pts) in pre.iter().enumerate() {
        node_ends.entry(pts[0]).or_default().push((idx, 0));
        node_ends.entry(*pts.last().unwrap()).or_default().push((idx, 1));
    }
    let mut used = vec![false; pre.len()];
    let mut chains: Vec<Vec<GridPoint>> = Vec::new();
    for idx in 0..pre.len() {
        if used[idx] {
            continue;
        }
        used[idx] = true;
        let mut chain: Vec<GridPoint> = pre[idx].clone();
        loop {
            let end = *chain.last().unwrap();
            let cand: Vec<(usize, u8)> =
                node_ends.get(&end).map(|v| v.iter().copied().filter(|(i, _)| !used[*i]).collect()).unwrap_or_default();
            if cand.len() != 1 || deg.get(&end).copied().unwrap_or(0) != 2 {
                break;
            }
            let (j, e) = cand[0];
            used[j] = true;
            let pj = &pre[j];
            if e == 0 {
                chain.extend_from_slice(&pj[1..]);
            } else {
                chain.extend(pj[..pj.len() - 1].iter().rev().copied());
            }
        }
        loop {
            let st = chain[0];
            let cand: Vec<(usize, u8)> =
                node_ends.get(&st).map(|v| v.iter().copied().filter(|(i, _)| !used[*i]).collect()).unwrap_or_default();
            if cand.len() != 1 || deg.get(&st).copied().unwrap_or(0) != 2 {
                break;
            }
            let (j, e) = cand[0];
            used[j] = true;
            let pj = &pre[j];
            let mut new_chain: Vec<GridPoint> = Vec::with_capacity(pj.len() - 1 + chain.len());
            if e == 1 {
                new_chain.extend_from_slice(&pj[..pj.len() - 1]);
            } else {
                new_chain.extend(pj[1..].iter().rev().copied());
            }
            new_chain.extend_from_slice(&chain);
            chain = new_chain;
        }
        chains.push(chain);
    }

    let mut out: Vec<u8> = Vec::new();
    let mut npts = 0usize;
    for pts in &chains {
        write_varint(&mut out, pts.len() as i64);
        encode_points(&mut out, pts);
        npts += pts.len();
    }
    let nbranch = deg.values().filter(|&&d| d >= 3).count();
    Ok((out, pre.len(), chains.len(), npts, nbranch))
}
