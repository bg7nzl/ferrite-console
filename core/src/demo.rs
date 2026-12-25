//! A demo radio: answers the link protocol from memory, so Console can be tried (and its UI tested) with no radio.
//! Radio side of the codec is ferrite's own (`link::parse`, `link::build`). It knows `HELLO`, `INFO`, `UI` (with
//! `MORE` pages), `KEY` (keypad, knob; remote PTT is refused), `CMD` (a line of text) and `BAUD`; the rest answers
//! `unknown type`. Its screens are a home with three cards and a small quick menu: a look-alike, not the firmware.
//! Its `HELLO` is protocol 1's (decision 385): every record and message is there, so Console's editors show against
//! it. `STREAM` (LINK-50) streams its own readback, and ferrite's session streams the records. `STATE` (LINK-67)
//! gives its home cards as a state record, nothing scanning, so a write's scan stop (console#112) finds nothing to
//! stop. Tuning, beacons and the clock answer `unknown type`: the demo's screen is its own, not ferrite's.
//!
//! Records are the firmware's own: `READ`, `WRITE`, `DELETE`, `BEGIN` and `END` go to ferrite's link session
//! over an in-memory store ([`crate::radioside`]), seeded with [`demo_set`], so channel programming against the demo
//! meets every check the radio makes. `INFO` counts that store's channels and zones.

use crate::channels::{ChanView, ZoneView};
use crate::plan::Set;
use crate::radioside::RadioSide;
use ferrite_app::chan::ChannelStore;
use ferrite_core::link::{self, key, msg, Status, ANSWER, MAX_PAYLOAD, MAX_WIRE};

/// The UI text a `UI` answer carries at most (as the radio's pages: under the 240-byte payload).
const PAGE: usize = 200;

/// LINK-35.2: the demo's capability byte: no compression, no audio, no line commands.
pub const DEMO_CAPS: u8 = 0;

pub struct DemoRadio {
    /// Ferrite's radio side, for the records.
    side: RadioSide,
    rx: Vec<u8>,
    /// Home (None) or the quick menu (Some(selected row)).
    menu: Option<usize>,
    active: usize,
    freq: [u32; 3],
    frame: u32,
    /// What `MORE` still has to give.
    more: Vec<u8>,
    toast: Option<(&'static str, String)>,
    pub locked: bool,
}

const MENU: [(&str, &str); 6] =
    [("Squelch", "4"), ("TX power", "Mid"), ("Mode", "FM"), ("Tones", "Off"), ("Offset", "0.600"), ("Step", "12.5k")];

impl Default for DemoRadio {
    fn default() -> Self {
        let mut side = RadioSide::new();
        let (zones, chans) = demo_set().parts().unwrap_or_default();
        side.seed(&zones, &chans);
        side.seed_presets(&demo_presets());
        demo_lists(&mut side);
        DemoRadio {
            side,
            rx: Vec::new(),
            menu: None,
            active: 0,
            freq: [14_549_500, 44_647_500, 9_810_000],
            frame: 1,
            more: Vec::new(),
            toast: None,
            locked: false,
        }
    }
}

fn mhz(f: u32) -> String {
    format!("{}.{:05}", f / 100_000, f % 100_000)
}

impl DemoRadio {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes from the PC; the bytes the radio sends back.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for &b in bytes {
            if b != 0 {
                if self.rx.len() < MAX_WIRE {
                    self.rx.push(b);
                }
                continue;
            }
            let mut raw = core::mem::take(&mut self.rx);
            if raw.is_empty() || raw == [3] {
                continue; // a sync, or Ctrl-C then the sync
            }
            let wire = raw.clone();
            match link::parse(&mut raw) {
                Ok(f) => {
                    let (ty, seq, p) = (f.ty, f.seq, f.payload.to_vec());
                    if ty == msg::STREAM {
                        out.extend(self.stream(seq, &p, &wire));
                        continue;
                    }
                    let (status, rest) = match ty {
                        msg::READ
                        | msg::WRITE
                        | msg::READ_MANY
                        | msg::WRITE_MANY
                        | msg::USED
                        | msg::DELETE
                        | msg::BEGIN
                        | msg::END
                        | msg::LOG_READ
                        | msg::SUBSCRIBE => {
                            self.side.ask(ty, &p)
                        }
                        _ => {
                            let (s, r) = self.answer(ty, &p);
                            (s as u8, r)
                        }
                    };
                    let mut pay = vec![status];
                    pay.extend(rest);
                    pay.truncate(MAX_PAYLOAD);
                    let mut w = [0u8; MAX_WIRE];
                    if let Some(n) = link::build(ty | ANSWER, seq, &pay, &mut w) {
                        out.extend_from_slice(&w[..n]);
                    }
                }
                Err(e) => {
                    let mut w = [0u8; MAX_WIRE];
                    if let Some(n) = link::build(e.ty | ANSWER, e.seq, &[Status::BadFrame as u8], &mut w) {
                        out.extend_from_slice(&w[..n]);
                    }
                }
            }
        }
        out
    }

