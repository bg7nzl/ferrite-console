//! Byte-for-byte comparison of `tianmap::convert` against the Python reference bins.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ferrite_console_core::tianmap::convert;

fn first_diff(a: &[u8], b: &[u8]) -> String {
    let n = a.len().min(b.len());
    for i in 0..n {
        if a[i] != b[i] {
            return format!("first difference at byte {i}: got {:#04x}, want {:#04x}", a[i], b[i]);
        }
    }
    format!("length {} vs {}", a.len(), b.len())
}

#[test]
fn tianmap_reference_matches_python() {
    let base = std::env::var_os("TIANMAP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/ubuntu/bt9000/tianmap"));
    let zip_dir = base.join("zip");
    if !zip_dir.is_dir() {
        eprintln!("skipped: {} missing", zip_dir.display());
        return;
    }
    // The references: TIANMAP_REF when given (every tile the Python pipeline was run for), else the bins the
    // tianmap checkout itself holds (its four sample tiles).
    let ref_dir = std::env::var_os("TIANMAP_REF").map(PathBuf::from).unwrap_or_else(|| base.clone());
    let mut zips: Vec<PathBuf> = fs::read_dir(&zip_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("zip"))
        .collect();
    zips.sort();
    let mut compared = 0;

    for zip in zips {
        let tile = zip.file_stem().unwrap().to_str().unwrap();
        if !ref_dir.join(format!("{tile}_roads_best.bin")).is_file() {
            eprintln!("{tile}: no reference bins in {}: skipped", ref_dir.display());
            continue;
        }
        let bytes = fs::read(&zip).unwrap();
        let t0 = Instant::now();
        let out = convert(&bytes).unwrap_or_else(|e| panic!("{tile}: {e}"));
        let elapsed = t0.elapsed();
        assert_eq!(out.id, tile, "{tile}: id");
        let checks: [(&str, &[u8], &Path); 5] = [
            ("roads", &out.roads, &ref_dir.join(format!("{tile}_roads_best.bin"))),
            ("hyda", &out.hyda, &ref_dir.join(format!("{tile}_water_res_hyda.bin"))),
            ("resa", &out.resa, &ref_dir.join(format!("{tile}_water_res_resa.bin"))),
            ("rail", &out.rail, &ref_dir.join(format!("{tile}_rail.bin"))),
            ("poi", &out.poi, &ref_dir.join(format!("{tile}_poi.bin"))),
        ];
        let mut matched = Vec::new();
        for (name, got, path) in checks {
            let want = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            if got != want.as_slice() {
                panic!(
                    "{tile} {name}: {} bytes vs reference {} bytes: {}",
                    got.len(),
                    want.len(),
                    first_diff(got, &want)
                );
            }
            matched.push(name);
        }
        compared += 1;
        eprintln!(
            "{tile}: {} matched ({:.3} ms, bbox {:?}, counts {:?})",
            matched.join(", "),
            elapsed.as_secs_f64() * 1000.0,
            out.bbox,
            out.counts
        );
    }
    if compared == 0 {
        eprintln!("skipped: no reference bins in {}", ref_dir.display());
    }
}
