//! Tianditu 1:250k tile `.zip` to the five map layer streams, ported from `tianmap/work/`.
//!
//! The byte format and every algorithmic choice follow `build_tile_final.py`, `build_roads_final.py` and
//! `build_water_res.py`. The code is sans-I/O: the zip arrives as bytes and the layer streams go out as bytes.

use std::ops::Range;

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

/// `split_chain` (`build_water_res.py`) and `split_road_chain` (`build_roads_final.py`): the index
/// windows a merged chain is cut into so every piece has at most `MAX_CHAIN` (the radio's) points.
/// Window starts run `0, MAX_CHAIN-1, 2(MAX_CHAIN-1), …` while `a < n - 1`; each window is the closed
/// range `[a, min(a + MAX_CHAIN - 1, n-1)]`, written here as the half-open `a..min(a + MAX_CHAIN, n)`,
/// so neighbouring pieces share their split point and every piece has `2..=MAX_CHAIN` points. A chain
/// of at most `MAX_CHAIN` points is one window over the whole chain.
pub(crate) fn split_windows(n: usize) -> Vec<Range<usize>> {
    let limit = crate::tmap::layers::MAX_CHAIN;
    if n <= limit {
        return vec![0..n];
    }
    let mut windows = Vec::new();
    let mut a = 0usize;
    while a < n - 1 {
        windows.push(a..(a + limit).min(n));
        a += limit - 1;
    }
    windows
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

    /// A polyline shapefile with one record holding `pts` as a single part.
    fn shp_with_polyline(pts: &[DegPoint]) -> Vec<u8> {
        let content_len = 4 + 32 + 4 + 4 + 4 + 16 * pts.len();
        let mut out = vec![0u8; 100];
        out[28..32].copy_from_slice(&1000i32.to_le_bytes());
        out[32..36].copy_from_slice(&3i32.to_le_bytes());
        out.extend_from_slice(&1i32.to_be_bytes());
        out.extend_from_slice(&((content_len / 2) as i32).to_be_bytes());
        out.extend_from_slice(&3i32.to_le_bytes());
        out.extend_from_slice(&[0u8; 32]);
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&(pts.len() as i32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        for p in pts {
            out.extend_from_slice(&p[0].to_le_bytes());
            out.extend_from_slice(&p[1].to_le_bytes());
        }
        out
    }

    /// A one-record DBF with fixed-width text fields.
    fn dbf_with_record(fields: &[(&str, u8)], record: &[u8]) -> Vec<u8> {
        let mut d = vec![0u8; 32];
        let hlen = 32 + fields.len() * 32 + 1;
        let rlen: usize = 1 + fields.iter().map(|(_, l)| *l as usize).sum::<usize>();
        d[0] = 0x03;
        d[4..8].copy_from_slice(&1u32.to_le_bytes());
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
        d.push(b' ');
        d.extend_from_slice(record);
        d
    }

    /// A stored-entry zip with a tile's top folder, as `TileZip` expects.
    fn tile_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = ::zip::ZipWriter::new(&mut cursor);
            let opts = ::zip::write::SimpleFileOptions::default().compression_method(::zip::CompressionMethod::Stored);
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn long_lines_keep_every_chain_under_max_chain_through_build() {
        let bounds: Bounds = (110.0, 20.0, 112.0, 22.0);
        // A 300-point zigzag: the interior points sit far off the chord, so Douglas-Peucker keeps
        // nearly all of them and the merge stage produces one chain well over MAX_CHAIN.
        let pts: Vec<DegPoint> = (0..300)
            .map(|i| {
                let x = 111.0 + f64::from(i) / 3000.0;
                let y = 21.0 + if i % 2 == 0 { 0.0 } else { 0.02 };
                [x, y]
            })
            .collect();
        let shp = shp_with_polyline(&pts);
        // RTEG blank (class 2), RN "G105"; 4 + 8 bytes of field text.
        let dbf = dbf_with_record(&[("RTEG", 4), ("RN", 8)], b"    G105    ");
        let bytes = tile_zip(&[("tile/lrrl.shp", &shp), ("tile/lrdl.shp", &shp), ("tile/lrdl.dbf", &dbf)]);
        let mut z = zip::TileZip::new(&bytes).unwrap();

        let limit = crate::tmap::layers::MAX_CHAIN;
        let (rail_bin, npre, nchains, npts, _branches) =
            water::build_lines(&mut z, "lrrl", rail::RAIL_TOL, rail::RAIL_MIN_LEN, bounds).unwrap();
        assert_eq!(npre, 1);
        // Splitting adds one shared point per extra piece, so this is the merged chain's length.
        let merged = npts - (nchains - 1);
        assert!(merged > limit, "merged rail chain has {merged} points");
        assert_eq!(nchains, split_windows(merged).len(), "rail chain is split into its windows");
        let rail_dec = crate::tmap::layers::decode_rail(&rail_bin).expect("split rail chains are valid source");
        assert_eq!(rail_dec.chains.len(), nchains);
        assert_eq!(rail_dec.chains.iter().map(|c| c.len()).sum::<usize>(), npts);
        for (i, c) in rail_dec.chains.iter().enumerate() {
            assert!((2..=limit).contains(&c.len()), "rail chain {i} has {} points", c.len());
        }

        let (roads_bin, rchains, rpts) = roads::build(&mut z, bounds).unwrap();
        let rmerged = rpts - (rchains - 1);
        assert!(rmerged > limit, "merged road chain has {rmerged} points");
        assert_eq!(rchains, split_windows(rmerged).len(), "road chain is split into its windows");
        let roads_dec = crate::tmap::layers::decode_roads(&roads_bin).expect("split road chains are valid source");
        assert_eq!(roads_dec.chains.len(), rchains);
        assert_eq!(roads_dec.chains.iter().map(|c| c.points.len()).sum::<usize>(), rpts);
        for (i, c) in roads_dec.chains.iter().enumerate() {
            assert!((2..=limit).contains(&c.points.len()), "road chain {i} has {} points", c.points.len());
        }
    }
}
