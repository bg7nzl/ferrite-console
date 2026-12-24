// FR-2/FR-4/§6: Link's five-sample measurement, real T1/T4 pairing and retry rules, and explicit manual setting.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { initSync } from "../../src/core-wasm/core.js";
import {
  P,
  loadCore,
  parseTimeLockedAge,
  parseTimeSetAnswer,
  type ClockMeasurement,
  type TimeSetAnswer,
} from "../../src/lib/core.ts";
import {
  ClockUnsupportedError,
  Link,
  RadioError,
  TimeoutError,
  twiceOk,
} from "../../src/lib/link.ts";
import type { Transport } from "../../src/lib/transport/types.ts";
import { DemoTransport } from "../../src/lib/transport/demo.ts";

initSync({ module: readFileSync(new URL("../../src/core-wasm/core_bg.wasm", import.meta.url)) });
await loadCore();

// --- minimal radio-side framing for the fake transport (COBS + CRC-16, as ferrite's codec builds it) ---

function crc16(data: Uint8Array): number {
  let crc = 0xffff;
  for (const b of data) {
    crc = (crc ^ (b << 8)) & 0xffff;
    for (let i = 0; i < 8; i++) crc = crc & 0x8000 ? ((crc << 1) ^ 0x1021) & 0xffff : (crc << 1) & 0xffff;
  }
  return crc;
}

function cobsEncode(src: Uint8Array): Uint8Array {
  const out: number[] = [0];
  let codeAt = 0;
  let code = 1;
  for (const b of src) {
    if (b === 0) {
      out[codeAt] = code;
      codeAt = out.length;
      out.push(0);
      code = 1;
    } else {
      out.push(b);
      code++;
      if (code === 0xff) {
        out[codeAt] = code;
        codeAt = out.length;
        out.push(0);
        code = 1;
      }
    }
  }
  out[codeAt] = code;
  return Uint8Array.from(out);
}

function cobsDecode(seg: Uint8Array): Uint8Array {
  const out: number[] = [];
  let i = 0;
  while (i < seg.length) {
    const code = seg[i];
    if (code === 0 || i + code > seg.length) throw new Error("bad COBS");
    for (let k = 1; k < code; k++) out.push(seg[i + k]);
    i += code;
    if (code < 0xff && i < seg.length) out.push(0);
  }
  return Uint8Array.from(out);
}

type Frame = { ty: number; seq: number; payload: number[] };

function decodeFrames(bytes: Uint8Array): Frame[] {
  const out: Frame[] = [];
  let start = 0;
  for (let i = 0; i <= bytes.length; i++) {
    if (i < bytes.length && bytes[i] !== 0) continue;
    const seg = bytes.slice(start, i);
    start = i + 1;
    if (!seg.length) continue;
    const body = cobsDecode(seg);
    if (body.length < 4) continue;
    const crc = body[body.length - 2] | (body[body.length - 1] << 8);
    if (crc16(body.subarray(0, body.length - 2)) !== crc) throw new Error("bad request CRC");
    out.push({ ty: body[0], seq: body[1], payload: [...body.subarray(2, body.length - 2)] });
  }
  return out;
}

function radioFrame(ty: number, seq: number, status: number, rest: Uint8Array | number[] = []): Uint8Array {
  const body = Uint8Array.from([ty, seq, status, ...rest]);
  const full = new Uint8Array(body.length + 2);
  full.set(body);
  const crc = crc16(body);
  full[body.length] = crc & 0xff;
  full[body.length + 1] = crc >> 8;
  const enc = cobsEncode(full);
  const out = new Uint8Array(enc.length + 1);
  out.set(enc);
  return out;
}

