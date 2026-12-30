//! Satellites for satellite mode (manual chapter 28a; SAT-2, SAT-3, SAT-13, SAT-15, SAT-18, SAT-21, SAT-26;
//! LINK-63 – LINK-65):
//! data.ferritefw.dev's `satellites/sats.json` (format `satellites-1`, the data repo's README) into the radio's
//! records, what the radio holds back into rows, the info record, the clock, and whether a connect should refresh
//! the radio's satellites by itself.
//!
//! - [`parse`]: the file into the satellites an FM handheld can work, each with its record (`ferrite_core::sat::wire`).
//!   A transmitter is kept when it is FM or APRS and every frequency it names is inside 144-148 or 430-440 MHz
//!   (SAT-13: the radio refuses any other); a satellite with none isn't offered. Up to five transmitters each.
//! - [`held`]: a record the radio gave back (`READ_MANY` of `what::SAT`) as a row.
//! - [`refresh`]: SAT-21's rewrite: the radio's own satellites again, by NORAD number and in its order, with the
//!   file's elements and transponders (one no longer in the file is written back as it was).
//! - [`sync_due`]: SAT-21's rule.
//! - [`custom`]: SAT-26: a satellite added in Console from a pasted TLE ([`tle`]: both checksums) and typed
//!   transmitters (SAT-13's bands).

use ferrite_core::sat::wire::{self, Info, REC_LEN};
use ferrite_core::sat::{Elements, Kind, Sat, Status, Transponder, F32, TPS, Y2000};
use serde::{Deserialize, Serialize};

/// The format this Console reads.
pub const FORMAT: &str = "satellites-1";
/// The most satellites a radio keeps (SAT-2).
pub const MAX: usize = ferrite_core::link::SATS_MAX as usize;
/// SAT-21: at most one rewrite a day.
pub const SYNC_GAP_S: u32 = 86_400;
/// The ISS's catalogue number (its elements age faster: SAT-9).
pub const ISS: u32 = 25_544;
/// The data file's second ISS record, its SSTV downlinks (SAT-14.1): 2,000,000,000 plus the NORAD number, as the
/// file gives such a record an id of its own (Alex, Dec 20, 2026: a second ISS record for SSTV, ferrite#623). Its
/// elements are the ISS's and age as fast (SAT-9).
pub const ISS_SSTV: u32 = 2_000_025_544;

/// SAT-14.1: a receive-only FM transmitter whose description starts with "SSTV" ("SSTV Robot36, occasional", "SSTV
/// downlink, during ARISS SSTV events": how the data file writes every SSTV downlink) carries SSTV.
fn sstv(t: &Transponder, desc: &str) -> bool {
    t.kind == Kind::Beacon && desc.trim_start().get(..4).is_some_and(|p| p.eq_ignore_ascii_case("SSTV"))
}

/// SAT-14.1: the record's SSTV bits (transponder k at [`Sat::SSTV0`] << k) from the transponders and descriptions.
fn sstv_flags(tps: &[Transponder], descs: &[String]) -> u8 {
    tps.iter().zip(descs).enumerate().filter(|(_, (t, d))| sstv(t, d)).fold(0, |f, (k, _)| f | Sat::SSTV0 << k)
}

/// The SSTV bits of a record's flags byte (SAT-14.1), the rest being the starting choices a refresh keeps.
const SSTV_BITS: u8 = ((1u8 << TPS) - 1) * Sat::SSTV0;

/// `sats.json` as published.
#[derive(Clone, Debug, Deserialize)]
pub struct File {
    pub format: String,
    pub built: String,
    #[serde(default)]
    pub licence: String,
    #[serde(default)]
    pub attribution: String,
    #[serde(default)]
    pub satellites: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub status: String,
    pub elements: Omm,
    #[serde(default)]
    pub transmitters: Vec<Tx>,
}

/// CelesTrak's OMM numbers, as the file gives them.
#[derive(Clone, Debug, Deserialize)]
pub struct Omm {
    pub epoch: String,
    pub n: f64,
    pub e: f64,
    pub i: f64,
    pub raan: f64,
    pub w: f64,
    pub m: f64,
    pub bstar: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Tx {
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub up: Option<Vec<u64>>,
    #[serde(default)]
    pub down: Option<Vec<u64>>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub arm_tone: Option<String>,
}

/// A transponder as Console's list shows it: Hz, tones as text ("" none).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TpRow {
    pub desc: String,
    pub kind: &'static str,
    pub up: u64,
    pub down: u64,
    pub tone: String,
    pub arm: String,
}

/// A satellite as Console's lists show it (the file's or the radio's), with its record for the radio.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub id: u32,
    /// The file's full name (the radio's 16-character name for one the radio holds).
    pub name: String,
    /// The name on the radio.
    pub short: String,
    pub status: &'static str,
    /// The elements' epoch, UTC seconds since 1970.
    pub epoch: u32,
    pub tps: Vec<TpRow>,
    /// Transmitters in the file the radio can't use (outside 2 m and 70 cm, not FM, past five).
    pub dropped: usize,
    pub record: Vec<u8>,
}

/// The file read: when it was built (UTC seconds of its `built` date), its credits, and the workable satellites.
#[derive(Clone, Debug, Serialize)]
pub struct Parsed {
    pub built: u32,
    pub built_text: String,
    pub licence: String,
    pub attribution: String,
    pub sats: Vec<Row>,
    /// Satellites in the file with nothing the radio can use.
    pub skipped: Vec<String>,
}

/// Days from 1970-01-01 to a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-10-31T19:53:55.491936" (or a bare "2026-11-01", or with a trailing Z) as UTC seconds since 1970 and the
/// milliseconds (cut, not rounded, as the radio reads an OMM line: `ferrite_core::sat::tle::parse_csv`).
pub fn parse_iso(s: &str) -> Option<(i64, u16)> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = s.split_once(['T', ' ']).unwrap_or((s, "00:00:00"));
    let mut d = date.split('-');
    let (y, mo, da): (i64, u32, u32) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    // a year in reach of the arithmetic below (a damaged file may say anything)
    if !(1..=12).contains(&mo) || !(1..=31).contains(&da) || !(-1_000_000..=1_000_000).contains(&y) {
        return None;
    }
    let mut t = time.split(':');
    let h: i64 = t.next()?.parse().ok()?;
    let mi: i64 = t.next().unwrap_or("0").parse().ok()?;
    let sec = t.next().unwrap_or("0");
    let (whole, frac) = sec.split_once('.').unwrap_or((sec, ""));
    let whole: i64 = whole.parse().ok()?;
    let ms = format!("{:0<3}", &frac[..frac.len().min(3)]);
    let ms: u16 = if frac.is_empty() { 0 } else { ms.parse().ok()? };
    let secs = (days_from_civil(y, mo, da) * 86_400).checked_add(h.checked_mul(3_600)?)?;
    Some((secs.checked_add(mi.checked_mul(60)?)?.checked_add(whole)?, ms))
}

