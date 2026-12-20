//! Tianditu 1:250k tile `.zip` to the five map layer streams, ported from `tianmap/work/`.
//!
//! The byte format and every algorithmic choice follow `build_tile_final.py`, `build_roads_final.py` and
//! `build_water_res.py`. The code is sans-I/O: the zip arrives as bytes and the layer streams go out as bytes.

pub mod bounds;
pub mod poi;
pub mod rail;
pub mod roads;
pub mod shapefile;
pub mod water;
pub mod zip;

/// Grid resolution, 1/3000 degree (`SCALE` in all three Python scripts).
pub const SCALE: f64 = 3000.0;
/// Integer grid resolution for coordinate quantisation.
pub const SCALE_INT: i64 = 3000;
/// Boundary snapping tolerance in degrees (`BORDER_EPS`).
pub const BORDER_EPS: f64 = 0.0001;

/// A point in degrees (shapefile f64 coordinates).
pub type DegPoint = [f64; 2];
/// A quantised point on the 1/3000 degree grid.
pub type GridPoint = (i64, i64);
/// Tile bounds `(xmin, ymin, xmax, ymax)` in degrees.
pub type Bounds = (f64, f64, f64, f64);

/// Summary counts of the built layers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub roads_chains: usize,
    pub roads_points: usize,
    pub hyda_features: usize,
    pub hyda_rings: usize,
    pub hyda_points: usize,
    pub resa_features: usize,
    pub resa_rings: usize,
    pub resa_points: usize,
    pub rail_chains: usize,
    pub rail_points: usize,
    pub poi_classes: usize,
    pub poi_names: usize,
    pub poi_points: usize,
}

/// One converted tile and its five layer streams.
#[derive(Clone, Debug)]
pub struct Converted {
    pub id: String,
    pub bbox: (f64, f64, f64, f64),
    pub roads: Vec<u8>,
    pub hyda: Vec<u8>,
    pub resa: Vec<u8>,
    pub rail: Vec<u8>,
    pub poi: Vec<u8>,
    pub counts: Counts,
}

/// Converts one Tianditu tile zip to the five layer binaries, without touching the filesystem.
pub fn convert(zip_bytes: &[u8]) -> Result<Converted, String> {
    let mut z = zip::TileZip::new(zip_bytes)?;
    let id = z.id().to_string();
    let bounds = bounds::compute_tile_bounds(&mut z)?;

    let (roads_bin, roads_chains, roads_points) = roads::build(&mut z, bounds)?;
    let (hyda_bin, hf, hr, hp, _) =
        water::build_polygons(&mut z, "hyda", water::TOL_HYDA, water::MIN_AREA_HYDA, bounds)?;
    let (resa_bin, rf, rr, rp, _) =
        water::build_polygons(&mut z, "resa", water::TOL_RESA, water::MIN_AREA_RESA, bounds)?;
    let (rail_bin, rail_chains, rail_points) = rail::build(&mut z, bounds)?;
    let (poi_bin, poi_points, poi_names, poi_classes) = poi::build(&mut z)?;

    Ok(Converted {
        id,
        bbox: bounds,
        roads: roads_bin,
        hyda: hyda_bin,
        resa: resa_bin,
        rail: rail_bin,
        poi: poi_bin,
        counts: Counts {
            roads_chains,
            roads_points,
            hyda_features: hf,
            hyda_rings: hr,
            hyda_points: hp,
            resa_features: rf,
            resa_rings: rr,
            resa_points: rp,
            rail_chains,
            rail_points,
            poi_classes,
            poi_names,
            poi_points,
        },
    })
}

/// `write_varint` in all three Python scripts: zigzag to 64 bits, then unsigned LEB128.
pub(crate) fn write_varint(out: &mut Vec<u8>, v: i64) {
    let u = (((v as i128) << 1) ^ ((v as i128) >> 63)) & ((1i128 << 64) - 1);
    let mut u = u as u64;
    while u >= 128 {
        out.push(((u & 127) as u8) | 128);
        u >>= 7;
    }
    out.push(u as u8);
}

/// `read_varint` in `build_roads_final.py` and `build_water_res.py`.
#[cfg(test)]
pub(crate) fn read_varint(buf: &[u8], i: &mut usize) -> Result<i64, String> {
    let mut v = 0u64;
    let mut sh = 0u32;
    loop {
        if *i >= buf.len() {
            return Err("varint ends early".into());
        }
        let b = buf[*i];
        *i += 1;
        if sh >= 64 {
            return Err("varint overflows 64 bits".into());
        }
        v |= ((b & 127) as u64) << sh;
        if b < 128 {
            break;
        }
        sh += 7;
    }
    Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
}

/// Python's `round(x, digits)` (correctly rounded decimal, ties to even), as used for the bounds.
pub(crate) fn py_round(x: f64, digits: usize) -> f64 {
    format!("{:.*}", digits, x).parse::<f64>().unwrap_or(x)
}

