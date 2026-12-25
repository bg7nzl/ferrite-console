//! FTX QSO records over the link (`what::FTX_QSO`) and an ADIF export of that list.
//!
//! The radio keeps the log in flash. Console reads every record, edits that copy, then writes it back as a whole:
//! one empty record clears the log, and each record after it is appended, oldest first.

use ferrite_core::ftx_qso::{
    self as ft8qso, FtxCfg as Ft8Cfg, FtxProp, FtxQso as Ft8Qso, StrBuf, CALL_CAP, CFG_LINK_LEN, CFG_LINK_LEN_OLD,
    LINK_LEN, NO_RST, TX_DELTA_MAX_HZ, TX_DELTA_MIN_HZ,
};
use ferrite_core::msg::FtxProto;
use serde::{Deserialize, Serialize};

/// FTX internal settings as the page edits them (Hold-OK menu on the radio).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cfg {
    /// 4- or 6-character Maidenhead locator, or empty for Auto (GPS / fixed position).
    pub grid: String,
    /// Base TX audio offset in Hz (100..=2600).
    pub tx_hz: u16,
    /// false = Off (follow reply Hz), true = On (hold TX offset).
    pub hold_tx: bool,
    /// 0 = Low, 1 = Mid, 2 = High.
    pub power: u8,
    /// 0 = FSK, 1 = GFSK-1, 2 = GFSK-2.
    pub shape: u8,
}

impl Cfg {
    fn to_radio(&self) -> Result<Ft8Cfg, String> {
        let g = self.grid.trim().to_ascii_uppercase();
        let grid = if g.is_empty() {
            StrBuf::EMPTY
        } else if ft8qso::parse_grid4(g.as_bytes()).is_some() {
            StrBuf::from_bytes(g.as_bytes())
        } else {
            return Err("grid: 4 or 6 char locator (like OL63 or OL63AB), or blank for Auto".into());
        };
        if !(TX_DELTA_MIN_HZ..=TX_DELTA_MAX_HZ).contains(&self.tx_hz) {
            return Err(format!("TX offset: {TX_DELTA_MIN_HZ} to {TX_DELTA_MAX_HZ} Hz"));
        }
        if self.power > 2 {
            return Err("power: Low, Mid or High".into());
        }
        if self.shape > 2 {
            return Err("modulation: FSK, GFSK-1 or GFSK-2".into());
        }
        Ok(Ft8Cfg { grid, tx_hz: self.tx_hz, hold_tx: self.hold_tx, power: self.power, shape: self.shape })
    }
}

fn cfg_from_radio(c: &Ft8Cfg) -> Cfg {
    Cfg { grid: c.grid.as_str().into(), tx_hz: c.tx_hz, hold_tx: c.hold_tx, power: c.power, shape: c.shape }
}

/// The `what::FT8_CFG` link record, or why the radio would refuse it.
pub fn cfg_record(c: &Cfg) -> Result<Vec<u8>, String> {
    let _ = CFG_LINK_LEN;
    Ok(ft8qso::encode_cfg_link(&c.to_radio()?).to_vec())
}

/// A `what::FT8_CFG` link record back, or None when the length is neither [`CFG_LINK_LEN`] nor the
/// [`CFG_LINK_LEN_OLD`] of a radio from before the shaping byte (which reads as FSK).
/// Lenient on field values (e.g. a shifted `ft8_grid` from a 0.9.9 -> 0.9.10 upgrade) so the page still opens
/// and the user can write clean settings back.
pub fn cfg_from_record(b: &[u8]) -> Option<Cfg> {
    if b.len() != CFG_LINK_LEN && b.len() != CFG_LINK_LEN_OLD {
        return None;
    }
    if let Ok(c) = ft8qso::decode_cfg_link(b) {
        return Some(cfg_from_radio(&c));
    }
    let gn = b[..6].iter().position(|&c| c == 0).unwrap_or(6);
    let grid = if gn > 0 && ft8qso::parse_grid4(&b[..gn]).is_some() {
        String::from_utf8_lossy(&b[..gn]).to_ascii_uppercase()
    } else {
        String::new()
    };
    let raw_hz = u16::from_le_bytes([b[6], b[7]]);
    let tx_hz = if (TX_DELTA_MIN_HZ..=TX_DELTA_MAX_HZ).contains(&raw_hz) { raw_hz } else { Ft8Cfg::DEFAULT.tx_hz };
    let hold_tx = b[8] != 0;
    let power = if b[9] <= 2 { b[9] } else { Ft8Cfg::DEFAULT.power };
    let shape = if b.len() == CFG_LINK_LEN && b[10] <= 2 { b[10] } else { 0 };
    Some(Cfg { grid, tx_hz, hold_tx, power, shape })
}