function syncBytes(v: {
  clock_valid: boolean;
  source?: number;
  protected?: boolean;
  age?: number | null;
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
  d.setBigUint64(3, v.age == null ? 0xffffffffffffffffn : BigInt(v.age), true);
  d.setBigUint64(11, v.t2, true);
  d.setBigUint64(19, v.t3, true);
  d.setBigUint64(27, v.utc2 ?? 0n, true);
  d.setBigUint64(35, v.utc3 ?? 0n, true);
  return b;
}

function setBytes(utc: bigint, source: number, age: number | null): Uint8Array {
  const b = new Uint8Array(17);
  const d = new DataView(b.buffer);
  d.setBigUint64(0, utc, true);
  b[8] = source;
  d.setBigUint64(9, age == null ? 0xffffffffffffffffn : BigInt(age), true);
  return b;
}

// --- controlled performance clock (T1/T4 are performance.now(); epochs add performance.timeOrigin) ---

type FakeClock = { now: () => number; advance: (ms: number) => void };

async function withFakePerformance<T>(origin: number, start: number, fn: (clock: FakeClock) => Promise<T>): Promise<T> {
  const hadNow = Object.prototype.hasOwnProperty.call(performance, "now");
  const hadOrigin = Object.prototype.hasOwnProperty.call(performance, "timeOrigin");
  const prevNow = hadNow ? Object.getOwnPropertyDescriptor(performance, "now") : undefined;
  const prevOrigin = hadOrigin ? Object.getOwnPropertyDescriptor(performance, "timeOrigin") : undefined;
  let now = start;
  Object.defineProperty(performance, "now", { value: () => now, configurable: true, writable: true });
  Object.defineProperty(performance, "timeOrigin", { value: origin, configurable: true, writable: true });
  try {
    return await fn({
      now: () => now,
      advance: (ms: number) => {
        now += ms;
      },
    });
  } finally {
    if (prevNow) Object.defineProperty(performance, "now", prevNow);
    else delete (performance as unknown as { now?: unknown }).now;
    if (prevOrigin) Object.defineProperty(performance, "timeOrigin", prevOrigin);
    else delete (performance as unknown as { timeOrigin?: unknown }).timeOrigin;
  }
}

/** Shortens Link's answer timeouts (2 s cable / 6 s BLE) so timeout/retry tests stay fast. */
async function withFastTimeouts<T>(fn: () => Promise<T>): Promise<{ result: T; delays: number[] }> {
  const original = globalThis.setTimeout;
  const delays: number[] = [];
  globalThis.setTimeout = ((cb: (...a: unknown[]) => void, ms?: number, ...args: unknown[]) => {
    delays.push(ms ?? 0);
    return original(cb, Math.min(ms ?? 0, 5), ...args);
  }) as typeof setTimeout;
  try {
    return { result: await fn(), delays };
  } finally {
    globalThis.setTimeout = original;
  }
}

// --- a fake radio over a fake transport that can hold the handoff (queue wait), pace between chunks and reply ---

type Reply = {
  status?: number;
  rest?: Uint8Array | number[];
  drop?: boolean;
  delayMs?: number;
  splitAt?: number;
  splitDelayMs?: number;
};
type ReplyEnv = { t1: number; now: () => number; advance: (ms: number) => void };

class FakeRadio implements Transport {
  readonly kind = "cable" as const;
  readonly slow = false;
  label = "Fake radio";
  onData: (b: Uint8Array) => void = () => {};
  onClose = () => {};
  baud = 115200;
  setBaudCalls: number[] = [];
  setBaud = async (rate: number) => {
    this.setBaudCalls.push(rate);
    this.baud = rate;
  };
  writes: { bytes: Uint8Array; handoff?: number }[] = [];
  frames: (Frame & { write: number })[] = [];
  queueWaitMs = 0;
  clock: FakeClock | null = null;
  handle: (f: Frame, n: number, env: ReplyEnv) => Reply = () => ({ status: 0 });
  private counts = new Map<number, number>();

  async write(bytes: Uint8Array, onLastByte?: () => void) {
    const write = this.writes.length;
    this.writes.push({ bytes: bytes.slice() });
    const advance = (ms: number) => {
      if (ms && this.clock) this.clock.advance(ms);
    };
    advance(this.queueWaitMs);
    onLastByte?.();
    const handoff = performance.now();
    this.writes[write].handoff = handoff;
    for (const f of decodeFrames(bytes)) {
      this.frames.push({ ...f, write });
      const n = this.counts.get(f.ty) ?? 0;
      this.counts.set(f.ty, n + 1);
      const env: ReplyEnv = { t1: handoff, now: () => performance.now(), advance };
      const reply = this.handle(f, n, env);
      if (reply.drop) continue;
      advance(reply.delayMs ?? 0);
      const ans = radioFrame(f.ty | 0x80, f.seq, reply.status ?? 0, reply.rest ?? []);
      if (reply.splitAt !== undefined) {
        this.onData(ans.slice(0, reply.splitAt));
        advance(reply.splitDelayMs ?? 0);
        this.onData(ans.slice(reply.splitAt));
      } else {
        this.onData(ans);
      }
    }
  }

  async close() {}
  types(): number[] {
    return this.frames.map((f) => f.ty);
  }
}

function makeLink(radio: FakeRadio, caps = P.caps.TIME_SYNC): Link {
  const link = new Link(radio);
  link.caps = caps;
  return link;
}

function answerFor(env: ReplyEnv, origin: number, offsetMs: number, n: number, procTicks = 10n, t4 = env.now()): Uint8Array {
  const epochT1 = origin + env.t1;
  const epochT4 = origin + t4;
  const t2 = 400_000n + BigInt(n) * 100n;
  return syncBytes({
    clock_valid: true,
    source: 1,
    protected: true,
    age: 1000 + n,
    t2,
    t3: t2 + procTicks,
    utc2: BigInt(Math.round(epochT1 + offsetMs)),
    utc3: BigInt(Math.round(epochT4 + offsetMs)),
  });
}

test("clock measurement: 5 samples in one exclusive, real T1/T4, min-delay and queue wait excluded", async () => {
  const origin = 1_700_000_000_000;
  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.queueWaitMs = 5; // transport queue wait before the last byte is handed over
    const handoffs: number[] = [];
    const t4s: number[] = [];
    const rtts = [30, 12, 20, 16, 25];
    const offsets = [1000, 2500, -500, 4000, 3000];
    radio.handle = (f, n, env) => {
      if (f.ty === P.msg.INFO) return { status: 0, rest: [] };
      assert.equal(f.ty, P.msg.TIME_SYNC);
      const rtt = rtts[n];
      env.advance(rtt);
      handoffs.push(env.t1);
      t4s.push(env.now());
      return { status: 0, rest: answerFor(env, origin, offsets[n], n) };
    };
    const link = makeLink(radio);
    const measuring = link.measureClock();
    const info = link.ask(P.msg.INFO);
    const [m] = await Promise.all([measuring, info]);

    assert.deepEqual(radio.types(), [
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.INFO,
    ]);
    assert.equal(m.samples.length, 5);
    assert.equal(m.selected, 1, "sample 1 has the smallest delay (12 ms RTT)");
    assert.equal(m.delay_ms, 12 - 5, "RTT minus 10 ticks = 5 ms of radio processing");
    assert.equal(m.uncertainty_ms, m.delay_ms / 2);
    assert.equal(m.offset_ms, offsets[1]);
    assert.equal(m.clock_valid, true);
    assert.equal(m.source, 1);
    assert.equal(m.protected, true);
    assert.equal(m.gps_age_ms, 1001);
    // The run's own measured_at is after the fifth answer (five 5 ms waits + the RTT advances = 128 ms);
    // the queued INFO request after it may have advanced the fake clock further.
    assert.equal(m.measured_at_ms, origin + 5 * 5 + rtts.reduce((a, b) => a + b, 0));
    for (let i = 0; i < 5; i++) {
      const s = m.samples[i];
      assert.equal(s.t1_ms, origin + handoffs[i]);
      assert.equal(s.t4_ms, origin + t4s[i]);
      assert.equal(s.delay_ms, rtts[i] - 5);
      assert.equal(s.offset_ms, offsets[i]);
    }
    // T1 is the real handoff after the 5 ms queue wait (not the time before write queued it).
    assert.equal(m.samples[0].t1_ms, origin + 5);
    assert.equal(m.samples[0].t4_ms, origin + 5 + rtts[0]);
  });
});