    /// `STREAM` (LINK-50): the readback's pages as one stream, numbered from the request's seq: `STREAM_MORE`
    /// while more follow, `STREAM` for the last. The records' streams are ferrite's own session's (`wire`: the
    /// request as it came). Anything else is `bad argument`, as the radio answers it.
    fn stream(&mut self, seq: u8, p: &[u8], wire: &[u8]) -> Vec<u8> {
        let frame = |ty: u8, seq: u8, pay: &[u8]| {
            let mut w = [0u8; MAX_WIRE];
            link::build(ty | ANSWER, seq, pay, &mut w).map(|n| w[..n].to_vec()).unwrap_or_default()
        };
        match p.first().copied() {
            Some(msg::UI) => {
                self.more = self.readback().into_bytes();
                let mut out = Vec::new();
                for i in 0u8.. {
                    let (_, page) = self.page();
                    let last = page[0] == 0;
                    let mut pay = vec![Status::Ok as u8];
                    pay.extend(page);
                    out.extend(frame(if last { msg::STREAM } else { msg::STREAM_MORE }, seq.wrapping_add(i), &pay));
                    if last {
                        break;
                    }
                }
                out
            }
            Some(msg::READ_MANY | msg::HEARD | msg::MSGS | msg::LOG_READ) => {
                let mut w = wire.to_vec();
                w.push(0);
                self.side.stream(&w)
            }
            _ => frame(msg::STREAM, seq, &[Status::BadArg as u8]),
        }
    }

    fn answer(&mut self, ty: u8, p: &[u8]) -> (Status, Vec<u8>) {
        match ty {
            msg::HELLO => {
                let mut r = vec![link::PROTOCOL, MAX_PAYLOAD as u8, 1];
                push_text(&mut r, "demo");
                r.push(link::build::of(true, true, false));
                r.push(DEMO_CAPS);
                let l = ferrite_core::layout::LAYOUT_VERSION as u8;
                r.extend([l, l]); // LINK-62: the layouts (this firmware's, the chip's)
                let gen = self.side.store.lists_versions().iter().fold(0u32, |a, &v| a.wrapping_add(v));
                r.extend(gen.to_le_bytes()); // LINK-71
                (Status::Ok, r)
            }
            msg::INFO => {
                let mut r = Vec::new();
                push_text(&mut r, "demo");
                r.extend(self.side.store.count().to_le_bytes());
                r.extend(self.side.store.zones().to_le_bytes());
                r.push(self.side.store.presets.borrow().len() as u8);
                r.extend(400u16.to_le_bytes());
                r.push(0);
                push_text(&mut r, "N0CALL");
                r.push(link::build::of(true, true, false));
                r.extend(ferrite_core::uid::bytes([0x3F2A_91C0, 0x7D44_0123, 0x89AB_CDEF]));
                let l = ferrite_core::layout::LAYOUT_VERSION as u8;
                r.extend([l, l]); // LINK-62: the layouts (this firmware's, the chip's)
                (Status::Ok, r)
            }
            msg::UI => {
                self.more = self.readback().into_bytes();
                self.page()
            }
            msg::MORE => self.page(),
            msg::CMD => {
                let line = String::from_utf8_lossy(p).into_owned();
                let mut r = vec![0];
                r.extend(format!("demo radio: no terminal here ({line})\n").bytes());
                (Status::Ok, r)
            }
            msg::BAUD => (Status::Refused, Vec::new()),
            msg::KEY => self.key(p),
            msg::STATE if !p.is_empty() => (Status::BadArg, Vec::new()),
            msg::STATE => (Status::Ok, self.state()),
            _ => (Status::UnknownType, Vec::new()),
        }
    }

