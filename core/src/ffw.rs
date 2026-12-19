//! The update file, `.ffw` (ferrite decision 335; manual UPD-20 – UPD-24, UPD-32 – UPD-36), as ferrite's
//! `tools/ffw.py` packs it and `tools/flash.py` / `tools/rm08.py install` install it.
//!
//! A zip, every entry stored: `manifest.json` first, then `manifest.minisig` when signed (the release key's minisign
//! signature over the manifest's bytes), then the files the manifest lists. Two formats:
//!
//! - `ferrite-update-1` (one radio, the RT-950 Pro): the build ID, version, model, kind, the SPI layout it needs, and
//!   every file with its size, SHA-256 and target (`firmware.btf`, the `spi/` parts with their addresses).
//! - `ferrite-update-2` (UPD-32: every radio in one file): the version, the release, `models` (one entry a radio: its
//!   model slug, build, kind, layout, `min_flash`, its MCU image `firmware/rt950.btf` / `firmware/rm08.binX`, its parts
//!   at its own addresses, its optional groups: `language`, choose one, UPD-35; its flavour, `ui`, UPD-37) and `files`
//!   (every file once by SHA-256; each SPI file says what its header names: `build`, `release` or `nothing`, UPD-33).
//!   Each flavour is its own file (UPD-37: Ferrite XL's `ferrite-xl-tx.ffw`): a model still appears once in a file.
//!
//! [`read`] checks it whole before anything is written (UPD-21, UPD-34): the signature against Ferrite's key (an
//! unsigned file only with the developer option), every file's size and SHA-256, every radio's entry (its image's
//! type, model tag and the build ID it carries; each part's header and target): one bad entry refuses the file on
//! any radio. A part aimed at calibration, the update area, the layout header, the migration mark or the stock
//! bootloader's fonts, or outside the regions its layout lets parts use, is refused whatever the manifest says
//! ([`target_problem`], UPD-24, UPD-36). [`Ffw::plan`] then takes the connected radio's entry (none for it, or too
//! small a chip, or a language it doesn't offer: refused), and [`write_plan`] gives the raw writes (LINK-59 – LINK-62)
//! that put its parts on the radio once the MCU is flashed, the entry's layout stamped last. A format 1 file reads as
//! one RT-950 Pro entry.

use crate::firmware::{self, crc32};
use crate::migrate::Step;
use ferrite_core::layout::{AIRLINES, BOOT_FONTS, CALIBRATION, DICTIONARY, FONTS, FTX_MAP, LANGUAGES, LAYOUT_HEADER, MIGRATE_MARK, SCREENS, TEXT_PACK, UPDATE_AREA};
use ferrite_core::link::{data, msg};
use ferrite_core::sha256::sha256;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ops::Range;

pub const FORMAT: &str = "ferrite-update-1";
/// UPD-32: every radio in one file.
pub const FORMAT2: &str = "ferrite-update-2";
/// Format 1's model: the tag the RT-950 Pro's bootloader checks.
pub const MODEL: &str = "RT-950";
/// The most a `.btf` may be: the bootloader's image limit and the file's own key block.
pub const BTF_MAX: u64 = 0xFD000 + 0x400;
/// The most an RM-08 `.binX` may be: its 960 KB of flash less the 16 KB bootloader (tools/binx.py).
pub const BINX_MAX: u64 = (crate::binx::FLASH_END - crate::binx::APP_BASE) as u64;
const PART_HEADER: usize = ferrite_core::part::HEADER;

/// Never written by a part, whatever a manifest says (UPD-24, UPD-36): every layout's.
const FORBIDDEN: [(&str, Range<u32>); 5] = [
    ("calibration", CALIBRATION),
    ("the update area", UPDATE_AREA),
    ("the layout header", LAYOUT_HEADER),
    ("the migration mark", MIGRATE_MARK),
    ("the bootloader's fonts", BOOT_FONTS),
];

/// A layout this installer knows (UPD-24's regions are the layout's): the regions parts may go in, where the
/// language packs go (the `language` group, UPD-35), and the least SPI flash it needs.
pub struct Layout {
    pub version: u16,
    pub regions: &'static [Range<u32>],
    pub language: Range<u32>,
    pub min_flash: u64,
}

/// Layout 3: the text pack, the dictionary, the airline table, the FTX world map, language packs, boot screens, fonts; 4 MB.
const LAYOUT3_REGIONS: [Range<u32>; 7] = [TEXT_PACK, DICTIONARY, AIRLINES, FTX_MAP, LANGUAGES, SCREENS, FONTS];
pub const LAYOUTS: [Layout; 1] = [Layout { version: 3, regions: &LAYOUT3_REGIONS, language: LANGUAGES, min_flash: 4 << 20 }];

pub fn layout(v: u16) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.version == v)
}

/// A radio a format 2 file may carry (`ferrite_core::model`: slug, link id, the bootloader's tag) and its MCU
/// image's file type. The tag is checked in the image itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Radio {
    pub slug: &'static str,
    pub name: &'static str,
    pub id: u8,
    #[serde(skip)]
    pub tag: &'static [u8; 12],
    /// ".btf" or ".binX".
    pub mcu: &'static str,
}

pub const RADIOS: [Radio; 2] = [
    Radio { slug: "rt950", name: "RT-950 Pro", id: crate::model::RT950, tag: b"RT-950      ", mcu: ".btf" },
    Radio { slug: "rm08", name: "RM-08", id: crate::model::RM08, tag: b"C8000       ", mcu: ".binX" },
];

pub fn radio(slug: &str) -> Option<&'static Radio> {
    RADIOS.iter().find(|r| r.slug == slug)
}

/// The radio with this link id (HELLO's model byte; 1 when HELLO has none), or None.
pub fn radio_by_id(id: u8) -> Option<&'static Radio> {
    RADIOS.iter().find(|r| r.id == id)
}

/// Format 1's manifest.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileEntry {
    pub file: String,
    pub target: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub addr: Option<u32>,
    #[serde(default)]
    pub max: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    pub format: String,
    pub build: String,
    pub version: String,
    pub model: String,
    pub kind: String,
    pub layout: u16,
    pub files: Vec<FileEntry>,
}

/// An SPI part, checked: where it goes and its bytes (its header first).
#[derive(Debug, Clone)]
pub struct Part {
    pub file: String,
    pub addr: u32,
    pub data: Vec<u8>,
}

/// A part of a radio's entry: its name, its file, and this radio's own address and maximum.
#[derive(Debug, Clone, Serialize)]
pub struct PartRef {
    pub part: String,
    pub file: String,
    pub addr: u32,
    pub max: u64,
}

/// A language pack (UPD-35): its option code, its name, its file and this radio's address.
#[derive(Debug, Clone, Serialize)]
pub struct Language {
    pub option: String,
    pub name: String,
    pub file: String,
    pub addr: u32,
    pub max: u64,
}

/// One radio's entry.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    /// The model's slug (`rt950`, `rm08`).
    pub model: String,
    pub build: String,
    pub kind: String,
    pub layout: u16,
    /// The least SPI flash it needs (None: format 1's, which doesn't say).
    pub min_flash: Option<u64>,
    /// Its MCU image's file.
    pub mcu: String,
    pub parts: Vec<PartRef>,
    /// The `language` group's options (choose one; English is built in).
    pub languages: Vec<Language>,
    /// UPD-37: the flavour this build is (`ui`: a lower-case slug, `xl` for Ferrite XL); "" the radio's standard one
    /// (no `ui`, and every format 1 file).
    pub ui: String,
}