test("clock measurement: T4 is the onData callback carrying the 0 delimiter, not an earlier partial chunk", async () => {
  const origin = 1_800_000_000_000;
  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    const offsets = [1200, -2500, 3333, 44, -800];
    const answerDelays = [10, 12, 14, 16, 18];
    const handoffs: number[] = [];
    const splitDelay = 2;
    radio.handle = (f, n, env) => {
      assert.equal(f.ty, P.msg.TIME_SYNC);
      env.advance(answerDelays[n]);
      handoffs.push(env.t1);
      const rest = answerFor(env, origin, offsets[n], n, 10n, env.now() + splitDelay);
      return { status: 0, rest, splitAt: 5, splitDelayMs: splitDelay };
    };
    const link = makeLink(radio);
    const m = await link.measureClock();
    // Sample 0 is the smallest delay: (10 + 2) RTT - 5 ms processing = 7 ms.
    assert.equal(m.selected, 0);
    assert.equal(m.delay_ms, 7);
    assert.equal(m.offset_ms, offsets[0]);
    assert.equal(m.samples[0].t4_ms, origin + handoffs[0] + answerDelays[0] + splitDelay);
    for (let i = 0; i < 5; i++) {
      assert.equal(m.samples[i].delay_ms, answerDelays[i] + splitDelay - 5);
      assert.equal(m.samples[i].offset_ms, offsets[i]);
    }
  });
});

