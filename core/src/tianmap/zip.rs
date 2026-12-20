//! In-memory reader for the entries of a Tianditu tile zip and its top folder name (the tile id).

use std::collections::HashMap;
use std::io::{Cursor, Read};

use zip::ZipArchive;

/// A tile zip held as bytes; entries are addressed by basename like `build_roads_final.read_layer_from_zip`.
pub struct TileZip<'a> {
    id: String,
    archive: ZipArchive<Cursor<&'a [u8]>>,
    /// `{n.split('/')[-1]: n}` in the Python scripts' insertion order (later duplicates win).
    names: HashMap<String, String>,
}

impl<'a> TileZip<'a> {
    /// Opens the zip's central directory; no filesystem access.
    pub fn new(bytes: &'a [u8]) -> Result<TileZip<'a>, String> {
        let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("tile zip: {e}"))?;
        let mut names = HashMap::new();
        let mut id: Option<String> = None;
        let all_names: Vec<String> = {
            let mut v = Vec::new();
            for n in archive.file_names() {
                v.push(n.map_err(|e| format!("tile zip name: {e}"))?.into_owned());
            }
            v
        };
        for name in all_names {
            let base = name.rsplit('/').next().unwrap_or(&name).to_string();
            if id.is_none() {
                if let Some((top, _)) = name.split_once('/') {
                    if !top.is_empty() {
                        id = Some(top.to_string());
                    }
                }
            }
            names.insert(base, name);
        }
        let id = id.ok_or_else(|| "tile zip has no top folder name".to_string())?;
        Ok(TileZip { id, archive, names })
    }

    /// The zip's top folder name, e.g. `f49c001004`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Reads a zip entry by its full path.
    pub fn read(&mut self, full_name: &str) -> Result<Vec<u8>, String> {
        let mut f = self.archive.by_name(full_name).map_err(|e| format!("tile zip entry {full_name}: {e}"))?;
        let mut out = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut out).map_err(|e| format!("tile zip entry {full_name}: {e}"))?;
        Ok(out)
    }

    /// Reads `<layer>.<ext>` through the basename map (`names[f'{layer}.{ext}']` in Python).
    pub fn read_layer(&mut self, layer: &str, ext: &str) -> Result<Vec<u8>, String> {
        let base = format!("{layer}.{ext}");
        let full = self.names.get(&base).cloned().ok_or_else(|| format!("tile zip has no {base}"))?;
        self.read(&full)
    }
}
