//! The channel-name pool (`CHANNEL_UTF8.md` section 4): the `FNP1` header and the `NAR1` records.
//!
//! Console builds the pool and the per-channel [`NameRef`] pointers; the radio only reads them at the pointer
//! offsets. This module is the byte layout, not the link session.

use crate::link::crc16;
use crate::names::{self, GlyphRef, NameRef};

/// Pool header length.
pub const HEADER: usize = 32;
/// Pool size on layout 3 `main` (the whole of `FREE`).
pub const CAP_MAIN: u32 = 0x1_8000;
/// Pool size after the FTX log takes its first 16 KB (`rs44-dev` / `ft8-dev`).
pub const CAP_FTX: u32 = 0x1_4000;
/// The name-pool maintenance mark's length.
pub const MARK_LEN: usize = 16;

/// One name in the pool: the raw UTF-8 Console edits, and the shaped glyphs the radio draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolName {
    pub raw: String,
    pub glyphs: Vec<GlyphRef>,
    pub rtl: bool,
}

/// The packed pool and one pointer for each input name, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolBuild {
    pub bytes: Vec<u8>,
    pub refs: Vec<NameRef>,
    pub capacity: u32,
    pub generation: u16,
}

/// Packs `names` from offset 32 after an `FNP1` header, in order. The returned bytes are the used length (header
/// plus records); the header's pool size is `capacity`. `capacity` is [`CAP_MAIN`] or [`CAP_FTX`].
pub fn build(names: &[PoolName], capacity: u32, generation: u16) -> Result<PoolBuild, String> {
    if capacity < HEADER as u32 || capacity > CAP_MAIN {
        return Err(format!("name pool: capacity {capacity} is outside {HEADER}..{CAP_MAIN}"));
    }
    let mut bytes = vec![0u8; HEADER];
    let mut refs = Vec::with_capacity(names.len());
    for n in names {
        let off = u32::try_from(bytes.len()).map_err(|_| "name pool: too big".to_string())?;
        let (rec, r) = names::name_record(off, &n.raw, &n.glyphs, n.rtl)?;
        if bytes.len() + rec.len() > capacity as usize {
            return Err("name pool: full".into());
        }
        bytes.extend_from_slice(&rec);
        refs.push(r);
    }
    bytes[0..4].copy_from_slice(b"FNP1");
    bytes[4] = 1;
    bytes[5] = HEADER as u8;
    bytes[8..12].copy_from_slice(&capacity.to_le_bytes());
    bytes[12..14].copy_from_slice(&generation.to_le_bytes());
    let hc = crc16(&bytes[..28]);
    bytes[28..30].copy_from_slice(&hc.to_le_bytes());
    Ok(PoolBuild { bytes, refs, capacity, generation })
}

/// The pool header's capacity and generation, or why it isn't a good `FNP1` header.
pub fn verify(bytes: &[u8]) -> Result<(u32, u16), String> {
    if bytes.len() < HEADER || &bytes[0..4] != b"FNP1" {
        return Err("name pool: not an FNP1 pool".into());
    }
    if bytes[4] != 1 || bytes[5] as usize != HEADER {
        return Err("name pool: unknown header version".into());
    }
    if crc16(&bytes[..28]) != u16::from_le_bytes([bytes[28], bytes[29]]) {
        return Err("name pool: bad header CRC".into());
    }
    let cap = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if cap < HEADER as u32 || cap > CAP_MAIN {
        return Err(format!("name pool: bad capacity {cap}"));
    }
    Ok((cap, u16::from_le_bytes([bytes[12], bytes[13]])))
}

/// Reads the record at a pointer, checking the record's magic, length, counts and CRC and the pointer's copy of
/// the CRC. None for a bad or truncated record.
pub fn read_record(pool: &[u8], r: &NameRef) -> Option<PoolName> {
    let off = usize::try_from(r.off).ok()?;
    let hdr = pool.get(off..off.checked_add(16)?)?;
    if &hdr[0..4] != b"NAR1" || hdr[4] != 1 {
        return None;
    }
    let size = u16::from_le_bytes([hdr[6], hdr[7]]) as usize;
    let raw_len = u16::from_le_bytes([hdr[8], hdr[9]]) as usize;
    let glyphs = u16::from_le_bytes([hdr[10], hdr[11]]) as usize;
    if size < 16 || !size.is_multiple_of(4) || off + size > pool.len() || raw_len != r.raw_len as usize || glyphs != r.glyphs as usize {
        return None;
    }
    let rec = &pool[off..off + size];
    let crc = u16::from_le_bytes([hdr[12], hdr[13]]);
    if crc != r.crc {
        return None;
    }
    let mut check = rec.to_vec();
    check[12..14].copy_from_slice(&0xFFFFu16.to_le_bytes());
    if crc16(&check) != crc {
        return None;
    }
    let mut gs = Vec::with_capacity(glyphs);
    let mut at: usize = 16;
    for _ in 0..glyphs {
        let g = rec.get(at..at.checked_add(6)?)?;
        gs.push(GlyphRef {
            id: u16::from_le_bytes([g[0], g[1]]),
            adv26: g[2],
            adv22: g[3],
            adv12: g[4],
            flags: g[5],
        });
        at += 6;
    }
    let raw = core::str::from_utf8(rec.get(at..at.checked_add(raw_len)?)?).ok()?.to_string();
    Some(PoolName { raw, glyphs: gs, rtl: hdr[5] & 1 != 0 })
}