test("clock unsupported: no caps bit5 or UnknownType gives a clear error and never sends CLOCK", async () => {
  const radio = new FakeRadio();
  const noCaps = makeLink(radio, 0);
  await assert.rejects(noCaps.measureClock(), (e: unknown) => e instanceof ClockUnsupportedError && e.why === "capability");
  assert.equal(radio.writes.length, 0, "no CLOCK fallback");

  const m: ClockMeasurement = {
    clock_valid: true,
    source: 2,
    protected: false,
    gps_age_ms: null,
    offset_ms: 10,
    delay_ms: 20,
    uncertainty_ms: 10,
    measured_at_ms: 1,
    selected: 0,
    samples: [],
  };
  await assert.rejects(noCaps.setClock(m), (e: unknown) => e instanceof ClockUnsupportedError && e.why === "capability");
  assert.equal(radio.writes.length, 0);

  radio.handle = (f) => {
    if (f.ty === P.msg.TIME_SYNC || f.ty === P.msg.TIME_SET) return { status: 2 };
    return { status: 0 };
  };
  const unknown = makeLink(radio);
  await assert.rejects(unknown.measureClock(), (e: unknown) => e instanceof ClockUnsupportedError && e.why === "unknown-type");
  await assert.rejects(unknown.setClock(m), (e: unknown) => e instanceof ClockUnsupportedError && e.why === "unknown-type");
  assert.ok(radio.types().every((ty) => ty === P.msg.TIME_SYNC || ty === P.msg.TIME_SET));
  assert.ok(!radio.types().includes(P.msg.CLOCK), "never fell back to CLOCK");
});

test("read-only TIME_SYNC retries on timeout and the measurement uses the successful attempt's T1", async () => {
  const origin = 1_700_000_000_000;
  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.queueWaitMs = 10;
    const handoffs: number[] = [];
    radio.handle = (f, n, env) => {
      assert.equal(f.ty, P.msg.TIME_SYNC);
      handoffs.push(env.t1);
      if (n === 0) return { drop: true };
      env.advance(5);
      return { status: 0, rest: answerFor(env, origin, 1000, n) };
    };
    const link = makeLink(radio);
    const { result: m, delays } = await withFastTimeouts(() => link.measureClock());
    assert.ok(delays.some((ms) => ms === P.timing.cable_timeout_ms), "the timeout is the cable timeout");
    assert.equal(m.samples.length, 5);
    // Six TIME_SYNC requests went out (the first lost); the measurement's first sample is the second attempt.
    assert.equal(radio.frames.filter((f) => f.ty === P.msg.TIME_SYNC).length, 6);
    assert.equal(handoffs.length, 6);
    assert.equal(m.samples[0].t1_ms, origin + handoffs[1], "latest successful attempt's T1, not the lost attempt's");
    assert.equal(m.samples[0].t4_ms, origin + handoffs[1] + 5);
    assert.equal(m.samples[0].delay_ms, 0, "5 ms RTT minus 5 ms radio processing");
    assert.equal(m.samples[0].offset_ms, 1000);
  });
});