    /// `STATE`'s record (LINK-67): the home cards as the readback shows them, Dry TX on, nothing scanning.
    fn state(&self) -> Vec<u8> {
        use ferrite_core::link::state as m;
        let flags = m::DRY | if self.locked { m::LOCKED } else { 0 };
        let mut r = vec![m::VERSION, self.active as u8, flags, 76];
        r.extend(7_900u16.to_le_bytes());
        r.extend([2, 8]); // GPS: a fix, 8 satellites
        r.extend(45_421_500i32.to_le_bytes()); // Ottawa, as the channels
        r.extend((-756_972_000i32).to_le_bytes());
        // flags, channel (0-based), zone, mode (0 FM, 1 NFM), power (0 low, 1 mid), signal, name: the cards' A, B, C
        let slots: [(u8, u16, u16, u8, u8, i16, &str); 3] = [
            (m::OPEN, m::NONE, m::NONE, 0, 1, -73, ""),
            (m::ON_CHANNEL, 11, 0, 1, 0, m::NO_SIGNAL, "Club rpt"),
            (m::BROADCAST, m::NONE, m::NONE, 0, 0, m::NO_SIGNAL, ""),
        ];
        for (i, (f, ch, zone, mode, power, dbm, name)) in slots.into_iter().enumerate() {
            r.push(f);
            r.extend(ch.to_le_bytes());
            r.extend(zone.to_le_bytes());
            r.extend(self.freq[i].to_le_bytes()); // already in 10 Hz
            r.extend([mode, power]);
            r.extend(dbm.to_le_bytes());
            let mut n = [0u8; m::NAME_LEN];
            n[..name.len()].copy_from_slice(name.as_bytes());
            r.extend(n);
        }
        r
    }

    fn page(&mut self) -> (Status, Vec<u8>) {
        let n = self.more.len().min(PAGE);
        let chunk: Vec<u8> = self.more.drain(..n).collect();
        let mut r = vec![(!self.more.is_empty()) as u8];
        r.extend(chunk);
        (Status::Ok, r)
    }

    fn key(&mut self, p: &[u8]) -> (Status, Vec<u8>) {
        let (Some(&code), Some(&action)) = (p.first(), p.get(1)) else {
            return (Status::BadArg, Vec::new());
        };
        if code == key::PTT {
            let mut r = Vec::new();
            r.extend(b"demo radio: no transmit");
            return (
                if action == key::OFF { Status::Ok } else { Status::Invalid },
                if action == key::OFF { Vec::new() } else { r },
            );
        }
        self.frame += 1;
        if code == key::KNOB {
            self.step(action as i8 as i32);
            return (Status::Ok, Vec::new());
        }
        if code > key::LAST_CODE || action > key::LONG {
            return (Status::BadArg, Vec::new());
        }
        if action != key::SHORT && action != key::LONG {
            return (Status::Ok, Vec::new());
        }
        let long = action == key::LONG;
        let Some(k) = ferrite_core::keys::key(code) else {
            return (Status::BadArg, Vec::new());
        };
        use ferrite_core::keys::Key;
        self.toast = None;
        if self.locked && !(k == Key::Hash && long) {
            self.toast = Some(("Locked", "Hold # to unlock".into()));
            return (Status::Ok, Vec::new());
        }
        match (k, self.menu) {
            (Key::Hash, _) if long => {
                self.locked = !self.locked;
                self.toast = Some((if self.locked { "Keys locked" } else { "Keys unlocked" }, String::new()));
            }
            (Key::Menu, None) => self.menu = Some(0),
            (Key::Exit, Some(_)) => self.menu = None,
            (Key::Up, Some(s)) => self.menu = Some((s + MENU.len() - 1) % MENU.len()),
            (Key::Down, Some(s)) => self.menu = Some((s + 1) % MENU.len()),
            (Key::Menu, Some(s)) => self.toast = Some(("Demo", format!("{} can't change here", MENU[s].0))),
            (Key::Up, None) => self.step(1),
            (Key::Down, None) => self.step(-1),
            (Key::Slot, None) => self.active = (self.active + 1) % 3,
            (Key::Digit(d), None) if long => self.toast = Some(("Shortcut", format!("Long {d}"))),
            _ => {}
        }
        (Status::Ok, Vec::new())
    }

