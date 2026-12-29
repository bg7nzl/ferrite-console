// The radio's beacon log (`what::BEACON_LOG`, ferrite-core beaconlog.rs): 64-bit little-endian records of beacons
// sent with a real GPS fix. Pure, for the tests.

/** 2026-12-25 00:00:00 UTC, seconds. */
export const EPOCH_S = 1_798_156_800;

const TIME_MAX = 0x3ffffff;
const COORD_MAX = 0x7ffff;

export type BeaconPoint = { time: number; lat: number; lon: number };

/** One 8-byte record decoded: UTC milliseconds and degrees; null for an erased record or any other length. */
export function decodeBeacon(rec: Uint8Array): BeaconPoint | null {
  if (rec.length !== 8) return null;
  const d = new DataView(rec.buffer, rec.byteOffset, rec.byteLength);
  const lo = d.getUint32(0, true);
  const hi = d.getUint32(4, true);
  const slot = hi >>> 6;
  if (slot === TIME_MAX) return null;
  const latq = (hi & 0x3f) * 8192 + (lo >>> 19);
  const lonq = lo & COORD_MAX;
  return {
    time: (EPOCH_S + slot * 5) * 1000,
    lat: (latq * 4096 - 900_000_000) / 1e7,
    lon: (lonq * 8192 - 1_800_000_000) / 1e7,
  };
}