test("twiceOk: read-only TIME_SYNC is whitelisted, TIME_SET is never sent twice", () => {
  const set = new Uint8Array(9);
  assert.equal(twiceOk(P.msg.TIME_SYNC, new Uint8Array()), true);
  assert.equal(twiceOk(P.msg.TIME_SET, set), false);
  assert.equal(twiceOk(P.msg.TIME_SET, new Uint8Array()), false);
  assert.equal(twiceOk(P.msg.CLOCK, new Uint8Array([1, 2, 3, 4])), false);
  assert.equal(twiceOk(P.msg.CLOCK, new Uint8Array()), true);
});

test("TIME_SET: no timeout resend, resync, baud fallback or BUSY retry", async () => {
  const m: ClockMeasurement = {
    clock_valid: true,
    source: 1,
    protected: false,
    gps_age_ms: 100,
    offset_ms: 10,
    delay_ms: 20,
    uncertainty_ms: 10,
    measured_at_ms: 1,
    selected: 0,
    samples: [],
  };
  // Timeout: one request only, even with LZ capability and a raised cable baud in play.
  await withFastTimeouts(async () => {
    const radio = new FakeRadio();
    radio.baud = 230400;
    radio.handle = (f) => {
      assert.equal(f.ty, P.msg.TIME_SET);
      return { drop: true };
    };
    const link = makeLink(radio, P.caps.TIME_SYNC | P.caps.LZ);
    await assert.rejects(link.setClock(m), TimeoutError);
    assert.deepEqual(radio.types(), [P.msg.TIME_SET], "no retry, resync (HELLO) or fallback");
    assert.equal(radio.writes.length, 1, "one frame written, no 0x00 resync write");
    assert.deepEqual(radio.setBaudCalls, [], "no baud fallback");
  });

  // BUSY: throws at once, not retried by okRaw's busy loop.
  {
    const radio = new FakeRadio();
    radio.handle = (f) => {
      assert.equal(f.ty, P.msg.TIME_SET);
      return { status: 7 };
    };
    const link = makeLink(radio);
    await assert.rejects(link.setClock(m), (e: unknown) => e instanceof RadioError && e.status === 7 && e.message === "busy");
    assert.deepEqual(radio.types(), [P.msg.TIME_SET]);
    assert.equal(radio.writes.length, 1);
  }

  // GPS protection refusal: RadioError carries the status and the 8-byte age payload.
  {
    const radio = new FakeRadio();
    const age = new Uint8Array(8);
    new DataView(age.buffer).setBigUint64(0, 4321n, true);
    radio.handle = (f) => {
      assert.equal(f.ty, P.msg.TIME_SET);
      return { status: 11, rest: age };
    };
    const link = makeLink(radio);
    await assert.rejects(link.setClock(m), (e: unknown) => {
      assert.ok(e instanceof RadioError);
      assert.equal(e.status, 11);
      assert.equal(e.message, "gps locked");
      assert.equal(parseTimeLockedAge(e.rest), 4321n);
      return true;
    });
    assert.deepEqual(radio.types(), [P.msg.TIME_SET]);
    assert.equal(radio.writes.length, 1);
  }
});