/// Why `c` cannot be written, or None.
pub fn cfg_check(c: &Cfg) -> Option<String> {
    c.to_radio().err()
}

/// One QSO as the page edits it. RST is absent when the log stored [`NO_RST`]. Grids are empty or 4 characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Qso {
    pub start: u32,
    pub end: u32,
    pub my_call: String,
    pub peer_call: String,
    /// `0` = empty, `1..=6` = Tx1..Tx6.
    pub stage: u8,
    /// `true` = confirmed/completed QSO.
    pub complete: bool,
    pub rst_sent: Option<i8>,
    pub rst_rcvd: Option<i8>,
    pub my_grid: String,
    pub peer_grid: String,
    /// Actual transmitted carrier, Hz (`0` = none).
    pub tx_freq_hz: u32,
    /// TX audio offset, Hz (`0` = none, else `100..=2600`).
    pub tx_offset_hz: u16,
    /// Receiver carrier, Hz (`0` = none).
    pub rx_carrier_hz: u32,
    /// Heard RX audio offset, Hz (`0` = none, else `100..=2600`).
    pub rx_offset_hz: u16,
    /// `0` FT8, `1` FT4.
    pub proto: u8,
    /// `0` terrestrial, `1` satellite.
    pub prop: u8,
    /// Stable 5-bit satellite sub-form value (`0` = ground or an unregistered satellite).
    pub submode: u8,
}

impl Qso {
    fn to_radio(&self) -> Result<Ft8Qso, String> {
        let call = |s: &str, which: &str| -> Result<StrBuf<CALL_CAP>, String> {
            let u = s.trim().to_ascii_uppercase();
            if u.is_empty() || u.len() > CALL_CAP || !u.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'/') {
                return Err(format!("{which}: 1-{CALL_CAP} of A-Z, 0-9 and /"));
            }
            Ok(StrBuf::from_bytes(u.as_bytes()))
        };
        let grid = |s: &str, which: &str| -> Result<[u8; 4], String> {
            let u = s.trim().to_ascii_uppercase();
            if u.is_empty() {
                return Ok([0; 4]);
            }
            let b = u.as_bytes();
            if b.len() != 4
                || !(b'A'..=b'R').contains(&b[0])
                || !(b'A'..=b'R').contains(&b[1])
                || !b[2].is_ascii_digit()
                || !b[3].is_ascii_digit()
            {
                return Err(format!("{which}: empty or 4 characters (AA00)"));
            }
            Ok([b[0], b[1], b[2], b[3]])
        };
        let rst = |v: Option<i8>, which: &str| -> Result<i8, String> {
            match v {
                None => Ok(NO_RST),
                Some(n) if (-30..=30).contains(&n) => Ok(n),
                Some(_) => Err(format!("{which}: -30 to 30, or empty")),
            }
        };
        let hz = |v: u16, which: &str| -> Result<u16, String> {
            if v == 0 || (100..=2600).contains(&v) {
                Ok(v)
            } else {
                Err(format!("{which}: 0, or 100 to 2600 Hz"))
            }
        };
        if self.stage > 6 {
            return Err("stage: 0 to 6".into());
        }
        if self.start == 0 {
            return Err("start time is required".into());
        }
        if self.proto > 1 {
            return Err("proto: 0 FT8 or 1 FT4".into());
        }
        if self.prop > 1 {
            return Err("prop: 0 terrestrial or 1 satellite".into());
        }
        if self.submode > 31 {
            return Err("submode: 0 to 31".into());
        }
        if self.prop == FtxProp::Terrestrial as u8 && self.submode != 0 {
            return Err("submode: 0 for terrestrial records".into());
        }
        let q = Ft8Qso {
            start_time: self.start,
            end_time: self.end,
            my_call: call(&self.my_call, "my call")?,
            peer_call: call(&self.peer_call, "their call")?,
            stage: self.stage,
            complete: self.complete,
            rst_sent: rst(self.rst_sent, "RST sent")?,
            rst_rcvd: rst(self.rst_rcvd, "RST rcvd")?,
            my_grid: grid(&self.my_grid, "my grid")?,
            peer_grid: grid(&self.peer_grid, "their grid")?,
            tx_freq_hz: self.tx_freq_hz,
            tx_offset_hz: hz(self.tx_offset_hz, "TX offset")?,
            rx_carrier_hz: self.rx_carrier_hz,
            rx_offset_hz: hz(self.rx_offset_hz, "RX offset")?,
            proto: FtxProto::from_byte(self.proto),
            prop: FtxProp::from_byte(self.prop),
            submode: self.submode,
        };
        if !ft8qso::record_ok(&q) {
            return Err("not a record the radio can store".into());
        }
        Ok(q)
    }
}

