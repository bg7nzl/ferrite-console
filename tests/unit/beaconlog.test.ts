// src/lib/beaconlog.ts: the radio's 64-bit beacon log records (ferrite-core beaconlog.rs).
import { test } from "node:test";
import assert from "node:assert/strict";
import { decodeBeacon, EPOCH_S } from "../../src/lib/beaconlog.ts";

test("beaconlog: the firmware's vector decodes to its time and position", () => {
  const p = decodeBeacon(new Uint8Array([0xa9, 0x76, 0x15, 0xb7, 0xa1, 0x34, 0x01, 0x00]));
  assert.deepEqual(p, { time: 1_798_162_970_000, lat: 231_290_624 / 1e7, lon: 1_133_202_944 / 1e7 });
  assert.equal(EPOCH_S * 1000, 1_798_156_800_000);
});

test("beaconlog: erased records and other lengths decode to null", () => {
  assert.equal(decodeBeacon(new Uint8Array(8).fill(0xff)), null);
  assert.equal(decodeBeacon(new Uint8Array([0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff])), null);
  assert.equal(decodeBeacon(new Uint8Array(7)), null);
  assert.equal(decodeBeacon(new Uint8Array(9)), null);
  assert.equal(decodeBeacon(new Uint8Array()), null);
});