/// A value times `scale` to the nearest integer, half away from zero.
fn scaled(v: f64, scale: f64) -> Option<u32> {
    let r = (v * scale).round();
    (0.0..=u32::MAX as f64).contains(&r).then_some(r as u32)
}

/// SAT-3: the OMM numbers as the record's integers (angles 1e-7 degree, eccentricity 1e-7, mean motion 1e-8 rev a
/// day, B* as f32), the epoch as seconds since 2000 and its milliseconds.
pub fn elements(o: &Omm) -> Option<Elements> {
    let (unix, ms) = parse_iso(&o.epoch)?;
    let epoch = u32::try_from(unix - Y2000 as i64).ok()?;
    let el = Elements {
        epoch,
        epoch_ms: ms,
        incl: scaled(o.i, 1e7)?,
        raan: scaled(o.raan, 1e7)?,
        argp: scaled(o.w, 1e7)?,
        ma: scaled(o.m, 1e7)?,
        ecc: scaled(o.e, 1e7)?,
        n: scaled(o.n, 1e8)?,
        bstar: F32::new(o.bstar as f32),
    };
    (el.n != 0 && el.ecc < 10_000_000 && el.incl <= 1_800_000_000).then_some(el)
}

/// A tone in Hz as text ("67.0") as 0.1 Hz; None for one the radio can't send.
fn tone(t: &Option<String>) -> Option<u16> {
    match t.as_deref().map(str::trim) {
        None | Some("") => Some(0),
        Some(s) => {
            let v: f64 = s.parse().ok()?;
            let v = (v * 10.0).round();
            (600.0..=2_541.0).contains(&v).then_some(v as u16)
        }
    }
}

/// Hz as the record's 10 Hz.
fn f10(hz: u64) -> u32 {
    (hz.saturating_add(5) / 10).min(u32::MAX as u64) as u32
}

/// A transmitter the radio can work (SAT-13), as its transponder; None for one it can't.
fn transponder(t: &Tx) -> Option<Transponder> {
    let first = |v: &Option<Vec<u64>>| v.as_ref().and_then(|v| v.first().copied()).filter(|&f| f > 0);
    let down = first(&t.down)?;
    let up = first(&t.up);
    let kind = match (t.mode.as_str(), up) {
        ("APRS", _) => Kind::Aprs,
        ("FM", Some(_)) => Kind::Voice,
        ("FM", None) => Kind::Beacon,
        _ => return None,
    };
    let tp =
        Transponder { up: up.map_or(0, f10), down: f10(down), tone: tone(&t.tone)?, arm: tone(&t.arm_tone)?, kind };
    // every frequency the transmitter names (a range's both ends) inside the bands: the data file's list stays on
    // 2 m and 70 cm, receive only too (SAT-28's wider range is for the owner's own satellites)
    let ok = |v: &Option<Vec<u64>>| v.iter().flatten().all(|&f| in_sat_band(f));
    (ok(&t.up) && ok(&t.down)).then_some(tp)
}

fn status(s: &str) -> Status {
    match s {
        "active" => Status::Active,
        "inactive" => Status::Inactive,
        _ => Status::Unknown,
    }
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Active => "active",
        Status::Inactive => "inactive",
        Status::Unknown => "unknown",
    }
}

/// The name on the radio: `short` when it fits 16 printable characters, else the name, cut to 16.
fn radio_name(e: &Entry) -> [u8; 16] {
    let pick = e.short.as_deref().filter(|s| !s.trim().is_empty() && s.len() <= 16).unwrap_or(&e.name);
    let mut name = [0u8; 16];
    let mut n = 0;
    for c in pick.trim().chars() {
        if n == 16 {
            break;
        }
        name[n] = if (' '..='~').contains(&c) { c as u8 } else { b'?' };
        n += 1;
    }
    if n == 0 {
        name[..3].copy_from_slice(b"SAT");
    }
    name
}

fn tp_row(t: &Transponder, desc: String) -> TpRow {
    let tenth = |v: u16| if v == 0 { String::new() } else { format!("{}.{}", v / 10, v % 10) };
    TpRow {
        desc,
        kind: t.kind.name(),
        up: t.up as u64 * 10,
        down: t.down as u64 * 10,
        tone: tenth(t.tone),
        arm: tenth(t.arm),
    }
}

/// One file entry as the radio's satellite (Doppler both sides, full duplex, SAT-8, SAT-11; the SSTV bits of its
/// SSTV downlinks, SAT-14.1), with the transmitters it couldn't use counted; None when nothing is workable or the
/// elements don't read.
pub fn sat_of(e: &Entry) -> Option<(Sat, Vec<String>, usize)> {
    let el = elements(&e.elements)?;
    let mut tps = [Transponder::default(); TPS];
    let mut descs = Vec::new();
    let mut ntp = 0;
    for t in &e.transmitters {
        if ntp == TPS {
            break;
        }
        if let Some(tp) = transponder(t) {
            tps[ntp] = tp;
            descs.push(t.desc.clone());
            ntp += 1;
        }
    }
    if ntp == 0 {
        return None;
    }
    let flags = sstv_flags(&tps[..ntp], &descs);
    let sat = Sat { id: e.id, name: radio_name(e), status: status(&e.status), el, tps, ntp: ntp as u8, flags };
    Some((sat, descs, e.transmitters.len() - ntp))
}

fn row(s: &Sat, name: String, descs: &[String], dropped: usize) -> Row {
    Row {
        id: s.id,
        name,
        short: String::from_utf8_lossy(s.name()).into_owned(),
        status: status_name(s.status),
        epoch: s.el.epoch_unix(),
        tps: s.tps[..s.ntp as usize]
            .iter()
            .enumerate()
            .map(|(k, t)| tp_row(t, descs.get(k).cloned().unwrap_or_default()))
            .collect(),
        dropped,
        record: wire::encode(s).to_vec(),
    }
}

