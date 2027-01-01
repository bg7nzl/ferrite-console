# TMAP v1 — the tile map image in the radio's `MAP` region

- **Status**: frozen for implementation (APRS map v2, plan §4)
- **Applies to**: Ferrite Console (the packer, `core/src/tmap`), Ferrite firmware (the reader, `ferrite-core/src/tmap`),
  the `tianmap` tile data (the input contract, `BIN_FORMAT.md`)
- **Region**: `ferrite_core::layout::MAP` = `0x0E_0000..0x1C_2000`, 904 KiB = 925,696 bytes (226 sectors of 4 KiB)

One image holds every installed tile. The radio only ever reads it; Ferrite Console writes it through the dedicated
map-write link family (plan §6), never as an `.ffw` part and never through `DATA_WRITE`.

## 1. Conventions

- Every integer is little-endian. `u8`, `u16`, `u32`, `i8`, `i32` are the fixed-width types; `le16`/`le32` read them.
- `crc32` is CRC-32/ISO-HDLC (reflected polynomial `0xEDB88320`, initial and final XOR `0xFFFFFFFF`), the
  `ferrite_core::part::crc32` and `ferrite_console_core::firmware::crc32` function: `crc32(0, data)`.
- Coordinates are **grid units**: `x = round(lon × 3000)`, `y = round(lat × 3000)` (CGCS2000 degrees; one unit is
  1/3000° ≈ 37 m). They are absolute, never relative to a tile, in every layer. `x` grows east, `y` grows north.
- `svarint` is the source format's integer: zigzag, then unsigned LEB128 (`BIN_FORMAT.md` §1.1). Counts, lengths
  and indices use it too.
- Padding between segments is `0xFF` (erased flash), to a 4-byte boundary.

## 2. Layout

```text
0x0000  header            64 bytes
0x1000  tile directory    ntiles × 128 bytes
        tile 0 segments   roads, hyda, resa, rail, poi, anchors, text   (each 4-byte aligned)
        tile 1 segments   …
        …
        glyph segment     (4-byte aligned)
        padding 0xFF to a 4-byte boundary
```

