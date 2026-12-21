//! `tmap pack` and `tmap check`: the command-line front end of the TMAP packer (`docs/TMAP_FORMAT.md`).

use ferrite_console_core::shape::FontBook;
use ferrite_console_core::tmap::{check, pack, PackOptions, TileInput};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!(
        "usage:\n  tmap pack --fonts <dir> --out <image> --manifest <json> [--generation N] [--format 1|2] <tile-prefix>...\n  tmap check <image> [--manifest <json>]"
    );
    std::process::exit(2);
}

fn read_layer(prefix: &str, suffix: &str) -> Result<Vec<u8>, String> {
    let path = format!("{prefix}{suffix}");
    std::fs::read(&path).map_err(|e| format!("{path}: {e}"))
}

fn print_size_table(m: &ferrite_console_core::tmap::Manifest) {
    let s = &m.size_table;
    println!("{:<20} {:>10}", "part", "bytes");
    for (name, value) in [
        ("header+directory", s.header_dir),
        ("  roads", s.roads),
        ("  hyda", s.hyda),
        ("  resa", s.resa),
        ("  rail", s.rail),
        ("  poi", s.poi),
        ("  five layers", s.layers),
        ("block index", s.block_index),
        ("anchors", s.anchors),
        ("text", s.text),
        ("glyphs", s.glyphs),
        ("padding", s.padding),
        ("total", s.total),
    ] {
        println!("{name:<20} {value:>10}");
    }
    println!("tiles {}, glyphs {}, generation {}", m.tiles.len(), m.glyphs.count, m.generation);
    for c in &m.class_modes {
        let why = c.reason.as_deref().unwrap_or("");
        println!(
            "class {} {} {}",
            c.class,
            if c.utf8 { "utf-8" } else { "pinyin" },
            if why.is_empty() { String::new() } else { format!("({why})") }
        );
    }
}

fn cmd_pack(args: &[String]) -> Result<(), String> {
    let mut fonts_dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut manifest: Option<PathBuf> = None;
    let mut generation = 1u32;
    let mut format = 2u16;
    let mut prefixes: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fonts" => {
                i += 1;
                fonts_dir = Some(PathBuf::from(args.get(i).ok_or("--fonts needs a directory")?));
            }
            "--out" => {
                i += 1;
                out = Some(PathBuf::from(args.get(i).ok_or("--out needs a path")?));
            }
            "--manifest" => {
                i += 1;
                manifest = Some(PathBuf::from(args.get(i).ok_or("--manifest needs a path")?));
            }
            "--generation" => {
                i += 1;
                generation = args
                    .get(i)
                    .ok_or("--generation needs a number")?
                    .parse()
                    .map_err(|_| "--generation is not a u32")?;
            }
            "--format" => {
                i += 1;
                format = match args.get(i).ok_or("--format needs 1 or 2")?.as_str() {
                    "1" => 1,
                    "2" => 2,
                    other => return Err(format!("--format {other} is not 1 or 2")),
                };
            }
            "-h" | "--help" => usage(),
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            a => prefixes.push(a.to_string()),
        }
        i += 1;
    }
    let fonts_dir = fonts_dir.ok_or("--fonts is required")?;
    let out = out.ok_or("--out is required")?;
    let manifest_path = manifest.ok_or("--manifest is required")?;
    if prefixes.is_empty() {
        return Err("no tile prefixes given".into());
    }
    let fonts = FontBook::from_dir(&fonts_dir)?;
    let mut tiles = Vec::with_capacity(prefixes.len());
    for prefix in &prefixes {
        let id = Path::new(prefix)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("bad tile prefix {prefix}"))?
            .to_string();
        let tile = TileInput {
            id,
            roads: read_layer(prefix, "_roads_best.bin")?,
            hyda: read_layer(prefix, "_water_res_hyda.bin")?,
            resa: read_layer(prefix, "_water_res_resa.bin")?,
            rail: read_layer(prefix, "_rail.bin")?,
            poi: read_layer(prefix, "_poi.bin")?,
        };
        tiles.push(tile);
    }
    let packed = pack(&tiles, &PackOptions { fonts: Some(fonts), generation, format })?;
    std::fs::write(&out, &packed.image).map_err(|e| format!("{}: {e}", out.display()))?;
    let json = serde_json::to_string_pretty(&packed.manifest).map_err(|e| e.to_string())?;
    std::fs::write(&manifest_path, json).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    print_size_table(&packed.manifest);
    for t in &packed.manifest.tiles {
        println!(
            "tile {} anchors {} names {} skipped {:?} fffd {}",
            t.id,
            t.n_anchors,
            t.n_names,
            t.skipped_rn,
            t.fffd_names.len()
        );
    }
    Ok(())
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    let mut image_path: Option<PathBuf> = None;
    let mut manifest: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--manifest" => {
                i += 1;
                manifest = Some(PathBuf::from(args.get(i).ok_or("--manifest needs a path")?));
            }
            "-h" | "--help" => usage(),
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            a => {
                if image_path.is_some() {
                    return Err(format!("unexpected argument {a}"));
                }
                image_path = Some(PathBuf::from(a));
            }
        }
        i += 1;
    }
    let image_path = image_path.ok_or("no image given")?;
    let bytes = std::fs::read(&image_path).map_err(|e| format!("{}: {e}", image_path.display()))?;
    let m = check(&bytes)?;
    if let Some(path) = manifest {
        let json = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!(
        "OK: {} tiles, {} bytes, glyphs {}, generation {}",
        m.tiles.len(),
        m.total_len,
        m.glyphs.count,
        m.generation
    );
    print_size_table(&m);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("pack") => cmd_pack(&args[1..]),
        Some("check") => cmd_check(&args[1..]),
        _ => usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tmap: {e}");
            ExitCode::FAILURE
        }
    }
}