/// UPD-37, LINK-35.3: a flavour's slug: a lower-case letter, then up to 15 lower-case letters and digits (`xl`). The
/// standard flavour is "" and is never written as a slug.
pub fn is_flavour_slug(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=16).contains(&b.len()) && b[0].is_ascii_lowercase() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// A checked update file.
#[derive(Debug)]
pub struct Ffw {
    pub format: String,
    pub version: String,
    /// Format 2's release (the build ID shared parts name); format 1's build.
    pub release: String,
    /// The release's trusted comment when signed with Ferrite's key; None for an unsigned file (the developer
    /// option).
    pub signed: Option<String>,
    pub models: Vec<Entry>,
    /// Every file the manifest lists, by name.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// What one radio gets from a checked file (UPD-34): its build, layout and kind, its MCU image's name, bytes and
/// type, and its SPI parts in the manifest's order (the chosen language pack last).
#[derive(Debug, Clone)]
pub struct Plan {
    pub model: String,
    pub build: String,
    pub layout: u16,
    pub kind: String,
    pub mcu_file: String,
    pub mcu: Vec<u8>,
    /// ".btf" (the RT-950 Pro's UART bootloader) or ".binX" (the RM-08's USB bootloader).
    pub mcu_type: &'static str,
    pub parts: Vec<Part>,
    pub language: Option<String>,
}

/// Why a part may not be written there (None: it may), on `layout` (UPD-24, UPD-36). Checked against fixed ranges,
/// never the manifest's: the forbidden ones on every layout, then the regions the layout lets parts use.
pub fn target_problem(name: &str, addr: u32, size: u64, max: u64, layout_version: u16) -> Option<String> {
    if size == 0 {
        return Some(format!("{name}: empty"));
    }
    if size > max {
        return Some(format!("{name}: {size} bytes, more than its {max}"));
    }
    let end = (addr as u64).saturating_add(size.max(max));
    for (what, r) in &FORBIDDEN {
        if (addr as u64) < r.end as u64 && end > r.start as u64 {
            return Some(format!("{name}: aimed at {what} (0x{addr:06X}-0x{:06X}): refused whatever the manifest says", end - 1));
        }
    }
    if !addr.is_multiple_of(data::SECTOR) {
        return Some(format!("{name}: 0x{addr:06X} is not on a 4 KB sector"));
    }
    let Some(l) = layout(layout_version) else {
        return Some(format!("{name}: layout {layout_version}, which this Console doesn't know"));
    };
    if l.regions.iter().any(|r| addr >= r.start && end <= r.end as u64) {
        return None;
    }
    Some(format!("{name}: 0x{addr:06X}-0x{:06X} is outside the layout {layout_version} regions parts may use", end - 1))
}

/// The zip's entries, in order: name and bytes. Only stored entries (the format's), each checked by its CRC.
pub fn unzip(b: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
    let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    let bad = || "not a .ffw file (not a zip, or a damaged one)".to_string();
    // The end of the central directory: its signature within the last 64 KB + 22 bytes.
    let eocd = (0..b.len().saturating_sub(21)).rev().take(65_557).find(|&i| u32_at(i) == Some(0x0605_4b50)).ok_or_else(bad)?;
    let (n, mut at) = (u16_at(eocd + 10).ok_or_else(bad)?, u32_at(eocd + 16).ok_or_else(bad)?);
    let mut out = Vec::new();
    for _ in 0..n {
        if u32_at(at) != Some(0x0201_4b50) {
            return Err(bad());
        }
        let method = u16_at(at + 10).ok_or_else(bad)?;
        let crc = u32_at(at + 16).ok_or_else(bad)? as u32;
        let (csize, usize_) = (u32_at(at + 20).ok_or_else(bad)?, u32_at(at + 24).ok_or_else(bad)?);
        let (nl, xl, cl) = (u16_at(at + 28).ok_or_else(bad)?, u16_at(at + 30).ok_or_else(bad)?, u16_at(at + 32).ok_or_else(bad)?);
        let local = u32_at(at + 42).ok_or_else(bad)?;
        let name = String::from_utf8(b.get(at + 46..at + 46 + nl).ok_or_else(bad)?.to_vec()).map_err(|_| bad())?;
        at += 46 + nl + xl + cl;
        if method != 0 || csize != usize_ {
            return Err(format!("{name}: compressed: a .ffw's entries are stored"));
        }
        if u32_at(local) != Some(0x0403_4b50) {
            return Err(bad());
        }
        let start = local + 30 + u16_at(local + 26).ok_or_else(bad)? + u16_at(local + 28).ok_or_else(bad)?;
        let d = b.get(start..start + csize).ok_or_else(bad)?;
        if crc32(d) != crc {
            return Err(format!("{name}: damaged (its zip CRC)"));
        }
        out.push((name, d.to_vec()));
    }
    Ok(out)
}

/// A stored zip of `entries` (the tests', and `tools`): what `tools/ffw.py` writes.
pub fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut cd) = (Vec::new(), Vec::new());
    for (name, d) in entries {
        let (crc, n, off) = (crc32(d), d.len() as u32, out.len() as u32);
        let common = |v: &mut Vec<u8>| {
            v.extend(20u16.to_le_bytes()); // version needed
            v.extend([0, 0, 0, 0]); // flags, method (stored)
            v.extend([0, 0, 0x21, 0x5C]); // time, date (2026-01-01)
            v.extend(crc.to_le_bytes());
            v.extend(n.to_le_bytes());
            v.extend(n.to_le_bytes());
            v.extend((name.len() as u16).to_le_bytes());
            v.extend(0u16.to_le_bytes());
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend(name.as_bytes());
        out.extend_from_slice(d);
        cd.extend(0x0201_4b50u32.to_le_bytes());
        cd.extend(20u16.to_le_bytes());
        common(&mut cd);
        cd.extend([0u8; 10]); // comment length, disk, internal and external attributes
        cd.extend(off.to_le_bytes());
        cd.extend(name.as_bytes());
    }
    let (at, len) = (out.len() as u32, cd.len() as u32);
    out.extend(cd);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend(len.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0u8; 2]);
    out
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha_hex(b: &[u8]) -> String {
    hex(&sha256(b))
}

/// Checks a `.ffw` with Ferrite's release key ([`read_with`]).
pub fn read(b: &[u8], dev_unsigned: bool) -> Result<Ffw, Vec<String>> {
    read_with(crate::signature::FERRITE_PUBLIC_KEY, b, dev_unsigned)
}

