//! Roads (`lrdl`): `build` and `encode_full` from `build_roads_final.py`.

use std::cmp::Ordering;
use std::collections::HashMap;

use super::shapefile;
use super::zip::TileZip;
use super::{
    border_mask, dp_indices, pairwise_sum, py_round, split_windows, write_varint, Bounds, DegPoint, GridPoint,
    BORDER_EPS, SCALE,
};
use crate::tmap::layers::MAX_CHAIN;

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

/// `split_road_chain` in `build_roads_final.py`: a road chain of more than `MAX_CHAIN` points is cut
/// into pieces of `2..=MAX_CHAIN` points that share their split points. `cls[k]` and `rns[k]` describe
/// the edge ending at point `k`, so both are cut with the same index window as `pts`. A chain of at
/// most `MAX_CHAIN` points is returned unchanged, without copying.
fn split_chain(chain: Chain) -> Vec<Chain> {
    if chain.pts.len() <= MAX_CHAIN {
        return vec![chain];
    }
    split_windows(chain.pts.len())
        .into_iter()
        .map(|w| Chain {
            cls: chain.cls[w.clone()].to_vec(),
            rns: chain.rns[w.clone()].to_vec(),
            pts: chain.pts[w].to_vec(),
        })
        .collect()
}

/// `chain_primary_class(cls)`: mixed chains use their highest class over `cls[1:]`.
fn chain_primary_class(cls: &[u8]) -> u8 {
    if cls.len() > 1 {
        *cls[1..].iter().min().unwrap()
    } else {
        cls[0]
    }
}

/// Stable sort of the chains by (highest class in the chain, -length).
fn sort_chains(chains: &mut [Chain]) {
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

    let chains = chains_from_pre(pre_lines);

    let out = encode_full(&chains);
    let npts: usize = chains.iter().map(|c| c.pts.len()).sum();
    Ok((out, chains.len(), npts))
}

