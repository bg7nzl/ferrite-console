//! FTX QSO records over the link (`what::FTX_QSO`) and an ADIF export of that list.
//!
//! The radio keeps the log in flash. Console reads every record, edits that copy, then writes it back as a whole:
//! one empty record clears the log, and each record after it is appended, oldest first.

use ferrite_app::ftx_sat::{self, RS44_PROFILE};
use ferrite_core::ftx_qso::{
    self as ft8qso, FtxCfg as Ft8Cfg, FtxQso as Ft8Qso, LogMode, StrBuf, CALL_CAP, CFG_LINK_LEN, CFG_LINK_LEN_OLD,
    LINK_LEN, NO_RST, TX_DELTA_MAX_HZ, TX_DELTA_MIN_HZ,
};
use ferrite_core::sat::{Kind, Transponder};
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
    pub stage: u8,
    pub doubtful: bool,
    pub rst_sent: Option<i8>,
    pub rst_rcvd: Option<i8>,
    pub my_grid: String,
    pub peer_grid: String,
    /// 10 Hz units, as the radio stores a frequency.
    pub freq: u32,
    pub tx_hz: u16,
    pub rx_hz: u16,
    /// `0` FT8, `1` FT4. `2..=14` are reserved and round-trip. `15` (all ones) is unset and cannot be written back.
    pub mode: u8,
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
        if !(1..=6).contains(&self.stage) {
            return Err("stage: 1 to 6".into());
        }
        if self.start == 0 || (self.end != 0 && self.end < self.start) {
            return Err("start time is required, and the end is not before it".into());
        }
        if self.mode == 0x0F {
            return Err("mode: unset. Choose FT8 or FT4, then write the log back".into());
        }
        if self.mode > 0x0E {
            return Err("mode: 0 FT8, 1 FT4, or 2-14".into());
        }
        Ok(Ft8Qso {
            start_time: self.start,
            end_time: self.end,
            my_call: call(&self.my_call, "my call")?,
            peer_call: call(&self.peer_call, "their call")?,
            stage: self.stage,
            doubtful: self.doubtful,
            rst_sent: rst(self.rst_sent, "RST sent")?,
            rst_rcvd: rst(self.rst_rcvd, "RST rcvd")?,
            my_grid: grid(&self.my_grid, "my grid")?,
            peer_grid: grid(&self.peer_grid, "their grid")?,
            freq: self.freq,
            tx_hz: hz(self.tx_hz, "TX Hz")?,
            rx_hz: hz(self.rx_hz, "RX Hz")?,
            mode: LogMode::from_nibble(self.mode),
        })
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
        doubtful: q.doubtful,
        rst_sent: rst(q.rst_sent),
        rst_rcvd: rst(q.rst_rcvd),
        my_grid: grid(&q.my_grid),
        peer_grid: grid(&q.peer_grid),
        freq: q.freq,
        tx_hz: q.tx_hz,
        rx_hz: q.rx_hz,
        mode: q.mode.nibble(),
    }
}

/// The link record, or why the radio would refuse it.
pub fn record(q: &Qso) -> Result<Vec<u8>, String> {
    Ok(ft8qso::encode_link(&q.to_radio()?).to_vec())
}

/// A link record back. None when it is not one.
pub fn from_record(b: &[u8]) -> Option<Qso> {
    ft8qso::decode_link(b).as_ref().map(from_radio)
}

/// Why `q` cannot be written, or None.
pub fn check(q: &Qso) -> Option<String> {
    q.to_radio().err()
}

/// RS-44's standard pair (145.965 / 435.640 MHz), the one the radio's RS44 screen asks for. Used when the radio's own
/// satellite list wasn't read, or holds no pair its FTX item works.
const RS44_STANDARD: Transponder = Transponder { up: 14_596_500, down: 43_564_000, tone: 0, arm: 0, kind: Kind::Voice };

