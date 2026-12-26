//! FTX QSO record backups and restores (`what::FTX_QSO`): every record format Console has seen, decoded and
//! converted to the current record structure, written as one versioned JSON file, and checked before a restore.
//!
//! Only the current record format (v2, 64 bytes) lives in ferrite; this module keeps the frozen decoder for the
//! past format so an old radio can still be backed up before its records are erased. The v1 layout is from
//! `ferrite` commit `7495bb65`, `crates/ferrite-core/src/ftx_qso.rs` (the 53-byte link record, little-endian).
//!
//! Dispatch is table-driven by record length ([`DECODERS`]): 53 bytes is v1, 64 bytes is v2. A future format
//! must either have a different length or put a magic byte and version in bytes `0..6` of the link record
//! (which are `0xFF` today), or length-only dispatch will misread it. Adding a format means one decoder and one
//! row in [`DECODERS`], plus a bump of [`BACKUP_VERSION`].

use crate::ft8qso::Qso;
use ferrite_app::ftx_sat::RS44_PROFILE;
use ferrite_core::ftx_ft4::FT4_STEP_MHZ;
use ferrite_core::ftx_qso::LOG_CAP;
use serde::{Deserialize, Serialize};

/// Backup file `format` marker.
pub const BACKUP_FORMAT: &str = "ferrite-console-ftx-records";
/// Backup schema / record structure version.
pub const BACKUP_VERSION: u32 = 2;
/// The 53-byte v1 link record.
pub const RECORD_V1: u8 = 1;
/// The 64-byte v2 link record (current).
pub const RECORD_V2: u8 = 2;

// Frozen v1 layout constants, from ferrite commit 7495bb65 crates/ferrite-core/src/ftx_qso.rs.
// They are historical facts and must not follow ferrite's current constants.
const V1_LINK_LEN: usize = 53;
const V1_CALL_CAP: usize = 12;
const V1_NO_RST: i8 = i8::MIN;
const V1_TX_DELTA_MIN_HZ: u16 = 100;
const V1_TX_DELTA_MAX_HZ: u16 = 2_600;

/// The original values of a record decoded from an older format (`freq` is in 10 Hz units, as v1 stored it;
/// `mode` is v1's 4-bit mode nibble).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Legacy {
    pub version: u32,
    pub freq: u32,
    pub mode: u8,
}

/// The current record structure (17 fields, camelCase), as the backup file stores it.
///
/// Every non-`Option` field is required on the way in; `rstSent`, `rstRcvd`, `proto` and `legacy` are `Option`s,
/// which serde reads as `None` when absent (this is serde's existing behavior for `Option` fields, pinned by a
/// test here). Unknown extra keys are ignored. `proto: None` marks an unmappable record (kept in the backup,
/// skipped on restore) and serializes as `null`, not omitted. `legacy` only appears on records converted from
/// an older format, so its presence also marks `txFreqHz`, `rxCarrierHz`, `prop` and `submode` as inferred
/// rather than recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRecord {
    pub start: u32,
    pub end: u32,
    pub my_call: String,
    pub peer_call: String,
    pub stage: u8,
    pub complete: bool,
    pub rst_sent: Option<i8>,
    pub rst_rcvd: Option<i8>,
    pub my_grid: String,
    pub peer_grid: String,
    pub tx_freq_hz: u32,
    pub tx_offset_hz: u16,
    pub rx_carrier_hz: u32,
    pub rx_offset_hz: u16,
    pub proto: Option<u8>,
    pub prop: u8,
    pub submode: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy: Option<Legacy>,
}

/// One decoded link record: the format version it was read as and its current-structure record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub version: u8,
    pub record: BackupRecord,
}

/// The radio a backup came from; a hint, not validated on restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioInfo {
    pub callsign: String,
    pub firmware: String,
    pub model: String,
}

/// How many records a restore read and what it will write, and where they came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreStats {
    pub total: usize,
    pub restorable: usize,
    pub unmappable: usize,
    pub sources: Sources,
}

type Decoder = fn(&[u8]) -> Option<BackupRecord>;

/// Length → record format version → decoder. Add a format by adding a row and its decoder (see the module
/// notes on unique lengths). The v1 length is frozen; v2 is the current 64-byte link record.
const DECODERS: &[(usize, u8, Decoder)] = &[(V1_LINK_LEN, RECORD_V1, decode_v1), (64, RECORD_V2, decode_v2)];

/// The format version of a link record by its length (53 → 1, 64 → 2, other → None).
pub fn record_version(b: &[u8]) -> Option<u8> {
    DECODERS.iter().find(|d| d.0 == b.len()).map(|d| d.1)
}

/// Decode one link record of any known format and convert it to the current structure; None when it is not a
/// valid record of a format this Console knows.
pub fn decode_any(b: &[u8]) -> Option<Item> {
    let (_, version, decode) = DECODERS.iter().find(|d| d.0 == b.len())?;
    Some(Item { version: *version, record: decode(b)? })
}

/// Round `n / d` to the nearest integer, halves away from zero (as ferrite's `ftx_sat::round_div`).
fn round_div(n: i64, d: i64) -> i64 {
    if n >= 0 {
        (n + d / 2) / d
    } else {
        (n - d / 2) / d
    }
}

