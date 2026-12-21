//! The packer's JSON manifest (`TMAP_FORMAT.md` §5.4). It describes the image that was written: its format
//! version, tiles, bboxes, layers, block indexes, anchors, text entries, skipped RNs, U+FFFD names, class modes,
//! glyphs, segment offsets/CRCs and size.

use serde::Serialize;

/// A segment's offset, length and CRC in the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SegInfo {
    pub off: u32,
    pub len: u32,
    pub crc: u32,
}

/// A tile's bbox in grid units (west, south, east, north).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Bbox {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

/// Raw lengths of the five source layers, copied byte for byte into the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LayerLens {
    pub roads: u32,
    pub hyda: u32,
    pub resa: u32,
    pub rail: u32,
    pub poi: u32,
}

/// The block grid of one layer segment in version 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct BlockCounts {
    pub nbx: u16,
    pub nby: u16,
}

/// A tile's version 2 block grids and block index bytes (headers and entry tables of roads, hyda and resa).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TileBlocks {
    pub roads: BlockCounts,
    pub hyda: BlockCounts,
    pub resa: BlockCounts,
    pub index_bytes: u32,
}

/// The seven segments of one tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TileSegments {
    pub roads: SegInfo,
    pub hyda: SegInfo,
    pub resa: SegInfo,
    pub rail: SegInfo,
    pub poi: SegInfo,
    pub anchors: SegInfo,
    pub text: SegInfo,
}

/// One tile in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TileManifest {
    pub id: String,
    pub bbox: Bbox,
    pub layer_len: LayerLens,
    pub n_anchors: u16,
    pub n_names: u16,
    pub skipped_rn: Vec<String>,
    pub fffd_names: Vec<String>,
    pub segments: TileSegments,
    pub blocks: Option<TileBlocks>,
}

/// One POI class's text mode: `mode` 0 pinyin, 1 UTF-8, with the reason for a pinyin class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClassMode {
    pub class: String,
    pub mode: u8,
    pub utf8: bool,
    pub reason: Option<String>,
}

/// The glyph segment and its metrics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct GlyphManifest {
    pub count: u32,
    pub ascent: u16,
    pub descent: u16,
    pub seg: SegInfo,
}

/// Where the image's bytes went; `padding` is the alignment and tail padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SizeTable {
    pub header_dir: u32,
    pub roads: u32,
    pub hyda: u32,
    pub resa: u32,
    pub rail: u32,
    pub poi: u32,
    pub layers: u32,
    /// Version 2 block headers and entry tables (also counted inside the roads/hyda/resa segment lengths).
    pub block_index: u32,
    pub anchors: u32,
    pub text: u32,
    pub glyphs: u32,
    pub padding: u32,
    pub total: u32,
}

/// The whole manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub version: u16,
    pub generation: u32,
    pub total_len: u32,
    pub image_crc32: u32,
    pub class_mode: [u8; 10],
    pub class_modes: Vec<ClassMode>,
    pub glyphs: GlyphManifest,
    pub tiles: Vec<TileManifest>,
    pub size_table: SizeTable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_serializes_its_sections() {
        let m = Manifest {
            version: 2,
            generation: 2,
            total_len: 4096,
            image_crc32: 0x1234_5678,
            class_mode: [0; 10],
            class_modes: vec![ClassMode { class: "AD".into(), mode: 0, utf8: false, reason: Some("no POI".into()) }],
            glyphs: GlyphManifest { count: 0, ascent: 0, descent: 0, seg: SegInfo { off: 4096, len: 0, crc: 0 } },
            tiles: Vec::new(),
            size_table: SizeTable {
                header_dir: 4096,
                roads: 0,
                hyda: 0,
                resa: 0,
                rail: 0,
                poi: 0,
                layers: 0,
                block_index: 0,
                anchors: 0,
                text: 0,
                glyphs: 0,
                padding: 0,
                total: 4096,
            },
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["version"], 2);
        assert_eq!(v["total_len"], 4096);
        assert_eq!(v["image_crc32"], 0x1234_5678u32);
        assert_eq!(v["class_modes"][0]["class"], "AD");
        assert_eq!(v["class_modes"][0]["reason"], "no POI");
        assert_eq!(v["size_table"]["total"], 4096);
    }
}