test("setClock: Correction(-offset) with both signs, and Unset Absolute(now + delay/2)", async () => {
  const origin = 1_700_000_000_000;
  await withFakePerformance(origin, 1000, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.handle = (f) => {
      if (f.ty === P.msg.TIME_SET) return { status: 0, rest: setBytes(1_793_542_123_456n, 2, null) };
      return { status: 0 };
    };
    const link = makeLink(radio);
    const base: ClockMeasurement = {
      clock_valid: true,
      source: 1,
      protected: false,
      gps_age_ms: 100,
      offset_ms: 123.6,
      delay_ms: 40,
      uncertainty_ms: 20,
      measured_at_ms: origin,
      selected: 0,
      samples: [],
    };
    const plus: TimeSetAnswer = await link.setClock(base);
    assert.deepEqual(plus, { utc_ms: 1_793_542_123_456n, source: 2, gps_age_ms: null });
    let payload = radio.frames.filter((f) => f.ty === P.msg.TIME_SET)[0].payload;
    assert.equal(payload[0], 1);
    assert.equal(new DataView(Uint8Array.from(payload).buffer).getBigInt64(1, true), -124n, "radio ahead -> correct back");

    await link.setClock({ ...base, offset_ms: -123.6 });
    payload = radio.frames.filter((f) => f.ty === P.msg.TIME_SET)[1].payload;
    assert.equal(payload[0], 1);
    assert.equal(new DataView(Uint8Array.from(payload).buffer).getBigInt64(1, true), 124n, "radio behind -> correct forward");

    // Unset: target = computer's epoch now (origin + 1000) + 80/2.
    const before = radio.frames.length;
    await link.setClock({ ...base, clock_valid: false, source: 0, offset_ms: null, delay_ms: 80 });
    payload = radio.frames[before].payload;
    assert.equal(payload[0], 0);
    assert.equal(new DataView(Uint8Array.from(payload).buffer).getBigUint64(1, true), 1_700_000_001_040n);
  });
});

test("setClock: uses the latest measurement, or measures immediately when there is none", async () => {
  const origin = 1_700_000_000_000;
  const validSync = (env: ReplyEnv, n: number): Reply => {
    env.advance(4);
    return { status: 0, rest: answerFor(env, origin, 2500, n, 0n) };
  };
  const successSet = { status: 0, rest: setBytes(1_793_542_123_456n, 2, 100) };

  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.handle = (f, n, env) => (f.ty === P.msg.TIME_SYNC ? validSync(env, n) : successSet);
    const link = makeLink(radio);
    await link.measureClock();
    assert.ok(link.lastClockMeasurement);
    assert.equal(link.lastClockMeasurement.offset_ms, 2500);
    await link.setClock();
    const types = radio.types();
    assert.equal(types.filter((ty) => ty === P.msg.TIME_SYNC).length, 5, "recent measurement reused, not re-run");
    assert.equal(types[types.length - 1], P.msg.TIME_SET);
    const payload = radio.frames[types.length - 1].payload;
    assert.equal(payload[0], 1);
    assert.equal(new DataView(Uint8Array.from(payload).buffer).getBigInt64(1, true), -2500n);
  });

  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.handle = (f, n, env) => (f.ty === P.msg.TIME_SYNC ? validSync(env, n) : successSet);
    const link = makeLink(radio);
    await link.setClock();
    assert.deepEqual(radio.types(), [
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SYNC,
      P.msg.TIME_SET,
    ]);
    const payload = radio.frames[5].payload;
    assert.equal(new DataView(Uint8Array.from(payload).buffer).getBigInt64(1, true), -2500n);
    assert.deepEqual(parseTimeSetAnswer(setBytes(1_793_542_123_456n, 2, 100)), {
      utc_ms: 1_793_542_123_456n,
      source: 2,
      gps_age_ms: 100n,
    });
  });
});

test("no LZ: TIME_SYNC, TIME_SET and old CLOCK stay plain, no resync HELLO", async () => {
  const origin = 1_700_000_000_000;
  await withFakePerformance(origin, 0, async (clock) => {
    const radio = new FakeRadio();
    radio.clock = clock;
    radio.handle = (f, n, env) => {
      if (f.ty === P.msg.TIME_SYNC) {
        env.advance(10);
        return { status: 0, rest: answerFor(env, origin, 500, n) };
      }
      if (f.ty === P.msg.TIME_SET) return { status: 0, rest: setBytes(1_793_542_123_456n, 2, null) };
      if (f.ty === P.msg.CLOCK) {
        const b = new Uint8Array(5);
        new DataView(b.buffer).setUint32(0, 1_793_700_000, true);
        b[4] = 2;
        return { status: 0, rest: b };
      }
      return { status: 0 };
    };
    const link = makeLink(radio, P.caps.TIME_SYNC); // no LZ capability
    link.compress = true; // even when the transport would ask for compression
    const m = await link.measureClock();
    assert.equal(m.clock_valid, true);
    const ans = await link.setClock(m);
    assert.equal(ans.source, 2);
    const old = await link.ask(P.msg.CLOCK, new Uint8Array([1, 2, 3, 4]));
    assert.equal(old.status, 0);
    assert.equal(old.rest.length, 5);
    const types = radio.types();
    assert.equal(types.filter((ty) => ty === P.msg.TIME_SYNC).length, 5);
    assert.equal(types.filter((ty) => ty === P.msg.TIME_SET).length, 1);
    assert.equal(types.filter((ty) => ty === P.msg.CLOCK).length, 1);
    assert.ok(types.every((ty) => ty !== 0x7d && (ty & 0x7f) !== 0x7d), "no Z frames");
    assert.ok(!types.includes(P.msg.HELLO), "no compression resync HELLO");
  });
});

