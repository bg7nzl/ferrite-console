//! Railways (`lrrl`): `build_rail` in `build_tile_final.py`, over `build_water_res.build_lines`.

use super::water;
use super::zip::TileZip;
use super::Bounds;

pub const RAIL_TOL: f64 = 0.001;
pub const RAIL_MIN_LEN: f64 = 0.002;

/// Returns `(rail_bin, chains, points)`.
pub fn build(z: &mut TileZip, bounds: Bounds) -> Result<(Vec<u8>, usize, usize), String> {
    let (raw, _npre, nch, npts, _branch) = water::build_lines(z, "lrrl", RAIL_TOL, RAIL_MIN_LEN, bounds)?;
    Ok((raw, nch, npts))
}