/// Decode the frozen v1 layout (`ferrite` 7495bb65 `decode_link`, 53 bytes little-endian) and convert it to
/// the current record structure.
fn decode_v1(b: &[u8]) -> Option<BackupRecord> {
    if b.len() != V1_LINK_LEN {
        return None;
    }
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    // v1 takes a call up to its first NUL and does not check any residue after it.
    let call = |i: usize| -> Option<String> {
        let n = b[i..i + V1_CALL_CAP].iter().position(|&c| c == 0).unwrap_or(V1_CALL_CAP);
        let s = &b[i..i + n];
        if s.is_empty() || !s.iter().all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'/') {
            return None;
        }
        Some(String::from_utf8_lossy(s).into_owned())
    };
    let grid = |i: usize| -> Option<String> {
        let g = &b[i..i + 4];
        if g == b"\0\0\0\0" {
            return Some(String::new());
        }
        let ok = (b'A'..=b'R').contains(&g[0])
            && (b'A'..=b'R').contains(&g[1])
            && g[2].is_ascii_digit()
            && g[3].is_ascii_digit();
        ok.then(|| String::from_utf8_lossy(g).into_owned())
    };
    let rst = |c: u8| {
        let v = c as i8;
        (v == V1_NO_RST || (-30..=30).contains(&v)).then_some(v)
    };
    let start = u32_at(0);
    let end = u32_at(4);
    let stage = b[32];
    let doubtful = b[33];
    let hz = |v: u16| v == 0 || (V1_TX_DELTA_MIN_HZ..=V1_TX_DELTA_MAX_HZ).contains(&v);
    let tx_hz = u16_at(48);
    let rx_hz = u16_at(50);
    let mode = b[52];
    if !(1..=6).contains(&stage)
        || doubtful > 1
        || mode > 0x0F
        || start == 0
        || (end != 0 && end < start)
        || !hz(tx_hz)
        || !hz(rx_hz)
    {
        return None;
    }
    let my_call = call(8)?;
    let peer_call = call(20)?;
    let my_grid = grid(36)?;
    let peer_grid = grid(40)?;
    let rst_sent = rst(b[34])?;
    let rst_rcvd = rst(b[35])?;
    let freq = u32_at(44);

    // freq is the v1 receiver dial in 10 Hz units; rxCarrierHz is its best approximation. An overflow rejects
    // the whole record (never truncates).
    let rx_carrier_hz = u32::try_from(u64::from(freq) * 10).ok()?;
    let (proto, prop, submode, tx_freq_hz) = match mode {
        0 | 1 => {
            // Satellite inference: v1 had no satellite flag. Its FT4 frequency table had no terrestrial 70 cm
            // entry and its FT8 table had no satellite entry, and RS-44 was the only satellite, so FT4 on the
            // inclusive RS-44 downlink band can only be RS-44.
            let (lo, hi) = RS44_PROFILE.down_band;
            if mode == 1 && (lo..=hi).contains(&freq) {
                // Nominal uplink tone-0 carrier, in Hz, from ferrite's `uplink_nominal` with no XIT and no
                // Doppler: round(((sum_10 - freq) * 10_000 - tx_hz * 1_000 - 3 * FT4_STEP_MHZ) / 1000), the
                // numerator in mHz and `sum_10 - freq` the inverting transponder's uplink dial (`Freq10`).
                let up_mhz = (i64::from(RS44_PROFILE.sum_10) - i64::from(freq)) * 10_000
                    - i64::from(tx_hz) * 1_000
                    - 3 * FT4_STEP_MHZ as i64;
                let tx_hz_nom = round_div(up_mhz, 1_000);
                let tx_freq_hz = u32::try_from(tx_hz_nom).ok()?;
                if tx_freq_hz == 0 {
                    return None;
                }
                (Some(1), 1, 1, tx_freq_hz)
            } else {
                // Ground: the same formula v2 records for a terrestrial QSO, `rx_freq * 10 + audio_hz`.
                let tx_freq_hz = u32::try_from(u64::from(freq) * 10 + u64::from(tx_hz)).ok()?;
                (Some(mode), 0, 0, tx_freq_hz)
            }
        }
        // Reserved modes and the old erased value have no current proto: keep the record, leave proto empty,
        // and make no satellite inference.
        _ => (None, 0, 0, 0),
    };

    Some(BackupRecord {
        start,
        end,
        my_call,
        peer_call,
        stage,
        complete: doubtful == 0,
        rst_sent: (rst_sent != V1_NO_RST).then_some(rst_sent),
        rst_rcvd: (rst_rcvd != V1_NO_RST).then_some(rst_rcvd),
        my_grid,
        peer_grid,
        tx_freq_hz,
        tx_offset_hz: tx_hz,
        rx_carrier_hz,
        rx_offset_hz: rx_hz,
        proto,
        prop,
        submode,
        legacy: Some(Legacy { version: 1, freq, mode }),
    })
}

/// Decode the current 64-byte format through Console's existing decoder (`crate::ft8qso::from_record`, which
/// is ferrite's strict `decode_link`) and map it to the backup record shape.
fn decode_v2(b: &[u8]) -> Option<BackupRecord> {
    let q = crate::ft8qso::from_record(b)?;
    Some(BackupRecord {
        start: q.start,
        end: q.end,
        my_call: q.my_call,
        peer_call: q.peer_call,
        stage: q.stage,
        complete: q.complete,
        rst_sent: q.rst_sent,
        rst_rcvd: q.rst_rcvd,
        my_grid: q.my_grid,
        peer_grid: q.peer_grid,
        tx_freq_hz: q.tx_freq_hz,
        tx_offset_hz: q.tx_offset_hz,
        rx_carrier_hz: q.rx_carrier_hz,
        rx_offset_hz: q.rx_offset_hz,
        proto: Some(q.proto),
        prop: q.prop,
        submode: q.submode,
        legacy: None,
    })
}

/// How many records in a backup came from each record format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    pub v1: usize,
    pub v2: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Backup {
    format: String,
    version: u32,
    saved: String,
    radio: RadioInfo,
    count: usize,
    sources: Sources,
    unmappable: usize,
    records: Vec<BackupRecord>,
}

/// The backup JSON text: all records in the current structure, with counts of where they came from. `saved`
/// is the caller's timestamp string, embedded as given. An item with a version other than 1 or 2, or one whose
/// `legacy` marker disagrees with its version, is an error (never a panic).
pub fn backup(items: &[Item], radio: &RadioInfo, saved: &str) -> Result<String, String> {
    let mut sources = Sources { v1: 0, v2: 0 };
    let mut unmappable = 0usize;
    for it in items {
        match it.version {
            RECORD_V1 => sources.v1 += 1,
            RECORD_V2 => sources.v2 += 1,
            v => return Err(format!("unknown record version {v}")),
        }
        // `legacy` is the only source marker a record carries, and `restore` counts v1 records by it: an item
        // whose version disagrees with it would make a backup its own restore refuses.
        if it.record.legacy.is_some() != (it.version == RECORD_V1) {
            return Err(format!("record version {} does not match its legacy marker", it.version));
        }
        if it.record.proto.is_none() {
            unmappable += 1;
        }
    }
    let b = Backup {
        format: BACKUP_FORMAT.into(),
        version: BACKUP_VERSION,
        saved: saved.into(),
        radio: radio.clone(),
        count: items.len(),
        sources,
        unmappable,
        records: items.iter().map(|it| it.record.clone()).collect(),
    };
    serde_json::to_string_pretty(&b).map_err(|e| format!("cannot write the backup: {e}"))
}

fn qso_of(r: &BackupRecord, proto: u8) -> Qso {
    Qso {
        start: r.start,
        end: r.end,
        my_call: r.my_call.clone(),
        peer_call: r.peer_call.clone(),
        stage: r.stage,
        complete: r.complete,
        rst_sent: r.rst_sent,
        rst_rcvd: r.rst_rcvd,
        my_grid: r.my_grid.clone(),
        peer_grid: r.peer_grid.clone(),
        tx_freq_hz: r.tx_freq_hz,
        tx_offset_hz: r.tx_offset_hz,
        rx_carrier_hz: r.rx_carrier_hz,
        rx_offset_hz: r.rx_offset_hz,
        proto,
        prop: r.prop,
        submode: r.submode,
    }
}