/// Everything an installer checks before writing anything (UPD-21, UPD-24, UPD-34): the manifest, the signature,
/// every file's size and SHA-256, every radio's entries whole; the problems, one each, if any.
pub fn read_with(key: &str, b: &[u8], dev_unsigned: bool) -> Result<Ffw, Vec<String>> {
    let entries = unzip(b).map_err(|e| vec![e])?;
    if entries.first().map(|e| e.0.as_str()) != Some("manifest.json") {
        return Err(vec!["not a .ffw file: its first entry must be manifest.json".into()]);
    }
    let mbytes = &entries[0].1;
    let v: Value = serde_json::from_slice(mbytes).map_err(|e| vec![format!("manifest.json doesn't read ({e})")])?;
    let format = v.get("format").and_then(Value::as_str).unwrap_or_default().to_string();
    if format != FORMAT && format != FORMAT2 {
        return Err(vec![format!("format {format:?}: this Console reads {FORMAT} and {FORMAT2}")]);
    }
    let mut problems = Vec::new();
    let mut signed = None;
    match entries.iter().find(|e| e.0 == "manifest.minisig").map(|e| &e.1) {
        None if !dev_unsigned => problems.push(
            "unsigned: only a release signed with Ferrite's key installs; a local build needs the developer option (Allow unsigned files)".into(),
        ),
        None => {}
        Some(sig) => match std::str::from_utf8(sig).map_err(|_| "manifest.minisig isn't text".to_string()).and_then(|s| crate::signature::verify_with(key, mbytes, s)) {
            Ok(c) => signed = Some(c),
            Err(e) => problems.push(format!("signature: {e}")),
        },
    }
    let ffw = if format == FORMAT {
        let m: Manifest = serde_json::from_value(v).map_err(|e| vec![format!("manifest.json doesn't read ({e})")])?;
        check_v1(&m, &entries, &mut problems).map(|(e, files)| Ffw { format, version: m.version.clone(), release: m.build.clone(), signed: None, models: vec![e], files })
    } else {
        check_v2(&v, &entries, &mut problems)
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    let mut f = ffw.ok_or_else(|| vec!["the manifest doesn't read".to_string()])?;
    f.signed = signed;
    Ok(f)
}

/// Format 1's own checks (one RT-950 Pro image and its parts), as one RT-950 Pro entry.
fn check_v1(m: &Manifest, entries: &[(String, Vec<u8>)], problems: &mut Vec<String>) -> Option<(Entry, BTreeMap<String, Vec<u8>>)> {
    let get = |n: &str| entries.iter().find(|e| e.0 == n).map(|e| &e.1);
    if m.model != MODEL {
        problems.push(format!("for model {:?}, not this radio ({MODEL})", m.model));
    }
    if layout(m.layout).is_none() {
        problems.push(format!("needs SPI layout {}, which this Console doesn't know", m.layout));
    }
    let (mut btf, mut parts, mut files) = (false, Vec::new(), BTreeMap::new());
    let mut listed = vec!["manifest.json", "manifest.minisig"];
    for f in &m.files {
        listed.push(&f.file);
        let Some(d) = get(&f.file) else {
            problems.push(format!("{}: in the manifest, not in the file", f.file));
            continue;
        };
        if d.len() as u64 != f.size || sha_hex(d) != f.sha256.to_ascii_lowercase() {
            problems.push(format!("{}: its size or SHA-256 doesn't match the manifest: a changed or damaged file", f.file));
            continue;
        }
        match f.target.as_str() {
            "mcu" if f.file == "firmware.btf" && f.size <= BTF_MAX && f.size <= f.max => {
                btf = true;
                files.insert(f.file.clone(), d.clone());
            }
            "mcu" => problems.push(format!("{}: not an MCU image the bootloader takes", f.file)),
            "spi" => {
                let Some(addr) = f.addr else {
                    problems.push(format!("{}: no address", f.file));
                    continue;
                };
                if let Some(p) = target_problem(&f.file, addr, f.size, f.max, m.layout) {
                    problems.push(p);
                    continue;
                }
                // ACARS-6 and the FTX world map are the same for every build: each has its own header, size and CRC
                let problem = if AIRLINES.contains(&addr) {
                    ferrite_core::airlines::check_table(d).is_none().then(|| "not an airline table (its header, size or CRC)".to_string())
                } else if FTX_MAP.contains(&addr) {
                    (!ferrite_core::ftx_map::check_file(d)).then(|| "not an FTX world map (its header, size or CRC)".to_string())
                } else {
                    header_problem(d, &m.build)
                };
                match problem {
                    Some(p) => problems.push(format!("{}: {p}", f.file)),
                    None => {
                        parts.push(PartRef { part: f.file.trim_start_matches("spi/").into(), file: f.file.clone(), addr, max: f.max });
                        files.insert(f.file.clone(), d.clone());
                    }
                }
            }
            t => problems.push(format!("{}: unknown target {t:?}", f.file)),
        }
    }
    if !btf && !problems.iter().any(|p| p.starts_with("firmware.btf")) {
        problems.push("no firmware.btf in the manifest".into());
    }
    let extra: Vec<_> = entries.iter().map(|e| e.0.as_str()).filter(|n| !listed.contains(n)).collect();
    if !extra.is_empty() {
        problems.push(format!("files the manifest doesn't list: {}", extra.join(", ")));
    }
    let e = Entry {
        model: "rt950".into(),
        build: m.build.clone(),
        kind: m.kind.clone(),
        layout: m.layout,
        min_flash: None,
        mcu: "firmware.btf".into(),
        parts,
        languages: Vec::new(),
        ui: String::new(),
    };
    Some((e, files))
}

/// A part's header against its build (ferrite-core `part`): format, the build ID, the length and the body's CRC.
fn header_problem(d: &[u8], build: &str) -> Option<String> {
    let Some(h) = part_header(d) else {
        return Some("too short for a part".into());
    };
    if h.format != ferrite_core::part::FORMAT || h.build != build {
        return Some(format!("its header doesn't name this build ({build})"));
    }
    if h.len as usize != d.len() - PART_HEADER || h.crc != crc32(&d[PART_HEADER..]) {
        return Some("its header's length or CRC doesn't match".into());
    }
    None
}

/// An SPI part's header (ferrite_core::part): magic, format, build ID, body length, CRC.
#[derive(Debug, Clone, PartialEq)]
pub struct PartHeader {
    pub magic: [u8; 4],
    pub format: u16,
    pub build: String,
    pub len: u32,
    pub crc: u32,
}

pub fn part_header(d: &[u8]) -> Option<PartHeader> {
    if d.len() <= PART_HEADER {
        return None;
    }
    let le32 = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let id = &d[8..24];
    let n = id.iter().position(|&c| c == 0).unwrap_or(16);
    if id[n..].iter().any(|&c| c != 0) {
        return None;
    }
    Some(PartHeader {
        magic: [d[0], d[1], d[2], d[3]],
        format: u16::from_le_bytes([d[4], d[5]]),
        build: String::from_utf8_lossy(&id[..n]).into_owned(),
        len: le32(24),
        crc: le32(28),
    })
}

/// A build ID (SELF-5): 1-16 characters.
fn build_id(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 16)
}

/// Why a radio's MCU image can't go to its bootloader (None: it can): its file type, size, the model tag in the
/// image itself and the build ID the image carries (so the parts naming that build are this image's).
pub fn mcu_problem(r: &Radio, name: &str, b: &[u8], build: &str) -> Option<String> {
    if !name.starts_with("firmware/") || !name.ends_with(r.mcu) {
        return Some(format!("{name}: not a {} image (firmware/*{})", r.name, r.mcu));
    }
    let (img, bad) = if r.mcu == ".btf" {
        if b.len() as u64 > BTF_MAX {
            return Some(format!("{name}: {} bytes, more than the bootloader takes", b.len()));
        }
        let img = match firmware::unpack(b) {
            Ok((img, _)) => img,
            Err(e) => return Some(format!("{name}: not a {} image ({e})", r.name)),
        };
        let bad = firmware::check_image(&img, firmware::BOOT_MAX);
        (img, bad)
    } else {
        if b.len() as u64 > BINX_MAX || !b.len().is_multiple_of(crate::binx::PACKET) {
            return Some(format!("{name}: {} bytes, not whole 56-byte packets inside the RM-08's 944 KB", b.len()));
        }
        let img = crate::binx::crypt(b);
        let bad = crate::binx::check_flat(&img);
        (img, bad)
    };
    if !bad.is_empty() {
        return Some(format!("{name}: {}", bad.join("; ")));
    }
    if img.get(firmware::MODEL_OFF..firmware::MODEL_OFF + 12) != Some(&r.tag[..]) {
        return Some(format!("{name}: its model tag isn't the {}'s", r.name));
    }
    if build.is_empty() || !img.windows(build.len()).any(|w| w == build.as_bytes()) {
        return Some(format!("{name}: the image doesn't carry build {build:?}"));
    }
    None
}

fn file_name(v: &Value) -> Option<&str> {
    v.get("file").and_then(Value::as_str)
}

