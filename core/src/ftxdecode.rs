//! FTX decoder log over the link (`what::FTX_LOG`) and its CSV/JSON export.
//!
//! The radio keeps the decoder's sent and received messages in its FTX log ring, newest first. `READ_MANY` lists
//! the records held, each the variable-length online record of `ferrite_core::ftxlog::encode_link`; `READ` at
//! index 0 gives the 8-byte status (held, lost, capacity). This page is read-only: Console never writes this log.

use crate::lists::parse_many;
use ferrite_core::ftxlog::{self, FtxLog, MODE_FT4, MODE_FT8};
use serde::{Deserialize, Serialize};

/// One decoded FTX message, at the index `READ_MANY` placed it at (0 is the newest).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub index: u16,
    pub utc_slot: u32,
    /// true: received; false: sent.
    pub is_rx: bool,
    /// 0 FT8, 1 FT4.
    pub mode: u8,
    /// Dial frequency, Hz.
    pub freq: u32,
    /// Milliseconds.
    pub dt: i16,
    /// Audio offset, Hz.
    pub offset: u16,
    pub text: String,
}

/// One `READ_MANY` answer: the index to go on from, and the records it held.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub next: u16,
    pub records: Vec<Entry>,
}

/// The FTX log's status record: records held, lost, and the ring's capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub held: u16,
    pub lost: u32,
    pub capacity: u16,
}

fn entry(index: u16, e: &FtxLog) -> Entry {
    Entry {
        index,
        utc_slot: e.utc_slot,
        is_rx: e.is_rx,
        mode: e.mode,
        freq: e.freq,
        dt: e.dt,
        offset: e.offset,
        text: e.text.as_str().into(),
    }
}

/// One FTX log link record at `index`, or None when it does not decode.
pub fn from_record(index: u16, rec: &[u8]) -> Option<Entry> {
    ftxlog::decode_link(rec).map(|e| entry(index, &e))
}

/// A `READ_MANY` answer of `what::FTX_LOG`: `next` and the decoded records, or None when the answer or a record
/// doesn't parse.
pub fn parse_page(rest: &[u8]) -> Option<Page> {
    let (next, recs) = parse_many(rest)?;
    let records = recs.iter().map(|(index, rec)| from_record(*index, rec)).collect::<Option<Vec<_>>>()?;
    Some(Page { next, records })
}

/// The `READ` status record (8 bytes: held u16, lost u32, capacity u16), or None on another length.
pub fn parse_status(rec: &[u8]) -> Option<Status> {
    let s = ftxlog::decode_status(rec)?;
    Some(Status { held: s.held, lost: s.lost, capacity: s.capacity })
}

fn mode_name(mode: u8) -> String {
    match mode {
        MODE_FT8 => "FT8".into(),
        MODE_FT4 => "FT4".into(),
        m => format!("mode {m}"),
    }
}

/// One row as exported: same columns for CSV and JSON.
#[derive(Serialize)]
struct Row<'a> {
    index: u16,
    utc_slot: u32,
    /// "RX" or "TX".
    direction: &'static str,
    mode: String,
    frequency_hz: u32,
    dt_ms: i16,
    offset_hz: u16,
    text: &'a str,
}

impl<'a> Row<'a> {
    fn new(e: &'a Entry) -> Self {
        Row {
            index: e.index,
            utc_slot: e.utc_slot,
            direction: if e.is_rx { "RX" } else { "TX" },
            mode: mode_name(e.mode),
            frequency_hz: e.freq,
            dt_ms: e.dt,
            offset_hz: e.offset,
            text: &e.text,
        }
    }
}

fn quote(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// The entries as a CSV file (RFC 4180 quoting): index, utc_slot, direction, mode, frequency_hz, dt_ms, offset_hz,
/// text.
pub fn csv(entries: &[Entry]) -> String {
    let mut out = String::from("index,utc_slot,direction,mode,frequency_hz,dt_ms,offset_hz,text\r\n");
    for e in entries {
        let r = Row::new(e);
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\r\n",
            r.index,
            r.utc_slot,
            r.direction,
            quote(&r.mode),
            r.frequency_hz,
            r.dt_ms,
            r.offset_hz,
            quote(r.text)
        ));
    }
    out
}