/// A backup file back to the QSOs to write and their counts, or why not.
///
/// All checks happen here before anything is sent to the radio: the format and version, the header counts
/// against the records (including `sources` against each record's `legacy`), every restorable record through
/// `crate::ft8qso::check`, and the hard bounds (`restorable > 0` and `restorable <= LOG_CAP`). Records with
/// `proto: null` stay in the backup but are skipped here and counted in `unmappable`.
pub fn restore(text: &str) -> Result<(Vec<Qso>, RestoreStats), String> {
    // Check `format` / `version` before the full parse: a backup from a newer Console may not have the
    // fields this one requires, and must be reported as a newer version rather than a missing field. A
    // missing or mistyped header field is left for the full parse below to report.
    let head: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| format!("not a Cementite Console FTX records backup: {e}"))?;
    if let Some(obj) = head.as_object() {
        if let Some(format) = obj.get("format").and_then(|v| v.as_str()) {
            if format != BACKUP_FORMAT {
                return Err(format!("not an FTX records backup (format {:?})", format));
            }
        }
        if let Some(version) = obj.get("version").and_then(|v| v.as_u64()) {
            // Old backup versions migrate here as they gain a schema; none exist yet.
            if version > u64::from(BACKUP_VERSION) {
                return Err(format!("backup version {version} is newer than this Console reads"));
            }
            if version < u64::from(BACKUP_VERSION) {
                return Err(format!("backup version {version} is not supported"));
            }
        }
    }
    let b: Backup = serde_json::from_str(text)
        .map_err(|e| format!("not a Cementite Console FTX records backup: {e}"))?;
    if b.count != b.records.len() {
        return Err(format!("count {} does not match the {} records", b.count, b.records.len()));
    }
    if b.sources.v1.checked_add(b.sources.v2) != Some(b.count) {
        return Err(format!(
            "sources ({} v1 + {} v2) do not add up to count {}",
            b.sources.v1, b.sources.v2, b.count
        ));
    }
    let v1 = b.records.iter().filter(|r| r.legacy.is_some()).count();
    let v2 = b.records.len() - v1;
    if b.sources.v1 != v1 || b.sources.v2 != v2 {
        return Err(format!(
            "sources ({} v1, {} v2) do not match the records' legacy markers ({v1} v1, {v2} v2)",
            b.sources.v1, b.sources.v2
        ));
    }
    let unmappable = b.records.iter().filter(|r| r.proto.is_none()).count();
    if b.unmappable != unmappable {
        return Err(format!("unmappable {} does not match the {} records without proto", b.unmappable, unmappable));
    }
    let mut qsos = Vec::with_capacity(b.records.len());
    for (i, r) in b.records.iter().enumerate() {
        // Writing a record with end < start back to the radio would encode it as "no end time" and read
        // back end = 0, so refuse it here (as the v1 decoder already does on the way in).
        if r.end != 0 && r.end < r.start {
            return Err(format!("record {}: end {} is before start {}", i + 1, r.end, r.start));
        }
        let Some(proto) = r.proto else { continue };
        let q = qso_of(r, proto);
        if let Some(e) = crate::ft8qso::check(&q) {
            return Err(format!("record {}: {e}", i + 1));
        }
        qsos.push(q);
    }
    if qsos.is_empty() {
        return Err("no restorable records: restoring 0 records would clear the radio's log".into());
    }
    if qsos.len() > LOG_CAP {
        return Err(format!("{} records is more than the radio's log holds ({LOG_CAP})", qsos.len()));
    }
    let stats = RestoreStats { total: b.records.len(), restorable: qsos.len(), unmappable, sources: b.sources };
    Ok((qsos, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::iter;

    /// A pinned 53-byte v1 link record (ground FT8), field by field:
    /// `0..4` start = 1_700_000_000 (0x6553F100),
    /// `4..8` end = 1_700_000_045 (0x6553F12D),
    /// `8..20` my_call = "BG7NZL" (0 padded),
    /// `20..32` peer_call = "K1ABC" (0 padded),
    /// `32` stage = 5, `33` doubtful = 0,
    /// `34` rst_sent = -8 (0xF8), `35` rst_rcvd = -12 (0xF4),
    /// `36..40` my_grid = "OL63", `40..44` peer_grid = "FN42",
    /// `44..48` freq = 1_407_400 (10 Hz units = 14.074 MHz),
    /// `48..50` tx_hz = 1500, `50..52` rx_hz = 1420,
    /// `52` mode = 0 (FT8).
    const V1_GROUND: [u8; 53] = [
        0x00, 0xF1, 0x53, 0x65, 0x2D, 0xF1, 0x53, 0x65, 0x42, 0x47, 0x37, 0x4E, 0x5A, 0x4C, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x4B, 0x31, 0x41, 0x42, 0x43, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0xF8, 0xF4,
        0x4F, 0x4C, 0x36, 0x33, 0x46, 0x4E, 0x34, 0x32, 0xA8, 0x79, 0x15, 0x00, 0xDC, 0x05, 0x8C, 0x05, 0x00,
    ];

    fn radio() -> RadioInfo {
        RadioInfo { callsign: "BG7NZL".into(), firmware: "0.9.10 build 6d7c002".into(), model: "RT-950".into() }
    }

    fn v1_at(mut b: [u8; 53], at: usize, bytes: &[u8]) -> [u8; 53] {
        b[at..at + bytes.len()].copy_from_slice(bytes);
        b
    }

    fn set_freq(b: [u8; 53], freq: u32) -> [u8; 53] {
        v1_at(b, 44, &freq.to_le_bytes())
    }

    fn v1_sat() -> [u8; 53] {
        v1_at(set_freq(V1_GROUND, 43_561_200), 52, &[1])
    }

    fn v2_qso() -> Qso {
        Qso {
            start: 1_700_000_000,
            end: 1_700_000_045,
            my_call: "BG7NZL".into(),
            peer_call: "K1ABC".into(),
            stage: 5,
            complete: true,
            rst_sent: Some(-8),
            rst_rcvd: Some(-12),
            my_grid: "OL63".into(),
            peer_grid: "FN42".into(),
            tx_freq_hz: 14_074_000,
            tx_offset_hz: 1500,
            rx_carrier_hz: 14_074_000,
            rx_offset_hz: 1420,
            proto: 0,
            prop: 0,
            submode: 0,
        }
    }

    fn v2_record(q: &Qso) -> Vec<u8> {
        crate::ft8qso::record(q).expect("a valid v2 record")
    }

    fn backup_text() -> String {
        let items = vec![
            decode_any(&V1_GROUND).unwrap(),
            decode_any(&v1_at(V1_GROUND, 52, &[15])).unwrap(),
            decode_any(&v2_record(&v2_qso())).unwrap(),
        ];
        backup(&items, &radio(), "2026-12-25T18:00:00Z").unwrap()
    }

    #[test]
    fn v1_decoder_reads_the_pinned_53_byte_record() {
        let it = decode_any(&V1_GROUND).expect("a complete v1 record");
        assert_eq!(it.version, RECORD_V1);
        let r = &it.record;
        assert_eq!(r.start, 1_700_000_000);
        assert_eq!(r.end, 1_700_000_045);
        assert_eq!(r.my_call, "BG7NZL");
        assert_eq!(r.peer_call, "K1ABC");
        assert_eq!(r.stage, 5);
        assert!(r.complete);
        assert_eq!(r.rst_sent, Some(-8));
        assert_eq!(r.rst_rcvd, Some(-12));
        assert_eq!(r.my_grid, "OL63");
        assert_eq!(r.peer_grid, "FN42");
        assert_eq!(r.tx_offset_hz, 1500);
        assert_eq!(r.rx_offset_hz, 1420);
        assert_eq!(r.rx_carrier_hz, 14_074_000);
        assert_eq!(r.tx_freq_hz, 14_075_500);
        assert_eq!(r.proto, Some(0));
        assert_eq!((r.prop, r.submode), (0, 0));
        assert_eq!(r.legacy, Some(Legacy { version: 1, freq: 1_407_400, mode: 0 }));
    }

    #[test]
    fn v1_decoder_rejects_every_invalid_field() {
        assert!(decode_v1(&V1_GROUND[..52]).is_none());
        let mut longer = V1_GROUND.to_vec();
        longer.push(0);
        assert!(decode_v1(&longer).is_none());
        assert!(decode_any(&V1_GROUND[..52]).is_none());
        assert!(decode_any(&longer).is_none());

        // Calls: empty, lowercase, space; v1 ignores residue after the first NUL and takes 12 bytes with none.
        assert!(decode_any(&v1_at(V1_GROUND, 8, &[0; 12])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 8, b"bg7nzl")).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 8, b"BG 7NZL")).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 20, &[0; 12])).is_none());
        let residue = v1_at(V1_GROUND, 8, b"BG7NZL\0\x01bad\xff");
        assert_eq!(decode_any(&residue).unwrap().record.my_call, "BG7NZL");
        let full_call = v1_at(V1_GROUND, 8, b"ABCDEFGHIJKL");
        let r = decode_any(&full_call).unwrap().record;
        assert_eq!(r.my_call, "ABCDEFGHIJKL");
        assert!(crate::ft8qso::check(&qso_of(&r, 0)).is_none());

        // Grids: A-R A-R digit digit, or all zero.
        assert!(decode_any(&v1_at(V1_GROUND, 36, b"ZZ99")).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 40, b"OL6X")).is_none());
        // RST: only -128 (v1's NO_RST) or -30..=30; -31 is not v1's sentinel.
        assert!(decode_any(&v1_at(V1_GROUND, 34, &[31])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 35, &[(-31i8) as u8])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 34, &[(-30i8) as u8])).is_some());
        assert!(decode_any(&v1_at(V1_GROUND, 34, &[30])).is_some());

        // stage 1..=6, doubtful 0..=1, mode high nibble 0.
        assert!(decode_any(&v1_at(V1_GROUND, 32, &[0])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 32, &[7])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 33, &[2])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 52, &[0x1F])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 52, &[0x10])).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 52, &[0x0F])).is_some());

        // start != 0, end == 0 or end >= start.
        assert!(decode_any(&v1_at(V1_GROUND, 0, &0u32.to_le_bytes())).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 4, &1_699_999_999u32.to_le_bytes())).is_none());

        // Audio offsets: 0 or 100..=2600.
        assert!(decode_any(&v1_at(V1_GROUND, 48, &50u16.to_le_bytes())).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 48, &2700u16.to_le_bytes())).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 50, &99u16.to_le_bytes())).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 50, &2601u16.to_le_bytes())).is_none());
        assert!(decode_any(&v1_at(V1_GROUND, 48, &100u16.to_le_bytes())).is_some());
        assert!(decode_any(&v1_at(V1_GROUND, 48, &2600u16.to_le_bytes())).is_some());
    }

    #[test]
    fn dispatch_is_table_driven_by_length() {
        let table: Vec<(usize, u8)> = DECODERS.iter().map(|d| (d.0, d.1)).collect();
        assert_eq!(table, vec![(53, RECORD_V1), (64, RECORD_V2)]);

        let v2 = v2_record(&v2_qso());
        assert_eq!(record_version(&V1_GROUND), Some(RECORD_V1));
        assert_eq!(record_version(&v2), Some(RECORD_V2));
        for n in [0usize, 52, 54, 63, 65] {
            let b = vec![0u8; n];
            assert_eq!(record_version(&b), None, "length {n}");
            assert!(decode_any(&b).is_none(), "length {n}");
        }
        assert_eq!(decode_any(&V1_GROUND).unwrap().version, RECORD_V1);
        assert_eq!(decode_any(&v2).unwrap().version, RECORD_V2);
    }

    #[test]
    fn v2_record_maps_to_backup_record_without_legacy() {
        let q = Qso {
            tx_freq_hz: 145_965_000,
            rx_carrier_hz: 435_640_000,
            proto: 1,
            prop: 1,
            submode: 1,
            ..v2_qso()
        };
        let wire = v2_record(&q);
        assert_eq!(wire.len(), 64);
        let it = decode_any(&wire).unwrap();
        assert_eq!(it.version, RECORD_V2);
        let want = BackupRecord {
            start: q.start,
            end: q.end,
            my_call: q.my_call.clone(),
            peer_call: q.peer_call.clone(),
            stage: q.stage,
            complete: q.complete,
            rst_sent: q.rst_sent,
            rst_rcvd: q.rst_rcvd,
            my_grid: q.my_grid.clone(),
            peer_grid: q.peer_grid.clone(),
            tx_freq_hz: q.tx_freq_hz,
            tx_offset_hz: q.tx_offset_hz,
            rx_carrier_hz: q.rx_carrier_hz,
            rx_offset_hz: q.rx_offset_hz,
            proto: Some(1),
            prop: 1,
            submode: 1,
            legacy: None,
        };
        assert_eq!(it.record, want);
        // A v2 wire record must be exactly 64 bytes; 53 bytes is not a current record.
        assert!(decode_v2(&wire[..53]).is_none());
    }

    #[test]
    fn v1_converts_ground_ft8_and_ft4() {
        let r = decode_any(&V1_GROUND).unwrap().record;
        assert_eq!(
            (r.proto, r.prop, r.submode, r.tx_freq_hz, r.rx_carrier_hz),
            (Some(0), 0, 0, 14_075_500, 14_074_000)
        );
        assert!(crate::ft8qso::check(&qso_of(&r, 0)).is_none());

        // Ground FT4 (mode 1) outside the RS-44 70 cm downlink band is still terrestrial.
        let ft4 = v1_at(set_freq(V1_GROUND, 2_114_000), 52, &[1]);
        let r = decode_any(&ft4).unwrap().record;
        assert_eq!((r.proto, r.prop, r.submode), (Some(1), 0, 0));
        assert_eq!(r.rx_carrier_hz, 21_140_000);
        assert_eq!(r.tx_freq_hz, 21_141_500);
        assert_eq!(r.legacy, Some(Legacy { version: 1, freq: 2_114_000, mode: 1 }));
        assert!(crate::ft8qso::check(&qso_of(&r, 1)).is_none());
    }

    #[test]
    fn v1_rs44_satellite_is_inferred_and_tx_freq_is_the_nominal_uplink() {
        // freq = 43_561_200 (435.612 MHz downlink dial, 10 Hz units), mode = 1 (FT4), tx_hz = 1500.
        // RS-44 inverting transponder: sum_10 = 58_160_500 (581.605 MHz).
        // up_dial = sum_10 - freq = 14_599_300 (145.993 MHz).
        // Nominal tone-0 uplink carrier in mHz:
        //   up_dial * 10_000 - tx_hz * 1_000 - 3 * FT4_STEP_MHZ
        //   = 145_993_000_000 - 1_500_000 - 3 * 20_833
        //   = 145_991_437_501 mHz
        // Round to Hz: round(145_991_437_501 / 1000) = 145_991_438 Hz.
        let r = decode_any(&v1_sat()).unwrap().record;
        assert_eq!(r.proto, Some(1));
        assert_eq!((r.prop, r.submode), (1, 1));
        assert_eq!(r.rx_carrier_hz, 435_612_000);
        assert_eq!(r.tx_freq_hz, 145_991_438);
        assert_eq!((r.tx_offset_hz, r.rx_offset_hz), (1500, 1420));
        assert_eq!(r.legacy, Some(Legacy { version: 1, freq: 43_561_200, mode: 1 }));
        assert!(crate::ft8qso::check(&qso_of(&r, 1)).is_none());
    }

    #[test]
    fn v1_inference_boundaries_follow_the_inclusive_rs44_downlink_band() {
        let check_case = |b: [u8; 53]| -> BackupRecord {
            let r = decode_any(&b).unwrap().record;
            let p = r.proto.unwrap();
            assert!(crate::ft8qso::check(&qso_of(&r, p)).is_none());
            r
        };
        let ft4_at = |freq: u32| check_case(v1_at(set_freq(V1_GROUND, freq), 52, &[1]));
        for freq in [43_000_000, 44_000_000] {
            let r = ft4_at(freq);
            assert_eq!((r.prop, r.submode), (1, 1), "freq {freq}");
            assert_eq!(r.rx_carrier_hz, freq * 10);
        }
        for freq in [42_999_999, 44_000_001] {
            let r = ft4_at(freq);
            assert_eq!((r.prop, r.submode), (0, 0), "freq {freq}");
            assert_eq!(r.tx_freq_hz, freq * 10 + 1500);
        }
        // FT8 (mode 0) inside the downlink band is still terrestrial: v1's FT8 table had no satellite.
        let r = check_case(set_freq(V1_GROUND, 43_561_200));
        assert_eq!((r.proto, r.prop, r.submode), (Some(0), 0, 0));
        assert_eq!(r.tx_freq_hz, 435_612_000 + 1500);
    }

    #[test]
    fn v1_unmappable_modes_are_kept_without_proto_or_satellite_inference() {
        for mode in [2u8, 15] {
            for freq in [1_407_400u32, 43_561_200] {
                let b = v1_at(set_freq(V1_GROUND, freq), 52, &[mode]);
                let r = decode_any(&b).unwrap().record;
                assert_eq!(r.proto, None);
                assert_eq!((r.prop, r.submode, r.tx_freq_hz), (0, 0, 0), "mode {mode} freq {freq}");
                assert_eq!(r.rx_carrier_hz, freq * 10);
                assert_eq!(r.legacy, Some(Legacy { version: 1, freq, mode }));
            }
        }
    }

    #[test]
    fn v1_absent_values_convert_to_nulls_and_empty_strings() {
        let mut b = V1_GROUND;
        b[4..8].copy_from_slice(&0u32.to_le_bytes()); // end = 0
        b[33] = 1; // doubtful -> complete = false
        b[34] = 0x80; // -128 = v1 NO_RST
        b[35] = 0x80;
        b[36..40].copy_from_slice(&[0; 4]); // my grid empty
        b[40..44].copy_from_slice(&[0; 4]); // peer grid empty
        b[48..50].copy_from_slice(&0u16.to_le_bytes()); // tx_hz 0
        b[50..52].copy_from_slice(&0u16.to_le_bytes()); // rx_hz 0
        let r = decode_any(&b).unwrap().record;
        assert_eq!(r.end, 0);
        assert!(!r.complete);
        assert_eq!((r.rst_sent, r.rst_rcvd), (None, None));
        assert_eq!((r.my_grid.as_str(), r.peer_grid.as_str()), ("", ""));
        assert_eq!((r.tx_offset_hz, r.rx_offset_hz), (0, 0));
        assert_eq!(r.rx_carrier_hz, 14_074_000);
        assert_eq!(r.tx_freq_hz, 14_074_000);
        assert!(crate::ft8qso::check(&qso_of(&r, 0)).is_none());
    }

    #[test]
    fn v1_frequency_overflow_rejects_the_record() {
        // freq = u32::MAX: freq * 10 does not fit in Hz.
        assert!(decode_any(&set_freq(V1_GROUND, u32::MAX)).is_none());
        // The same overflow rejects an unmappable record too.
        assert!(decode_any(&v1_at(set_freq(V1_GROUND, u32::MAX), 52, &[15])).is_none());
        // Ground TX = freq * 10 + tx_hz overflows u32 though RX fits.
        let freq = u32::MAX / 10; // 429_496_729: * 10 = 4_294_967_290; + 1500 > u32::MAX
        assert_eq!(u64::from(freq) * 10, 4_294_967_290);
        assert!(decode_any(&set_freq(V1_GROUND, freq)).is_none());
    }

    #[test]
    fn every_restorable_v1_case_passes_check() {
        let absent = {
            let mut b = V1_GROUND;
            b[4..8].copy_from_slice(&0u32.to_le_bytes());
            b[34] = 0x80;
            b[35] = 0x80;
            b[36..40].copy_from_slice(&[0; 4]);
            b[48..50].copy_from_slice(&0u16.to_le_bytes());
            b
        };
        let cases: Vec<[u8; 53]> = vec![
            V1_GROUND,
            v1_sat(),
            v1_at(set_freq(V1_GROUND, 2_114_000), 52, &[1]),
            v1_at(set_freq(V1_GROUND, 43_000_000), 52, &[1]),
            v1_at(set_freq(V1_GROUND, 44_000_000), 52, &[1]),
            v1_at(set_freq(V1_GROUND, 42_999_999), 52, &[1]),
            v1_at(set_freq(V1_GROUND, 44_000_001), 52, &[1]),
            set_freq(V1_GROUND, 43_561_200),
            set_freq(V1_GROUND, 0),
            absent,
        ];
        for (i, b) in cases.iter().enumerate() {
            let r = decode_any(b).unwrap_or_else(|| panic!("case {i} decodes")).record;
            let p = r.proto.unwrap_or_else(|| panic!("case {i} is restorable"));
            let e = crate::ft8qso::check(&qso_of(&r, p));
            assert!(e.is_none(), "case {i}: {e:?}");
        }
    }

    #[test]
    fn backup_round_trip_and_json_shape() {
        let items = vec![
            decode_any(&V1_GROUND).unwrap(),
            decode_any(&v1_sat()).unwrap(),
            decode_any(&v1_at(V1_GROUND, 52, &[15])).unwrap(),
            decode_any(&v2_record(&Qso {
                tx_freq_hz: 145_965_000,
                rx_carrier_hz: 435_640_000,
                proto: 1,
                prop: 1,
                submode: 1,
                ..v2_qso()
            }))
            .unwrap(),
        ];
        let text = backup(&items, &radio(), "2026-12-25T18:00:00Z").unwrap();

        // The top-level key order is fixed.
        let mut at = 0;
        for key in [
            "\"format\"",
            "\"version\"",
            "\"saved\"",
            "\"radio\"",
            "\"count\"",
            "\"sources\"",
            "\"unmappable\"",
            "\"records\"",
        ] {
            let p = text[at..].find(key).unwrap_or_else(|| panic!("top-level key {key} missing or out of order")) + at;
            at = p + key.len();
        }

        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["format"], json!("ferrite-console-ftx-records"));
        assert_eq!(v["version"], json!(2));
        assert_eq!(v["saved"], json!("2026-12-25T18:00:00Z"));
        assert_eq!(
            v["radio"],
            json!({"callsign": "BG7NZL", "firmware": "0.9.10 build 6d7c002", "model": "RT-950"})
        );
        assert_eq!(v["count"], json!(4));
        assert_eq!(v["sources"], json!({"v1": 3, "v2": 1}));
        assert_eq!(v["unmappable"], json!(1));

        let recs = v["records"].as_array().unwrap();
        assert_eq!(recs.len(), 4);
        for (i, rec) in recs.iter().take(3).enumerate() {
            assert!(rec["legacy"].is_object(), "v1 record {i} has legacy");
        }
        assert!(!recs[3].as_object().unwrap().contains_key("legacy"), "v2 record has no legacy key");

        // proto: null is present, not skipped.
        let unm = recs[2].as_object().unwrap();
        assert_eq!(unm["proto"], Value::Null);
        assert_eq!(unm["txFreqHz"], json!(0));
        assert_eq!(unm["rstSent"], json!(-8));
        assert_eq!(unm["legacy"], json!({"version": 1, "freq": 1_407_400, "mode": 15}));

        // Every record carries the 17 fields (v2 has exactly them; v1 adds legacy).
        let mut keys: Vec<&str> = recs[3].as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = vec![
            "start", "end", "myCall", "peerCall", "stage", "complete", "rstSent", "rstRcvd", "myGrid", "peerGrid",
            "txFreqHz", "txOffsetHz", "rxCarrierHz", "rxOffsetHz", "proto", "prop", "submode",
        ];
        want.sort_unstable();
        assert_eq!(keys, want);

        // Restore matches the direct conversion, skips the unmappable record, and reports the counts.
        let (qsos, stats) = restore(&text).expect("our backup restores");
        assert_eq!(
            stats,
            RestoreStats { total: 4, restorable: 3, unmappable: 1, sources: Sources { v1: 3, v2: 1 } }
        );
        let want: Vec<Qso> =
            items.iter().filter_map(|it| it.record.proto.map(|p| qso_of(&it.record, p))).collect();
        assert_eq!(qsos, want);
        assert_eq!(backup(&items, &radio(), "2026-12-25T18:00:00Z").unwrap(), text);
    }

    #[test]
    fn backup_rejects_unknown_item_version() {
        let mut it = decode_any(&V1_GROUND).unwrap();
        it.version = 3;
        let err = backup(&[it], &radio(), "saved").unwrap_err();
        assert!(err.contains('3'), "{err}");
    }

    #[test]
    fn backup_rejects_a_version_that_disagrees_with_legacy() {
        // Only a record from an older format carries `legacy`, and `restore` counts v1 records by it: an item
        // whose version disagrees with its marker would make a backup its own restore refuses.
        let mut as_v2 = decode_any(&V1_GROUND).unwrap();
        as_v2.version = RECORD_V2;
        let err = backup(&[as_v2], &radio(), "saved").unwrap_err();
        assert!(err.contains("legacy"), "{err}");

        let mut without_legacy = decode_any(&V1_GROUND).unwrap();
        without_legacy.record.legacy = None;
        let err = backup(&[without_legacy], &radio(), "saved").unwrap_err();
        assert!(err.contains("legacy"), "{err}");

        // The two versions agree on a record that really came from each: these still back up.
        assert!(backup(&[decode_any(&V1_GROUND).unwrap()], &radio(), "saved").is_ok());
        assert!(backup(&[decode_any(&v2_record(&v2_qso())).unwrap()], &radio(), "saved").is_ok());
    }

    #[test]
    fn restore_rejects_wrong_format_version_and_counts() {
        let base = || -> Value { serde_json::from_str(&backup_text()).unwrap() };
        let err = |v: &Value| -> String { restore(&v.to_string()).expect_err("refused") };

        let mut v = base();
        v["format"] = json!("something-else");
        assert!(err(&v).contains("format"));

        let mut v = base();
        v["version"] = json!(3);
        assert!(err(&v).contains("newer"));

        let mut v = base();
        v["version"] = json!(1);
        assert!(err(&v).contains("version 1"));

        let mut v = base();
        v["count"] = json!(4);
        assert!(err(&v).contains("count"));

        // sources don't add up to count
        let mut v = base();
        v["sources"]["v1"] = json!(99);
        assert!(err(&v).contains("sources"));

        // sources add up, but disagree with the records' legacy markers
        let mut v = base();
        v["sources"] = json!({"v1": 3, "v2": 0});
        assert!(err(&v).contains("legacy"));

        // unmappable count wrong
        let mut v = base();
        v["unmappable"] = json!(0);
        assert!(err(&v).contains("unmappable"));

        // a field fails check(): the error names the record and quotes check's message
        let mut v = base();
        v["records"][0]["start"] = json!(0);
        let e = err(&v);
        assert!(e.contains("record 1") && e.contains("start time is required"), "{e}");

        let mut v = base();
        v["records"][2]["stage"] = json!(7);
        let e = err(&v);
        assert!(e.contains("record 3") && e.contains("stage: 0 to 6"), "{e}");

        // empty backup is refused (restoring 0 records would clear the log)
        let mut v = base();
        v["count"] = json!(0);
        v["records"] = json!([]);
        v["sources"] = json!({"v1": 0, "v2": 0});
        v["unmappable"] = json!(0);
        assert!(err(&v).contains("no restorable"));

        // all records unmappable: counts are consistent, but nothing can be restored
        let mut v = base();
        let unm = v["records"][1].clone();
        v["records"] = json!([unm]);
        v["count"] = json!(1);
        v["sources"] = json!({"v1": 1, "v2": 0});
        v["unmappable"] = json!(1);
        assert!(err(&v).contains("no restorable"));

        // more than the radio's log capacity: refused, never truncated
        let one = decode_any(&v2_record(&v2_qso())).unwrap();
        let items: Vec<Item> = iter::repeat_with(|| one.clone()).take(LOG_CAP + 1).collect();
        let over = backup(&items, &radio(), "saved").unwrap();
        let e = restore(&over).unwrap_err();
        assert!(e.contains("more than"), "{e}");
        // exactly LOG_CAP is accepted
        let items: Vec<Item> = iter::repeat_with(|| one.clone()).take(LOG_CAP).collect();
        let at_cap = backup(&items, &radio(), "saved").unwrap();
        let (qs, st) = restore(&at_cap).unwrap();
        assert_eq!((qs.len(), st.restorable), (LOG_CAP, LOG_CAP));
    }

    #[test]
    fn restore_rejects_end_before_start_and_accepts_end_zero_or_at_or_after_start() {
        let base = || -> Value { serde_json::from_str(&backup_text()).unwrap() };

        // `ft8qso::check` accepts end < start, but writing it back would silently encode "no end time".
        let mut v = base();
        v["records"][2]["start"] = json!(100);
        v["records"][2]["end"] = json!(50);
        let rec: BackupRecord = serde_json::from_value(v["records"][2].clone()).unwrap();
        let q = qso_of(&rec, rec.proto.unwrap());
        assert_eq!(crate::ft8qso::check(&q), None);
        let e = restore(&v.to_string()).unwrap_err();
        assert!(e.contains("record 3") && e.contains("end 50 is before start 100"), "{e}");

        // end == 0 (not finished), end == start and end > start still pass.
        for (start, end) in [(100u32, 0u32), (100, 100), (100, 101)] {
            let mut v = base();
            v["records"][2]["start"] = json!(start);
            v["records"][2]["end"] = json!(end);
            let (qs, st) =
                restore(&v.to_string()).unwrap_or_else(|e| panic!("start {start} end {end}: {e}"));
            assert_eq!(qs.len(), 2);
            assert_eq!(qs[1].start, start);
            assert_eq!(qs[1].end, end);
            assert_eq!(st.sources, Sources { v1: 2, v2: 1 });
        }
    }

    #[test]
    fn restore_checks_format_and_version_before_deserializing_records() {
        let base = || -> Value { serde_json::from_str(&backup_text()).unwrap() };

        // A newer version whose records lack a field this Console requires still reads as "newer".
        let mut v = base();
        v["version"] = json!(3);
        v["records"][0].as_object_mut().unwrap().remove("txFreqHz");
        let e = restore(&v.to_string()).unwrap_err();
        assert!(e.contains("version 3") && e.contains("newer"), "{e}");
        assert!(!e.contains("txFreqHz"), "{e}");

        // A newer version with the same shape.
        let mut v = base();
        v["version"] = json!(3);
        let e = restore(&v.to_string()).unwrap_err();
        assert_eq!(e, "backup version 3 is newer than this Console reads");

        // An older version: the migration slot says it is not supported.
        let mut v = base();
        v["version"] = json!(1);
        let e = restore(&v.to_string()).unwrap_err();
        assert_eq!(e, "backup version 1 is not supported");

        // Wrong format keeps its message, even with a newer version.
        let mut v = base();
        v["format"] = json!("something-else");
        v["version"] = json!(3);
        let e = restore(&v.to_string()).unwrap_err();
        assert_eq!(e, "not an FTX records backup (format \"something-else\")");

        // A missing field with the current version is still reported by the full parse.
        let mut v = base();
        v["records"][0].as_object_mut().unwrap().remove("txFreqHz");
        let e = restore(&v.to_string()).unwrap_err();
        assert!(e.starts_with("not a Cementite Console FTX records backup: ") && e.contains("txFreqHz"), "{e}");

        // Malformed JSON is the parse error.
        let e = restore("{\"format\": ").unwrap_err();
        assert!(e.starts_with("not a Cementite Console FTX records backup: "), "{e}");

        // A valid v2 backup still restores, with the source counts.
        let (qs, st) = restore(&backup_text()).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(
            st,
            RestoreStats { total: 3, restorable: 2, unmappable: 1, sources: Sources { v1: 2, v2: 1 } }
        );
    }

    #[test]
    fn record_json_ignores_extra_keys_and_requires_non_option_fields() {
        let it = decode_any(&V1_GROUND).unwrap().record;
        let mut obj = serde_json::to_value(&it).unwrap();
        obj.as_object_mut().unwrap().insert("extra".into(), json!(123));
        let back: BackupRecord = serde_json::from_value(obj.clone()).unwrap();
        assert_eq!(back, it);

        // Missing non-Option fields are errors.
        for key in [
            "start", "end", "myCall", "peerCall", "stage", "complete", "myGrid", "peerGrid", "txFreqHz", "txOffsetHz",
            "rxCarrierHz", "rxOffsetHz", "prop", "submode",
        ] {
            let mut x = obj.clone();
            x.as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<BackupRecord>(x).is_err(), "missing {key} must fail");
        }
        // Missing Option fields read as None (serde's existing behavior for Option).
        for (key, check) in [
            ("proto", (|r: BackupRecord| r.proto.is_none()) as fn(BackupRecord) -> bool),
            ("rstSent", |r: BackupRecord| r.rst_sent.is_none()),
            ("rstRcvd", |r: BackupRecord| r.rst_rcvd.is_none()),
            ("legacy", |r: BackupRecord| r.legacy.is_none()),
        ] {
            let mut x = obj.clone();
            x.as_object_mut().unwrap().remove(key);
            let r: BackupRecord = serde_json::from_value(x).unwrap();
            assert!(check(r), "missing {key} reads as None");
        }

        // proto: None still serializes as "proto": null; legacy: Some stays on a v1 record.
        let mut x = obj.clone();
        x.as_object_mut().unwrap().insert("proto".into(), Value::Null);
        let r: BackupRecord = serde_json::from_value(x).unwrap();
        assert!(r.proto.is_none());
        let out = serde_json::to_value(&r).unwrap();
        assert_eq!(out.get("proto"), Some(&Value::Null));
        assert!(out.as_object().unwrap().contains_key("legacy"));

        // A v2 record has no legacy key and proto is a number.
        let v2 = decode_any(&v2_record(&v2_qso())).unwrap().record;
        let v2j = serde_json::to_value(&v2).unwrap();
        assert!(!v2j.as_object().unwrap().contains_key("legacy"));
        assert_eq!(v2j["proto"], json!(0));

        // Extra fields at the top level are ignored; a missing required record field fails restore.
        let mut v: Value = serde_json::from_str(&backup_text()).unwrap();
        v.as_object_mut().unwrap().insert("futureField".into(), json!({"x": 1}));
        assert!(restore(&v.to_string()).is_ok());

        let mut v: Value = serde_json::from_str(&backup_text()).unwrap();
        v["records"][0].as_object_mut().unwrap().remove("start");
        assert!(restore(&v.to_string()).is_err());

        // Duplicate keys are a parse error, not a panic.
        let base = backup_text();
        let dup = base.replace(
            "\"format\": \"ferrite-console-ftx-records\",",
            "\"format\": \"ferrite-console-ftx-records\", \"format\": \"ferrite-console-ftx-records\",",
        );
        assert_ne!(dup, base);
        assert!(restore(&dup).is_err());
    }

    #[test]
    fn restore_mutated_text_never_panics() {
        let base = backup_text();
        for seed in crate::fuzz::seeds(400) {
            let mut rng = crate::fuzz::Rng::new(seed);
            let text = match rng.below(5) {
                0 => crate::fuzz::mutate_text(&mut rng, &base),
                1 => {
                    let mut bytes = crate::fuzz::mutate_text(&mut rng, &base).into_bytes();
                    let n = rng.below(bytes.len() + 1);
                    bytes.truncate(n);
                    String::from_utf8_lossy(&bytes).into_owned()
                }
                2 => {
                    let mut lines: Vec<&str> = base.lines().collect();
                    for _ in 0..1 + rng.below(3) {
                        let (a, b) = (rng.below(lines.len()), rng.below(lines.len()));
                        lines.swap(a, b);
                    }
                    lines.join("\n")
                }
                3 => {
                    let mut cs: Vec<char> = base.chars().collect();
                    cs.reverse();
                    cs.into_iter().collect()
                }
                _ => {
                    let mut b = crate::fuzz::mutate_text(&mut rng, &base).into_bytes();
                    let (a, n) = (rng.below(b.len() + 1), 1 + rng.below(32));
                    let end = (a + n).min(b.len());
                    b[a..end].reverse();
                    String::from_utf8_lossy(&b).into_owned()
                }
            };
            crate::fuzz::guard("ftx_records_restore_mutated", seed, &text, || match restore(&text) {
                Err(e) => assert!(!e.is_empty()),
                Ok((qs, st)) => {
                    assert_eq!(st.total, st.restorable + st.unmappable);
                    assert_eq!(st.restorable, qs.len());
                    assert_eq!(st.sources.v1 + st.sources.v2, st.total);
                    assert!(!qs.is_empty());
                    assert!(qs.iter().all(|q| crate::ft8qso::check(q).is_none()));
                }
            });
        }
    }

    #[test]
    fn frontend_item_text_join_round_trips_through_backup() {
        // The browser gets each item as JSON text from `ft8_record_any`, joins those texts into an array
        // (`ftxlog.svelte.ts` `backup()`) and hands that text to `ft8_backup`; this pins that text boundary
        // across every item shape: v1 ground, v1 satellite, v1 unmappable, and v2.
        let items = vec![
            decode_any(&V1_GROUND).unwrap(),
            decode_any(&v1_sat()).unwrap(),
            decode_any(&v1_at(V1_GROUND, 52, &[15])).unwrap(),
            decode_any(&v2_record(&v2_qso())).unwrap(),
        ];
        let texts: Vec<String> = items.iter().map(|it| serde_json::to_string(it).unwrap()).collect();
        let joined = format!("[{}]", texts.join(","));
        let parsed: Vec<Item> = serde_json::from_str(&joined).expect("the joined item texts parse");
        assert_eq!(parsed, items);
        let saved = "2026-12-25T18:00:00Z";
        assert_eq!(
            backup(&parsed, &radio(), saved).unwrap(),
            backup(&items, &radio(), saved).unwrap()
        );
    }

    #[test]
    fn restore_stats_json_keys_are_exactly_the_contract() {
        let (_, stats) = restore(&backup_text()).expect("a valid backup restores");
        let v = serde_json::to_value(stats).unwrap();
        let obj = v.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["restorable", "sources", "total", "unmappable"]);
        for k in ["total", "restorable", "unmappable"] {
            assert!(obj[k].as_u64().is_some(), "{k} is an unsigned integer");
        }
        let src = obj["sources"].as_object().unwrap();
        let mut skeys: Vec<&str> = src.keys().map(String::as_str).collect();
        skeys.sort_unstable();
        assert_eq!(skeys, ["v1", "v2"]);
        for k in ["v1", "v2"] {
            assert!(src[k].as_u64().is_some(), "sources.{k} is an unsigned integer");
        }
    }

    #[test]
    fn absolute_end_is_kept_in_backup_and_only_4094_is_lossy_on_write_back() {
        // v1 carries absolute end seconds; 4094 s is only the current wire record's 12-bit delta cap.
        let start = 1_700_000_000u32;
        let end = start + 5_000;
        let mut b = V1_GROUND;
        b[0..4].copy_from_slice(&start.to_le_bytes());
        b[4..8].copy_from_slice(&end.to_le_bytes());
        let it = decode_any(&b).unwrap();
        assert_eq!(it.record.end, end);
        let text = backup(std::slice::from_ref(&it), &radio(), "saved").unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["records"][0]["end"], json!(end));
        let (qs, _) = restore(&text).unwrap();
        assert_eq!(qs[0].end, end);

        // Writing that QSO back to a current radio record caps the 12-bit delta at 4094 s.
        let q = qso_of(&it.record, 0);
        assert_eq!(crate::ft8qso::check(&q), None);
        let wire = crate::ft8qso::record(&q).unwrap();
        assert_eq!(wire.len(), 64);
        let back = crate::ft8qso::from_record(&wire).unwrap();
        assert_eq!(back.end, start + 4094);
    }
}