/// `build`'s merge → split → sort stage: merges the pre lines regardless of class at degree-2
/// endpoints (branch nodes of degree >= 3 break the chain), splits every chain to `2..=MAX_CHAIN`
/// points and sorts them by (highest class in the chain ascending, geometric length descending).
/// Splitting comes before sorting, as in `build_roads_final.py`, so a long chain's pieces sort on
/// their own key.
fn chains_from_pre(pre_lines: Vec<PreLine>) -> Vec<Chain> {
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

    // Split before sorting so long chains become short pieces that sort on their own key.
    let mut chains: Vec<Chain> = chains.into_iter().flat_map(split_chain).collect();

    // Stable sort by (highest class in the chain, -length).
    sort_chains(&mut chains);
    chains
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

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [usize; 10] = [2, 127, 128, 129, 130, 254, 255, 256, 300, 1000];

    /// A chain with distinct grid points, mixed classes and mixed RN (empty = no RN).
    fn chain_of(n: usize) -> Chain {
        Chain {
            cls: (0..n).map(|k| [2u8, 0, 1][(k / 7) % 3]).collect(),
            rns: (0..n).map(|k| ["", "G105", "S111"][(k / 11) % 3].to_string()).collect(),
            pts: (0..n as i64).map(|i| (i * 3, i * 2)).collect(),
        }
    }

    fn point_indices(piece: &Chain) -> (usize, usize) {
        (piece.pts[0].0 as usize / 3, piece.pts[piece.pts.len() - 1].0 as usize / 3)
    }

    #[test]
    fn split_windows_match_the_reference_rule() {
        assert_eq!(split_windows(300), vec![0..128, 127..255, 254..300]);
        assert_eq!(split_windows(129), vec![0..128, 127..129]);
        assert_eq!(split_windows(128), vec![0..128]);
        assert_eq!(split_windows(2), vec![0..2]);
        assert_eq!(split_windows(254), vec![0..128, 127..254]);
        assert_eq!(split_windows(255), vec![0..128, 127..255]);
        assert_eq!(split_windows(256), vec![0..128, 127..255, 254..256]);
    }

    #[test]
    fn road_chain_split_is_lossless_and_shares_split_points() {
        for n in SIZES {
            let orig = chain_of(n);
            let pieces = split_chain(chain_of(n));
            for p in &pieces {
                assert!((2..=MAX_CHAIN).contains(&p.pts.len()), "n={n}: piece has {} points", p.pts.len());
                assert_eq!(p.cls.len(), p.pts.len(), "n={n}");
                assert_eq!(p.rns.len(), p.pts.len(), "n={n}");
            }
            // Neighbouring pieces share their split point.
            for pair in pieces.windows(2) {
                assert_eq!(pair[0].pts.last(), pair[1].pts.first(), "n={n}: split point");
            }
            // Each piece keeps cls[a..b], rns[a..b] and pts[a..b] for its index window [a, b].
            let mut a = 0usize;
            for p in &pieces {
                let b = a + p.pts.len();
                assert_eq!(p.pts, orig.pts[a..b], "n={n} pts window {a}..{b}");
                assert_eq!(p.cls, orig.cls[a..b], "n={n} cls window {a}..{b}");
                assert_eq!(p.rns, orig.rns[a..b], "n={n} rns window {a}..{b}");
                a = b - 1;
            }
            assert_eq!(a, n - 1, "n={n}: last piece ends at the last point");
            // Dropping each later piece's first point and concatenating gives the original chain.
            let mut pts: Vec<GridPoint> = pieces[0].pts.clone();
            let mut cls: Vec<u8> = pieces[0].cls[1..].to_vec();
            let mut rns: Vec<String> = pieces[0].rns[1..].to_vec();
            for p in &pieces[1..] {
                pts.extend_from_slice(&p.pts[1..]);
                cls.extend_from_slice(&p.cls[1..]);
                rns.extend_from_slice(&p.rns[1..]);
            }
            assert_eq!(pts, orig.pts, "n={n}: points");
            assert_eq!(cls, orig.cls[1..], "n={n}: classes");
            assert_eq!(rns, orig.rns[1..], "n={n}: rns");
        }
    }

    #[test]
    fn road_chain_split_points_are_fixed() {
        let p = split_chain(chain_of(300));
        assert_eq!(p.iter().map(point_indices).collect::<Vec<_>>(), vec![(0, 127), (127, 254), (254, 299)]);
        assert_eq!(p.iter().map(|c| c.pts.len()).collect::<Vec<_>>(), vec![128, 128, 46]);
        let p = split_chain(chain_of(129));
        assert_eq!(p.iter().map(point_indices).collect::<Vec<_>>(), vec![(0, 127), (127, 128)]);
        assert_eq!(p.iter().map(|c| c.pts.len()).collect::<Vec<_>>(), vec![128, 2]);
    }

    #[test]
    fn road_chains_at_most_max_chain_are_returned_unchanged() {
        for n in [2usize, 127, 128] {
            let ch = chain_of(n);
            let (cptr, rptr, pptr) = (ch.cls.as_ptr(), ch.rns.as_ptr(), ch.pts.as_ptr());
            let pieces = split_chain(ch);
            assert_eq!(pieces.len(), 1, "n={n}");
            let orig = chain_of(n);
            assert_eq!(pieces[0].cls, orig.cls, "n={n}");
            assert_eq!(pieces[0].rns, orig.rns, "n={n}");
            assert_eq!(pieces[0].pts, orig.pts, "n={n}");
            // The same buffers, not fresh copies.
            assert_eq!(pieces[0].cls.as_ptr(), cptr, "n={n}: classes copied");
            assert_eq!(pieces[0].rns.as_ptr(), rptr, "n={n}: rns copied");
            assert_eq!(pieces[0].pts.as_ptr(), pptr, "n={n}: points copied");
        }
    }

    #[test]
    fn split_road_chains_encode_and_decode_as_valid_source() {
        let orig = chain_of(300);
        let mut chains = split_chain(chain_of(300));
        assert_eq!(chains.len(), 3);
        sort_chains(&mut chains);
        let bin = encode_full(&chains);
        let roads = crate::tmap::layers::decode_roads(&bin).expect("split chains are a valid roads source");
        assert_eq!(roads.chains.len(), 3);
        for ch in &roads.chains {
            assert!((2..=MAX_CHAIN).contains(&ch.points.len()), "chain has {} points", ch.points.len());
            let a = ch.points[0].0 as usize / 3;
            let b = ch.points[ch.points.len() - 1].0 as usize / 3;
            assert_eq!(ch.points.len(), b - a + 1);
            let pts: Vec<GridPoint> = ch.points.iter().map(|&(x, y)| (x as i64, y as i64)).collect();
            assert_eq!(pts, orig.pts[a..=b]);
            assert_eq!(ch.classes, orig.cls[a + 1..=b]);
            let rn: Vec<String> = ch
                .rn
                .iter()
                .map(|i| match i {
                    None => String::new(),
                    Some(i) => String::from_utf8(roads.strings[*i].bytes.clone()).unwrap(),
                })
                .collect();
            assert_eq!(rn, orig.rns[a + 1..=b]);
        }
    }

    fn pre_line_of(cat: u8, rn: &str, pts: Vec<GridPoint>) -> PreLine {
        PreLine { cat, rn: rn.to_string(), pts }
    }

    /// The index window `[a, b]` of the merged chain a piece came from (its points carry their index in x).
    fn window_of(c: &Chain) -> (usize, usize) {
        (c.pts[0].0 as usize / 3, c.pts[c.pts.len() - 1].0 as usize / 3)
    }

    /// Two pre lines that merge into one 299-point chain: 200 points of class 2 with RN `G105`,
    /// then 100 points of class 0 with RN `S111`.
    fn merged_two_line_road() -> (Vec<PreLine>, Vec<GridPoint>, Vec<u8>, Vec<String>) {
        let a = pre_line_of(2, "G105", (0..200).map(|i| (i * 3, i * 2)).collect());
        let b = pre_line_of(0, "S111", (199..299).map(|i| (i * 3, i * 2)).collect());
        let pts: Vec<GridPoint> = (0..299).map(|i| (i * 3, i * 2)).collect();
        let mut cls = vec![2u8; 200];
        cls.extend(vec![0u8; 99]);
        let mut rns = vec!["G105".to_string(); 200];
        rns.extend(vec!["S111".to_string(); 99]);
        (vec![a, b], pts, cls, rns)
    }

    #[test]
    fn chains_from_pre_merges_splits_and_sorts_road_chains() {
        let (pre, pts, cls, rns) = merged_two_line_road();
        let chains = chains_from_pre(pre);
        assert_eq!(chains.len(), 3);
        for c in &chains {
            assert!((2..=MAX_CHAIN).contains(&c.pts.len()), "piece has {} points", c.pts.len());
            let (a, b) = window_of(c);
            assert_eq!(c.pts.len(), b - a + 1);
            assert_eq!(c.pts, pts[a..=b], "points of window {a}..={b}");
            assert_eq!(c.cls, cls[a..=b], "classes of window {a}..={b}");
            assert_eq!(c.rns, rns[a..=b], "rns of window {a}..={b}");
        }
        // Sorted by (highest class ascending, geometric length descending) on the split pieces:
        // the class-0 pieces come first, longest first, and the class-2 piece last.
        assert_eq!(chains.iter().map(window_of).collect::<Vec<_>>(), vec![(127, 254), (254, 298), (0, 127)]);
        for pair in chains.windows(2) {
            let (pa, pb) = (chain_primary_class(&pair[0].cls), chain_primary_class(&pair[1].cls));
            assert!(pa <= pb, "primary class order");
            if pa == pb {
                assert!(chain_length(&pair[0].pts) >= chain_length(&pair[1].pts), "length order");
            }
        }
        // In window order, the pieces reconstruct the merged chain and its edge arrays.
        let mut in_order: Vec<&Chain> = chains.iter().collect();
        in_order.sort_by_key(|c| window_of(c).0);
        assert_eq!(in_order.iter().map(|c| window_of(c)).collect::<Vec<_>>(), vec![(0, 127), (127, 254), (254, 298)]);
        let mut joined_pts: Vec<GridPoint> = in_order[0].pts.clone();
        let mut joined_cls: Vec<u8> = in_order[0].cls[1..].to_vec();
        let mut joined_rns: Vec<String> = in_order[0].rns[1..].to_vec();
        for c in &in_order[1..] {
            joined_pts.extend_from_slice(&c.pts[1..]);
            joined_cls.extend_from_slice(&c.cls[1..]);
            joined_rns.extend_from_slice(&c.rns[1..]);
        }
        for pair in in_order.windows(2) {
            assert_eq!(pair[0].pts.last(), pair[1].pts.first(), "shared split point");
        }
        assert_eq!(joined_pts, pts);
        assert_eq!(joined_cls, cls[1..]);
        assert_eq!(joined_rns, rns[1..]);
    }

    #[test]
    fn chains_from_pre_splits_a_single_long_road_chain() {
        let pts: Vec<GridPoint> = (0..300).map(|i| (i * 3, i * 2)).collect();
        let chains = chains_from_pre(vec![pre_line_of(1, "G105", pts.clone())]);
        assert_eq!(chains.len(), 3);
        assert_eq!(chains.iter().map(window_of).collect::<Vec<_>>(), vec![(0, 127), (127, 254), (254, 299)]);
        for c in &chains {
            assert!((2..=MAX_CHAIN).contains(&c.pts.len()));
            let (a, b) = window_of(c);
            assert_eq!(c.pts, pts[a..=b]);
            assert_eq!(c.cls, vec![1u8; b - a + 1]);
            assert_eq!(c.rns, vec!["G105".to_string(); b - a + 1]);
        }
    }

    #[test]
    fn chains_from_pre_keeps_short_road_chains_unsplit() {
        let a_pts: Vec<GridPoint> = (0..128).map(|i| (i * 3, i * 2)).collect();
        let b_pts: Vec<GridPoint> = (0..127).map(|i| (i * 3, i * 2 + 50_000)).collect();
        let c_pts: Vec<GridPoint> = (0..2).map(|i| (i * 3, i * 2 + 100_000)).collect();
        let pre = vec![
            pre_line_of(1, "G105", a_pts.clone()),
            pre_line_of(0, "S111", b_pts.clone()),
            pre_line_of(2, "", c_pts.clone()),
        ];
        let chains = chains_from_pre(pre);
        // Sorted: class 0 (127 points), class 1 (128 points), class 2 (2 points); none split.
        assert_eq!(chains.len(), 3);
        assert_eq!(chains.iter().map(|c| c.pts.len()).collect::<Vec<_>>(), vec![127, 128, 2]);
        assert_eq!(chains[0].pts, b_pts);
        assert_eq!(chains[0].cls, vec![0u8; 127]);
        assert_eq!(chains[0].rns, vec!["S111".to_string(); 127]);
        assert_eq!(chains[1].pts, a_pts);
        assert_eq!(chains[1].cls, vec![1u8; 128]);
        assert_eq!(chains[1].rns, vec!["G105".to_string(); 128]);
        assert_eq!(chains[2].pts, c_pts);
        assert_eq!(chains[2].cls, vec![2u8; 2]);
        assert_eq!(chains[2].rns, vec![String::new(); 2]);
    }

    #[test]
    fn chains_from_pre_encode_and_decode_as_valid_source() {
        let (pre, pts, cls, rns) = merged_two_line_road();
        let chains = chains_from_pre(pre);
        let bin = encode_full(&chains);
        let roads = crate::tmap::layers::decode_roads(&bin).expect("split chains are a valid roads source");
        assert_eq!(roads.chains.len(), 3);
        for ch in &roads.chains {
            assert!((2..=MAX_CHAIN).contains(&ch.points.len()), "chain has {} points", ch.points.len());
            let a = ch.points[0].0 as usize / 3;
            let b = ch.points[ch.points.len() - 1].0 as usize / 3;
            assert_eq!(ch.points.len(), b - a + 1);
            let got: Vec<GridPoint> = ch.points.iter().map(|&(x, y)| (x as i64, y as i64)).collect();
            assert_eq!(got, pts[a..=b]);
            assert_eq!(ch.classes, cls[a + 1..=b]);
            let rn: Vec<String> = ch
                .rn
                .iter()
                .map(|i| match i {
                    None => String::new(),
                    Some(i) => String::from_utf8(roads.strings[*i].bytes.clone()).unwrap(),
                })
                .collect();
            assert_eq!(rn, rns[a + 1..=b]);
        }
    }
}