/// Format 2's own checks (UPD-32 – UPD-36), as tools/ffw.py's `check_v2`: every file once and as listed; every
/// radio's entry, its image, its parts' and options' targets on its own layout; what each SPI file's header names
/// against who uses it. The checked file, when the manifest has its shape.
fn check_v2(m: &Value, entries: &[(String, Vec<u8>)], problems: &mut Vec<String>) -> Option<Ffw> {
    let get = |n: &str| entries.iter().find(|e| e.0 == n).map(|e| &e.1);
    let release = build_id(m.get("release"));
    if release.is_none() {
        problems.push(format!("release {}: not a build ID (1-16 characters)", m.get("release").unwrap_or(&Value::Null)));
    }
    let release = release.unwrap_or_default().to_string();
    let (Some(models), Some(files)) = (m.get("models").and_then(Value::as_array).filter(|a| !a.is_empty()), m.get("files").and_then(Value::as_array)) else {
        problems.push("no radios or no files in the manifest".into());
        return None;
    };
    // name -> its manifest entry, for files whose bytes are there and as listed
    let mut byname: BTreeMap<String, &Value> = BTreeMap::new();
    let mut good: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut seen_sha: BTreeMap<String, String> = BTreeMap::new();
    for f in files {
        let name = file_name(f);
        let Some(name) = name.filter(|n| (n.starts_with("firmware/") || n.starts_with("spi/")) && !byname.contains_key(*n)) else {
            problems.push(format!("{}: not a file name this format takes (firmware/ or spi/, each once)", f.get("file").unwrap_or(&Value::Null)));
            continue;
        };
        byname.insert(name.into(), f);
        let Some(b) = get(name) else {
            problems.push(format!("{name}: in the manifest, not in the file"));
            continue;
        };
        let sha = f.get("sha256").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
        if f.get("size").and_then(Value::as_u64) != Some(b.len() as u64) || sha_hex(b) != sha {
            problems.push(format!("{name}: its size or SHA-256 doesn't match the manifest: a changed or damaged file"));
            continue;
        }
        if let Some(other) = seen_sha.get(&sha) {
            problems.push(format!("{name}: the same bytes as {other}: a file is stored once"));
        }
        seen_sha.insert(sha, name.into());
        if name.starts_with("spi/") && !matches!(f.get("names").and_then(Value::as_str), Some("build" | "release" | "nothing")) {
            problems.push(format!("{name}: names {}: build, release or nothing", f.get("names").unwrap_or(&Value::Null)));
        }
        good.insert(name.into(), b.clone());
    }
    let extra: Vec<_> = entries.iter().map(|e| e.0.as_str()).filter(|n| !byname.contains_key(*n) && *n != "manifest.json" && *n != "manifest.minisig").collect();
    if !extra.is_empty() {
        problems.push(format!("files the manifest doesn't list: {}", extra.join(", ")));
    }
    // SPI file -> [(model, its build, addr)]
    let mut used: BTreeMap<String, Vec<(String, String, u32)>> = BTreeMap::new();
    let mut mcus: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for e in models {
        let model = e.get("model").and_then(Value::as_str);
        let Some(r) = model.and_then(radio).filter(|r| !out.iter().any(|x: &Entry| x.model == r.slug)) else {
            let known: Vec<_> = RADIOS.iter().map(|r| r.slug).collect();
            problems.push(format!("model {}: not a radio this Console knows ({}), or twice", e.get("model").unwrap_or(&Value::Null), known.join(", ")));
            continue;
        };
        let who = r.name;
        let Some(build) = build_id(e.get("build")) else {
            problems.push(format!("{who}: build {} is not a build ID", e.get("build").unwrap_or(&Value::Null)));
            continue;
        };
        let lv = e.get("layout").and_then(Value::as_u64).and_then(|l| u16::try_from(l).ok());
        let Some(l) = lv.and_then(layout) else {
            problems.push(format!("{who}: layout {}, which this Console doesn't know", e.get("layout").unwrap_or(&Value::Null)));
            continue;
        };
        let mf = e.get("min_flash").and_then(Value::as_u64);
        if mf.is_none_or(|m| m < l.min_flash) {
            problems.push(format!("{who}: min_flash {}, less than layout {} needs", e.get("min_flash").unwrap_or(&Value::Null), l.version));
        }
        let mcu = e.get("mcu").and_then(Value::as_str).unwrap_or_default();
        if !byname.contains_key(mcu) || !mcu.starts_with("firmware/") {
            problems.push(format!("{who}: its MCU image {:?} isn't in the file", mcu));
        } else if mcus.iter().any(|m| m == mcu) {
            problems.push(format!("{who}: {mcu} is another radio's MCU image"));
        } else {
            mcus.push(mcu.into());
            if let Some(b) = good.get(mcu) {
                if let Some(why) = mcu_problem(r, mcu, b, build) {
                    problems.push(why);
                }
            }
        }
        // UPD-37: the flavour; absent is the standard one, anything else must be a slug
        let ui = match e.get("ui") {
            None => String::new(),
            Some(v) => match v.as_str().filter(|s| is_flavour_slug(s)) {
                Some(s) => s.into(),
                None => {
                    problems.push(format!("{who}: flavour (ui) {v}: not a lower-case slug (UPD-37)"));
                    String::new()
                }
            },
        };
        let mut entry = Entry {
            model: r.slug.into(),
            build: build.into(),
            kind: e.get("kind").and_then(Value::as_str).unwrap_or_default().into(),
            layout: l.version,
            min_flash: mf,
            mcu: mcu.into(),
            parts: Vec::new(),
            languages: Vec::new(),
            ui,
        };
        // (ref, its group: None for a part)
        let mut refs: Vec<(&Value, Option<&str>)> = e.get("parts").and_then(Value::as_array).map(|a| a.iter().map(|p| (p, None)).collect()).unwrap_or_default();
        for g in e.get("groups").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            if g.get("group").and_then(Value::as_str) != Some("language") || g.get("choose").and_then(Value::as_str) != Some("one") {
                problems.push(format!("{who}: group {}: not a group layout {} has (language, choose one)", g.get("group").unwrap_or(g), l.version));
                continue;
            }
            let opts = g.get("options").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            let codes: Vec<_> = opts.iter().filter_map(|o| o.get("option").and_then(Value::as_str).filter(|c| !c.is_empty())).collect();
            let unique = codes.iter().enumerate().all(|(i, c)| !codes[..i].contains(c));
            if opts.is_empty() || codes.len() != opts.len() || !unique {
                problems.push(format!("{who}: group language: its options must be named, each once"));
                continue;
            }
            refs.extend(opts.iter().map(|o| (o, Some("language"))));
        }
        let mut targets: Vec<(u64, u64, String)> = Vec::new(); // a radio's parts never overlap, nor a pack its parts
        for (rf, group) in refs {
            let name = file_name(rf);
            let label = rf.get(if group.is_some() { "option" } else { "part" }).and_then(Value::as_str).filter(|s| !s.is_empty());
            let (Some(name), Some(label)) = (name.filter(|n| byname.contains_key(*n) && n.starts_with("spi/")), label) else {
                problems.push(format!("{who}: {} {:?}: its file {:?} isn't an SPI file in the file", group.unwrap_or("part"), label.unwrap_or_default(), name.unwrap_or_default()));
                continue;
            };
            let Some(b) = good.get(name) else { continue }; // already said
            let (addr, most) = (rf.get("addr").and_then(Value::as_u64), rf.get("max").and_then(Value::as_u64).unwrap_or(0));
            let Some(addr) = addr.and_then(|a| u32::try_from(a).ok()) else {
                problems.push(format!("{who}: {name}: no valid address and size"));
                continue;
            };
            if let Some(why) = target_problem(&format!("{who}: {name}"), addr, b.len() as u64, most, l.version) {
                problems.push(why);
                continue;
            }
            let end = addr as u64 + (b.len() as u64).max(most);
            if group.is_some() && !(l.language.start <= addr && end <= l.language.end as u64) {
                problems.push(format!("{who}: {name}: a language pack outside the language region (0x{:06X}-0x{:06X})", l.language.start, l.language.end - 1));
                continue;
            }
            for (a2, e2, n2) in &targets {
                if (addr as u64) < *e2 && end > *a2 {
                    problems.push(format!("{who}: {name} and {n2} overlap"));
                }
            }
            if group.is_none() {
                targets.push((addr as u64, end, name.into()));
                entry.parts.push(PartRef { part: label.into(), file: name.into(), addr, max: most });
            } else {
                let lname = rf.get("name").and_then(Value::as_str).unwrap_or(label);
                entry.languages.push(Language { option: label.into(), name: lname.into(), file: name.into(), addr, max: most });
            }
            used.entry(name.into()).or_default().push((r.slug.into(), build.into(), addr));
        }
        out.push(entry);
    }
    for (name, f) in &byname {
        if !name.starts_with("spi/") {
            if !mcus.contains(name) {
                problems.push(format!("{name}: no radio's MCU image"));
            }
            continue;
        }
        let Some(b) = good.get(name) else { continue };
        let Some(users) = used.get(name) else {
            problems.push(format!("{name}: no radio uses it"));
            continue;
        };
        let names = f.get("names").and_then(Value::as_str);
        if names == Some("nothing") {
            let airline = users.iter().all(|u| AIRLINES.contains(&u.2)) && ferrite_core::airlines::check_table(b).is_some();
            let world = users.iter().all(|u| FTX_MAP.contains(&u.2)) && ferrite_core::ftx_map::check_file(b);
            if !airline && !world {
                problems.push(format!("{name}: names nothing, but isn't the airline table or the FTX world map (its place, header, size or CRC)"));
            }
            continue;
        }
        let Some(h) = part_header(b).filter(|h| h.format == ferrite_core::part::FORMAT && h.len as usize + PART_HEADER == b.len()) else {
            problems.push(format!("{name}: not a part (its header)"));
            continue;
        };
        if h.crc != crc32(&b[PART_HEADER..]) {
            problems.push(format!("{name}: its header's CRC doesn't match"));
        }
        match names {
            Some("build") => {
                let mut who: Vec<&str> = users.iter().map(|u| u.0.as_str()).collect();
                who.sort();
                who.dedup();
                if who.len() != 1 {
                    problems.push(format!("{name}: one radio's part (names build), used by {}", who.join(", ")));
                } else if h.build != users[0].1 {
                    problems.push(format!("{name}: its header doesn't name this build ({})", users[0].1));
                }
            }
            Some("release") => {
                if h.build != release {
                    problems.push(format!("{name}: its header doesn't name the release ({release})"));
                }
                // Today's firmware takes a part naming its own build ID only (ferrite_core::part::check_header).
                for (mdl, bid, _) in users {
                    if *bid != release {
                        let n = radio(mdl).map_or(mdl.as_str(), |r| r.name);
                        problems.push(format!("{name}: names the release {release}, which the {n}'s build {bid} doesn't take"));
                    }
                }
            }
            _ => {}
        }
    }
    let version = m.get("version").and_then(Value::as_str).unwrap_or_default().to_string();
    Some(Ffw { format: FORMAT2.into(), version, release, signed: None, models: out, files: good })
}

impl Ffw {
    /// The radios this file is for (their slugs, in the manifest's order).
    pub fn model_slugs(&self) -> Vec<&str> {
        self.models.iter().map(|e| e.model.as_str()).collect()
    }