/// NumPy's pairwise float64 summation (`numpy/_core/src/umath/loops_utils.h.src`), needed because `np.sum`
/// does not add long arrays left to right.
pub(crate) fn pairwise_sum(a: &[f64]) -> f64 {
    let n = a.len();
    if n == 0 {
        return 0.0;
    }
    if n < 8 {
        let mut res = -0.0;
        for &x in a {
            res += x;
        }
        return res;
    }
    if n <= 128 {
        let mut r = [0.0f64; 8];
        r.copy_from_slice(&a[..8]);
        let stop = n - (n % 8);
        let mut i = 8;
        while i < stop {
            for k in 0..8 {
                r[k] += a[i + k];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        return res;
    }
    let n2 = n / 2;
    let n2a = n2 - (n2 % 8);
    pairwise_sum(&a[..n2a]) + pairwise_sum(&a[n2a..])
}

/// `border_mask` in both `build_roads_final.py` and `build_water_res.py`.
pub(crate) fn border_mask(pts: &[DegPoint], bounds: Bounds) -> Vec<bool> {
    let (xmin, ymin, xmax, ymax) = bounds;
    pts.iter()
        .map(|p| {
            (p[0] - xmin).abs() < BORDER_EPS
                || (p[0] - xmax).abs() < BORDER_EPS
                || (p[1] - ymin).abs() < BORDER_EPS
                || (p[1] - ymax).abs() < BORDER_EPS
        })
        .collect()
}

/// `dp_indices` in both Python scripts: Douglas-Peucker keeping endpoints and pinned vertices. The numpy
/// expressions are evaluated in the same operation order (two-element sums, FMA matmul, hardware sqrt).
pub(crate) fn dp_indices(pts: &[DegPoint], tol: f64, pinned: Option<&[bool]>) -> Vec<usize> {
    let n = pts.len();
    if n == 0 {
        return Vec::new();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    if let Some(p) = pinned {
        for i in 0..n {
            if p[i] {
                keep[i] = true;
            }
        }
    }
    if n < 3 {
        return keep.iter().enumerate().filter_map(|(i, &k)| k.then_some(i)).collect();
    }
    let anchors: Vec<usize> = keep.iter().enumerate().filter_map(|(i, &k)| k.then_some(i)).collect();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for w in anchors.windows(2) {
        if w[1] > w[0] + 1 {
            stack.push((w[0], w[1]));
        }
    }
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let p = pts[a];
        let q = pts[b];
        let dx = q[0] - p[0];
        let dy = q[1] - p[1];
        let den = dx * dx + dy * dy;
        let mut best = f64::NEG_INFINITY;
        let mut k = 0usize;
        for (idx, pt) in pts.iter().enumerate().take(b).skip(a + 1) {
            let sx = pt[0] - p[0];
            let sy = pt[1] - p[1];
            let dist = if den == 0.0 {
                (sx * sx + sy * sy).sqrt()
            } else {
                // numpy's (N,2) @ (2,) dot evaluated as fma(sx, dx, sy * dy) on this build.
                let dot = sx.mul_add(dx, sy * dy);
                let t = (dot / den).clamp(0.0, 1.0);
                let projx = p[0] + t * dx;
                let projy = p[1] + t * dy;
                let vx = pt[0] - projx;
                let vy = pt[1] - projy;
                (vx * vx + vy * vy).sqrt()
            };
            if dist > best {
                best = dist;
                k = idx - (a + 1);
            }
        }
        if best > tol {
            let m = a + 1 + k;
            keep[m] = true;
            stack.push((a, m));
            stack.push((m, b));
        }
    }
    keep.iter().enumerate().filter_map(|(i, &k)| k.then_some(i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svarint_round_trip() {
        let vals = [
            0i64,
            1,
            -1,
            63,
            -64,
            127,
            -128,
            3000,
            -112500,
            1_500_000,
            i32::MAX as i64,
            i32::MIN as i64,
            i64::MAX,
            i64::MIN,
        ];
        let mut buf = Vec::new();
        for &v in &vals {
            buf.clear();
            write_varint(&mut buf, v);
            let mut i = 0;
            assert_eq!(read_varint(&buf, &mut i).unwrap(), v, "value {v}");
            assert_eq!(i, buf.len());
        }
    }

    #[test]
    fn quantisation_is_ties_to_even() {
        let vals = [
            (0.5f64, 0i64),
            (1.5, 2),
            (2.5, 2),
            (-0.5, 0),
            (-1.5, -2),
            (-2.5, -2),
            (0.49999999999999994, 0),
            (0.5000000000000001, 1),
        ];
        for (x, want) in vals {
            assert_eq!(x.round_ties_even() as i64, want, "{x}");
        }
        // Python round() on the same values is ties-to-even too.
        assert_eq!((0.0005f64 * 3000.0).round_ties_even() as i64, 2);
        assert_eq!((0.0025f64 * 3000.0).round_ties_even() as i64, 8);
    }

    #[test]
    fn douglas_peucker_keeps_pinned_vertex_and_uses_gt() {
        let pts = [[0.0, 0.0], [1.0, 1.0], [2.0, 0.0], [3.0, 0.0], [4.0, 0.0]];
        let pinned = [false, false, false, true, false];
        let idx = dp_indices(&pts, 0.1, Some(&pinned));
        assert_eq!(idx, vec![0, 1, 2, 3, 4]);
        // Above the bend at C, only B and the pinned vertex D remain.
        assert_eq!(dp_indices(&pts, 0.6, Some(&pinned)), vec![0, 1, 3, 4]);
        // The comparison is strict (> tol), so a distance equal to tol is not kept.
        let flat = [[0.0, 0.0], [1.0, 0.25], [2.0, 0.0]];
        assert_eq!(dp_indices(&flat, 0.25, None), vec![0, 2]);
        assert_eq!(dp_indices(&flat, 0.249999999, None), vec![0, 1, 2]);
    }
}