/// RS-44's transponder pair as the radio's satellite list holds it: the first transponder its FTX item works
/// (`ftx_sat::valid_pair`: both sides inside the 2 m uplink and 70 cm downlink bands, summing to the profile's
/// 581.605 MHz). `tps` are `[up, down]` in Hz, as `sats::TpRow` gives them. None when the list has none.
pub fn rs44_pair(tps: &[[u64; 2]]) -> Option<Transponder> {
    let f = |hz: u64| u32::try_from(hz / 10).ok();
    tps.iter()
        .filter_map(|&[up, down]| Some(Transponder { up: f(up)?, down: f(down)?, ..Transponder::default() }))
        .find(|&tp| ftx_sat::valid_pair(&RS44_PROFILE, tp))
}

/// The uplink of a record the radio logged on RS-44's FT4 item, or None for any other record. Such a record keeps the
/// downlink dial (`ftx_sat::dial_down`, one of the item's dials 1 kHz apart); the inverting transponder puts the
/// nominal uplink at the pair's sum minus that dial (`ftx_sat::UplinkPlan::up_dial`).
fn rs44_uplink(q: &Qso, pair: Transponder) -> Option<u32> {
    if q.mode != 1 {
        return None;
    }
    let lo = ftx_sat::dial_down(&RS44_PROFILE, pair, 0)?;
    let hi = ftx_sat::dial_down(&RS44_PROFILE, pair, RS44_PROFILE.sub_count - 1)?;
    (lo..=hi).contains(&q.freq).then(|| RS44_PROFILE.sum_10 - q.freq)
}

