//! `compute_tile_bounds` from `build_tile_final.py`.

use super::shapefile;
use super::zip::TileZip;
use super::{py_round, Bounds};

/// Union of the `lrdl`, `hyda`, `resa`, `lrrl` header bboxes: five-decimal rounding, longitude to 0.5
/// degree and latitude to a whole degree, answer rounded to six decimals.
pub fn compute_tile_bounds(z: &mut TileZip) -> Result<Bounds, String> {
    let mut xmin = 1e9f64;
    let mut ymin = 1e9f64;
    let mut xmax = -1e9f64;
    let mut ymax = -1e9f64;
    for layer in ["lrdl", "hyda", "resa", "lrrl"] {
        let shp = z.read_layer(layer, "shp")?;
        let bbox = shapefile::read_shp_bbox(&shp)?;
        xmin = xmin.min(py_round(bbox.0, 5));
        ymin = ymin.min(py_round(bbox.1, 5));
        xmax = xmax.max(py_round(bbox.2, 5));
        ymax = ymax.max(py_round(bbox.3, 5));
    }
    xmin = (xmin * 2.0).floor() / 2.0;
    xmax = (xmax * 2.0).ceil() / 2.0;
    ymin = ymin.floor();
    ymax = ymax.ceil();
    Ok((py_round(xmin, 6), py_round(ymin, 6), py_round(xmax, 6), py_round(ymax, 6)))
}