    fn step(&mut self, n: i32) {
        match self.menu {
            Some(s) => self.menu = Some((s as i32 + n).rem_euclid(MENU.len() as i32) as usize),
            None => {
                let f = &mut self.freq[self.active];
                *f = (*f as i64 + n as i64 * 1_250).clamp(1_800_000, 99_999_999) as u32;
            }
        }
    }

    /// The readback text, in uistate.rs's shapes.
    pub fn readback(&self) -> String {
        let mut t = String::new();
        let (id, name) = if self.menu.is_some() { ("Quick", "Quick settings") } else { ("Home", "Home") };
        let title = if self.menu.is_some() { "Quick" } else { "" };
        t += &format!("screen {id} \"{name}\" title=\"{title}\"\n");
        let act = (b'A' + self.active as u8) as char;
        t += &format!(
            "state frame={} ago=0 dark=0 locked={} active={act} keyed=- remote=0 mode=off fm=0\n",
            self.frame, self.locked as u8
        );
        t += &format!(
            "bar lock={} scan=0 watch=0 inbox=1 alert=0 gps=fix bt_on=1 bt=1 battery=76 low=0 cutoff=0 dry=1 clock=12:34 utc=0 call=\"\"\n",
            self.locked as u8
        );
        if let Some((h, b)) = &self.toast {
            t += &format!("toast \"{h}\" \"{b}\"\n");
        }
        match self.menu {
            None => {
                let cards = [
                    ("VFO \u{b7} VHF", "RX", "", "FM", "T 88.5", "-", "Mid", "S9", 17, 1, "slot"),
                    ("CH 12 \u{b7} Club", "idle", "Club rpt", "NFM", "", "", "Low", "S0", 0, 0, "slot"),
                    ("VFO \u{b7} FM", "idle", "", "FM", "", "", "No TX", "S0", 0, 0, "slot"),
                ];
                for (i, c) in cards.iter().enumerate() {
                    let slot = (b'A' + i as u8) as char;
                    t += &format!(
                        "card {slot} active={} head=\"{}\" state=\"{}\" freq={} name=\"{}\" mode=\"{}\" tone=\"{}\" shift=\"{}\" power=\"{}\" s=\"{}\" meter={} rx={} scan=0 kind={}\n",
                        (i == self.active) as u8, c.0, c.1, mhz(self.freq[i]), c.2, c.3, c.4, c.5, c.6, c.7, c.8, c.9, c.10
                    );
                }
                t += "hints \"MENU\" \"Quick\" \"#\" \"Status\" \"V/M\" \"Channels\"\n";
            }
            Some(s) => {
                for (i, (n, v)) in MENU.iter().enumerate() {
                    t += &format!("row {} \"{n}\" \"{v}\"{}\n", i + 1, if i == s { " sel" } else { "" });
                }
                t += "hints \"OK\" \"Edit\" \"BACK\" \"Home\"\n";
            }
        }
        t
    }
}