    pub fn entry(&self, model: &str) -> Option<&Entry> {
        self.models.iter().find(|e| e.model == model)
    }

    /// UPD-37: the flavour `model`'s entry is ("" the standard one); None when the file has no entry for it.
    pub fn flavour(&self, model: &str) -> Option<&str> {
        self.entry(model).map(|e| e.ui.as_str())
    }

    /// UPD-34: the entries for the connected radio's model (format 1: the RT-950 Pro alone). Refused when the file
    /// has none for it, its SPI flash (`flash_size`, when known) is smaller than the entry needs, or a language is
    /// asked that the entry doesn't offer. Every target is checked again here (UPD-24).
    pub fn plan(&self, model: &str, language: Option<&str>, flash_size: Option<u64>) -> Result<Plan, Vec<String>> {
        let Some(r) = radio(model) else {
            return Err(vec![format!("model {model:?}: not a radio this Console knows")]);
        };
        let Some(e) = self.entry(model) else {
            let has: Vec<_> = self.models.iter().filter_map(|e| radio(&e.model)).map(|r| r.name).collect();
            return Err(vec![if self.format == FORMAT {
                format!("this file is for the RT-950 Pro only ({FORMAT}): nothing in it for the {}", r.name)
            } else {
                format!("nothing in this file for the {} (it has: {})", r.name, has.join(", "))
            }]);
        };
        if let (Some(have), Some(need)) = (flash_size, e.min_flash) {
            if have < need {
                return Err(vec![format!("the {}'s SPI flash is {} KB; this update needs {} KB", r.name, have >> 10, need >> 10)]);
            }
        }
        let mut refs: Vec<(String, u32, u64, &str)> = e.parts.iter().map(|p| (format!("spi/{}", p.part.trim_start_matches("spi/")), p.addr, p.max, p.file.as_str())).collect();
        if let Some(lang) = language {
            let Some(o) = e.languages.iter().find(|o| o.option == lang) else {
                let has: Vec<_> = e.languages.iter().map(|o| o.option.as_str()).collect();
                return Err(vec![format!(
                    "no language pack {lang:?} for the {} in this file (it has: {})",
                    r.name,
                    if has.is_empty() { "none".to_string() } else { has.join(", ") }
                )]);
            };
            refs.push((format!("spi/lang-{lang}"), o.addr, o.max, o.file.as_str()));
        }
        let mut parts = Vec::new();
        for (name, addr, max, file) in refs {
            let b = &self.files[file];
            if let Some(why) = target_problem(&name, addr, b.len() as u64, max, e.layout) {
                return Err(vec![why]);
            }
            parts.push(Part { file: name, addr, data: b.clone() });
        }
        Ok(Plan {
            model: r.slug.into(),
            build: e.build.clone(),
            layout: e.layout,
            kind: e.kind.clone(),
            mcu_file: e.mcu.clone(),
            mcu: self.files[&e.mcu].clone(),
            mcu_type: r.mcu,
            parts,
            language: language.map(str::to_string),
        })
    }

    /// The files more than one radio uses (UPD-32's point).
    pub fn shared(&self) -> Vec<String> {
        let mut users: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for e in &self.models {
            let mut mine: Vec<&str> = vec![e.mcu.as_str()];
            mine.extend(e.parts.iter().map(|p| p.file.as_str()));
            mine.extend(e.languages.iter().map(|o| o.file.as_str()));
            mine.sort();
            mine.dedup();
            for f in mine {
                users.entry(f).or_default().push(&e.model);
            }
        }
        users.into_iter().filter(|(_, u)| u.len() > 1).map(|(f, _)| f.to_string()).collect()
    }

    /// The language pack an SPI header (the radio's LANGUAGES region's first 32 bytes) is, among `model`'s options:
    /// the same body length and CRC as an option's file. None when it is none of them (or English alone).
    pub fn language_of(&self, model: &str, header: &[u8]) -> Option<String> {
        let mut h = header.to_vec();
        h.push(0); // part_header wants a body
        let got = part_header(&h)?;
        self.entry(model)?.languages.iter().find_map(|o| {
            let f = part_header(&self.files[&o.file])?;
            (f.magic == got.magic && f.len == got.len && f.crc == got.crc).then(|| o.option.clone())
        })
    }
}