fn from_radio(q: &Ft8Qso) -> Qso {
    let grid = |g: &[u8; 4]| if *g == [0; 4] { String::new() } else { String::from_utf8_lossy(g).into_owned() };
    let rst = |n: i8| (n != NO_RST).then_some(n);
    Qso {
        start: q.start_time,
        end: q.end_time,
        my_call: q.my_call.as_str().into(),
        peer_call: q.peer_call.as_str().into(),
        stage: q.stage,
        complete: q.complete,
        rst_sent: rst(q.rst_sent),
        rst_rcvd: rst(q.rst_rcvd),
        my_grid: grid(&q.my_grid),
        peer_grid: grid(&q.peer_grid),
        tx_freq_hz: q.tx_freq_hz,
        tx_offset_hz: q.tx_offset_hz,
        rx_carrier_hz: q.rx_carrier_hz,
        rx_offset_hz: q.rx_offset_hz,
        proto: q.proto as u8,
        prop: q.prop.byte(),
        submode: q.submode,
    }
}

/// The link record, or why the radio would refuse it.
pub fn record(q: &Qso) -> Result<Vec<u8>, String> {
    let r = q.to_radio()?;
    ft8qso::encode_link(&r).map(|b| b.to_vec()).ok_or_else(|| "not a record the radio can store".into())
}

/// A link record back. None when it is not one.
pub fn from_record(b: &[u8]) -> Option<Qso> {
    ft8qso::decode_link(b).as_ref().map(from_radio)
}

/// Why `q` cannot be written, or None.
pub fn check(q: &Qso) -> Option<String> {
    q.to_radio().err()
}