/// `sats.json` into the satellites the radio can work, in the file's order (by NORAD number).
pub fn parse(json: &str) -> Result<Parsed, String> {
    let f: File = serde_json::from_str(json).map_err(|e| format!("The satellite file didn't read: {e}"))?;
    if f.format != FORMAT {
        return Err(format!(
            "The satellite file is format {}, newer than this Console reads; update Console",
            f.format
        ));
    }
    let built =
        parse_iso(&f.built).and_then(|(t, _)| u32::try_from(t).ok()).ok_or("The satellite file has no build date")?;
    let mut sats = Vec::new();
    let mut skipped = Vec::new();
    for e in &f.satellites {
        match sat_of(e) {
            Some((s, descs, dropped)) => {
                debug_assert!(wire::decode(&wire::encode(&s)).is_ok());
                sats.push(row(&s, e.name.clone(), &descs, dropped));
            }
            None => skipped.push(e.name.clone()),
        }
    }
    Ok(Parsed { built, built_text: f.built, licence: f.licence, attribution: f.attribution, sats, skipped })
}

/// R2: a satellite the APRS binding can use: at least one 2 m simplex APRS transponder (`kind` APRS, `up == down`,
/// 144-148 MHz). TpRow's frequencies are Hz; any other band, cross-band or receive-only APRS is not qualified.
pub fn aprs_ok(r: &Row) -> bool {
    r.tps.iter().any(|t| t.kind == "APRS" && t.up == t.down && (144_000_000..=148_000_000).contains(&t.down))
}

/// A record the radio gave back, as a row (its name the radio's); None for one that doesn't read.
pub fn held(rec: &[u8]) -> Option<Row> {
    let s = wire::decode(rec).ok()?;
    let name = String::from_utf8_lossy(s.name()).into_owned();
    Some(row(&s, name, &[], 0))
}

/// SAT-21's rewrite: the satellites the radio holds (its records, in its order), each again from the file by NORAD
/// number with fresh elements and transponders, its starting flags kept (the SSTV bits are the file's, SAT-14.1: they
/// follow the transponders); one the file no longer has (or can't be worked any more) goes back as it was. Records
/// that don't read are left out.
pub fn refresh(json: &str, held: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, String> {
    let f: File = serde_json::from_str(json).map_err(|e| format!("The satellite file didn't read: {e}"))?;
    let mut out = Vec::new();
    for rec in held {
        let Ok(old) = wire::decode(rec) else { continue };
        let fresh = f.satellites.iter().find(|e| e.id == old.id).and_then(sat_of);
        out.push(match fresh {
            Some((mut s, _, _)) => {
                s.flags = old.flags & !SSTV_BITS | s.flags & SSTV_BITS;
                wire::encode(&s).to_vec()
            }
            None => rec.to_vec(),
        });
    }
    Ok(out)
}

/// A satellite added in Console (SAT-26): a pasted TLE (the name line and lines 1 and 2), an optional name for the
/// radio, and its transmitters as typed (MHz and Hz as text).
#[derive(Clone, Debug, Deserialize)]
pub struct CustomIn {
    pub tle: String,
    #[serde(default)]
    pub short: String,
    #[serde(default)]
    pub tps: Vec<CustomTp>,
}

/// One transmitter of a custom satellite: "FM", "APRS" or "SSTV" (receive only, SAT-14.1), the downlink, the uplink ("" receive only), the tone.
#[derive(Clone, Debug, Deserialize)]
pub struct CustomTp {
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub down: String,
    #[serde(default)]
    pub up: String,
    #[serde(default)]
    pub tone: String,
}

/// A pasted TLE read: the catalogue number, the name line and the elements.
#[derive(Clone, Debug, PartialEq)]
pub struct Tle {
    pub id: u32,
    pub name: String,
    pub el: Elements,
}

/// A TLE line's checksum (column 69): the digits of columns 1-68 added, a minus sign as 1, modulo 10.
pub fn tle_sum(line: &[u8]) -> u8 {
    let n = line.len().min(68);
    (line[..n]
        .iter()
        .map(|&c| match c {
            b'0'..=b'9' => (c - b'0') as u32,
            b'-' => 1,
            _ => 0,
        })
        .sum::<u32>()
        % 10) as u8
}

/// Columns 3-7: the catalogue number, five digits or Alpha-5 (a letter for the first digit, A = 10 to Z = 33 with
/// I and O skipped: 5-digit numbers ran out in July 2026).
fn catalogue(f: &[u8]) -> Option<u32> {
    let f = f.get(2..7)?;
    let first = match f[0] {
        b' ' => 0,
        c @ b'0'..=b'9' => (c - b'0') as u32,
        c @ b'A'..=b'Z' if c != b'I' && c != b'O' => {
            let k = (c - b'A') as u32;
            10 + k - (c > b'I') as u32 - (c > b'O') as u32
        }
        _ => return None,
    };
    let mut v = first;
    for &c in &f[1..] {
        v = v * 10 + if c == b' ' { 0 } else { (c as char).to_digit(10)? };
    }
    Some(v)
}

/// SAT-26: a pasted TLE (three lines: the name, line 1, line 2; a "0 " before the name allowed): both lines whole
/// (69 columns), both checksums right, the same catalogue number on both, elements the radio can use. The error
/// says what to fix.
pub fn tle(text: &str) -> Result<Tle, String> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let (name, l1, l2) = match lines[..] {
        [n, a, b] => (n, a, b),
        [a, b] if a.starts_with("1 ") && b.starts_with("2 ") => {
            return Err("Add the satellite's name as the first line, above the two element lines.".into())
        }
        _ => return Err(format!("A TLE is three lines: the name, then lines 1 and 2 (this has {}).", lines.len())),
    };
    let name = name.strip_prefix("0 ").unwrap_or(name).trim();
    if name.starts_with("1 ") || name.is_empty() {
        return Err("The first line should be the satellite's name.".into());
    }
    for (k, l, lead) in [(1, l1, '1'), (2, l2, '2')] {
        if !l.starts_with(lead) {
            return Err(format!("Line {k} of the elements should start with {lead}."));
        }
        if !l.is_ascii() || l.len() != 69 {
            return Err(format!("Line {k} is {} characters, not 69: check it was copied whole.", l.chars().count()));
        }
        let (sum, given) = (tle_sum(l.as_bytes()), l.as_bytes()[68]);
        if given.wrapping_sub(b'0') != sum {
            return Err(format!(
                "Line {k}'s checksum doesn't match (it ends in {}, the line adds up to {sum}): a character was changed or lost.",
                given as char
            ));
        }
    }
    let id = catalogue(l1.as_bytes()).ok_or("Line 1's catalogue number (columns 3-7) doesn't read.")?;
    if catalogue(l2.as_bytes()) != Some(id) {
        return Err("Lines 1 and 2 have different catalogue numbers: they come from two satellites.".into());
    }
    if id == 0 {
        return Err("The catalogue number is 0.".into());
    }
    let el = ferrite_core::sat::tle::parse(l1.as_bytes(), l2.as_bytes())
        .filter(|e| e.n != 0 && e.ecc < 10_000_000 && e.incl <= 1_800_000_000)
        .ok_or("The elements don't read (the epoch, or a number out of range).")?;
    Ok(Tle { id, name: name.to_string(), el })
}