/// The 16-byte `FNM1` maintenance mark for a generation, state 1 (the pool is being rewritten).
pub fn mark(generation: u16) -> [u8; MARK_LEN] {
    let mut m = [0u8; MARK_LEN];
    m[0..4].copy_from_slice(b"FNM1");
    m[4] = 1;
    m[6..8].copy_from_slice(&generation.to_le_bytes());
    let c = crc16(&m[..14]);
    m[14..16].copy_from_slice(&c.to_le_bytes());
    m
}

/// The generation in a valid mark, or None when the bytes aren't a good `FNM1` mark (all zeroes / all 0xFF are
/// "not moving").
pub fn mark_generation(m: &[u8; MARK_LEN]) -> Option<u16> {
    if &m[0..4] != b"FNM1" || m[4] != 1 {
        return None;
    }
    if crc16(&m[..14]) != u16::from_le_bytes([m[14], m[15]]) {
        return None;
    }
    Some(u16::from_le_bytes([m[6], m[7]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<PoolName> {
        vec![
            PoolName {
                raw: "北京".into(),
                glyphs: vec![GlyphRef::packed(1, 26, 22, 12), GlyphRef::packed(2, 26, 22, 12)],
                rtl: false,
            },
            PoolName { raw: "Tower".into(), glyphs: vec![GlyphRef::builtin('T' as u16, 15, 13, 7)], rtl: false },
        ]
    }

    #[test]
    fn a_pool_round_trips_and_its_header_checks() {
        let ns = names();
        let b = build(&ns, CAP_FTX, 7).expect("pool");
        assert_eq!(&b.bytes[0..4], b"FNP1");
        assert_eq!(b.bytes[4], 1);
        assert_eq!(b.bytes[5], 32);
        assert_eq!(u32::from_le_bytes(b.bytes[8..12].try_into().unwrap()), CAP_FTX);
        assert_eq!(u16::from_le_bytes([b.bytes[12], b.bytes[13]]), 7);
        assert_eq!(u16::from_le_bytes([b.bytes[28], b.bytes[29]]), crc16(&b.bytes[..28]));
        assert_eq!(b.refs.len(), 2);
        assert_eq!(b.refs[0].off, 32);
        // 16-byte record header + two 6-byte glyphs + 6 bytes of UTF-8, padded to 4 = 36.
        assert_eq!(b.refs[1].off, 32 + 36);
        assert_eq!(b.refs[1].off % 4, 0);
        assert_eq!(verify(&b.bytes), Ok((CAP_FTX, 7)));
        for (n, r) in ns.iter().zip(&b.refs) {
            assert_eq!(read_record(&b.bytes, r).as_ref(), Some(n));
        }
        let mut bad = b.bytes.clone();
        bad[12] ^= 1;
        assert!(verify(&bad).is_err(), "bad header CRC");
    }

    #[test]
    fn a_damaged_record_is_not_read() {
        let ns = names();
        let b = build(&ns, CAP_FTX, 0).expect("pool");
        let mut bad = b.bytes.clone();
        bad[32 + 20] ^= 1;
        assert!(read_record(&bad, &b.refs[0]).is_none());
        let mut r = b.refs[1];
        r.crc ^= 1;
        assert!(read_record(&b.bytes, &r).is_none());
        let mut r = b.refs[0];
        r.off = 30;
        assert!(read_record(&b.bytes, &r).is_none());
    }

    #[test]
    fn a_full_pool_is_refused() {
        let n = PoolName {
            raw: "A".repeat(256),
            glyphs: (0..128).map(|i| GlyphRef::packed(i, 1, 1, 1)).collect(),
            rtl: false,
        };
        let err = build(&[n.clone(), n], 1100, 0).unwrap_err();
        assert!(err.contains("full"), "{err}");
        assert!(build(&[], 8, 0).is_err(), "capacity below the header");
    }

    #[test]
    fn the_mark_has_its_generation_and_crc() {
        let m = mark(9);
        assert_eq!(&m[0..4], b"FNM1");
        assert_eq!(m[4], 1);
        assert_eq!(mark_generation(&m), Some(9));
        let mut bad = m;
        bad[6] ^= 1;
        assert_eq!(mark_generation(&bad), None);
        assert_eq!(mark_generation(&[0; 16]), None);
        assert_eq!(mark_generation(&[0xFF; 16]), None);
    }
}
