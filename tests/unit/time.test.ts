// FR-2/FR-4/§6: shared time protocol wrappers and T1's real last-byte handoff in every transport.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { initSync } from "../../src/core-wasm/core.js";
import {
  P,
  encodeTimeSetRequest,
  loadCore,
  measureTime,
  parseTimeLockedAge,
  parseTimeSetAnswer,
  parseTimeSyncAnswer,
  statusText,
  timeSetPayload,
} from "../../src/lib/core.ts";
import { BridgeTransport } from "../../src/lib/transport/bridge.ts";
import { DemoTransport } from "../../src/lib/transport/demo.ts";
import { NativeTransport } from "../../src/lib/transport/native.ts";
import { WebBluetoothTransport } from "../../src/lib/transport/webbluetooth.ts";
import { WebSerialTransport } from "../../src/lib/transport/webserial.ts";

initSync({ module: readFileSync(new URL("../../src/core-wasm/core_bg.wasm", import.meta.url)) });
await loadCore();

function syncBytes(v: {
  clock_valid: boolean;
  source?: number;
  protected?: boolean;
  age?: bigint | null;
  t2: bigint;
  t3: bigint;
  utc2?: bigint;
  utc3?: bigint;
}): Uint8Array {
  const b = new Uint8Array(43);
  const d = new DataView(b.buffer);
  b[0] = v.clock_valid ? 1 : 0;
  b[1] = v.source ?? 0;
  b[2] = v.protected ? 1 : 0;
  d.setBigUint64(3, v.age ?? 0xffffffffffffffffn, true);
  d.setBigUint64(11, v.t2, true);
  d.setBigUint64(19, v.t3, true);
  d.setBigUint64(27, v.utc2 ?? 0n, true);
  d.setBigUint64(35, v.utc3 ?? 0n, true);
  return b;
}