/// MHz as typed ("436.795", "145.85 MHz") as Hz; None for one that doesn't read.
fn mhz(s: &str) -> Option<u64> {
    let s = s.trim();
    let s = s.strip_suffix("MHz").or_else(|| s.strip_suffix("mhz")).unwrap_or(s).trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || whole.len() > 5
        || frac.len() > 6
        || !(whole.bytes().chain(frac.bytes())).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let frac: u64 = format!("{frac:0<6}").parse().ok()?;
    Some(whole.parse::<u64>().ok()? * 1_000_000 + frac)
}

/// SAT-13 for a frequency: inside 144-148 or 430-440 MHz.
pub fn in_sat_band(hz: u64) -> bool {
    let f = f10(hz);
    (14_400_000..=14_800_000).contains(&f) || (43_000_000..=44_000_000).contains(&f)
}

/// SAT-28 for a receive-only downlink: anywhere the radio's two chips receive above HF (64-630 and 756-1300 MHz).
pub fn in_rx_band(hz: u64) -> bool {
    hz >= 64_000_000 && ferrite_core::freq::receivable(f10(hz))
}

/// SAT-26: one typed transmitter as the radio's transponder, or why not (`k` counts from 1 for the message).
fn custom_tp(k: usize, t: &CustomTp) -> Result<Transponder, String> {
    let freq = |what: &str, s: &str| -> Result<u64, String> {
        mhz(s).ok_or_else(|| format!("Transmitter {k}: the {what} \"{}\" isn't a frequency in MHz.", s.trim()))
    };
    let outside = |what: &str, hz: u64| {
        format!(
            "Transmitter {k}: the {what} {:.3} MHz is outside the radio's satellite bands (144-148 and 430-440 MHz).",
            hz as f64 / 1e6
        )
    };
    if t.down.trim().is_empty() {
        return Err(format!("Transmitter {k}: give its downlink."));
    }
    let down = freq("downlink", &t.down)?;
    let up = if t.up.trim().is_empty() { None } else { Some(freq("uplink", &t.up)?) };
    if t.mode == "SSTV" && up.is_some() {
        return Err(format!("Transmitter {k}: SSTV is receive only: leave the uplink empty."));
    }
    if let Some(u) = up.filter(|&u| !in_sat_band(u)) {
        return Err(outside("uplink", u));
    }
    // SAT-28: receive only (no uplink) listens anywhere the radio receives above HF; a two-way one stays on 2 m
    // and 70 cm
    if up.is_none() && !in_rx_band(down) {
        return Err(format!(
            "Transmitter {k}: the downlink {:.3} MHz is outside what the radio receives for a satellite (64-630 and 756-1300 MHz).",
            down as f64 / 1e6
        ));
    }
    if up.is_some() && !in_sat_band(down) {
        return Err(format!(
            "{} With an uplink both ends stay there; leave the uplink empty to listen only.",
            outside("downlink", down)
        ));
    }
    let tone = tone(&Some(t.tone.trim().trim_end_matches("Hz").trim().to_string())).ok_or_else(|| {
        format!("Transmitter {k}: the tone \"{}\" isn't a tone the radio sends (60.0 to 254.1 Hz).", t.tone.trim())
    })?;
    let kind = match (t.mode.as_str(), up) {
        ("APRS", _) => Kind::Aprs,
        (_, Some(_)) => Kind::Voice,
        (_, None) => Kind::Beacon,
    };
    Ok(Transponder { up: up.map_or(0, f10), down: f10(down), tone, arm: 0, kind })
}

/// SAT-26: a satellite added in Console as a row with its record (status unknown, flags 0 but the SSTV bits of a
/// transmitter with the SSTV mode or a receive-only one described as "SSTV...", SAT-14.1), or what to fix.
pub fn custom(c: &CustomIn) -> Result<Row, String> {
    let t = tle(&c.tle)?;
    if c.tps.is_empty() {
        return Err("Give it at least one transmitter (its downlink).".into());
    }
    if c.tps.len() > TPS {
        return Err(format!("The radio keeps {TPS} transmitters a satellite."));
    }
    let mut tps = [Transponder::default(); TPS];
    let mut descs = Vec::new();
    for (k, tp) in c.tps.iter().enumerate() {
        tps[k] = custom_tp(k + 1, tp)?;
        let d = tp.desc.trim();
        descs.push(if d.is_empty() {
            match tps[k].kind {
                Kind::Beacon if tp.mode == "SSTV" => "SSTV".into(),
                Kind::Aprs => "APRS".into(),
                Kind::Voice => "FM voice".into(),
                Kind::Beacon => "FM, receive only".into(),
            }
        } else {
            d.to_string()
        });
    }
    let short = c.short.trim();
    if short.len() > 16 {
        return Err("The name on the radio is 16 characters at most.".into());
    }
    let e = Entry {
        id: t.id,
        name: t.name.clone(),
        short: (!short.is_empty()).then(|| short.to_string()),
        status: String::new(),
        elements: Omm { epoch: String::new(), n: 0.0, e: 0.0, i: 0.0, raan: 0.0, w: 0.0, m: 0.0, bstar: 0.0 },
        transmitters: Vec::new(),
    };
    let sat = Sat {
        id: t.id,
        name: radio_name(&e),
        status: Status::Unknown,
        el: t.el,
        tps,
        ntp: c.tps.len() as u8,
        flags: sstv_flags(&tps[..c.tps.len()], &descs)
            | c.tps.iter().enumerate().filter(|(_, t)| t.mode == "SSTV").fold(0, |f, (k, _)| f | Sat::SSTV0 << k),
    };
    debug_assert!(wire::decode(&wire::encode(&sat)).is_ok());
    Ok(row(&sat, t.name, &descs, 0))
}

/// The info record (LINK-64): the declination (0.1°, east positive), the file's build time and when Console wrote.
pub fn info_record(decl: Option<i16>, stamp: u32, written: u32) -> Vec<u8> {
    Info { decl, stamp, written }.encode().to_vec()
}

/// The info record read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoRow {
    pub decl: Option<i16>,
    pub stamp: u32,
    pub written: u32,
}