/// ADIF 3 of these QSOs, newest last as a log is usually filed (the argument is newest first, as the radio lists them).
/// FT8 is `<MODE:3>FT8`. FT4 is LoTW's form, `<MODE:4>MFSK` and `<SUBMODE:3>FT4`.
///
/// Satellite records are filed the way LoTW reads one: `PROP_MODE=SAT` when the record's `prop` is satellite, and
/// `SAT_NAME` from its `submode` (the stable sub-form table): 0 writes no name, an unlisted value writes `SAT<n>`.
/// `FREQ` and `BAND` come from `tx_freq_hz` (the uplink on a satellite record); `FREQ_RX` and `BAND_RX` come from
/// `rx_carrier_hz` on satellite records only. A ground record with no `tx_freq_hz` falls back to `rx_carrier_hz`
/// for `FREQ`/`BAND`; a satellite record never files its downlink as `FREQ`.
pub fn adif(newest_first: &[Qso]) -> Result<String, String> {
    if newest_first.iter().any(|q| q.proto > 1) {
        return Err("Export needs every record set to FT8 or FT4.".into());
    }
    let mut out = String::from("ADIF export from Cementite Console\n<ADIF_VER:5>3.1.4\n<PROGRAMID:9>Cementite\n<EOH>\n\n");
    for q in newest_first.iter().rev() {
        let sat = q.prop == FtxProp::Satellite as u8;
        tag(&mut out, "CALL", &q.peer_call);
        tag(&mut out, "STATION_CALLSIGN", &q.my_call);
        match q.proto {
            0 => tag(&mut out, "MODE", "FT8"),
            1 => {
                tag(&mut out, "MODE", "MFSK");
                tag(&mut out, "SUBMODE", "FT4");
            }
            _ => return Err("Export needs every record set to FT8 or FT4.".into()),
        }
        if sat {
            tag(&mut out, "PROP_MODE", "SAT");
            if q.submode != 0 {
                let name = ft8qso::submode_name(q.submode)
                    .map_or_else(|| format!("SAT{}", q.submode), str::to_owned);
                tag(&mut out, "SAT_NAME", &name);
            }
        }
        let (date, on) = civil(q.start);
        tag(&mut out, "QSO_DATE", &date);
        tag(&mut out, "TIME_ON", &on);
        if q.end != 0 {
            tag(&mut out, "TIME_OFF", &civil(q.end).1);
        }
        let freq = if q.tx_freq_hz != 0 {
            q.tx_freq_hz
        } else if sat {
            0
        } else {
            q.rx_carrier_hz
        };
        if freq != 0 {
            tag(&mut out, "FREQ", &megahertz(freq));
            tag(&mut out, "BAND", band(freq));
        }
        if sat && q.rx_carrier_hz != 0 {
            tag(&mut out, "BAND_RX", band(q.rx_carrier_hz));
            tag(&mut out, "FREQ_RX", &megahertz(q.rx_carrier_hz));
        }
        if let Some(n) = q.rst_sent {
            tag(&mut out, "RST_SENT", &format!("{n:+03}"));
        }
        if let Some(n) = q.rst_rcvd {
            tag(&mut out, "RST_RCVD", &format!("{n:+03}"));
        }
        tag(&mut out, "GRIDSQUARE", &q.peer_grid);
        tag(&mut out, "MY_GRIDSQUARE", &q.my_grid);
        tag(&mut out, "QSO_COMPLETE", if q.complete { "Y" } else { "N" });
        out.push_str("<EOR>\n");
    }
    let _ = LINK_LEN;
    Ok(out)
}

fn tag(out: &mut String, name: &str, val: &str) {
    if val.is_empty() {
        return;
    }
    out.push('<');
    out.push_str(name);
    out.push(':');
    out.push_str(&val.len().to_string());
    out.push('>');
    out.push_str(val);
    out.push(' ');
}

fn band(freq_hz: u32) -> &'static str {
    let mhz = freq_hz / 1_000_000;
    match mhz {
        1 => "160m",
        3..=4 => "80m",
        5 => "60m",
        7 => "40m",
        10 => "30m",
        14 => "20m",
        18 => "17m",
        21 => "15m",
        24 => "12m",
        28..=29 => "10m",
        50..=54 => "6m",
        144..=148 => "2m",
        420..=450 => "70cm",
        _ => "",
    }
}

/// A frequency in Hz as ADIF megahertz.
fn megahertz(freq_hz: u32) -> String {
    format!("{:.6}", freq_hz as f64 / 1_000_000.0)
}