test("time protocol: messages, caps, lengths and shared encode/decode", () => {
  assert.equal(statusText(11), "gps locked");
  assert.equal(P.msg.TIME_SYNC, 0x67);
  assert.equal(P.msg.TIME_SET, 0x68);
  assert.equal(P.caps.TIME_SYNC, 32);
  assert.deepEqual(P.time, {
    SYNC_ANS_LEN: 43,
    SET_REQ_LEN: 9,
    SET_ANS_LEN: 17,
    ABSOLUTE: 0,
    CORRECTION: 1,
    MIN_MS: 1_577_836_800_000,
    MAX_MS: 4_102_444_800_000,
  });

  // u64 fields leave the core as BigInt: values above 2^53 stay exact.
  const big = 0x0123_4567_89ab_cdefn;
  const a = parseTimeSyncAnswer(
    syncBytes({ clock_valid: true, source: 1, protected: true, age: 1234n, t2: big, t3: big + 7n, utc2: 1_793_542_123_456n, utc3: 1_793_542_123_789n }),
  );
  assert.ok(a);
  assert.equal(a.clock_valid, true);
  assert.equal(a.source, 1);
  assert.equal(a.protected, true);
  assert.equal(a.gps_age_ms, 1234n);
  assert.equal(a.t2_tick, big);
  assert.equal(a.t3_tick, big + 7n);
  assert.equal(a.utc_t2_ms, 1_793_542_123_456n);
  assert.equal(a.utc_t3_ms, 1_793_542_123_789n);
  const invalid = parseTimeSyncAnswer(syncBytes({ clock_valid: false, t2: 1n, t3: 2n }));
  assert.ok(invalid);
  assert.equal(invalid.clock_valid, false);
  assert.equal(invalid.gps_age_ms, null);
  assert.equal(parseTimeSyncAnswer(new Uint8Array(42)), null);

  const set = new Uint8Array(17);
  new DataView(set.buffer).setBigUint64(0, 1_793_542_123_456n, true);
  set[8] = 2;
  new DataView(set.buffer).setBigUint64(9, 6001n, true);
  assert.deepEqual(parseTimeSetAnswer(set), { utc_ms: 1_793_542_123_456n, source: 2, gps_age_ms: 6001n });
  const noAge = set.slice();
  noAge[8] = 0;
  new DataView(noAge.buffer).setBigUint64(9, 0xffffffffffffffffn, true);
  assert.deepEqual(parseTimeSetAnswer(noAge), { utc_ms: 1_793_542_123_456n, source: 0, gps_age_ms: null });
  assert.equal(parseTimeSetAnswer(set.slice(0, 16)), null);

  const locked = new Uint8Array(8);
  new DataView(locked.buffer).setBigUint64(0, 4999n, true);
  assert.equal(parseTimeLockedAge(locked), 4999n);
  new DataView(locked.buffer).setBigUint64(0, 0xffffffffffffffffn, true);
  assert.equal(parseTimeLockedAge(locked), null);
  assert.equal(parseTimeLockedAge(locked.slice(0, 7)), undefined);

  assert.deepEqual(
    [...encodeTimeSetRequest({ mode: "correction", ms: -5n })],
    [1, 0xfb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
  );
  const abs = encodeTimeSetRequest({ mode: "absolute", utc_ms: 1_793_542_123_456n });
  assert.equal(abs[0], 0);
  assert.equal(new DataView(abs.buffer).getBigUint64(1, true), 1_793_542_123_456n);
});

test("time protocol: FR-4 set planner sign and unset half-RTT compensation", () => {
  const now = 1_700_000_000_000;
  // Valid clock: Correction(-offset): radio ahead (+) means correct backwards, and vice versa.
  const plus = timeSetPayload(true, 123.6, 40, now);
  assert.equal(plus[0], 1);
  assert.equal(new DataView(plus.buffer).getBigInt64(1, true), -124n);
  const minus = timeSetPayload(true, -123.6, 40, now);
  assert.equal(minus[0], 1);
  assert.equal(new DataView(minus.buffer).getBigInt64(1, true), 124n);
  // Unset clock: Absolute(computer epoch now + delay/2).
  const unset = timeSetPayload(false, null, 80, now);
  assert.equal(unset[0], 0);
  assert.equal(new DataView(unset.buffer).getBigUint64(1, true), 1_700_000_000_040n);
});

test("time protocol: measureTime computes the known four-timestamp vector and keeps BigInt ticks", () => {
  const origin = 1_700_000_000_000;
  const t1 = 1000;
  const t4 = 1040; // 40 ms RTT
  const radioMs = 10; // 20 ticks at 2000 Hz
  const offset = 2500;
  const rest = syncBytes({
    clock_valid: true,
    source: 1,
    protected: true,
    age: 1234n,
    t2: 400_000n,
    t3: 400_020n,
    utc2: BigInt(origin + t1 + offset),
    utc3: BigInt(origin + t4 + offset),
  });
  const m = measureTime(origin, 2000, [{ t1, t4, rest }]);
  assert.equal(m.clock_valid, true);
  assert.equal(m.source, 1);
  assert.equal(m.protected, true);
  assert.equal(m.gps_age_ms, 1234);
  assert.equal(m.delay_ms, 40 - radioMs);
  assert.equal(m.uncertainty_ms, 15);
  assert.equal(m.offset_ms, offset);
  assert.equal(m.measured_at_ms, origin + 2000);
  assert.equal(m.selected, 0);
  assert.equal(m.samples.length, 1);
  assert.equal(m.samples[0].t1_ms, origin + t1);
  assert.equal(m.samples[0].t4_ms, origin + t4);
  assert.equal(m.samples[0].t2_tick, 400_000n);
  assert.equal(m.samples[0].gps_age_ms, 1234n);

  // clock_valid false: delay only, no fabricated offset.
  const off = measureTime(origin, 2000, [{ t1, t4, rest: syncBytes({ clock_valid: false, t2: 400_000n, t3: 400_020n }) }]);
  assert.equal(off.clock_valid, false);
  assert.equal(off.offset_ms, null);
  assert.equal(off.delay_ms, 30);

  // A negative round-trip delay (RTT 9 ms minus 10 ms radio processing) throws instead of reporting 0.
  assert.throws(
    () =>
      measureTime(origin, 2000, [
        { t1: 100, t4: 109, rest: syncBytes({ clock_valid: true, t2: 400_000n, t3: 400_020n, utc2: BigInt(origin + 100), utc3: BigInt(origin + 109) }) },
      ]),
    /negative measurement delay/,
  );
  // Exactly 0 ms delay stays valid.
  const zero = measureTime(origin, 2000, [
    { t1: 100, t4: 110, rest: syncBytes({ clock_valid: true, t2: 400_000n, t3: 400_020n, utc2: BigInt(origin + 100), utc3: BigInt(origin + 110) }) },
  ]);
  assert.equal(zero.delay_ms, 0);
  assert.equal(zero.uncertainty_ms, 0);
});

/** A port whose writable takes `ms` per write; records the order of writes and last-byte callbacks. */
function serialPort(log: string[], ms = 2) {
  const sent: number[][] = [];
  let locked = false;
  const writable = {
    getWriter() {
      if (locked) throw new TypeError("locked");
      locked = true;
      return {
        async write(b: Uint8Array) {
          log.push(`write-start:${b[0]}`);
          await new Promise((r) => setTimeout(r, ms));
          log.push(`write-done:${b[0]}`);
          sent.push([...b]);
        },
        releaseLock() {
          locked = false;
        },
      };
    },
  };
  return { port: { writable }, sent };
}

test("transport WebSerial: T1 fires after the writer completes, in queue order, never before", async () => {
  const log: string[] = [];
  const { port } = serialPort(log);
  const t = new (WebSerialTransport as unknown as new (p: unknown) => WebSerialTransport)(port);
  await Promise.all([
    t.write(Uint8Array.of(1, 2), () => log.push("t1:1")),
    t.write(Uint8Array.of(3), () => log.push("t1:3")),
  ]);
  assert.deepEqual(log, ["write-start:1", "write-done:1", "t1:1", "write-start:3", "write-done:3", "t1:3"]);
});

test("transport WebSerial: a failed write rejects and does not report a last byte", async () => {
  let fail = true;
  const writable = {
    getWriter() {
      return {
        async write() {
          if (fail) throw new Error("the cable went away");
        },
        releaseLock() {},
      };
    },
  };
  const t = new (WebSerialTransport as unknown as new (p: unknown) => WebSerialTransport)({ writable });
  let called = 0;
  await assert.rejects(t.write(Uint8Array.of(9), () => called++), /went away/);
  assert.equal(called, 0);
  fail = false;
  await t.write(Uint8Array.of(8), () => called++);
  assert.equal(called, 1);
});

/** Records the delays the transport asks `sleep` for, resolving each on the next microtask (no wall wait). */
async function withTimerSpy<T>(fn: () => Promise<T>): Promise<{ result: T; delays: number[] }> {
  const original = globalThis.setTimeout;
  const delays: number[] = [];
  globalThis.setTimeout = ((cb: (...a: unknown[]) => void, ms?: number, ...args: unknown[]) => {
    delays.push(ms ?? 0);
    queueMicrotask(() => cb(...args));
    return 0 as unknown as ReturnType<typeof setTimeout>;
  }) as typeof setTimeout;
  try {
    const result = await fn();
    return { result, delays };
  } finally {
    globalThis.setTimeout = original;
  }
}

test("transport WebBluetooth: T1 after the last piece, 20-byte chunks, inter-piece pacing only (no last sleep)", async () => {
  const events: string[] = [];
  const parts: number[] = [];
  const ch = {
    async writeValueWithoutResponse(b: Uint8Array) {
      parts.push(b.length);
      events.push(`delivered:${b.length}`);
    },
  };
  const t = new (WebBluetoothTransport as unknown as new (d: unknown, c: unknown, s: unknown) => WebBluetoothTransport)({}, ch, {});
  const { delays } = await withTimerSpy(async () => {
    await t.write(Uint8Array.from({ length: 45 }, (_, i) => i), () => events.push("t1"));
    events.push("resolved");
  });
  assert.deepEqual(parts, [20, 20, 5]);
  assert.deepEqual(delays, [25, 25], "only the two gaps between three pieces; none after the last");
  assert.deepEqual(events, ["delivered:20", "delivered:20", "delivered:5", "t1", "resolved"]);

  // Exactly one piece: no pacing at all, T1 on delivery.
  parts.length = 0;
  events.length = 0;
  const one = await withTimerSpy(async () => {
    await t.write(Uint8Array.of(1, 2), () => events.push("t1"));
  });
  assert.deepEqual(parts, [2]);
  assert.deepEqual(one.delays, []);
  assert.deepEqual(events, ["delivered:2", "t1"]);
});

test("transport Native: T1 fires after invoke completes, queued writes never intermix", async () => {
  const events: string[] = [];
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = {
    __TAURI_INTERNALS__: {
      async invoke(cmd: string, args: { bytes: number[] }) {
        assert.equal(cmd, "transport_write");
        events.push(`invoke-start:${args.bytes[0]}`);
        await new Promise((r) => setTimeout(r, 2));
        events.push(`invoke-done:${args.bytes[0]}`);
      },
    },
  };
  try {
    const t = new (NativeTransport as unknown as new (kind: string) => NativeTransport)("cable");
    await Promise.all([
      t.write(Uint8Array.of(1, 2), () => events.push("t1:1")),
      t.write(Uint8Array.of(3), () => events.push("t1:3")),
    ]);
    assert.deepEqual(events, ["invoke-start:1", "invoke-done:1", "t1:1", "invoke-start:3", "invoke-done:3", "t1:3"]);
  } finally {
    if (prevWindow === undefined) delete (globalThis as { window?: unknown }).window;
    else (globalThis as { window?: unknown }).window = prevWindow;
  }
});

test("transport Bridge and Demo: T1 at the equivalent handoff point", async () => {
  const events: string[] = [];
  const prevWs = (globalThis as { WebSocket?: unknown }).WebSocket;
  if (!prevWs) (globalThis as { WebSocket?: unknown }).WebSocket = { OPEN: 1 };
  try {
    const ws = {
      readyState: 1,
      send(b: Uint8Array) {
        events.push(`send:${b[0]}`);
      },
    };
    const bridge = new (BridgeTransport as unknown as new (ws: unknown, url: string) => BridgeTransport)(ws, "ws://test");
    await bridge.write(Uint8Array.of(7), () => events.push("t1:bridge"));
    assert.deepEqual(events, ["send:7", "t1:bridge"]);
    ws.readyState = 3;
    let called = 0;
    await assert.rejects(bridge.write(Uint8Array.of(8), () => called++), /closed/);
    assert.equal(called, 0);
  } finally {
    if (prevWs === undefined) delete (globalThis as { WebSocket?: unknown }).WebSocket;
    else (globalThis as { WebSocket?: unknown }).WebSocket = prevWs;
  }

  events.length = 0;
  const demo = new DemoTransport();
  (demo as unknown as { radio: unknown }).radio = {
    feed(bytes: Uint8Array) {
      events.push(`feed:${bytes[0]}`);
      return Uint8Array.of(9);
    },
    free() {},
  };
  demo.onData = (b) => events.push(`data:${b[0]}`);
  await demo.write(Uint8Array.of(5), () => events.push("t1:demo"));
  await new Promise((r) => setTimeout(r, 20));
  assert.deepEqual(events, ["feed:5", "t1:demo", "data:9"]);
});