pub fn info_of(rec: &[u8]) -> Option<InfoRow> {
    Info::decode(rec).ok().map(|i| InfoRow { decl: i.decl, stamp: i.stamp, written: i.written })
}

/// SAT-21: whether a connect writes the picked satellites by itself (SAT-27): the radio's set of satellites isn't the
/// picked set (a radio holding none too), or the file was built after the
/// data the radio holds; and Console last wrote them more than a day ago (at most once a day; a radio with no info
/// record counts as never written).
pub fn sync_due(built: u32, same_set: bool, info: Option<InfoRow>, now: u32) -> bool {
    let (stamp, written) = info.map_or((0, 0), |i| (i.stamp, i.written));
    (!same_set || built > stamp) && now.saturating_sub(written) > SYNC_GAP_S
}

/// LINK-65: `CLOCK`'s answer after the status: the radio's UTC (0 none) and where it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Clock {
    pub now: u32,
    pub source: &'static str,
}

pub fn clock_of(rest: &[u8]) -> Option<Clock> {
    if rest.len() < 5 {
        return None;
    }
    let now = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
    let source = match rest[4] {
        1 => "GPS",
        2 => "set",
        _ => "none",
    };
    Some(Clock { now, source })
}

/// The record length (for the callers' checks).
pub const RECORD_LEN: usize = REC_LEN;

#[cfg(test)]
mod tests {
    use super::*;