/// The raw writes that put the parts on the radio (UPD-21; LINK-60 – LINK-62): each part's sectors erased, its
/// bytes that aren't erased programmed 64 at a time, the part read back by CRC; `layout` (the radio's entry's)
/// stamped last, on which the radio restarts (the RM-08 switches off: a reset drops its power hold). Every target is
/// checked again here.
pub fn write_plan(parts: &[Part], layout_version: u16) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for (k, p) in parts.iter().enumerate() {
        if let Some(e) = target_problem(&p.file, p.addr, p.data.len() as u64, p.data.len() as u64, layout_version) {
            return Err(e);
        }
        // UPD-16.2: the radio's Updating page shows "Part 2 of 4" (firmware before it answers `bad argument`)
        let pl = vec![data::PART, k as u8 + 1, parts.len() as u8];
        out.push(Step { kind: "part", msg: msg::DATA_WRITE, addr: p.addr, len: 0, payload: pl, expect: None, region: p.file.clone() });
        let end = p.addr + p.data.len() as u32;
        for s in (p.addr..end).step_by(data::SECTOR as usize) {
            let mut pl = vec![data::ERASE];
            pl.extend(s.to_le_bytes());
            out.push(Step { kind: "erase", msg: msg::DATA_WRITE, addr: s, len: data::SECTOR, payload: pl, expect: None, region: p.file.clone() });
        }
        for (i, piece) in p.data.chunks(data::PROGRAM_MAX).enumerate() {
            if piece.iter().all(|&b| b == 0xFF) {
                continue;
            }
            let a = p.addr + (i * data::PROGRAM_MAX) as u32;
            let mut pl = vec![data::PROGRAM];
            pl.extend(a.to_le_bytes());
            pl.extend_from_slice(piece);
            out.push(Step { kind: "program", msg: msg::DATA_WRITE, addr: a, len: piece.len() as u32, payload: pl, expect: None, region: p.file.clone() });
        }
        let mut pl = vec![data::CRC];
        pl.extend(p.addr.to_le_bytes());
        pl.extend((p.data.len() as u32).to_le_bytes());
        out.push(Step { kind: "crc", msg: msg::DATA_READ, addr: p.addr, len: p.data.len() as u32, payload: pl, expect: Some(crc32(&p.data)), region: p.file.clone() });
    }
    let mut pl = vec![data::STAMP];
    pl.extend(layout_version.to_le_bytes());
    out.push(Step { kind: "stamp", msg: msg::DATA_WRITE, addr: 0, len: 0, payload: pl, expect: None, region: "Layout header".into() });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // tests/fixtures/ffw/: a throwaway key's public key and three format 1 files it signed (tools/ffw.py pack,
    // minisign -S over the manifest, ffw.py add-sig): a good one, one with a part aimed at calibration, one at the
    // update area. v2.ffw (make-v2.py): a format 2 file made by Ferrite's own packer and its tests' radios, signed
    // with test_ffw's key (v2.pub).
    const GOOD: &[u8] = include_bytes!("../tests/fixtures/ffw/good.ffw");
    const CAL: &[u8] = include_bytes!("../tests/fixtures/ffw/calibration.ffw");
    const UPD: &[u8] = include_bytes!("../tests/fixtures/ffw/update-area.ffw");
    const PUB: &str = include_str!("../tests/fixtures/ffw/test.pub");
    const V2: &[u8] = include_bytes!("../tests/fixtures/ffw/v2.ffw");
    const V2PUB: &str = include_str!("../tests/fixtures/ffw/v2.pub");

    fn key() -> &'static str {
        PUB.lines().nth(1).unwrap()
    }

    fn key2() -> &'static str {
        V2PUB.lines().nth(1).unwrap()
    }

    fn entries(b: &[u8]) -> Vec<(String, Vec<u8>)> {
        unzip(b).unwrap()
    }

    fn rezip(e: &[(String, Vec<u8>)]) -> Vec<u8> {
        let v: Vec<(&str, &[u8])> = e.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
        zip(&v)
    }

    /// The v2 fixture with its manifest edited (unsigned: the developer option reads it), and maybe its entries.
    fn v2_edited(edit: impl FnOnce(&mut Value), files: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) -> Vec<u8> {
        let mut e = entries(V2);
        let mut m: Value = serde_json::from_slice(&e[0].1).unwrap();
        edit(&mut m);
        e[0].1 = serde_json::to_vec(&m).unwrap();
        e.retain(|x| x.0 != "manifest.minisig");
        files(&mut e);
        rezip(&e)
    }

    fn v2_problems(edit: impl FnOnce(&mut Value)) -> Vec<String> {
        read_with(key2(), &v2_edited(edit, |_| {}), true).unwrap_err()
    }

    /// UPD-21: a file signed with the key installs: its image and its parts, in the manifest's order.
    #[test]
    fn a_signed_file_reads() {
        let f = read_with(key(), GOOD, false).unwrap();
        assert!(f.signed.is_some());
        assert_eq!(f.format, FORMAT);
        let p = f.plan("rt950", None, None).unwrap();
        assert_eq!((p.mcu_file.as_str(), p.mcu_type, p.layout), ("firmware.btf", ".btf", 3));
        let m: Manifest = serde_json::from_slice(&entries(GOOD)[0].1).unwrap();
        assert_eq!(p.mcu.len(), m.files[0].size as usize);
        assert_eq!(p.parts.iter().map(|p| (p.file.as_str(), p.addr)).collect::<Vec<_>>(), [("spi/text-en.bin", 0x09_0000), ("spi/logo.bin", 0x24_0000)]);
        let plan = write_plan(&p.parts, p.layout).unwrap();
        assert_eq!(plan.last().unwrap().kind, "stamp");
        assert_eq!(plan.last().unwrap().payload, [data::STAMP, 3, 0]);
        let marks: Vec<_> = plan.iter().filter(|s| s.kind == "part").map(|s| s.payload.clone()).collect();
        let n = p.parts.len() as u8;
        assert_eq!(marks, (1..=n).map(|i| vec![data::PART, i, n]).collect::<Vec<_>>(), "UPD-16.2: one mark before each part");
        assert!(plan.iter().all(|s| s.kind != "program" || s.addr / 256 == (s.addr + s.len - 1) / 256), "never across a page");
        // Our zip writer and ffw.py's agree: the same entries, read back the same.
        assert!(read_with(key(), &rezip(&entries(GOOD)), false).is_ok());
    }

    /// UPD-34: a format 1 file is the RT-950 Pro's alone: an RM-08 gets nothing from it.
    #[test]
    fn format_1_is_the_rt950s_alone() {
        let f = read_with(key(), GOOD, false).unwrap();
        assert_eq!(f.model_slugs(), ["rt950"]);
        let p = f.plan("rm08", None, None).unwrap_err();
        assert!(p[0].contains("RT-950 Pro only") && p[0].contains("RM-08"), "{p:?}");
        assert!(f.plan("rt950", Some("de"), None).unwrap_err()[0].contains("no language pack \"de\""));
        assert!(f.plan("rt950", None, Some(1 << 20)).is_ok(), "format 1 names no min_flash");
        assert!(f.plan("x", None, None).is_err());
    }

    /// UPD-21: unsigned, only with the developer option; another key's signature never.
    #[test]
    fn unsigned_needs_the_developer_option() {
        let e: Vec<_> = entries(GOOD).into_iter().filter(|e| e.0 != "manifest.minisig").collect();
        let b = rezip(&e);
        let p = read_with(key(), &b, false).unwrap_err();
        assert!(p[0].contains("unsigned"), "{p:?}");
        let f = read_with(key(), &b, true).unwrap();
        assert!(f.signed.is_none());
        let p = read(GOOD, true).unwrap_err();
        assert!(p.iter().any(|x| x.contains("another key")), "Ferrite's key refuses a test key's signature: {p:?}");
        let p = read(V2, true).unwrap_err();
        assert!(p.iter().any(|x| x.contains("another key")), "{p:?}");
    }

    /// UPD-21: a changed byte anywhere: the hash (or the signature over the manifest) refuses it.
    #[test]
    fn a_changed_byte_is_refused() {
        let mut e = entries(GOOD);
        let i = e.iter().position(|x| x.0 == "firmware.btf").unwrap();
        e[i].1[300] ^= 1;
        let p = read_with(key(), &rezip(&e), false).unwrap_err();
        assert!(p.iter().any(|x| x.contains("SHA-256")), "{p:?}");
        let mut e = entries(GOOD);
        e[0].1 = String::from_utf8(e[0].1.clone()).unwrap().replace("\"0.9.0\"", "\"0.9.1\"").into_bytes();
        let p = read_with(key(), &rezip(&e), false).unwrap_err();
        assert!(p.iter().any(|x| x.contains("signature")), "{p:?}");
        let mut z = GOOD.to_vec();
        let at = z.len() / 2;
        z[at] ^= 0x10;
        assert!(read_with(key(), &z, false).is_err(), "a damaged zip");
        // format 2: a changed image byte, and a changed manifest under the signature
        let mut e = entries(V2);
        let i = e.iter().position(|x| x.0 == "firmware/rm08.binX").unwrap();
        e[i].1[0x900] ^= 1;
        let p = read_with(key2(), &rezip(&e), false).unwrap_err();
        assert!(p.iter().any(|x| x.contains("firmware/rm08.binX") && x.contains("SHA-256")), "{p:?}");
        let mut e = entries(V2);
        e[0].1 = String::from_utf8(e[0].1.clone()).unwrap().replace("\"0.9.0\"", "\"0.9.1\"").into_bytes();
        assert!(read_with(key2(), &rezip(&e), false).unwrap_err().iter().any(|x| x.contains("signature")));
    }

    /// UPD-24: parts aimed at calibration or the update area are refused even when signed; the writer refuses them
    /// too whatever it is handed.
    #[test]
    fn protected_targets_are_refused_even_signed() {
        let p = read_with(key(), CAL, false).unwrap_err();
        assert!(p.iter().any(|x| x.contains("calibration")), "{p:?}");
        let p = read_with(key(), UPD, false).unwrap_err();
        assert!(p.iter().any(|x| x.contains("update area")), "{p:?}");
        for (a, max) in [(0x00_F000, 4096), (0x30_0000, 4096), (0x2F_F000, 8192), (0, 4096), (0xE000, 4096), (0x01_0000, 4096), (0x09_0800, 4096)] {
            assert!(target_problem("x", a, 100, max, 3).is_some(), "0x{a:06X}");
            assert!(write_plan(&[Part { file: "x".into(), addr: a, data: vec![0; 100] }], 3).is_err(), "0x{a:06X}");
        }
        assert_eq!(target_problem("x", 0x09_0000, 100, 0x1_0000, 3), None);
        // A manifest's max of u64::MAX (found by fuzz::backups::ffw_files): refused, never an overflow (it wrapped
        // to an end below the start in a release build, inside every region).
        assert!(target_problem("x", 0x09_0000, 100, u64::MAX, 3).is_some());
        assert_eq!(target_problem("x", 0x24_8000, 3000, 0x8000, 3), None);
        assert_eq!(target_problem("airlines.bin", 0x0C_0000, 21_000, 0x8000, 3), None, "ACARS-6: the airline table");
        assert!(target_problem("airlines.bin", 0x0C_0000, 100, 0x9000, 3).is_some(), "past the airline table");
        assert_eq!(target_problem("ftx-map.bin", 0x0D_6000, 100, 0xA000, 3), None, "the FTX world map");
        assert!(target_problem("ftx-map.bin", 0x0D_6000, 100, 0xA001, 3).is_some(), "past the FTX world map");
        assert!(target_problem("x", 0x0C_8000, 100, 0x1000, 3).is_some(), "the FTX QSO log is not an update part");
    }

    /// UPD-24, UPD-36: the stock bootloader's fonts (0x0E0000-0x15CFFF, both radios) are refused like calibration,
    /// on every layout and whatever the regions; a layout this Console doesn't know refuses everything.
    #[test]
    fn the_boot_fonts_and_unknown_layouts_are_refused() {
        // 0x0DF000 is inside the FTX world map; 0x2000 bytes from there run into the bootloader fonts.
        for (a, n, max) in [(0x0E_0000, 100, 0x1000), (0x15_C000, 100, 0x1000), (0x0D_F000, 0x2000, 0x2000), (0x15_C000, 0x1000, 0x1000)] {
            let p = target_problem("x", a, n, max, 3).unwrap();
            assert!(p.contains("the bootloader's fonts"), "0x{a:06X}: {p}");
            assert!(write_plan(&[Part { file: "x".into(), addr: a, data: vec![0; n as usize] }], 3).is_err());
        }
        assert!(target_problem("x", 0x15_D000, 100, 0x1000, 3).unwrap().contains("outside the layout 3 regions"), "SSTV: past the fonts, not a part region");
        assert!(target_problem("x", 0x09_0000, 100, 0x1000, 4).unwrap().contains("layout 4"));
        assert!(write_plan(&[Part { file: "x".into(), addr: 0x09_0000, data: vec![0; 100] }], 9).is_err());
        let p = v2_problems(|m| m["models"][1]["parts"][1]["addr"] = 0x0E_0000.into());
        assert!(p.iter().any(|x| x.contains("RM-08") && x.contains("the bootloader's fonts")), "{p:?}");
        let p = v2_problems(|m| m["models"][0]["layout"] = 7.into());
        assert!(p.iter().any(|x| x.contains("RT-950 Pro: layout 7")), "{p:?}");
    }

    /// ACARS-6, decision 495: `airlines.bin` is checked by its own header (no build's); anything else there is
    /// refused, and the other parts still need this build's header.
    #[test]
    fn the_airline_table_has_its_own_header() {
        let table = crate::airlines::pack(crate::airlines::FIXTURE_CSV).unwrap();
        let with = |d: &[u8]| {
            let mut e = entries(GOOD);
            let m: serde_json::Value = serde_json::from_slice(&e[0].1).unwrap();
            let mut m = m;
            m["files"].as_array_mut().unwrap().push(serde_json::json!({"file": "spi/airlines.bin", "target": "spi", "addr": 0x0C_0000, "max": 0x8000,
                "size": d.len(), "sha256": hex(&sha256(d))}));
            e[0].1 = serde_json::to_vec(&m).unwrap();
            e.retain(|x| x.0 != "manifest.minisig");
            e.push(("spi/airlines.bin".into(), d.to_vec()));
            rezip(&e)
        };
        let f = read_with(key(), &with(&table), true).unwrap();
        let p = f.plan("rt950", None, None).unwrap();
        assert!(p.parts.iter().any(|p| p.file == "spi/airlines.bin" && p.addr == 0x0C_0000 && p.data == table));
        let mut bad = table.clone();
        bad[20] ^= 1;
        let p = read_with(key(), &with(&bad), true).unwrap_err();
        assert!(p.iter().any(|x| x.contains("not an airline table")), "{p:?}");
        let p = read_with(key(), &with(&table[..table.len() - 1]), true).unwrap_err();
        assert!(p.iter().any(|x| x.contains("not an airline table")), "{p:?}");
    }

    /// UPD-32: Ferrite's packer's own format 2 file reads, signed: both radios, each with its image and parts at its
    /// own addresses, the shared ones stored once, the language packs offered.
    #[test]
    fn format_2_reads() {
        let f = read_with(key2(), V2, false).unwrap();
        assert!(f.signed.is_some());
        assert_eq!((f.format.as_str(), f.version.as_str(), f.release.as_str()), (FORMAT2, "0.9.0", "abc1234"));
        assert_eq!(f.model_slugs(), ["rt950", "rm08"]);
        assert_eq!(f.shared(), ["spi/airlines.bin", "spi/lang-de.bin", "spi/lang-fr.bin", "spi/logo.bin"]);
        let rt = f.plan("rt950", None, Some(4 << 20)).unwrap();
        assert_eq!((rt.mcu_file.as_str(), rt.mcu_type, rt.kind.as_str()), ("firmware/rt950.btf", ".btf", "tx"));
        assert!(crate::firmware::unpack(&rt.mcu).is_ok());
        let rm = f.plan("rm08", None, Some(4 << 20)).unwrap();
        assert_eq!((rm.mcu_file.as_str(), rm.mcu_type, rm.kind.as_str()), ("firmware/rm08.binX", ".binX", "rx"));
        assert!(crate::binx::problems(&rm.mcu).is_empty());
        let names = |p: &Plan| p.parts.iter().map(|x| (x.file.clone(), x.addr)).collect::<Vec<_>>();
        let want = |_: &str| vec![("spi/text-en.bin".to_string(), 0x09_0000), ("spi/logo.bin".into(), 0x24_0000), ("spi/airlines.bin".into(), 0x0C_0000)];
        assert_eq!(names(&rt), want("rt950"));
        assert_eq!(names(&rm), want("rm08"));
        assert_ne!(rt.parts[0].data, rm.parts[0].data, "each radio's own text pack");
        assert_eq!(rt.parts[1].data, rm.parts[1].data, "the shared logo");
        // The RM-08's plan: its layout stamped, every part read back, nothing outside its regions.
        let steps = write_plan(&rm.parts, rm.layout).unwrap();
        assert_eq!(steps.last().unwrap().payload, [data::STAMP, 3, 0]);
        assert_eq!(steps.iter().filter(|s| s.kind == "crc").count(), 3);
    }

    /// UPD-37: an entry's `ui` names its flavour ("" without one, as every file before flavours); a `ui` that isn't a
    /// lower-case slug refuses the file, as any other bad field does. A model still appears once in a file.
    #[test]
    fn an_entry_names_its_flavour() {
        let f = read_with(key2(), V2, false).unwrap();
        assert_eq!((f.flavour("rt950"), f.flavour("rm08"), f.flavour("uv5r")), (Some(""), Some(""), None));
        assert_eq!(read_with(key(), GOOD, false).unwrap().flavour("rt950"), Some(""), "format 1: the standard flavour");
        let xl = v2_edited(
            |m| {
                m["models"][0]["ui"] = "xl".into();
            },
            |_| {},
        );
        let f = read_with(key2(), &xl, true).unwrap();
        assert_eq!((f.flavour("rt950"), f.entry("rm08").unwrap().ui.as_str()), (Some("xl"), ""));
        for bad in [Value::from("XL"), "".into(), "x-l".into(), "1x".into(), "abcdefghijklmnopq".into(), 3.into(), Value::Null] {
            let p = v2_problems(|m| m["models"][0]["ui"] = bad.clone());
            assert!(p.iter().any(|x| x.contains("RT-950 Pro: flavour (ui)") && x.contains("UPD-37")), "{bad}: {p:?}");
        }
        assert!(is_flavour_slug("xl") && is_flavour_slug("abcdefghijklmnop") && is_flavour_slug("x2"));
        assert!(!is_flavour_slug("") && !is_flavour_slug("abcdefghijklmnopq") && !is_flavour_slug("Xl") && !is_flavour_slug("2x"));
    }

    /// UPD-34: the connected radio's entry alone: a radio the file has no entry for, a chip smaller than the entry
    /// needs, a language it doesn't offer: refused; the layout stamped is the entry's.
    #[test]
    fn the_plan_takes_the_radios_entry() {
        let only_rt = v2_edited(
            |m| {
                m["models"].as_array_mut().unwrap().remove(1);
                let files = m["files"].as_array_mut().unwrap();
                files.retain(|f| f["file"] != "firmware/rm08.binX" && f["file"] != "spi/rm08/text-en.bin");
            },
            |e| e.retain(|x| x.0 != "firmware/rm08.binX" && x.0 != "spi/rm08/text-en.bin"),
        );
        let f = read_with(key2(), &only_rt, true).unwrap();
        let p = f.plan("rm08", None, None).unwrap_err();
        assert_eq!(p, ["nothing in this file for the RM-08 (it has: RT-950 Pro)"]);
        let f = read_with(key2(), V2, false).unwrap();
        let p = f.plan("rm08", None, Some(2 << 20)).unwrap_err();
        assert_eq!(p, ["the RM-08's SPI flash is 2048 KB; this update needs 4096 KB"]);
        assert!(f.plan("rm08", None, Some(8 << 20)).is_ok());
        assert!(f.plan("rm08", None, None).is_ok(), "the chip's size unknown: not refused for it");
        // A layout per radio: an entry's layout is what its plan stamps (layout 3 is the one known today, so a
        // second layout shows as refused: UPD-36).
        let p = v2_problems(|m| m["models"][1]["layout"] = 4.into());
        assert!(p.iter().any(|x| x == "RM-08: layout 4, which this Console doesn't know"), "{p:?}");
        let p = v2_problems(|m| m["models"][1]["min_flash"] = (1 << 20).into());
        assert!(p.iter().any(|x| x.contains("RM-08: min_flash 1048576, less than layout 3 needs")), "{p:?}");
        // Per-radio addresses: the RM-08's logo elsewhere in its screens region (the packer stores it once).
        let moved = v2_edited(|m| m["models"][1]["parts"][1]["addr"] = 0x25_0000.into(), |_| {});
        let f = read_with(key2(), &moved, true).unwrap();
        assert_eq!(f.plan("rm08", None, None).unwrap().parts[1].addr, 0x25_0000);
        assert_eq!(f.plan("rt950", None, None).unwrap().parts[1].addr, 0x24_0000);
    }

    /// UPD-35: the language group, choose one: only the chosen pack is written (last), into the language region;
    /// none chosen, none written; one the entry hasn't, refused. A radio's pack is recognised from its header.
    #[test]
    fn a_language_is_chosen() {
        let f = read_with(key2(), V2, false).unwrap();
        let e = f.entry("rm08").unwrap();
        assert_eq!(e.languages.iter().map(|o| (o.option.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("de", "Deutsch"), ("fr", "Francais")]);
        let p = f.plan("rm08", Some("fr"), None).unwrap();
        assert_eq!(p.parts.len(), 4);
        let last = p.parts.last().unwrap();
        assert_eq!((last.file.as_str(), last.addr), ("spi/lang-fr", 0x21_0000));
        assert_eq!(&last.data[32..], b"Francais");
        assert!(!p.parts.iter().any(|x| x.file == "spi/lang-de"), "one pack only");
        assert_eq!(f.plan("rm08", None, None).unwrap().parts.len(), 3, "English alone: no pack");
        let p = f.plan("rm08", Some("xx"), None).unwrap_err();
        assert_eq!(p, ["no language pack \"xx\" for the RM-08 in this file (it has: de, fr)"]);
        let steps = write_plan(&f.plan("rm08", Some("de"), None).unwrap().parts, 3).unwrap();
        assert_eq!(steps.iter().filter(|s| s.kind == "part").count(), 4);
        // What the radio holds: its language region's header
        let de = &f.files["spi/lang-de.bin"];
        assert_eq!(f.language_of("rm08", &de[..32]).as_deref(), Some("de"));
        assert_eq!(f.language_of("rm08", &[0xFF; 32]), None, "erased: English alone");
        assert_eq!(f.language_of("rm08", &f.files["spi/logo.bin"][..32]), None);
        // A pack outside the language region, a group the layout hasn't, options named twice: refused
        let p = v2_problems(|m| m["models"][1]["groups"][0]["options"][0]["addr"] = 0x24_8000.into());
        assert!(p.iter().any(|x| x.contains("RM-08") && x.contains("outside the language region")), "{p:?}");
        let p = v2_problems(|m| m["models"][1]["groups"][0]["group"] = "voice".into());
        assert!(p.iter().any(|x| x.contains("RM-08: group \"voice\"")), "{p:?}");
        let p = v2_problems(|m| m["models"][0]["groups"][0]["options"][1]["option"] = "de".into());
        assert!(p.iter().any(|x| x.contains("RT-950 Pro: group language: its options must be named, each once")), "{p:?}");
    }

    /// UPD-33, UPD-34, UPD-36: the whole file is checked whatever radio is connected: one radio's bad entry, a file
    /// stored twice, a part naming the wrong build, overlapping parts, an image of the wrong radio: refused.
    #[test]
    fn format_2_refusals() {
        // the RM-08's image where the RT-950 Pro's goes: its type and tag
        let p = v2_problems(|m| m["models"][0]["mcu"] = "firmware/rm08.binX".into());
        assert!(p.iter().any(|x| x.contains("another radio's MCU image") || x.contains("not a RT-950 Pro image")), "{p:?}");
        // a model twice, an unknown one
        let p = v2_problems(|m| m["models"][1]["model"] = "rt950".into());
        assert!(p.iter().any(|x| x.contains("not a radio this Console knows") && x.contains("or twice")), "{p:?}");
        let p = v2_problems(|m| m["models"][1]["model"] = "uv5r".into());
        assert!(p.iter().any(|x| x.contains("\"uv5r\"")), "{p:?}");
        // a build no image carries
        let p = v2_problems(|m| m["models"][1]["build"] = "zzz9999".into());
        assert!(p.iter().any(|x| x.contains("firmware/rm08.binX: the image doesn't carry build \"zzz9999\"")), "{p:?}");
        // overlapping parts
        let p = v2_problems(|m| m["models"][1]["parts"][0]["addr"] = 0x24_0000.into());
        assert!(p.iter().any(|x| x.contains("overlap")) || p.iter().any(|x| x.contains("outside")), "{p:?}");
        // names: a shared part naming build, and nothing for a part that isn't the airline table
        let p = v2_problems(|m| {
            for f in m["files"].as_array_mut().unwrap() {
                if f["file"] == "spi/logo.bin" {
                    f["names"] = "build".into();
                }
            }
        });
        assert!(p.iter().any(|x| x.contains("spi/logo.bin: one radio's part (names build), used by rm08, rt950")), "{p:?}");
        let p = v2_problems(|m| {
            for f in m["files"].as_array_mut().unwrap() {
                if f["file"] == "spi/logo.bin" {
                    f["names"] = "nothing".into();
                }
            }
        });
        assert!(p.iter().any(|x| x.contains("spi/logo.bin: names nothing")), "{p:?}");
        // a file listed twice; a file the manifest doesn't list; a file no radio uses
        let p = v2_problems(|m| {
            let f = m["files"][3].clone();
            m["files"].as_array_mut().unwrap().push(f);
        });
        assert!(p.iter().any(|x| x.contains("each once")), "{p:?}");
        let p = read_with(key2(), &v2_edited(|_| {}, |e| e.push(("spi/extra.bin".into(), vec![1, 2, 3]))), true).unwrap_err();
        assert!(p.iter().any(|x| x.contains("files the manifest doesn't list: spi/extra.bin")), "{p:?}");
        let p = v2_problems(|m| {
            m["models"][0]["parts"].as_array_mut().unwrap().remove(0);
        });
        assert!(p.iter().any(|x| x == "spi/rt950/text-en.bin: no radio uses it"), "{p:?}");
        // no radios
        let p = v2_problems(|m| m["models"] = serde_json::json!([]));
        assert!(p.iter().any(|x| x == "no radios or no files in the manifest"), "{p:?}");
        // a release that isn't a build ID
        let p = v2_problems(|m| m["release"] = "".into());
        assert!(p.iter().any(|x| x.contains("not a build ID")), "{p:?}");
        // an unknown format
        let p = v2_problems(|m| m["format"] = "ferrite-update-3".into());
        assert_eq!(p, [format!("format \"ferrite-update-3\": this Console reads {FORMAT} and {FORMAT2}")]);
    }

    /// The RM-08's image checks (binx.py `check_image`): whole packets inside 944 KB, its tags, its vectors, and no
    /// staged-update magic at 0x08080000.
    #[test]
    fn the_rm08_image_is_checked() {
        let r = radio("rm08").unwrap();
        let f = read_with(key2(), V2, false).unwrap();
        let good = &f.files["firmware/rm08.binX"];
        assert_eq!(mcu_problem(r, "firmware/rm08.binX", good, "abc1234"), None);
        assert!(mcu_problem(r, "firmware/rm08.btf", good, "abc1234").unwrap().contains("not a RM-08 image"));
        assert!(mcu_problem(r, "firmware/rm08.binX", &good[..good.len() - 1], "abc1234").unwrap().contains("56-byte packets"));
        let rt = radio("rt950").unwrap();
        assert!(mcu_problem(rt, "firmware/rt950.btf", &f.files["firmware/rt950.btf"], "abc1234").is_none());
        assert!(mcu_problem(rt, "firmware/rt950.btf", good, "abc1234").is_some(), "an RM-08 image as the RT-950 Pro's");
        let mut img = crate::binx::crypt(good);
        let at = (crate::binx::STAGED_AT - crate::binx::APP_BASE) as usize;
        img.resize(at + 0x100, 0xA5);
        img[at..at + 2].copy_from_slice(&crate::binx::STAGED_MAGIC);
        let packed = crate::binx::crypt(&crate::binx::pad(&img));
        assert!(mcu_problem(r, "firmware/rm08.binX", &packed, "abc1234").unwrap().contains("staged-update magic"));
    }

    /// A real update file, when ferrite's target/ has one (`tools/mkbtf.sh tx`): it reads (unsigned, as a local
    /// build is), the RT-950 Pro's plan takes every SPI part its entry names, and its parts are the kinds ferrite
    /// builds (0.9.13: the VT100 page gone, spi/names.bin new in the fonts region).
    #[test]
    fn a_real_ffw_build_reads_when_present() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ferrite/target/ferrite-tx.ffw");
        let Ok(b) = std::fs::read(path) else { return };
        let f = read(&b, true).unwrap_or_else(|p| panic!("{path}: {p:?}"));
        let p = f.plan("rt950", None, None).unwrap_or_else(|e| panic!("{path}: {e:?}"));
        assert!(!p.mcu.is_empty());
        assert!(!p.parts.is_empty());
        assert!(p.parts.iter().all(|x| !x.file.contains("term-vt")), "{:?}", p.parts.iter().map(|x| &x.file).collect::<Vec<_>>());
    }
}