/// The entries as pretty-printed JSON with the same columns as [`csv`].
pub fn json(entries: &[Entry]) -> String {
    let rows: Vec<Row> = entries.iter().map(Row::new).collect();
    serde_json::to_string_pretty(&rows).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radioside::RadioSide;
    use ferrite_core::ftx_qso::StrBuf;
    use ferrite_core::link::{msg, what};
    use ferrite_core::ftxlog::{encode_link, encode_status, LinkStatus, LINK_MAX, STATUS_LEN};

    fn sample() -> Vec<FtxLog> {
        vec![
            FtxLog {
                utc_slot: 123_456,
                is_rx: true,
                mode: MODE_FT4,
                freq: 14_074_000,
                dt: -350,
                offset: 1500,
                text: StrBuf::from_bytes(b"CQ BG7NZL OL63"),
            },
            FtxLog {
                utc_slot: 123_457,
                is_rx: false,
                mode: MODE_FT8,
                freq: 7_074_000,
                dt: 500,
                offset: 742,
                text: StrBuf::from_bytes(b"\"K1ABC\" FN42, 73"),
            },
        ]
    }

    fn link(e: &FtxLog) -> Vec<u8> {
        let mut b = [0u8; LINK_MAX];
        let n = encode_link(e, &mut b).unwrap();
        b[..n].to_vec()
    }

    fn page_bytes(next: u16, recs: &[(u16, &[u8])]) -> Vec<u8> {
        let mut p = next.to_le_bytes().to_vec();
        for (i, r) in recs {
            p.extend(i.to_le_bytes());
            p.push(r.len() as u8);
            p.extend_from_slice(r);
        }
        p
    }

    /// LINK records round-trip through `READ_MANY`'s page format and the status record; CSV and JSON carry every
    /// column and quote the text.
    #[test]
    fn page_status_and_exports_round_trip() {
        let logs = sample();
        let a = link(&logs[0]);
        let b = link(&logs[1]);
        let p = parse_page(&page_bytes(2, &[(0, &a), (1, &b)])).unwrap();
        assert_eq!(p.next, 2);
        assert_eq!(p.records.len(), 2);
        assert_eq!((p.records[0].index, p.records[0].utc_slot, p.records[0].is_rx, p.records[0].mode), (0, 123_456, true, MODE_FT4));
        assert_eq!((p.records[0].freq, p.records[0].dt, p.records[0].offset, p.records[0].text.as_str()), (14_074_000, -350, 1500, "CQ BG7NZL OL63"));
        assert_eq!((p.records[1].index, p.records[1].is_rx, p.records[1].mode, p.records[1].text.as_str()), (1, false, MODE_FT8, "\"K1ABC\" FN42, 73"));
        assert_eq!(parse_page(&page_bytes(0, &[(0, &a[..a.len() - 1])])), None, "short link record refused");
        assert_eq!(parse_page(&[0, 0, 0]), None, "truncated page refused");
        assert_eq!(from_record(0, &a), Some(p.records[0].clone()));

        let s = LinkStatus { held: 2, lost: 7, capacity: 3024 };
        let sb = encode_status(&s);
        assert_eq!(sb.len(), STATUS_LEN);
        assert_eq!(parse_status(&sb), Some(Status { held: 2, lost: 7, capacity: 3024 }));
        assert_eq!(parse_status(&sb[..7]), None);

        let csv = csv(&p.records);
        let mut lines = csv.lines();
        assert_eq!(lines.next().unwrap(), "index,utc_slot,direction,mode,frequency_hz,dt_ms,offset_hz,text");
        assert_eq!(lines.next().unwrap(), "0,123456,RX,FT4,14074000,-350,1500,CQ BG7NZL OL63");
        assert_eq!(lines.next().unwrap(), "1,123457,TX,FT8,7074000,500,742,\"\"\"K1ABC\"\" FN42, 73\"");
        assert_eq!(lines.count(), 0);

        let json = json(&p.records);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let first = &v.as_array().unwrap()[0];
        assert_eq!(first["index"], 0);
        assert_eq!(first["utc_slot"], 123_456);
        assert_eq!(first["direction"], "RX");
        assert_eq!(first["mode"], "FT4");
        assert_eq!(first["frequency_hz"], 14_074_000);
        assert_eq!(first["dt_ms"], -350);
        assert_eq!(first["offset_hz"], 1500);
        assert_eq!(first["text"], "CQ BG7NZL OL63");
    }

    /// The real read path through ferrite's own link session over the in-memory store: the status record and
    /// every page of `READ_MANY` of `what::FTX_LOG`, newest first, as the radio gives them.
    #[test]
    fn reads_through_ferrites_link() {
        let mut r = RadioSide::new();
        let logs = sample();
        *r.store.ftx_log.borrow_mut() = logs.clone();

        let mut p = vec![what::FTX_LOG, 0, 0, 0, 0, 200];
        let (s, rest) = r.ask(msg::READ, &p);
        assert_eq!(s, 0);
        let (total, rec) = crate::records::read_answer(&rest).unwrap();
        assert_eq!((total, rec.len()), (STATUS_LEN as u16, STATUS_LEN));
        assert_eq!(parse_status(rec), Some(Status { held: 2, lost: 0, capacity: crate::radioside::FTX_LOG_CAPACITY }));

        let mut got: Vec<Entry> = Vec::new();
        let mut first = 0u16;
        loop {
            p = vec![what::FTX_LOG];
            p.extend(first.to_le_bytes());
            p.extend(1u16.to_le_bytes());
            let (s, rest) = r.ask(msg::READ_MANY, &p);
            assert_eq!(s, 0);
            let page = parse_page(&rest).unwrap();
            if page.records.is_empty() {
                break;
            }
            assert_eq!(page.records[0].index, first);
            first = page.next;
            got.extend(page.records);
        }
        assert_eq!((first, got.len()), (2, logs.len()), "paged by index to the end");
        assert_eq!(got, vec![entry(0, &logs[0]), entry(1, &logs[1])]);

        // An empty log still reads: no records, status held 0.
        let mut empty = RadioSide::new();
        let (s, rest) = empty.ask(msg::READ_MANY, &[what::FTX_LOG, 0, 0, 2, 0]);
        assert_eq!(s, 0);
        assert_eq!(parse_page(&rest), Some(Page { next: 0, records: Vec::new() }));
    }
}