    const SO50: &str = r#"{"id":27607,"name":"SAUDISAT 1C (SO-50)","short":"SO-50","status":"active",
 "tle":["1 27607U 02058C   26304.82911449  .00000904  00000+0  12403-3 0  9995","2 27607  64.5527  66.1378 0068979 237.1936 122.2515 14.83296838284727"],
 "elements":{"epoch":"2026-10-31T19:53:55.491936","n":14.83296838,"e":0.00689796,"i":64.5527,"raan":66.1378,"w":237.1936,"m":122.2515,"bstar":0.00012402588,"ndot":9.04e-06,"nddot":0,"rev":28472},
 "transmitters":[{"desc":"Mode V/U FM Voice CTCSS 67.0 Hz","mode":"FM","up":[145850000,145850000],"down":[436795000,436795000],"tone":"67.0","invert":false,"arm_tone":"74.4"},
   {"desc":"10 m beacon","mode":"FM","up":null,"down":[29400000,29400000],"tone":null,"invert":false},
   {"desc":"Telemetry","mode":"FM","down":[437000000,437000000],"tone":null,"invert":false},
   {"desc":"SSB","mode":"USB","up":[145900000,145950000],"down":[435800000,435850000],"tone":null,"invert":true}]}"#;

    fn file(sats: &[&str], built: &str) -> String {
        format!(
            r#"{{"format":"satellites-1","built":"{built}","licence":"CC BY-SA 4.0","attribution":"x","newest_epoch":"","oldest_epoch":"","satellites":[{}]}}"#,
            sats.join(",")
        )
    }

    /// SAT-2, SAT-3, SAT-10, SAT-13, LINK-63: a sats.json entry into the radio's record: elements exactly, the
    /// epoch to the millisecond, the tones, the kinds, only the transmitters inside 2 m and 70 cm.
    #[test]
    fn a_record_from_the_file() {
        let e: Entry = serde_json::from_str(SO50).unwrap();
        let (s, descs, dropped) = sat_of(&e).unwrap();
        assert_eq!(s.name(), b"SO-50");
        assert_eq!(
            (s.el.incl, s.el.raan, s.el.argp, s.el.ma),
            (645_527_000, 661_378_000, 2_371_936_000, 1_222_515_000)
        );
        assert_eq!(s.el.ecc, 68_980, "0.00689796 rounds half away from zero");
        assert_eq!(s.el.n, 1_483_296_838);
        assert!((s.el.bstar.get() - 1.2402588e-4).abs() < 1e-10);
        // the TLE's epoch day 26304.82911449 is the same second; the milliseconds cut as the radio's own reader does
        let t = ferrite_core::sat::tle::parse(e_tle(SO50, 0).as_bytes(), e_tle(SO50, 1).as_bytes()).unwrap();
        assert_eq!((s.el.epoch, s.el.epoch_ms), (t.epoch, 491));
        assert_eq!(s.ntp, 2, "the 10 m beacon and the SSB transponder dropped");
        assert_eq!(dropped, 2);
        assert_eq!(s.tps[0], Transponder { up: 14_585_000, down: 43_679_500, tone: 670, arm: 744, kind: Kind::Voice });
        assert_eq!(s.tps[1], Transponder { up: 0, down: 43_700_000, tone: 0, arm: 0, kind: Kind::Beacon });
        assert_eq!(descs[1], "Telemetry");
        let rec = wire::encode(&s);
        assert_eq!(wire::decode(&rec), Ok(s), "the radio's own check takes it");
    }

    fn e_tle(entry: &str, k: usize) -> String {
        let v: serde_json::Value = serde_json::from_str(entry).unwrap();
        v["tle"][k].as_str().unwrap().to_string()
    }

    /// SAT-13, SAT-15: the list offers only what an FM handheld can work; names fit 16; APRS is kind 1.
    #[test]
    fn the_list() {
        let iss = r#"{"id":25544,"name":"ISS (ZARYA)","short":"ISS","status":"active","elements":{"epoch":"2026-10-31T18:10:07.723776","n":15.49131714,"e":0.0007028,"i":51.6332,"raan":344.2755,"w":332.5119,"m":27.5497,"bstar":0.00012291},
            "transmitters":[{"desc":"FM","mode":"FM","up":[145990000,145990000],"down":[437800000,437800000],"tone":"67.0"},{"desc":"a","mode":"FM","up":[144490000,144490000],"down":[145800000,145800000],"tone":null},
            {"desc":"b","mode":"FM","up":[145200000,145200000],"down":[145800000,145800000],"tone":null},{"desc":"APRS","mode":"APRS","up":[145825000,145825000],"down":[145825000,145825000],"tone":null},
            {"desc":"APRS 70","mode":"APRS","up":[437825000,437825000],"down":[437825000,437825000],"tone":null},{"desc":"sixth","mode":"FM","up":[145990000,145990000],"down":[437800000,437800000],"tone":null}]}"#;
        let ten = r#"{"id":1,"name":"A VERY LONG SATELLITE NAME","short":"TOO LONG A SHORT NAME","status":"unknown","elements":{"epoch":"2026-10-01T00:00:00","n":14.0,"e":0.001,"i":98.0,"raan":1.0,"w":2.0,"m":3.0,"bstar":0.0},
            "transmitters":[{"desc":"10 m","mode":"FM","up":[29500000,29500000],"down":[29400000,29400000],"tone":null}]}"#;
        let long = r#"{"id":2,"name":"A VERY LONG SATELLITE NAME","short":null,"status":"unknown","elements":{"epoch":"2026-10-01T00:00:00Z","n":14.0,"e":0.001,"i":98.0,"raan":1.0,"w":2.0,"m":3.0,"bstar":-1e-5},
            "transmitters":[{"desc":"FM","mode":"FM","up":[145900000,145900000],"down":[435900000,435900000],"tone":"88.5"}]}"#;
        let p = parse(&file(&[iss, SO50, ten, long], "2026-11-01")).unwrap();
        assert_eq!(p.built, 1_793_491_200);
        assert_eq!(p.sats.iter().map(|s| s.id).collect::<Vec<_>>(), [25_544, 27_607, 2]);
        assert_eq!(p.skipped, ["A VERY LONG SATELLITE NAME"]);
        let iss = &p.sats[0];
        assert_eq!(iss.tps.len(), 5, "five at most");
        assert_eq!(iss.dropped, 1);
        assert_eq!(iss.tps[3].kind, "APRS");
        assert_eq!(iss.tps[0].tone, "67.0");
        assert_eq!(iss.epoch, 1_793_470_207);
        assert_eq!(p.sats[2].short, "A VERY LONG SATE");
        assert_eq!(p.sats[2].status, "unknown");
        assert_eq!(p.sats[2].record.len(), 152);
        assert_eq!(held(&p.sats[2].record).unwrap().short, "A VERY LONG SATE");
        assert_eq!(held(&p.sats[1].record).unwrap().tps[0].arm, "74.4");
        assert!(parse(r#"{"format":"satellites-2","built":"2026-11-01","satellites":[]}"#)
            .unwrap_err()
            .contains("update Console"));
    }

    /// SAT-21: the rewrite keeps the radio's satellites and their order, fresh elements from the file, the flags
    /// the radio's record had; a satellite gone from the file goes back unchanged.
    #[test]
    fn refresh_keeps_the_picks() {
        let p = parse(&file(&[SO50], "2026-11-01")).unwrap();
        let mut old = wire::decode(&p.sats[0].record).unwrap();
        old.el.epoch -= 5 * 86_400;
        old.flags = Sat::HD | Sat::UHF_ONLY;
        let mut gone = old;
        gone.id = 99_999;
        let held = vec![wire::encode(&gone).to_vec(), wire::encode(&old).to_vec()];
        let out = refresh(&file(&[SO50], "2026-11-02"), &held).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], held[0], "not in the file: as it was");
        let fresh = wire::decode(&out[1]).unwrap();
        assert_eq!(fresh.id, 27_607);
        assert_eq!(fresh.el.epoch, old.el.epoch + 5 * 86_400, "fresh elements");
        assert_eq!(fresh.flags, Sat::HD | Sat::UHF_ONLY, "its starting flags kept");
    }

    /// SAT-14.1: a receive-only transmitter described as "SSTV..." carries the SSTV flag; voice, APRS and other
    /// receive-only ones don't; a refresh takes the SSTV bits from the file and keeps the radio's starting flags.
    #[test]
    fn sstv_flag_from_the_description() {
        let sstv = r#"{"id":2000025544,"name":"ISS (ZARYA) SSTV","short":"ISS SSTV","status":"active","elements":{"epoch":"2026-10-31T18:10:07.723776","n":15.49131714,"e":0.0007028,"i":51.6332,"raan":344.2755,"w":332.5119,"m":27.5497,"bstar":0.00012291},
            "transmitters":[{"desc":"Telemetry","mode":"FM","up":null,"down":[437000000,437000000],"tone":null},
            {"desc":"SSTV downlink, during ARISS SSTV events","mode":"FM","up":null,"down":[145800000,145800000],"tone":null},
            {"desc":"Mode V/U FM, CTCSS 67.0 Hz; also SSTV Robot36","mode":"FM","up":[145920000,145920000],"down":[436950000,436950000],"tone":"67.0"},
            {"desc":"sstv Robot36, occasional","mode":"FM","up":null,"down":[437550000,437550000],"tone":null},
            {"desc":"SSTV","mode":"APRS","up":[145825000,145825000],"down":[145825000,145825000],"tone":null}]}"#;
        let e: Entry = serde_json::from_str(sstv).unwrap();
        let (s, _, _) = sat_of(&e).unwrap();
        assert_eq!(s.id, ISS_SSTV);
        // the file's order is kept: transponders 1 and 3
        assert_eq!(s.flags, Sat::SSTV0 << 1 | Sat::SSTV0 << 3);
        use ferrite_core::sat::Decoder;
        assert_eq!(
            (0..5).map(|k| s.decoder(k)).collect::<Vec<_>>(),
            [None, Some(Decoder::Sstv), None, Some(Decoder::Sstv), Some(Decoder::Aprs)]
        );
        assert_eq!(wire::decode(&wire::encode(&s)), Ok(s), "the radio reads the bits back");
        // a refresh: the SSTV bits from the file, the starting flags from the radio
        let mut old = s;
        old.flags = Sat::HD | Sat::SSTV0; // an SSTV bit the file no longer gives
        let out = refresh(&file(&[sstv], "2026-12-20"), &[wire::encode(&old).to_vec()]).unwrap();
        assert_eq!(wire::decode(&out[0]).unwrap().flags, Sat::HD | Sat::SSTV0 << 1 | Sat::SSTV0 << 3);
        // SO-50 carries none
        let p = parse(&file(&[SO50], "2026-11-01")).unwrap();
        assert_eq!(wire::decode(&p.sats[0].record).unwrap().flags, 0);
        // a custom satellite (SAT-26) by the same rule
        let tp = |mode: &str, down: &str, desc: &str| CustomTp {
            desc: desc.into(),
            mode: mode.into(),
            down: down.into(),
            up: String::new(),
            tone: String::new(),
        };
        let r = custom(&CustomIn {
            tle: SO50_TLE.into(),
            short: String::new(),
            tps: vec![tp("FM", "436.795", ""), tp("FM", "437.000", "SSTV PD120")],
        })
        .unwrap();
        assert_eq!(wire::decode(&r.record).unwrap().flags, Sat::SSTV0 << 1);
    }

    /// R2: the APRS binding's qualified satellites: only a 2 m simplex APRS transponder counts (not 70 cm, not
    /// cross-band, not a receive-only APRS downlink, not another mode).
    #[test]
    fn aprs_qualified_2m_simplex_only() {
        let tp = |kind: &'static str, up: u64, down: u64| TpRow {
            desc: String::new(),
            kind,
            up,
            down,
            tone: String::new(),
            arm: String::new(),
        };
        let row = |tps: Vec<TpRow>| Row {
            id: 1,
            name: "X".into(),
            short: "X".into(),
            status: "active",
            epoch: 0,
            tps,
            dropped: 0,
            record: Vec::new(),
        };
        assert!(aprs_ok(&row(vec![tp("APRS", 145_825_000, 145_825_000)])), "ISS 2 m simplex");
        assert!(aprs_ok(&row(vec![tp("APRS", 144_000_000, 144_000_000)])), "the 2 m edge");
        assert!(aprs_ok(&row(vec![tp("Voice", 145_500_000, 145_500_000), tp("APRS", 148_000_000, 148_000_000)])));
        assert!(!aprs_ok(&row(vec![tp("APRS", 437_825_000, 437_825_000)])), "70 cm AFSK");
        assert!(!aprs_ok(&row(vec![tp("APRS", 145_875_000, 145_825_000)])), "cross-band");
        assert!(!aprs_ok(&row(vec![tp("APRS", 0, 145_825_000)])), "receive-only APRS");
        assert!(!aprs_ok(&row(vec![tp("Voice", 145_825_000, 145_825_000)])), "not APRS");
        assert!(!aprs_ok(&row(vec![tp("APRS", 148_010_000, 148_010_000)])), "outside 2 m");
    }

    /// SAT-21: a connect writes the list when the radio's set isn't the list's or the list is newer, once a day.
    #[test]
    fn sync_rule() {
        let now = 1_793_541_600;
        let info = |stamp, written| Some(InfoRow { decl: None, stamp, written });
        let built = 1_793_491_200;
        assert!(sync_due(built, true, info(built - 86_400, now - 2 * 86_400), now), "a newer list");
        assert!(sync_due(built, false, info(built, now - 2 * 86_400), now), "another set (or none): the list");
        assert!(!sync_due(built, true, info(built, now - 2 * 86_400), now), "the radio has this list");
        assert!(!sync_due(built, false, info(built - 86_400, now - 3_600), now), "written an hour ago: one a day");
        assert!(sync_due(built, true, None, now), "no info record: never written");
        assert!(
            !sync_due(built, false, info(built - 86_400, now + 3_600), now),
            "written 'later' (a clock off): not again"
        );
    }

    /// LINK-64, LINK-65: the info record and the clock's answer.
    #[test]
    fn info_and_clock() {
        let r = info_record(Some(-155), 1_793_491_200, 1_793_541_600);
        assert_eq!(r.len(), 16);
        assert_eq!(info_of(&r), Some(InfoRow { decl: Some(-155), stamp: 1_793_491_200, written: 1_793_541_600 }));
        assert_eq!(info_of(&info_record(None, 0, 0)).unwrap().decl, None);
        let mut a = 1_793_541_600u32.to_le_bytes().to_vec();
        a.push(1);
        assert_eq!(clock_of(&a), Some(Clock { now: 1_793_541_600, source: "GPS" }));
        assert_eq!(clock_of(&[0, 0]), None);
    }

    const SO50_TLE: &str = "SAUDISAT 1C (SO-50)