/// The demo radio's channels and zones: a radio's worth around Ottawa, on the bands Ferrite covers.
/// The demo radio's range presets (MENU 0 1 4): 2 m, 70 cm, airband and marine.
pub fn demo_presets() -> Vec<ferrite_app::data::RangePreset> {
    use crate::presets::PresetView;
    [("2 m", "144", "148", "12.5 kHz", "NFM", "Global"), ("70 cm", "430", "450", "25 kHz", "NFM", "Global"), ("Airband", "118", "137", "25 kHz", "AM", "After 3 s"), ("Marine", "156", "162.025", "25 kHz", "FM", "Carrier drop")]
        .iter()
        .enumerate()
        .filter_map(|(i, (name, low, high, step, mode, resume))| {
            let v = PresetView { name: (*name).into(), low: (*low).into(), high: (*high).into(), step: (*step).into(), mode: (*mode).into(), resume: (*resume).into(), ..PresetView::new(i as u8 + 1, name) };
            v.preset().ok()
        })
        .collect()
}

/// The demo's lists, written through ferrite's own link session as Console would: a quick message of the owner's,
/// three waypoints around Ottawa, two DTMF memories, a skip list on the 2 m range, and one event logged.
fn demo_lists(side: &mut RadioSide) {
    use crate::lists::{dtmf_record, preset_skips_record, quick_record, waypoint_record, DtmfMemory, QuickMessage, Waypoint, WAYPOINT_ADD};
    use link::what;
    side.write_one(what::QUICK, 8, &quick_record(&QuickMessage { own: true, text: "At the club tonight, 146.94".into() }));
    for (name, lat, lon, source) in [("Camp Fortune", 455_090_000, -758_590_000, "marked"), ("Club shack", 453_960_000, -757_160_000, "link"), ("VE3RSB-1", 454_240_000, -756_950_000, "aprs")] {
        side.write_one(what::WAYPOINT, WAYPOINT_ADD, &waypoint_record(Some(&Waypoint { name: name.into(), lat, lon, source: source.into() })));
    }
    side.write_one(what::DTMF, 0, &dtmf_record(Some(&DtmfMemory { symbols: "*79#".into(), name: "Link on".into() })));
    side.write_one(what::DTMF, 1, &dtmf_record(Some(&DtmfMemory { symbols: "#79#".into(), name: "Link off".into() })));
    side.write_one(what::PRESET_SKIPS, 0, &preset_skips_record(&[14_439_000, 14_580_000]));
    side.store.log("Net at 8 tonight?");
}

pub fn demo_set() -> Set {
    let zone = |n: u16, name: &str, scan: bool| ZoneView { scan_all: scan, ..ZoneView::new(n, name) };
    #[allow(clippy::type_complexity)]
    let rows: [(u16, &str, &str, &str, &str, &str, &str, &str, Option<u16>); 22] = [
        // number, name, rx MHz, duplex, offset, mode, tx tone, power, zone
        (1, "Calling 2 m", "146.52", "", "", "FM", "off", "Mid", Some(0)),
        (2, "Calling 70 cm", "446.0", "", "", "FM", "off", "Mid", Some(0)),
        (3, "Simplex B", "147.555", "", "", "NFM", "off", "Low", Some(0)),
        (4, "Bench 2 m", "145.495", "", "", "NFM", "off", "Low", Some(0)),
        (5, "Bench 70 cm", "446.475", "", "", "NFM", "off", "Low", Some(0)),
        (10, "North hill", "146.94", "-", "0.6", "FM", "100.0", "High", Some(1)),
        (11, "Club repeater", "443.475", "+", "5.0", "NFM", "100.0", "High", Some(1)),
        (12, "Downtown DCS", "444.2", "+", "5.0", "NFM", "D023N", "Mid", Some(1)),
        (13, "Camp Fortune", "147.15", "+", "0.6", "FM", "100.0", "High", Some(1)),
        (14, "Far east", "145.29", "-", "0.6", "FM", "110.9", "High", Some(1)),
        (30, "Guard", "121.5", "", "", "AM", "off", "Low", Some(2)),
        (31, "Tower", "119.1", "", "", "AM", "off", "Low", Some(2)),
        (32, "ATIS", "132.95", "", "", "AM", "off", "Low", Some(2)),
        (40, "Marine 16", "156.8", "", "", "FM", "off", "High", Some(3)),
        (41, "Marine 68", "156.425", "", "", "FM", "off", "Mid", Some(3)),
        (42, "Marine 72", "156.625", "", "", "FM", "off", "Mid", Some(3)),
        (50, "WX1", "162.55", "", "", "FM", "off", "Low", Some(4)),
        (51, "WX2", "162.4", "", "", "FM", "off", "Low", Some(4)),
        (52, "WX3", "162.475", "", "", "FM", "off", "Low", Some(4)),
        (60, "ISS downlink", "145.8", "", "", "FM", "off", "Low", None),
        (61, "Hotspot", "438.8", "", "", "NFM", "off", "Low", None),
        (62, "Satellite split", "145.8", "split", "437.8", "FM", "67.0", "Low", None),
    ];
    let channels = rows
        .iter()
        .map(|&(n, name, rx, duplex, offset, mode, tone, power, zone)| {
            let mut v = ChanView::new(n, crate::channels::parse_mhz(rx).unwrap_or(14_652_000));
            v.name = name.into();
            v.duplex = duplex.into();
            v.offset = offset.into();
            v.mode = mode.into();
            v.tx_tone = tone.into();
            v.power = power.into();
            v.zone = zone;
            v.rx_only = zone == Some(2) || zone == Some(4);
            v.skip = n == 32;
            v.channel().map(|c| ChanView::of(&c)).unwrap_or(v)
        })
        .collect();
    Set {
        zones: vec![
            zone(1, "Local", true),
            zone(2, "Repeaters", true),
            zone(3, "Air", false),
            zone(4, "Marine", false),
            zone(5, "Weather", false),
        ],
        channels,
    }
}