`total_len` is the offset just past the glyph segment, rounded up to 4. It is at most `925,696`. Nothing outside
`[0, total_len)` is part of the image; the rest of the region may hold anything (an older image's tail).

### 2.1 Header (64 bytes, offset 0)

| off | size | field | meaning |
|---|---|---|---|
| 0 | 4 | magic | `54 4D 41 50` (`"TMAP"`) |
| 4 | 2 | version | `2` |
| 6 | 2 | header_len | `64` |
| 8 | 4 | total_len | bytes of the image, a multiple of 4, `4096 + ntiles×128 ≤ total_len ≤ 925,696` |
| 12 | 4 | generation | the writer's counter; a new image uses a different value (Console: previous + 1, 1 for the first) |
| 16 | 2 | ntiles | `0..=64` |
| 18 | 2 | flags | bit 0 = `VALID` (the image is complete); all other bits 0 |
| 20 | 4 | dir_off | `4096` |
| 24 | 4 | dir_len | `ntiles × 128` |
| 28 | 4 | dir_crc32 | `crc32` of the directory bytes |
| 32 | 4 | glyph_off | offset of the glyph segment, 4-byte aligned |
| 36 | 4 | glyph_len | its length in bytes (0 when no class is UTF-8) |
| 40 | 4 | glyph_crc32 | `crc32` of the glyph segment (0 when empty) |
| 44 | 4 | glyph_count | number of glyphs (0 when empty) |
| 48 | 10 | class_mode | text mode of each POI class, in the canonical class order of §2.2: `0` = pinyin, `1` = UTF-8 |
| 58 | 2 | reserved | 0 |
| 60 | 4 | header_crc32 | `crc32` of header bytes `0..60` |

An **empty image** (no tiles) is a valid image: `ntiles = 0`, `glyph_len = 0`, `total_len = 4096`, `VALID` set.

### 2.2 Canonical POI class order

`AD, AE, AF, CA, DA, DH, HA, HB, IE, IG` (ASCII order; the source POI layer's class table is a sorted subset of
these ten). `class_mode[i]` belongs to the i-th code of this list. A tile whose POI layer names any other class is
refused by the packer.

Label priority (lowest number wins), from the plan §1.1:

| rank | class | meaning | symbol |
|---|---|---|---|
| 0 | AD | prefecture-level city | square |
| 1 | AE | county-level city / district | square |
| 2 | AF | district / county | square |
| 3 | DA | airport | triangle |
| 4 | DH | railway station | square |
| 5 | HA | peak / mountain | triangle |
| 6 | HB | peak / ridge | triangle |
| 7 | IG | lake | circle |
| 8 | IE | canal | diamond |
| 9 | CA | government office | plus |

### 2.3 Tile directory entry (128 bytes)

| off | size | field | meaning |
|---|---|---|---|
| 0 | 12 | id | the tile id as ASCII, NUL-padded (`"f49c001004"`) |
| 12 | 4 | x0 | bbox west edge, grid units (`i32`) |
| 16 | 4 | y0 | bbox south edge |
| 20 | 4 | x1 | bbox east edge |
| 24 | 4 | y1 | bbox north edge |
| 28 | 4 | reserved | 0 |
| 32 | 12 | roads | `off`, `len`, `crc32` |
| 44 | 12 | hyda | `off`, `len`, `crc32` |
| 56 | 12 | resa | `off`, `len`, `crc32` |
| 68 | 12 | rail | `off`, `len`, `crc32` |
| 80 | 12 | poi | `off`, `len`, `crc32` |
| 92 | 12 | anchors | `off`, `len`, `crc32` |
| 104 | 12 | text | `off`, `len`, `crc32` |
| 116 | 2 | n_anchors | records in the anchor table (`len = 12 × n_anchors`) |
| 118 | 2 | n_names | entries in the text table (the POI layer's name-table size) |
| 120 | 8 | reserved | 0 |

The bbox is the smallest rectangle containing every coordinate of the tile's five layers. A tile with no geometry
has the bbox `(0, 0, 0, 0)` (the layer files carry no sheet bounds). `x1 - x0` and `y1 - y0` are at most 65,535.
Tiles are listed in any order; adjacency is not required.

## 3. Segments

### 3.1 The five layers

`roads`, `hyda`, `resa`, `rail` and `poi` are the source `.bin` files **byte for byte**
(`tianmap/BIN_FORMAT.md` §2, §4, §5, §6). The firmware relies on these source guarantees, which the packer checks
for every tile and refuses to pack without (§5):

- roads: chains sorted by (highest class in the chain ascending, geometric length descending); class runs and RN
  runs cover the `N - 1` edges of the chain;
- polygons (`hyda`, `resa`): features sorted by **net area** descending, net area = the absolute value of the sum
  of the rings' signed shoelace areas in grid units squared; rings have at least 3 points and no repeated closing
  point; outer rings clockwise, holes counter-clockwise; a feature may have several outer rings;
- rail: chains of at least 2 points;
- poi: points sorted by `(x, y)`; the name table is what the text table indexes.

**Chain limit.** The generator — Console's own Tianditu tile converter and the `tianmap` reference scripts —
splits any merged road or rail chain longer than 128 points (the radio's `MAX_CHAIN`) into pieces of 2..=128
points: window starts run `0, 127, 254, …` (step 127) while `a < N - 1`, each piece covers the closed range
`[a, min(a + 127, N - 1)]`, so neighbouring pieces share their split point, and a road chain's class and RN
arrays are cut with the same index window. Splitting happens after merging and before sorting; chains of at
most 128 points are untouched byte for byte. Splitting a chain can move where an RN anchor sits (an anchor is
the midpoint of the code's longest continuous same-RN run inside one chain), but the number of anchors is
unchanged (§3.2).

**Version 2** (what the packer writes). `rail` and `poi` are the source layers byte for byte, and the anchor
table, the text table and the glyph segment are as §3.2 to §3.4 describe them. `roads`, `hyda` and `resa` are
stored in **blocks**: the same records, in the same record encoding, grouped by where they are, so that a reader
can skip what it cannot see.

```text
u16 nbx          blocks across (x), at least 1
u16 nby          blocks down (y), at least 1
u32 reserved     0
entry × (nbx × nby), 12 bytes each, in block order (by × nbx + bx):
    u32 off      offset, from the start of the segment, of the block's first record
    u16 count    records in the block (0 when it is empty)
    u16 reach    how far the block's records reach beyond its rectangle, in grid units
    u32 key      polygons: the largest net area in the block (doubled, grid units squared)
                 roads: the highest class in the block (0, 1 or 2)
the records, block after block, each as the source format encodes it (a chain: npoints, class runs, RN runs,
deltas from (0, 0); a feature: nrings, then its rings, each ring's deltas from (0, 0))
```

- A block is `BLOCK = 375` grid units (0.125°) square: block `(bx, by)` covers
  `[x0 + bx·375, x0 + (bx+1)·375) × [y0 + by·375, y0 + (by+1)·375)`, the last row and column clipped to the tile's
  bbox; `nbx = ceil((x1 − x0) / 375)`, `nby = ceil((y1 − y0) / 375)`.
- A record belongs to the block that holds the centre of its bbox (clamped into the grid).
- `reach` is the largest distance, in grid units, by which any of the block's records' bboxes extends outside the
  block's rectangle (0 when all are inside; at most 65,535).
- Inside a block the order is the source order's key: polygons by net area descending, roads by (highest class in
  the chain ascending, geometric length descending); ties keep the source order.
- The segment's CRC covers the whole segment: header, entries and records.
- Roads only: between the entries and the first block's records comes the layer's RN string table, as the source
  format writes it without its version byte (`nstrings` svarint, then each string as `svarint len` + bytes); the
  anchors' `rn_off` values point into it. A reader never parses it: every block is found through its `off`.

What a reader does with a block:

- skip it when the viewport does not meet the block's rectangle grown by `reach`;
- polygons: skip it when `key` is below the zoom's minimum net area; otherwise decode its records in order and
  stop at the first whose net area is below that minimum;
- roads: skip it when `key` is above the zoom's highest drawn class; otherwise decode its chains in order and
  stop at the first whose highest class is above it;
- an entry whose `off` is not inside the segment, or whose records would run past the next block's `off`, is
  damage: the rest of the segment is skipped.

The packer checks the version 1 guarantees on the source layers first, then groups the records; the anchors are
computed from the source roads, as in version 1.

### 3.2 Anchor table (one per tile)

One record for every distinct RN code used by the tile's roads, at the midpoint of the code's longest continuous
same-RN run of edges inside one chain (ties: the first such run in file order). Codes that are not pure ASCII
(e.g. `红梅谷`) get no record and are listed in the packer's manifest. Records are sorted by
`(class, prio, rn text, x, y)`.

| off | size | field | meaning |
|---|---|---|---|
| 0 | 2 | x_rel | anchor `x - x0` (`u16`) |
| 2 | 2 | y_rel | anchor `y - y0` (`u16`) |
| 4 | 4 | rn_off | offset, from the start of the tile's roads segment, of the RN string's bytes (past its length prefix) |
| 8 | 1 | rn_len | length of the RN text in bytes (1..=8, ASCII) |
| 9 | 1 | class | class of the edge the anchor lies on: 0 expressway, 1 class 1–3, 2 other |
| 10 | 1 | prio | prefix priority: 0 `G`, 1 `S`, 2 `X` or `Y`, 3 `Q`, 4 `Z`, 5 any other |
| 11 | 1 | reserved | 0 |

`class` and `prio` are two independent keys: a `G` edge may be class 2. A label is drawn only when its `class` is
still drawn at the current zoom.

### 3.3 Text table (one per tile)

```text
u16 off[n_names + 1]     offset of each entry from the start of the segment; off[n_names] = end of the last entry
entry × n_names
```

Each entry describes the POI-layer name with the same index:

| off | size | field | meaning |
|---|---|---|---|
| 0 | 1 | n_init | length of the initials string (0..=16) |
| 1 | 1 | n_glyph | glyphs of the UTF-8 rendering (0..=32) |
| 2 | 1 | flags | bit 0: glyphs are present; bit 1: the name holds a U+FFFD placeholder |
| 3 | 1 | zh_len | UTF-8 byte length of the Chinese name in the POI layer (< 64) |
| 4 | 1 | py_len | byte length of the pinyin in the POI layer (< 64) |
| 5 | 1 | reserved | 0 |
| 6 | 2 | adv | advance of the whole glyph run in pixels (0 without glyphs) |
| 8 | 4 | poi_off | offset of the name record from the start of the tile's POI segment; its pinyin bytes are at `poi_off + 2 + zh_len` (both length prefixes are one byte) |
| 12 | n_init | initials | the pinyin's syllable initials, upper-case ASCII, no separators |
| … | 2 × n_glyph | glyphs | glyph indices into the glyph segment (`u16` each) |

The initials come from the data pinyin alone (§5.3): the same string the full-pinyin label shows, so the two can
never disagree. Glyphs are stored only for the names of the classes that end up UTF-8 (§5.2): a text entry of a
class in pinyin mode has `n_glyph = 0`, bit 0 of `flags` clear and `adv = 0`. A name used by a UTF-8 class has
glyphs, and `adv` is the sum of those glyphs' advances.

### 3.4 Glyph segment (one per image)

| off | size | field | meaning |
|---|---|---|---|
| 0 | 4 | magic | `54 4D 47 4C` (`"TMGL"`) |
| 4 | 2 | version | `1` |
| 6 | 2 | ascent | pixels above the baseline: the largest `-y` of any glyph |
| 8 | 2 | descent | pixels below the baseline: the largest `h + y` of any glyph |
| 10 | 2 | reserved | 0 |
| 12 | 4 | count | glyphs (`≤ 65,534`; index `0xFFFF` is never used) |
| 16 | 4 | dir_off | `32` |
| 20 | 4 | data_off | `32 + 12 × count`, rounded up to 4 |
| 24 | 4 | data_len | bytes of bitmap data |
| 28 | 4 | reserved | 0 |

Directory, `count × 12` bytes, one per glyph in index order:

| off | size | field | meaning |
|---|---|---|---|
| 0 | 1 | w | bitmap width in pixels (1..=32) |
| 1 | 1 | h | bitmap height (1..=32) |
| 2 | 1 | x | left bearing, `i8` |
| 3 | 1 | y | top edge relative to the baseline, `i8` (negative is up) |
| 4 | 1 | adv | advance in pixels (1..=32) |
| 5 | 1 | reserved | 0 |
| 6 | 2 | rle_len | bytes of this glyph's bitmap (1..=256) |
| 8 | 4 | data_off | offset of the bitmap from the start of the segment |

Data: the bitmaps back to back, each run-length encoded **exactly as `ferrite_console_core::fontpack` encodes a
mask and `ferrite_ui::font4::rle_row` decodes it** (per row: `00nnnnnn` a run of 1–64 empty pixels, `01nnnnnn` a run
of 1–64 full pixels, `1nnnnnnn` 1–128 literal 4-bit pixels, high nibble first). The firmware draws a glyph with
`Gfx::glyph_mask(pen + x, baseline + y, w, h, bits, fg, bg)`, the same path channel names use.

A label's line box is `ascent + descent` pixels high with the baseline `ascent` pixels below its top.

The segment is empty (`glyph_len = 0`) when no class is UTF-8. The placeholder glyph is the 12 px Bold `?`; a
name's U+FFFD is replaced by it at pack time and flagged in the text entry.

## 4. Validity, atomicity and what the radio checks

**Writing.** The writer (Console through the map-write link family) does, in this order:

1. `BEGIN`: the radio erases the first sector of `MAP`. The old header is gone, so the old image is invalid from
   this moment.
2. `PROGRAM`: every byte of the image from offset 64 to `total_len`, in ascending offset order. Sectors are
   erased just before they are first programmed.
3. `FINISH`: the radio checks that `total_len - 64` bytes were programmed, reads them back and checks the image
   CRC-32 the writer declared at `BEGIN` (the CRC covers the whole image, the 64 header bytes included, with the
   header bytes taken from the `FINISH` payload). Only then does it program the header, with `VALID` set.

A power cut or an abort at any point before the header is programmed leaves an image whose header is missing or
whose `VALID` bit is clear: the radio shows the empty state. There is no double buffer; Console writes again.

**Entering the map** the radio checks, in this order, reading nothing but the header and the directory:

1. magic, `version == 2`, `header_len == 64`, `flags & 1`, `header_crc32`;
2. `ntiles ≤ 64`, `total_len` within the limits above, `dir_off == 4096`, `dir_len == ntiles × 128`, `dir_crc32`;
3. every segment of every tile, and the glyph segment: `off % 4 == 0`, `off + len ≤ total_len`, and no two
   non-empty segments (header, directory, layers, anchors, text, glyphs) overlap. A segment of length 0 (an empty
   layer, or the glyph segment of an all-pinyin image) covers nothing and may sit anywhere inside the image; when
   the glyph segment is empty, `glyph_off = total_len`.

Anything else is an invalid image (the empty state, with the stations still drawn). The radio does **not** hash
the whole image here. A segment's CRC is checked when the segment is first read for drawing, page by page; a
segment that fails is skipped and its tile is reported damaged. Every read is bounds-checked against the
directory entry, so damaged data can never read outside the image.

## 5. The packer's input contract

The packer takes any set of tile prefixes (adjacent or not, one or many). For each tile it reads
`<prefix>_roads_best.bin`, `_water_res_hyda.bin`, `_water_res_resa.bin`, `_rail.bin`, `_poi.bin`.

### 5.1 Checks (a failure refuses the image; nothing is truncated or silently dropped)

- Every layer decodes to its end with the source format's rules (§3.1), including the sort orders. The net-area
  key is computed on the quantized integer coordinates, as `build_water_res.py` does.
- Polygon rings: at least 3 points, no repeated closing point.
- Road and rail chains have at most 128 points (the radio's `MAX_CHAIN`).
- Road class runs and RN runs sum to `N - 1`; RN indices are in range; coordinates are inside the bbox.
- POI: classes are from the canonical ten; `class_id` and `name_id` are in range; points are sorted by `(x, y)`;
  every name has `zh_len < 64`, `py_len < 64`, ASCII pinyin, and both source length prefixes are one byte (so the
  pinyin bytes sit at `poi_off + 2 + zh_len`).
- The bbox extents are at most 65,535 grid units.
- Budget: header + directory + all segments + alignment ≤ 925,696 bytes.
- Format version and image size are those the target firmware reads (the writer refuses otherwise).

The 128-point chain limit is met on the generator side: both Console's built-in Tianditu converter and the
`tianmap` reference scripts split merged road and rail chains of more than 128 points by the window rule in
§3.1 (step 127, neighbouring pieces share their split point) before sorting. Chains of at most 128 points are
unchanged byte for byte. Splitting can move an RN anchor within its route, as §3.1 notes; the anchor count is
unchanged.

### 5.2 Text modes (class level, all or nothing)

Classes are tried in the priority order of §2.2. A class is UTF-8 when every name used by a POI of that class, in
every tile, can be rendered: every character has a glyph in the Console's fonts (U+FFFD excepted: it becomes the
placeholder), no name needs more than 32 glyphs, no glyph bitmap is wider or taller than 32 pixels or longer than
256 RLE bytes, and the image still fits the budget. Otherwise the whole class is pinyin, and the manifest says why.
A class with no POI in the image is pinyin. **AD must be UTF-8: if AD fails, the packer refuses to produce an
image.** U+FFFD is kept in the name, is not a missing glyph, and the name is listed in the manifest.

### 5.3 Pinyin and initials

The full pinyin is the data's pinyin, unchanged. The initials are derived from that same string and nothing else:

1. Split the pinyin at every character that is not an ASCII letter (space, apostrophe, parentheses, digits, …).
   These are hard boundaries; none of them appears in the initials.
2. Split each run of letters into syllables with the table of toneless Mandarin syllables (the packer's
   `syllables` module), choosing the segmentation with the fewest syllables, then the fewest boundaries that are
   followed by a syllable starting with `a`, `o` or `e` (the standard orthography writes an apostrophe there), then
   the longest first syllable. A run with no segmentation takes each letter as a syllable.
3. The initials are the upper-case first letters of the syllables, at most 16.

Examples: `Beijing` → `BJ`; `Zhaoqing Shi` → `ZQS`; `Sanshuixi` → `SSX`; `Shi'er` → `SE`; `Yinzhan'ao` → `YZA`;
`Fenshui'ao(Fenshui Ling)` → `FSAFSL`; `Jinan` → `JN`.

### 5.4 Manifest

The packer writes a JSON manifest next to the image: for every tile its id, bbox, the five layer lengths, anchor
count, text entries, skipped non-ASCII RN codes and names holding U+FFFD; the class modes with the reason for every
pinyin fallback; glyph count and segment size; every segment's offset, length and CRC; `total_len`, the image
CRC-32 and the generation.

## 6. Measured budget (four tiles, 2026-12-21)

| part | bytes |
|---|---|
| layer segments, four tiles (version 2) | 611,465 |
| — block index (4 tiles × 3 layers × (8 + 96 × 12 B)) | 13,920 |
| header + directory (4 × 128) | 4,608 |
| anchors (3,235 × 12) | 38,820 |
| text tables (713 entries) | 16,537 |
| glyphs (551 glyphs) | 31,260 |
| padding | 46 |
| **total, version 2** | **702,736 (75.9 % of 925,696)** |

Each sample tile has a 12 × 8 block grid in all three layers (96 blocks, 288 entries): 3,456 bytes of entries and
24 bytes of block headers, 3,480 bytes a tile, 13,920 bytes for four. The records themselves are the same bytes,
regrouped; their four roads version bytes are dropped. Version 1 of the same four tiles is 688,816 bytes
(74.4 %) with no block index. The packer prints the real figures.

## 7. Versioning

`version` is the image format: 2 stores roads, water and residential in blocks (§3.1). The packer writes 2 and
the radio reads 2; a reader and a writer refuse any other version (the radio shows the empty state). A later
version may only add segments that an old reader can skip by length; a change to the header, the directory, the
anchor table, the text table, the glyph segment or a layer's layout is a new version.