/// UTC `YYYYMMDD` and `HHMMSS` of a Unix time.
fn civil(unix: u32) -> (String, String) {
    let days = unix / 86_400;
    let sod = unix % 86_400;
    let (h, m, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    // Howard Hinnant's civil_from_days, shifted to Unix epoch.
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    (format!("{y:04}{mth:02}{d:02}"), format!("{h:02}{m:02}{s:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ground() -> Qso {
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

    fn sat() -> Qso {
        Qso { tx_freq_hz: 145_965_000, rx_carrier_hz: 435_640_000, proto: 1, prop: 1, submode: 1, ..ground() }
    }

    #[test]
    fn record_round_trip_keeps_values() {
        let q = sat();
        let b = record(&q).unwrap();
        assert_eq!(b.len(), LINK_LEN);
        assert_eq!(from_record(&b).unwrap(), q, "every field comes back unchanged");
        assert!(check(&q).is_none());

        // Empty optional parts round-trip too: stage 0, no frequencies, NO_RST, empty grids.
        let bare = Qso {
            end: 0,
            stage: 0,
            complete: false,
            rst_sent: None,
            rst_rcvd: None,
            my_grid: String::new(),
            peer_grid: String::new(),
            tx_freq_hz: 0,
            tx_offset_hz: 0,
            rx_carrier_hz: 0,
            rx_offset_hz: 0,
            proto: 0,
            prop: 0,
            submode: 0,
            ..ground()
        };
        assert!(check(&bare).is_none());
        assert_eq!(from_record(&record(&bare).unwrap()).unwrap(), bare);

        // Calls and grids normalize to upper case on the way in.
        let lower = Qso { my_call: " bg7nzl ".into(), my_grid: "ol63".into(), ..ground() };
        let back = from_record(&record(&lower).unwrap()).unwrap();
        assert_eq!((back.my_call.as_str(), back.my_grid.as_str()), ("BG7NZL", "OL63"));

        // A 53-byte record is not a link record, and decoding it does not panic.
        assert!(from_record(&b[..53]).is_none());
        assert!(from_record(&[]).is_none());
    }

    #[test]
    fn check_follows_the_radio_rules() {
        assert!(check(&ground()).is_none());
        // Not stricter than ferrite's record_ok: stage 0 and zero frequencies are accepted.
        assert!(check(&Qso { stage: 0, tx_freq_hz: 0, rx_carrier_hz: 0, ..ground() }).is_none());
        assert!(check(&Qso { stage: 7, ..ground() }).is_some());
        assert!(check(&Qso { start: 0, ..ground() }).is_some());
        assert!(check(&Qso { proto: 2, ..ground() }).is_some());
        assert!(check(&Qso { prop: 2, ..ground() }).is_some());
        assert!(check(&Qso { prop: 0, submode: 1, ..ground() }).is_some());
        assert!(check(&Qso { prop: 1, submode: 31, ..ground() }).is_none());
        assert!(check(&Qso { prop: 1, submode: 32, ..ground() }).is_some());
        assert!(check(&Qso { tx_offset_hz: 99, ..ground() }).is_some());
        assert!(check(&Qso { tx_offset_hz: 100, ..ground() }).is_none());
        assert!(check(&Qso { tx_offset_hz: 2600, ..ground() }).is_none());
        assert!(check(&Qso { rx_offset_hz: 2601, ..ground() }).is_some());
        assert!(check(&Qso { rst_sent: Some(31), ..ground() }).is_some());
        assert!(check(&Qso { rst_rcvd: Some(-30), ..ground() }).is_none());
        assert!(check(&Qso { my_call: "ABCDEFGHIJKLM".into(), ..ground() }).is_some());
        assert!(check(&Qso { my_grid: "ZZ99".into(), ..ground() }).is_some());
    }

    #[test]
    fn adif_files_the_oldest_first_and_ground_records() {
        let older = ground();
        let newer = Qso { start: 1_700_000_100, end: 1_700_000_145, peer_call: "W2XYZ".into(), ..ground() };
        let text = adif(&[newer, older]).unwrap();
        assert!(text.find("K1ABC").unwrap() < text.find("W2XYZ").unwrap(), "newest first in, oldest first out");

        let text = adif(&[ground()]).unwrap();
        assert!(text.contains("<CALL:5>K1ABC"));
        assert!(text.contains("<STATION_CALLSIGN:6>BG7NZL"));
        assert!(text.contains("<MODE:3>FT8"));
        assert!(!text.contains("SUBMODE"));
        assert!(text.contains("<QSO_DATE:8>20231114"));
        assert!(text.contains("<TIME_ON:6>221320"));
        assert!(text.contains("<RST_SENT:3>-08"));
        assert!(text.contains("<RST_RCVD:3>-12"));
        assert!(text.contains("<GRIDSQUARE:4>FN42"));
        assert!(text.contains("<MY_GRIDSQUARE:4>OL63"));
        assert!(text.contains("<FREQ:9>14.074000"));
        assert!(text.contains("<BAND:3>20m"));
        assert!(text.contains("<QSO_COMPLETE:1>Y"));
        assert!(text.contains("<EOR>"));
        // A ground record has no satellite fields at all.
        assert!(!text.contains("PROP_MODE") && !text.contains("SAT_NAME") && !text.contains("BAND_RX") && !text.contains("FREQ_RX"));

        let ft4 = adif(&[Qso { proto: 1, ..ground() }]).unwrap();
        assert!(ft4.contains("<MODE:4>MFSK"));
        assert!(ft4.contains("<SUBMODE:3>FT4"));
        assert!(!ft4.contains("PROP_MODE"));

        assert!(adif(&[Qso { complete: false, ..ground() }]).unwrap().contains("<QSO_COMPLETE:1>N"));
        assert!(adif(&[Qso { proto: 2, ..ground() }]).is_err());
    }

    #[test]
    fn adif_takes_satellite_fields_from_the_record() {
        let text = adif(&[sat()]).unwrap();
        assert!(text.contains("<MODE:4>MFSK"));
        assert!(text.contains("<SUBMODE:3>FT4"));
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(text.contains("<SAT_NAME:5>RS-44"));
        assert!(text.contains("<FREQ:10>145.965000"));
        assert!(text.contains("<BAND:2>2m"));
        assert!(text.contains("<BAND_RX:4>70cm"));
        assert!(text.contains("<FREQ_RX:10>435.640000"));
        assert!(!text.contains("<BAND:4>70cm"));
        assert!(!text.contains("<FREQ:10>435.640000"));

        // Frequencies come straight from the record, not guessed from the mode or the band.
        let other = Qso { tx_freq_hz: 145_960_000, rx_carrier_hz: 435_645_000, ..sat() };
        let text = adif(&[other]).unwrap();
        assert!(text.contains("<FREQ:10>145.960000"));
        assert!(text.contains("<BAND:2>2m"));
        assert!(text.contains("<FREQ_RX:10>435.645000"));
        assert!(text.contains("<BAND_RX:4>70cm"));

        // No TX frequency on a satellite record: no FREQ/BAND; the downlink is never filed as FREQ.
        let text = adif(&[Qso { tx_freq_hz: 0, ..sat() }]).unwrap();
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(text.contains("<SAT_NAME:5>RS-44"));
        assert!(!text.contains("<FREQ:"));
        assert!(!text.contains("<BAND:"));
        assert!(text.contains("<FREQ_RX:10>435.640000"));
        assert!(text.contains("<BAND_RX:4>70cm"));

        // No RX frequency on a satellite record: no FREQ_RX/BAND_RX.
        let text = adif(&[Qso { rx_carrier_hz: 0, ..sat() }]).unwrap();
        assert!(text.contains("<FREQ:10>145.965000"));
        assert!(text.contains("<BAND:2>2m"));
        assert!(!text.contains("<FREQ_RX:"));
        assert!(!text.contains("<BAND_RX:"));

        // Submode 0: PROP_MODE only, no SAT_NAME.
        let text = adif(&[Qso { submode: 0, ..sat() }]).unwrap();
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(!text.contains("SAT_NAME"));

        // A non-zero submode that is not in the table: SAT<n>.
        let text = adif(&[Qso { submode: 7, ..sat() }]).unwrap();
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(text.contains("<SAT_NAME:4>SAT7"));
    }

    #[test]
    fn adif_falls_back_to_rx_carrier_for_ground_without_tx_freq() {
        let q = Qso { tx_freq_hz: 0, rx_carrier_hz: 7_074_000, ..ground() };
        let text = adif(&[q]).unwrap();
        assert!(text.contains("<FREQ:8>7.074000"));
        assert!(text.contains("<BAND:3>40m"));
        assert!(!text.contains("FREQ_RX"));
        assert!(!text.contains("BAND_RX"));
        assert!(!text.contains("PROP_MODE"));
    }

    #[test]
    fn qso_json_contract_names_and_units() {
        let value = serde_json::to_value(sat()).unwrap();
        let obj = value.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = vec![
            "start", "end", "myCall", "peerCall", "stage", "complete", "rstSent", "rstRcvd", "myGrid", "peerGrid",
            "txFreqHz", "txOffsetHz", "rxCarrierHz", "rxOffsetHz", "proto", "prop", "submode",
        ];
        want.sort_unstable();
        assert_eq!(keys, want);
        assert_eq!(obj["start"], serde_json::json!(1_700_000_000u32));
        assert_eq!(obj["end"], serde_json::json!(1_700_000_045u32));
        assert_eq!(obj["myCall"], serde_json::json!("BG7NZL"));
        assert_eq!(obj["peerCall"], serde_json::json!("K1ABC"));
        assert_eq!(obj["stage"], serde_json::json!(5u8));
        assert_eq!(obj["complete"], serde_json::json!(true));
        assert_eq!(obj["rstSent"], serde_json::json!(-8i8));
        assert_eq!(obj["rstRcvd"], serde_json::json!(-12i8));
        assert_eq!(obj["myGrid"], serde_json::json!("OL63"));
        assert_eq!(obj["peerGrid"], serde_json::json!("FN42"));
        // Frequencies are Hz, not 10 Hz.
        assert_eq!(obj["txFreqHz"], serde_json::json!(145_965_000u32));
        assert_eq!(obj["rxCarrierHz"], serde_json::json!(435_640_000u32));
        assert_eq!(obj["txOffsetHz"], serde_json::json!(1500u16));
        assert_eq!(obj["rxOffsetHz"], serde_json::json!(1420u16));
        assert_eq!(obj["proto"], serde_json::json!(1u8));
        assert_eq!(obj["prop"], serde_json::json!(1u8));
        assert_eq!(obj["submode"], serde_json::json!(1u8));
        for old in ["freq", "txHz", "rxHz", "mode", "doubtful"] {
            assert!(!obj.contains_key(old), "old key {old} is gone");
        }
        let back: Qso = serde_json::from_value(value).unwrap();
        assert_eq!(back, sat());
    }

    #[test]
    fn cfg_round_trip_and_checks() {
        let c = Cfg { grid: " ol63ab ".into(), tx_hz: 1800, hold_tx: true, power: 2, shape: 1 };
        let b = cfg_record(&c).unwrap();
        assert_eq!(b.len(), CFG_LINK_LEN);
        let back = cfg_from_record(&b).unwrap();
        assert_eq!(back, Cfg { grid: "OL63AB".into(), tx_hz: 1800, hold_tx: true, power: 2, shape: 1 });

        let auto = Cfg { grid: "".into(), tx_hz: 1500, hold_tx: false, power: 0, shape: 0 };
        assert_eq!(cfg_from_record(&cfg_record(&auto).unwrap()).unwrap(), auto);

        assert!(cfg_check(&Cfg { grid: "RR73".into(), ..auto.clone() }).is_some());
        assert!(cfg_check(&Cfg { grid: "ZZ99".into(), ..auto.clone() }).is_some());
        assert!(cfg_check(&Cfg { tx_hz: 50, ..auto.clone() }).is_some());
        assert!(cfg_check(&Cfg { power: 3, ..auto.clone() }).is_some());
        assert!(cfg_check(&Cfg { shape: 3, ..auto.clone() }).is_some());

        // A radio from before the shaping byte: its 10-byte record reads as FSK, any other length as none.
        assert_eq!(cfg_from_record(&b[..CFG_LINK_LEN_OLD]).unwrap().shape, 0);
        assert!(cfg_from_record(&b[..CFG_LINK_LEN_OLD - 1]).is_none());
        assert!(cfg_from_record(&b).is_some());

        // Corrupted/shifted grid from a 0.9.9 -> 0.9.10 settings tail shift still parses leniently.
        let mut shifted = [0u8; CFG_LINK_LEN];
        shifted[..6].copy_from_slice(b"L63\0\xdc\x05");
        shifted[6..8].copy_from_slice(&1500u16.to_le_bytes());
        assert_eq!(
            cfg_from_record(&shifted).unwrap(),
            Cfg { grid: "".into(), tx_hz: 1500, hold_tx: false, power: 0, shape: 0 }
        );
    }
}
