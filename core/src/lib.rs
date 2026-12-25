//! # ferrite-console-core
//!
//! Ferrite Console's protocol core, the PC side of Ferrite's link protocol (manual chapter 29, Appendix "Link
//! protocol v1"). It mirrors `ferrite/tools/ferrite_link.py`, the reference client, and reuses ferrite's own code
//! for everything the radio and the PC must agree on: the frame codec, message and status numbers
//! (`ferrite_core::link`), the key codes (`ferrite_core::keys`) and the unique ID's text (`ferrite_core::uid`).
//!
//! It is sans-I/O: [`session::Session`] turns requests into wire bytes and wire bytes into answers, and the caller
//! moves the bytes (Web Serial and Web Bluetooth in the browser through the `wasm` crate; native transports in the
//! Tauri app later). Time comes in as milliseconds from the caller, so the same code runs everywhere.
//!
//! - [`session`]: framing, sequence numbers, the cable's sync byte, answer matching.
//! - [`answers`]: `HELLO`, `INFO`, `SLOT` and text (`UI`, `CMD`, `MORE`) answers; status names; the build byte.
//! - [`ui`]: the UI readback's lines (LINK-19) as a structure the Live View draws.
//! - [`keys`]: key names to stock key codes, `KEY` and knob payloads (never PTT).
//! - [`uid`]: the unique ID as About shows it.
//! - [`records`]: `READ`/`WRITE`/`DELETE`/`BEGIN`/`END` payloads, for channel and zone programming (phase 2).
//! - [`presets`]: range presets (MENU 0 1 4) over the link, their checks and write plan.
//! - [`library`]: the "Add channels" library: fixed sets, airports and TAFL sites near a place, as channels.
//! - [`settings`]: the radio-wide settings record as the menu shows it (Radio Settings).
//! - [`aprs`]: the heard list, messages, sending one, and the events a subscription brings (LINK-44 – LINK-46).
//! - [`aprs_settings`]: the APRS record as MENU 0 5 shows it (LINK-43), changed and checked as the settings are.
//! - [`log`]: the event log (`LOG_READ`, LINK-42) for the Activity Log.
//! - [`lists`]: the quick messages, waypoints and DTMF memories over the link (LINK-54 – LINK-56).
//! - [`ftxdecode`]: the FTX decoder log (`what::FTX_LOG`), read only, with CSV and JSON exports.
//! - [`ftx_records`]: FTX QSO log backups and restores, reading every past record format and converting to the current one.
//! - [`liveview`]: Live View from the radio's compact UI events (LINK-47, LINK-48), for Bluetooth.
//! - [`migrate`]: an update's move of the radio's data to another SPI flash layout (LINK-59 – LINK-62): the PC's
//!   copy, layout 2 to 3, and the raw writes in their safe order.
//! - [`firmware`]: Firmware Update: the `.btf` checks and the stock bootloader's frames (tools/btf.py, flash.py).
//! - [`install`]: the Install page: the reader backup (fdump), the SSB patch, back to stock (`STOCK_RESTORE`).
//! - [`signature`]: release images' minisign signatures, checked with Ferrite's public key.
//! - [`demo`]: a demo radio answering from memory, for trying Console without a radio.
//! - [`timing`]: the reference client's time-outs and pacing, in one place.
//! - [`time`]: FR-2/FR-4's precise clock measurement and explicit manual setting (shared `TIME_SYNC`/`TIME_SET`).
//! - [`sats`]: satellite mode's satellites (LINK-63 – LINK-65): sats.json into records, the info record, SAT-21's rule.
//! - [`wmm`]: the World Magnetic Model WMM2025, for the declination written with the satellites (SAT-18).
//! - [`arrange`]: the channel table renumbered, a channel inserted, several moved together (console#55, #104).
//! - [`zonecap`]: a zone holds 256 channels at most (CHAN-35): the counts, the refusal, and splitting a long list.
//! - [`tianmap`]: the Tianditu tile zip's shapefile layers into the five map layers (`tianmap/work/*.py`).

pub mod acars_own;
pub mod airlines;
pub mod answers;
pub mod aprs;
pub mod audio;
pub mod aprs_settings;
pub mod channels;
pub mod arrange;
pub mod chirp;
#[cfg(test)]
mod chirp_fuzz;
#[cfg(test)]
mod fuzz;
pub mod crossband;
#[cfg(test)]
mod codeplug_example;
pub mod demo;
pub mod ffw;
pub mod firmware;
pub mod fontpack;
pub mod install;
pub mod keys;
pub mod library;
pub mod lists;
pub mod ft8qso;
pub mod ftxdecode;
pub mod ftx_records;
pub mod liveview;
pub mod log;
pub mod merge;
pub mod migrate;
pub mod namepool;
pub mod names;
pub mod plan;
pub mod presets;
pub mod radioside;
pub mod records;
pub mod satmap;
pub mod sats;
pub mod session;
pub mod settings;
pub mod shape;
pub mod signature;
pub mod state;
pub mod time;
pub mod timing;
pub mod tianmap;
pub mod tmap;
pub mod ui;
pub mod uid;
pub mod wmm;
pub mod zonecap;

/// The protocol numbers, re-exported from ferrite so callers don't need a second dependency.
pub use ferrite_core::{layout, link};