1 27607U 02058C   26304.82911449  .00000904  00000+0  12403-3 0  9995
2 27607  64.5527  66.1378 0068979 237.1936 122.2515 14.83296838284727";

    fn tp(mode: &str, down: &str, up: &str, tone: &str) -> CustomTp {
        CustomTp { desc: String::new(), mode: mode.into(), down: down.into(), up: up.into(), tone: tone.into() }
    }

    /// SAT-26: a pasted TLE: three lines, 69 columns, both checksums, one catalogue number; Alpha-5 numbers read.
    #[test]
    fn tle_checks() {
        let t = tle(SO50_TLE).unwrap();
        assert_eq!((t.id, t.name.as_str()), (27_607, "SAUDISAT 1C (SO-50)"));
        // the same elements as the file's OMM for this set
        let e: Entry = serde_json::from_str(SO50).unwrap();
        let omm = elements(&e.elements).unwrap();
        assert_eq!((t.el.epoch, t.el.incl, t.el.ecc, t.el.n), (omm.epoch, omm.incl, 68_979, omm.n));
        // a "0 " name line (3LE), indents and blank lines, CRLF
        let t2 = tle(&format!("\r\n0 SO-50\r\n  {}\r\n", SO50_TLE.lines().skip(1).collect::<Vec<_>>().join("\r\n")))
            .unwrap();
        assert_eq!((t2.id, t2.name.as_str()), (27_607, "SO-50"));
        // one digit changed: line 1's checksum
        let bad = SO50_TLE.replace("26304.82911449", "26304.82911448");
        assert!(tle(&bad)
            .unwrap_err()
            .contains("Line 1's checksum doesn't match (it ends in 5, the line adds up to 4)"));
        let bad = SO50_TLE.replace("64.5527", "64.5528");
        assert!(tle(&bad).unwrap_err().starts_with("Line 2's checksum"));
        // a minus sign counts 1
        assert_eq!(tle_sum(b"1-"), 2);
        // cut short, no name, one line, lines swapped, two satellites
        assert!(tle(&SO50_TLE[..SO50_TLE.len() - 3]).unwrap_err().contains("not 69"));
        assert!(tle(&SO50_TLE.lines().skip(1).collect::<Vec<_>>().join("\n"))
            .unwrap_err()
            .contains("name as the first line"));
        assert!(tle("SO-50").unwrap_err().contains("three lines"));
        let l: Vec<&str> = SO50_TLE.lines().collect();
        assert!(tle(&format!("{}\n{}\n{}", l[0], l[2], l[1])).unwrap_err().contains("should start with 1"));
        let other = "2 27608  64.5527  66.1378 0068979 237.1936 122.2515 14.83296838284728";
        assert!(tle(&format!("{}\n{}\n{other}", l[0], l[1])).unwrap_err().contains("different catalogue numbers"));
        // Alpha-5 (A0001 is 100001)
        let a5 = "NEW SAT\n1 A0001U 26001A   26330.50000000  .00001000  00000+0  10000-3 0  9993\n2 A0001  97.5000 120.0000 0010000  90.0000 270.0000 15.20000000    15";
        assert_eq!(tle(a5).unwrap().id, 100_001);
        assert_eq!(catalogue(b"1 J0000"), Some(180_000), "I is skipped");
        assert_eq!(catalogue(b"1 P0000"), Some(230_000), "O is skipped");
        assert_eq!(catalogue(b"1 I0000"), None);
    }

    /// SAT-13, SAT-26: a custom satellite's transmitters inside 144-148 and 430-440 MHz only; no uplink, receive
    /// only; the tone the radio sends; at most five; its record the radio's own check takes.
    #[test]
    fn custom_satellites() {
        let c = |tps: Vec<CustomTp>| custom(&CustomIn { tle: SO50_TLE.into(), short: String::new(), tps });
        let r = c(vec![
            tp("FM", "436.795", "145.850", "67.0"),
            tp("FM", "437.000 MHz", "", ""),
            tp("APRS", "145.825", "145.825", ""),
        ])
        .unwrap();
        assert_eq!(r.id, 27_607);
        assert_eq!(r.short, "SAUDISAT 1C (SO-", "the TLE's name cut to 16");
        assert_eq!(r.status, "unknown");
        assert_eq!(
            r.tps[0],
            TpRow {
                desc: "FM voice".into(),
                kind: "Voice",
                up: 145_850_000,
                down: 436_795_000,
                tone: "67.0".into(),
                arm: String::new()
            }
        );
        assert_eq!((r.tps[1].kind, r.tps[1].up), ("Beacon", 0), "no uplink: receive only");
        assert_eq!(r.tps[2].kind, "APRS");
        let s = wire::decode(&r.record).unwrap();
        assert!(s.tps[0].tx());
        assert!(!s.tps[1].tx());
        assert_eq!(held(&r.record).unwrap().epoch, r.epoch);
        // a name for the radio
        let n =
            custom(&CustomIn { tle: SO50_TLE.into(), short: "SO-50".into(), tps: vec![tp("FM", "436.795", "", "")] })
                .unwrap();
        assert_eq!(n.short, "SO-50");
        // the bands' edges
        for ok in ["144", "148", "430.000", "440.0"] {
            assert!(c(vec![tp("FM", ok, "", "")]).is_ok(), "{ok}");
        }
        for (down, up) in [("401.500", "145.850"), ("440.001", "145.850"), ("436.795", "143.990"), ("436.795", "1240")] {
            let e = c(vec![tp("FM", down, up, "")]).unwrap_err();
            assert!(e.contains("is outside the radio's satellite bands (144-148 and 430-440 MHz)"), "{down} {up}: {e}");
        }
        // SAT-28: receive only listens anywhere the radio receives above HF
        for ok in ["401.500", "440.001", "137.500", "64.000", "630", "756", "1260.5", "1300"] {
            assert!(c(vec![tp("FM", ok, "", "")]).is_ok(), "{ok}");
        }
        for bad in ["29.400", "63.999", "700", "1300.001"] {
            let e = c(vec![tp("FM", bad, "", "")]).unwrap_err();
            assert!(e.contains("outside what the radio receives for a satellite (64-630 and 756-1300 MHz)"), "{bad}: {e}");
        }
        assert!(c(vec![tp("FM", "436.795", "", ""), tp("FM", "29.4", "", "")])
            .unwrap_err()
            .starts_with("Transmitter 2: the downlink 29.400 MHz"));
        assert!(c(vec![tp("FM", "401.5", "145.85", "")]).unwrap_err().contains("leave the uplink empty to listen only"));
        assert!(c(vec![tp("FM", "436,795", "", "")]).unwrap_err().contains("isn't a frequency"));
        assert!(c(vec![tp("FM", "", "145.85", "")]).unwrap_err().contains("give its downlink"));
        assert!(c(vec![tp("FM", "436.795", "145.85", "300")]).unwrap_err().contains("isn't a tone"));
        assert_eq!(c(vec![tp("FM", "436.795", "145.85", "88.5 Hz")]).unwrap().tps[0].tone, "88.5");
        assert!(c(vec![]).unwrap_err().contains("at least one"));
        assert!(c(vec![tp("FM", "436.795", "", ""); 6]).unwrap_err().contains("5 transmitters"));
        assert!(custom(&CustomIn {
            tle: SO50_TLE.into(),
            short: "SEVENTEEN LETTERS".into(),
            tps: vec![tp("FM", "436.795", "", "")]
        })
        .is_err());
    }

    /// SAT-14.1, SAT-26 (console#241): a custom transmitter with the SSTV mode carries the SSTV bit whatever its
    /// description, receive only; FM and APRS ones don't.
    #[test]
    fn custom_sstv_mode() {
        let tp = |mode: &str, down: &str, up: &str, desc: &str| CustomTp {
            desc: desc.into(),
            mode: mode.into(),
            down: down.into(),
            up: up.into(),
            tone: String::new(),
        };
        let r = custom(&CustomIn {
            tle: SO50_TLE.into(),
            short: String::new(),
            tps: vec![
                tp("FM", "436.795", "145.850", ""),
                tp("SSTV", "437.100", "", "Robot36 pictures"),
                tp("APRS", "145.825", "", ""),
                tp("SSTV", "145.800", "", ""),
            ],
        })
        .unwrap();
        let s = wire::decode(&r.record).unwrap();
        assert_eq!(s.flags, Sat::SSTV0 << 1 | Sat::SSTV0 << 3);
        assert_eq!(s.tps[1].kind, Kind::Beacon, "receive only on the radio");
        assert_eq!(r.tps[3].desc, "SSTV", "no description: named SSTV");
        // SSTV with an uplink is refused
        let e = custom(&CustomIn {
            tle: SO50_TLE.into(),
            short: String::new(),
            tps: vec![tp("SSTV", "436.795", "145.850", "")],
        })
        .unwrap_err();
        assert!(e.contains("SSTV is receive only"), "{e}");
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso("2000-01-01T00:00:00"), Some((Y2000 as i64, 0)));
        assert_eq!(parse_iso("2026-11-01"), Some((1_793_491_200, 0)));
        assert_eq!(parse_iso("2024-02-29T12:00:01.5"), Some((1_709_208_001, 500)));
        assert_eq!(parse_iso("nope"), None);
        // Past the arithmetic's reach (found by fuzz::outside::satellites): none, never an overflow.
        assert_eq!(parse_iso("9223372036854775807-01-01"), None);
        assert_eq!(parse_iso("2026-11-01T9223372036854775807:00:00"), None);
        assert_eq!(parse_iso("2026-11-01T00:00:9223372036854775807"), None);
    }

    /// A frequency of u64's end in a file (found by fuzz::outside::satellites: `hz + 5` overflowed): no panic.
    #[test]
    fn huge_frequency() {
        assert_eq!(f10(u64::MAX), u32::MAX);
    }
}
