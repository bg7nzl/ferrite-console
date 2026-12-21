//! TMAP map-image packer (versions 1 and 2): the Console side of the format in `docs/TMAP_FORMAT.md`.
//!
//! - [`format`]: header, tile directory constants and codecs.
//! - [`layers`]: the five source layer decoders and their §5.1 checks.
//! - [`anchors`]: the per-tile RN anchor table.
//! - `blocks`: version 2's block-segmented roads, hyda and resa layers.
//! - [`pinyin`]: the toneless syllable table and POI initials.
//! - [`glyphs`]: shaped 12 px label glyphs, RLE-encoded and deduplicated.
//! - [`pack`]: turns source layer bytes into an image and its manifest.
//! - [`check`]: validates an image standalone and reads its manifest back.
//! - [`manifest`]: JSON-friendly serde structures.
//! - [`write`]: the `MAP_WRITE` payloads for an image (`APRS_MAP_V2_DESIGN.md` §10).

pub mod anchors;
pub(crate) mod blocks;
pub mod check;
pub mod format;
pub mod glyphs;
pub mod layers;
pub mod manifest;
pub mod pack;
pub mod pinyin;
pub mod write;

pub use anchors::{AnchorRecord, Anchors};
pub use check::check;
pub use format::{Header, Seg, Tile};
pub use manifest::Manifest;
pub use pack::{pack, PackOptions, Packed, TileInput};
pub use pinyin::initials;
pub use write::WritePlan;