/// ADIF 3 of these QSOs, newest last as a log is usually filed (the argument is newest first, as the radio lists them).
/// FT8 is `<MODE:3>FT8`. FT4 is LoTW's form, `<MODE:4>MFSK` and `<SUBMODE:3>FT4`. Mode 15 is unset.
///
/// `pair` is RS-44's transponder pair as the radio's satellite list holds it ([`rs44_pair`]), None when it wasn't read
/// (the standard pair is used then). A record of RS-44's FT4 item is filed as the satellite QSO it is, the way LoTW
/// reads one: `PROP_MODE` and `SAT_NAME`, what the station transmitted (the uplink) in `FREQ` and `BAND`, what it
/// received (the downlink the record keeps) in `FREQ_RX` and `BAND_RX`.
pub fn adif(newest_first: &[Qso], pair: Option<Transponder>) -> Result<String, String> {
    if newest_first.iter().any(|q| q.mode == 0x0F) {
        return Err("Set FT8 or FT4 on each unset record and write it back before exporting.".into());
    }
    if newest_first.iter().any(|q| q.mode > 1) {
        return Err("Export needs every record set to FT8 or FT4.".into());
    }
    let pair = pair.unwrap_or(RS44_STANDARD);
    let mut out = String::from("ADIF export from Cementite Console\n<ADIF_VER:5>3.1.4\n<PROGRAMID:9>Cementite\n<EOH>\n\n");
    for q in newest_first.iter().rev() {
        let uplink = rs44_uplink(q, pair);
        tag(&mut out, "CALL", &q.peer_call);
        tag(&mut out, "STATION_CALLSIGN", &q.my_call);
        match q.mode {
            0 => tag(&mut out, "MODE", "FT8"),
            1 => {
                tag(&mut out, "MODE", "MFSK");
                tag(&mut out, "SUBMODE", "FT4");
            }
            _ => return Err("Export needs every record set to FT8 or FT4.".into()),
        }
        if uplink.is_some() {
            tag(&mut out, "PROP_MODE", "SAT");
            tag(&mut out, "SAT_NAME", RS44_PROFILE.name);
        }
        let (date, on) = civil(q.start);
        tag(&mut out, "QSO_DATE", &date);
        tag(&mut out, "TIME_ON", &on);
        if q.end != 0 {
            tag(&mut out, "TIME_OFF", &civil(q.end).1);
        }
        match uplink {
            Some(up) => {
                tag(&mut out, "FREQ", &megahertz(up));
                tag(&mut out, "BAND", band(up));
                tag(&mut out, "BAND_RX", band(q.freq));
                tag(&mut out, "FREQ_RX", &megahertz(q.freq));
            }
            None => {
                tag(&mut out, "FREQ", &megahertz(q.freq));
                tag(&mut out, "BAND", band(q.freq));
            }
        }
        if let Some(n) = q.rst_sent {
            tag(&mut out, "RST_SENT", &format!("{n:+03}"));
        }
        if let Some(n) = q.rst_rcvd {
            tag(&mut out, "RST_RCVD", &format!("{n:+03}"));
        }
        tag(&mut out, "GRIDSQUARE", &q.peer_grid);
        tag(&mut out, "MY_GRIDSQUARE", &q.my_grid);
        tag(&mut out, "QSO_COMPLETE", if q.doubtful { "N" } else { "Y" });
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

fn band(freq: u32) -> &'static str {
    let mhz = freq / 100_000;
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

/// A frequency in the radio's 10 Hz units as ADIF megahertz.
fn megahertz(freq: u32) -> String {
    format!("{:.5}", freq as f64 / 100_000.0)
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

    fn one() -> Qso {
        Qso {
            start: 1_700_000_000,
            end: 1_700_000_045,
            my_call: "bg7nzl".into(),
            peer_call: "K1ABC".into(),
            stage: 5,
            doubtful: false,
            rst_sent: Some(-8),
            rst_rcvd: Some(-12),
            my_grid: "ol63".into(),
            peer_grid: "FN42".into(),
            freq: 1_400_000 + 7_400,
            tx_hz: 1500,
            rx_hz: 1420,
            mode: 0,
        }
    }

    #[test]
    fn record_round_trip_uppercases() {
        let b = record(&one()).unwrap();
        let q = from_record(&b).unwrap();
        assert_eq!((q.my_call.as_str(), q.peer_call.as_str(), q.my_grid.as_str()), ("BG7NZL", "K1ABC", "OL63"));
        assert_eq!((q.rst_sent, q.rst_rcvd, q.stage, q.doubtful, q.mode), (Some(-8), Some(-12), 5, false, 0));
        assert!(check(&Qso { stage: 0, ..one() }).is_some());
        assert!(check(&Qso { mode: 16, ..one() }).is_some());
        assert!(check(&Qso { mode: 15, ..one() }).is_some(), "all-ones is unset and cannot be written back");
        let kept = from_record(&record(&Qso { mode: 2, ..one() }).unwrap()).unwrap();
        assert_eq!(kept.mode, 2);
        let mut old_bytes = record(&one()).unwrap();
        old_bytes[52] = 0x0F;
        assert_eq!(from_record(&old_bytes).unwrap().mode, 15, "an old record still reads as unset");
    }

    #[test]
    fn adif_files_the_oldest_first() {
        let text = adif(&[one()], None).unwrap();
        assert!(text.contains("<CALL:5>K1ABC"));
        assert!(text.contains("<MODE:3>FT8"));
        assert!(!text.contains("SUBMODE"));
        let ft4 = adif(&[Qso { mode: 1, ..one() }], None).unwrap();
        assert!(ft4.contains("<MODE:4>MFSK"));
        assert!(ft4.contains("<SUBMODE:3>FT4"));
        assert!(adif(&[Qso { mode: 15, ..one() }], None).is_err());
        assert!(text.contains("<QSO_DATE:8>20231114"));
        assert!(text.contains("<TIME_ON:6>221320"));
        assert!(text.contains("<RST_SENT:3>-08"));
        assert!(text.contains("<BAND:3>20m"));
        assert!(text.contains("<QSO_COMPLETE:1>Y"));
        assert!(text.contains("<EOR>"));
        // A ground record is filed as it was: no satellite fields.
        assert!(!text.contains("PROP_MODE") && !text.contains("BAND_RX") && !text.contains("FREQ_RX"));
    }

    /// A record the radio logged on RS-44's FT4 item at the middle of its downlink (435.640 MHz).
    fn rs44() -> Qso {
        Qso { mode: 1, freq: 43_564_000, ..one() }
    }

    #[test]
    fn adif_files_an_rs44_record_as_a_satellite_qso() {
        let text = adif(&[rs44()], None).unwrap();
        assert!(text.contains("<MODE:4>MFSK"));
        assert!(text.contains("<SUBMODE:3>FT4"));
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(text.contains("<SAT_NAME:5>RS-44"));
        // What the station transmitted (the uplink) in FREQ and BAND, what it received (the downlink the record
        // keeps) in FREQ_RX and BAND_RX: the way LoTW reads a satellite QSO.
        assert!(text.contains("<FREQ:9>145.96500"));
        assert!(text.contains("<BAND:2>2m"));
        assert!(text.contains("<BAND_RX:4>70cm"));
        assert!(text.contains("<FREQ_RX:9>435.64000"));
        assert!(!text.contains("<BAND:4>70cm"));

        // The item's dials run from 30 kHz below the pair's downlink to 27 kHz above it.
        assert!(adif(&[Qso { freq: 43_561_000, ..rs44() }], None).unwrap().contains("<FREQ:9>145.99500"));
        assert!(adif(&[Qso { freq: 43_566_700, ..rs44() }], None).unwrap().contains("<FREQ:9>145.93800"));
        for outside in [43_560_900, 43_566_800] {
            let text = adif(&[Qso { freq: outside, ..rs44() }], None).unwrap();
            assert!(!text.contains("PROP_MODE"));
            assert!(text.contains("<BAND:4>70cm"));
        }
        // The item is FT4's alone: an FT8 record on that frequency is a ground one.
        let ft8 = adif(&[Qso { mode: 0, ..rs44() }], None).unwrap();
        assert!(!ft8.contains("PROP_MODE"));
        assert!(ft8.contains("<BAND:4>70cm"));
    }

    #[test]
    fn adif_takes_rs44s_pair_from_the_radios_list() {
        let standard = Some(Transponder { up: 14_596_500, down: 43_564_000, ..Transponder::default() });
        assert_eq!(rs44_pair(&[[145_965_000, 435_640_000]]), standard);
        assert_eq!(rs44_pair(&[]), None);
        assert_eq!(rs44_pair(&[[0, 435_640_000]]), None, "receive only");
        assert_eq!(rs44_pair(&[[145_935_000, 435_605_000]]), None, "the old beacon pair doesn't sum to the profile's");
        assert_eq!(rs44_pair(&[[145_965_000, 1_000_000]]), None, "outside the bands");
        assert_eq!(
            rs44_pair(&[[145_935_000, 435_605_000], [145_960_000, 435_645_000], [145_965_000, 435_640_000]]),
            Some(Transponder { up: 14_596_000, down: 43_564_500, ..Transponder::default() }),
            "the first one the FTX item works"
        );

        // The radio's own pair (145.960 / 435.645, the same 581.605 sum), not the standard one: its dials start
        // 5 kHz higher, so 435.670 is one of them, and isn't one of the standard pair's.
        let pair = rs44_pair(&[[145_960_000, 435_645_000]]);
        let text = adif(&[Qso { freq: 43_567_000, ..rs44() }], pair).unwrap();
        assert!(text.contains("<PROP_MODE:3>SAT"));
        assert!(text.contains("<FREQ:9>145.93500"));
        assert!(text.contains("<FREQ_RX:9>435.67000"));
        let text = adif(&[Qso { freq: 43_567_000, ..rs44() }], None).unwrap();
        assert!(!text.contains("PROP_MODE"));
        assert!(text.contains("<BAND:4>70cm"));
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