fn push_text(r: &mut Vec<u8>, s: &str) {
    r.push(s.len() as u8);
    r.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answers::{Hello, Info, TextChunk};
    use crate::session::Session;

    fn ask(r: &mut DemoRadio, s: &mut Session, ty: u8, p: &[u8]) -> (u8, Vec<u8>) {
        let req = s.request(ty, p, 0.0).unwrap();
        let a = s.feed(&r.feed(&req.wire));
        assert_eq!(a.len(), 1);
        assert!(a[0].answers(ty, req.seq), "{ty:02X} {} {:?}", req.seq, a[0]);
        (a[0].status, a[0].rest.clone())
    }

    /// The whole client path against the demo: open, HELLO, INFO, UI in pages, keys and the knob.
    #[test]
    fn session_against_the_demo() {
        let (mut r, mut s) = (DemoRadio::new(), Session::new());
        assert!(r.feed(&Session::opening()).is_empty());
        assert!(r.feed(&s.take_cable(0.0)).is_empty());
        let (st, h) = ask(&mut r, &mut s, msg::HELLO, &crate::answers::hello_payload("test"));
        assert_eq!(st, 0);
        let h = Hello::parse(&h).unwrap();
        assert!(h.may_go_on && h.build.as_ref().unwrap().dry);
        assert!(h.current(), "protocol 1 (decision 385)");
        assert_eq!(h.caps, DEMO_CAPS);
        let l = ferrite_core::layout::LAYOUT_VERSION as u8;
        assert_eq!(h.layouts, Some(crate::answers::Layouts { firmware: l, chip: l }));
        assert!(h.lists_gen.is_some());
        let (_, i) = ask(&mut r, &mut s, msg::INFO, &[]);
        assert_eq!(Info::parse(&i).unwrap().uid_text.unwrap().len(), 23);
        let ui_text = |r: &mut DemoRadio, s: &mut Session| {
            let (_, mut rest) = ask(r, s, msg::UI, &[0]);
            let mut t = String::new();
            loop {
                let c = TextChunk::parse(&rest).unwrap();
                t += &c.text;
                if !c.more {
                    return crate::ui::parse(&t);
                }
                rest = ask(r, s, msg::MORE, &[]).1;
            }
        };
        let ui = ui_text(&mut r, &mut s);
        assert_eq!(ui.cards.len(), 3);
        assert_eq!(ui.cards[0]["freq"], "145.49500");
        ask(&mut r, &mut s, msg::KEY, &crate::keys::knob_payloads(2)[0]);
        assert_eq!(ui_text(&mut r, &mut s).cards[0]["freq"], "145.52000");
        ask(&mut r, &mut s, msg::KEY, &crate::keys::payload("MENU", crate::keys::Action::Short).unwrap());
        let ui = ui_text(&mut r, &mut s);
        assert_eq!((ui.screen.unwrap().id.as_str(), ui.sel), ("Quick", Some(0)));
        let (st, _) = ask(&mut r, &mut s, msg::KEY, &[key::PTT, key::ON, key::ACTIVE]);
        assert_eq!(st, Status::Invalid as u8, "the demo never transmits");
        assert_eq!(ask(&mut r, &mut s, 0x55, &[]).0, Status::UnknownType as u8);
    }

    /// LINK-50: `STREAM` from the demo: its readback's pages, numbered from the request's seq, `STREAM` last, the
    /// same text as `UI` and `MORE` give; a records stream is ferrite's session's; another type `bad argument`.
    #[test]
    fn demo_streams() {
        let (mut r, mut s) = (DemoRadio::new(), Session::new());
        r.feed(&s.take_cable(0.0));
        let stream = |r: &mut DemoRadio, s: &mut Session, p: &[u8]| {
            let req = s.request(msg::STREAM, p, 0.0).unwrap();
            let got = s.feed(&r.feed(&req.wire));
            s.skip(got.len() as u8 + 1);
            for (i, a) in got.iter().enumerate() {
                assert_eq!(a.seq, req.seq.wrapping_add(i as u8));
                let last = if i + 1 == got.len() { msg::STREAM } else { msg::STREAM_MORE };
                assert_eq!(a.ty, last | ANSWER);
            }
            got
        };
        let got = stream(&mut r, &mut s, &[msg::UI, 0]);
        assert!(got.len() > 1, "the readback is more than a page");
        let text: String = got.iter().map(|a| TextChunk::parse(&a.rest).unwrap().text).collect();
        assert_eq!(crate::ui::parse(&text).cards.len(), 3);
        let mut p = vec![msg::READ_MANY, link::what::CHANNEL];
        p.extend(0u16.to_le_bytes());
        p.extend(1000u16.to_le_bytes());
        let got = stream(&mut r, &mut s, &p);
        assert!(got.iter().all(|a| a.status == 0));
        let n: usize = got.iter().map(|a| crate::lists::parse_many(&a.rest).unwrap().1.len()).sum();
        assert_eq!(n, demo_set().channels.len());
        let got = stream(&mut r, &mut s, &[msg::KEY]);
        assert_eq!((got.len(), got[0].status), (1, Status::BadArg as u8));
    }

    /// What protocol 1 always has, from the demo: its lists read back as seeded, a skip list with its preset,
    /// the event log by `LOG_READ`, and `SUBSCRIBE` with the event log's mask taken.
    #[test]
    fn demo_lists_through_the_link() {
        let (mut r, mut s) = (DemoRadio::new(), Session::new());
        r.feed(&s.take_cable(0.0));
        let many = |r: &mut DemoRadio, s: &mut Session, w: u8| {
            let mut p = vec![w];
            p.extend(0u16.to_le_bytes());
            p.extend(300u16.to_le_bytes());
            let (st, rest) = ask(r, s, msg::READ_MANY, &p);
            assert_eq!(st, 0);
            crate::lists::parse_many(&rest).unwrap().1
        };
        let wps = many(&mut r, &mut s, link::what::WAYPOINT);
        assert_eq!(wps.len(), 3);
        assert_eq!(crate::lists::waypoint_from_record(&wps[0].1).unwrap().name, "VE3RSB-1", "newest first");
        assert_eq!(many(&mut r, &mut s, link::what::DTMF).len(), 2);
        let q = many(&mut r, &mut s, link::what::QUICK);
        assert!(crate::lists::quick_from_record(&q[8].1).unwrap().own);
        let sk = many(&mut r, &mut s, link::what::PRESET_SKIPS);
        assert_eq!((sk.len(), sk[0].0), (1, 0));
        let (st, rest) = ask(&mut r, &mut s, msg::LOG_READ, &crate::log::read_payload(u32::MAX, 0));
        assert_eq!(st, 0);
        assert_eq!(crate::log::parse_page(&rest).unwrap().records.len(), 1);
        let (st, _) = ask(&mut r, &mut s, msg::SUBSCRIBE, &crate::aprs::subscribe_payload(link::event::SUB_LOG, 0, false, false));
        assert_eq!(st, 0);
    }

    /// The demo's records are ferrite's: its set reads back through the link as built, and INFO counts it.
    #[test]
    fn demo_records() {
        let (mut r, mut s) = (DemoRadio::new(), Session::new());
        r.feed(&s.take_cable(0.0));
        let set = demo_set();
        assert!(set.parts().is_ok());
        assert!(crate::plan::plan(&set, &set).problems.is_empty());
        let i = Info::parse(&ask(&mut r, &mut s, msg::INFO, &[]).1).unwrap();
        assert_eq!((i.channels as usize, i.zones as usize), (set.channels.len(), set.zones.len()));
        assert_eq!(read_set(&mut r, &mut s), set);
    }

    /// The set the demo holds, read through the link as Console reads it.
    fn read_set(r: &mut DemoRadio, s: &mut Session) -> Set {
        let i = Info::parse(&ask(r, s, msg::INFO, &[]).1).unwrap();
        let mut zones = Vec::new();
        for z in 0..i.zones {
            let mut p = vec![link::what::ZONE];
            p.extend(z.to_le_bytes());
            p.extend(1u16.to_le_bytes());
            let (st, rest) = ask(r, s, msg::READ_MANY, &p);
            assert_eq!(st, 0);
            zones.push(rest[5..5 + rest[4] as usize].to_vec());
        }
        let mut chans = Vec::new();
        for n in 0..1000u16 {
            let mut p = vec![link::what::CHANNEL];
            p.extend(n.to_le_bytes());
            p.extend(1u16.to_le_bytes());
            let (st, rest) = ask(r, s, msg::READ_MANY, &p);
            if st == 0 && rest.len() > 2 {
                chans.push(rest[5..5 + rest[4] as usize].to_vec());
            }
        }
        let (back, bad) = Set::from_records(&zones, &chans);
        assert!(bad.is_empty());
        back
    }

    /// console#112: a write to the demo as Console's write dialog runs it. The scan stop first (LINK-67's state:
    /// nothing scanning, so no `TUNE`), then the plan's `BEGIN`, every op and `END`, all answered; the demo then
    /// holds the set written.
    #[test]
    fn demo_takes_a_whole_write() {
        let (mut r, mut s) = (DemoRadio::new(), Session::new());
        r.feed(&s.take_cable(0.0));
        let (st, rec) = ask(&mut r, &mut s, msg::STATE, &[]);
        assert_eq!(st, 0, "the scan stop's state read");
        let now = crate::state::parse(&rec).expect("a state record this Console reads");
        assert!(now.slots.iter().all(|sl| !sl.scanning) && now.dry_tx);
        assert_eq!((now.slots[0].hz, now.slots[1].channel), (145_495_000, Some(12)), "as the cards show");
        assert_eq!(ask(&mut r, &mut s, msg::STATE, &[1]).0, Status::BadArg as u8);
        let base = read_set(&mut r, &mut s);
        let mut want = base.clone();
        for c in want.channels.iter_mut().take(3) {
            c.name = format!("Demo {}", c.number);
        }
        want.channels.pop();
        let p = crate::plan::plan(&base, &want);
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert!(!p.ops.is_empty());
        assert_eq!(ask(&mut r, &mut s, msg::BEGIN, &p.begin).0, 0);
        for op in &p.ops {
            for pl in &op.payloads {
                // channels and zones by WRITE_MANY, as Console sends them (LINK-21, LINK-41)
                let (st, _) = match crate::plan::many_body(op.msg, pl) {
                    Some(b) => ask(&mut r, &mut s, msg::WRITE_MANY, &b),
                    None => ask(&mut r, &mut s, op.msg, pl),
                };
                assert_eq!(st, 0, "{} {} {}", op.kind, op.what, op.number);
            }
        }
        assert_eq!(ask(&mut r, &mut s, msg::END, &[]).0, 0);
        assert_eq!(read_set(&mut r, &mut s), want);
    }
}