test("no LZ: TIME_SET and set CLOCK time out once, never retried or resynced", async () => {
  const m: ClockMeasurement = {
    clock_valid: true,
    source: 1,
    protected: false,
    gps_age_ms: 100,
    offset_ms: 10,
    delay_ms: 20,
    uncertainty_ms: 10,
    measured_at_ms: 1,
    selected: 0,
    samples: [],
  };
  await withFastTimeouts(async () => {
    const radio = new FakeRadio();
    radio.baud = 230400;
    radio.handle = (f) => {
      assert.equal(f.ty, P.msg.TIME_SET);
      return { drop: true };
    };
    const link = makeLink(radio, P.caps.TIME_SYNC); // no LZ capability
    await assert.rejects(link.setClock(m), TimeoutError);
    assert.deepEqual(radio.types(), [P.msg.TIME_SET], "one TIME_SET, no retry");
    assert.equal(radio.writes.length, 1, "no 0x00 sync, HELLO resync or baud write");
    assert.deepEqual(radio.setBaudCalls, []);
  });
  await withFastTimeouts(async () => {
    const radio = new FakeRadio();
    radio.handle = (f) => {
      assert.equal(f.ty, P.msg.CLOCK);
      return { drop: true };
    };
    const link = makeLink(radio, P.caps.TIME_SYNC); // no LZ capability
    await assert.rejects(link.ask(P.msg.CLOCK, new Uint8Array([1, 2, 3, 4])), TimeoutError);
    assert.deepEqual(radio.types(), [P.msg.CLOCK], "old CLOCK setting is not sent again");
    assert.equal(radio.writes.length, 1, "no 0x00 sync or HELLO resync");
  });
});

test("new firmware without cap LZ: Demo cap0 stays plain, ordinary read/write works, no compression handshake", async () => {
  class SpyDemo extends DemoTransport {
    written: Uint8Array[] = [];
    async write(bytes: Uint8Array, onLastByte?: () => void) {
      this.written.push(bytes.slice());
      return super.write(bytes, onLastByte);
    }
  }
  const t = new SpyDemo();
  const link = new Link(t);
  assert.equal(link.compress, true, "a demo transport (not the cable) starts with compression offered");
  await link.open();
  const h = await link.hello();
  assert.equal(h.caps & P.caps.LZ, 0, "DEMO_CAPS / a no-LZ firmware grants no compression");
  assert.equal(link.caps & P.caps.LZ, 0);

  const rec = await link.readRecord(P.what.FT8_CFG, 0);
  assert.ok(rec && rec.length > 0, "ordinary read");
  await link.writeRecord(P.what.FT8_CFG, 0, rec);
  const again = await link.readRecord(P.what.FT8_CFG, 0);
  assert.deepEqual(again && [...again], [...rec], "ordinary write read back");

  const frames: Frame[] = [];
  for (const w of t.written) {
    try {
      frames.push(...decodeFrames(w));
    } catch {
      /* opening Ctrl-C / bare sync */
    }
  }
  assert.equal(frames.filter((f) => f.ty === P.msg.HELLO).length, 1, "no compression resync HELLO after cap0");
  assert.ok(frames.every((f) => f.ty !== 0x7d && (f.ty & 0x7f) !== 0x7d), "no coded Z request");
  assert.ok(frames.some((f) => f.ty === P.msg.READ));
  assert.ok(frames.some((f) => f.ty === P.msg.WRITE));
});
