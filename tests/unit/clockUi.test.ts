// FR-3/FR-4/FR-8/§7: pure Clock block formatting and button-availability rules (no DOM, no wasm).
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  GPS_PROTECTION_ONLY_NOTE,
  GPS_SOURCE_NOTE,
  LINK_UNCERTAINTY_NOTE,
  MANUAL_TAKEOVER_NOTE,
  formatAge,
  formatDelayMs,
  formatOffset,
  formatSetSuccess,
  formatUncertainty,
  formatUtcMs,
  gpsLockedRefusalText,
  gpsProtectionText,
  updatedRefusal,
  offsetStepMs,
  overrideDisabledReason,
  radioTimeAtMeasurement,
  refreshDisabledReason,
  selectedSample,
  sourceLabel,
  type ClockActionState,
} from "../../src/lib/clock.ts";
import type { ClockMeasurement, ClockSample } from "../../src/lib/core.ts";

test("clock formatting: unset shows Not set, never an offset", () => {
  assert.equal(sourceLabel(false, 0), "Not set");
  assert.equal(sourceLabel(true, 1), "GPS time");
  assert.equal(sourceLabel(true, 2), "Manual override");
  assert.equal(sourceLabel(true, 0), "Set");
});

test("clock formatting: fast/slow directions and the readable offset summary", () => {
  const fast = formatOffset(1234, 2);
  assert.equal(fast.direction, "fast");
  assert.equal(fast.magnitude, "1.234 s");
  assert.equal(fast.summary, "Radio is 1.234 s fast ± 2 ms");
  assert.equal(fast.uncertainty, "± 2 ms");
  assert.equal(fast.exact, "+1234 ms");

  const slow = formatOffset(-12, 1);
  assert.equal(slow.direction, "slow");
  assert.equal(slow.magnitude, "12 ms");
  assert.equal(slow.summary, "Radio is 12 ms slow ± 1 ms");

  const same = formatOffset(0.2, 5);
  assert.equal(same.direction, "same");
  assert.equal(same.line, "Radio clock matches the computer");
  assert.equal(same.summary, "Radio clock matches the computer ± 5 ms");
});

test("clock formatting: ms, s, min, h, d and y readable magnitudes", () => {
  assert.equal(formatOffset(12, 1).magnitude, "12 ms");
  assert.equal(formatOffset(1234, 2).magnitude, "1.234 s");
  assert.equal(formatOffset(125_000, 1000).magnitude, "2 min 5 s");
  assert.equal(formatOffset(12_000_000, 1000).magnitude, "3 h 20 min");
  assert.equal(formatOffset(180_000_000, 1000).magnitude, "2 d 2 h");
  const twoYears = 2 * 365.25 * 86_400_000 + 30 * 86_400_000;
  assert.equal(formatOffset(twoYears, 100_000).magnitude, "2 y 30 d");
});

test("clock formatting: uncertainty precision caps the shown offset precision", () => {
  assert.equal(offsetStepMs(2), 1);
  assert.equal(offsetStepMs(12), 10);
  assert.equal(offsetStepMs(0.5), 0.1);
  // ±12 ms -> 10 ms steps: no fake "1.23456 s".
  const coarse = formatOffset(1234.56, 12);
  assert.equal(coarse.magnitude, "1.23 s");
  assert.equal(coarse.summary, "Radio is 1.23 s fast ± 12 ms");
  // ±2 ms -> 1 ms steps, still rounded from the raw value.
  const fine = formatOffset(1234.56, 2);
  assert.equal(fine.magnitude, "1.235 s");
  assert.equal(fine.exact, "+1234.56 ms");
  assert.equal(formatOffset(1234.567, 2).exact, "+1234.567 ms");
  assert.equal(formatOffset(12.4, 25).summary, "Radio is 10 ms fast ± 25 ms");
  // Sub-millisecond uncertainty keeps the matching seconds precision (3 - exp decimals).
  const subMs = formatOffset(1234.5, 0.4);
  assert.equal(subMs.magnitude, "1.2345 s");
  assert.equal(subMs.summary, "Radio is 1.2345 s fast ± 0.4 ms");
  assert.equal(subMs.exact, "+1234.5 ms");
  const finer = formatOffset(1234.567, 0.04);
  assert.equal(finer.magnitude, "1.23457 s");
  assert.equal(finer.summary, "Radio is 1.23457 s fast ± 0.04 ms");
  assert.equal(finer.exact, "+1234.567 ms");
  assert.equal(formatOffset(1234.5, 0.04).magnitude, "1.2345 s");
  // The same precision applies to a minutes remainder.
  assert.equal(formatOffset(61_234.5, 0.4).magnitude, "1 min 1.2345 s");
  assert.equal(formatOffset(61_234.567, 0.04).magnitude, "1 min 1.23457 s");
  assert.equal(formatOffset(61_234.567, 0.04).exact, "+61234.567 ms");

  assert.equal(formatUncertainty(2), "± 2 ms");
  assert.equal(formatUncertainty(2.5), "± 2.5 ms");
  assert.equal(formatUncertainty(12.345), "± 12.3 ms");
  assert.equal(formatUncertainty(125.4), "± 125 ms");
  assert.equal(formatUncertainty(0.5), "± 0.5 ms");
  assert.equal(formatDelayMs(4), "4 ms");
  assert.equal(formatDelayMs(12.345), "12.3 ms");
});

test("clock formatting: UTC timestamps and selected sample T2/T3 radio time", () => {
  assert.equal(formatUtcMs(1_793_542_123_456n), "2026-11-01 14:08:43.456 UTC");
  assert.equal(formatUtcMs(null), "not set");
  const sample = (utc2: bigint, utc3: bigint, valid = true): ClockSample => ({
    clock_valid: valid,
    source: 1,
    protected: false,
    gps_age_ms: null,
    t2_tick: 1n,
    t3_tick: 2n,
    utc_t2_ms: utc2,
    utc_t3_ms: utc3,
    t1_ms: 0,
    t4_ms: 0,
    delay_ms: 0,
    offset_ms: null,
  });
  const m: ClockMeasurement = {
    clock_valid: true,
    source: 1,
    protected: false,
    gps_age_ms: 100,
    offset_ms: 10,
    delay_ms: 20,
    uncertainty_ms: 10,
    measured_at_ms: 1_793_542_123_000,
    selected: 1,
    samples: [sample(1n, 2n), sample(1_793_542_123_456n, 1_793_542_123_457n)],
  };
  assert.equal(selectedSample(m), m.samples[1]);
  assert.deepEqual(radioTimeAtMeasurement(m), {
    t2: "2026-11-01 14:08:43.456 UTC",
    t3: "2026-11-01 14:08:43.457 UTC",
  });
  const unset: ClockMeasurement = { ...m, clock_valid: false, source: 0, samples: m.samples.map((s) => ({ ...s, clock_valid: false })) };
  assert.equal(radioTimeAtMeasurement(unset), null);
});

test("clock formatting: GPS age, protection and manual-override lifetime wording", () => {
  assert.equal(formatAge(420), "420 ms");
  assert.equal(formatAge(4500), "4.5 s");
  assert.equal(formatAge(12345), "12.3 s");
  assert.equal(formatAge(125_000), "2 min 5 s");
  assert.equal(formatAge(3_720_000), "1 h 2 min");
  assert.equal(formatAge(90_000_000), "1 d 1 h");
  assert.equal(formatAge(null), "none");

  const active = gpsProtectionText(true, 1200);
  assert.match(active, /GPS protection: active/);
  assert.match(active, /1\.2 s ago/);
  assert.match(active, /within 5 s/);
  assert.match(active, /refused/);
  assert.match(gpsProtectionText(true, null), /less than 5 s/);
  assert.match(gpsProtectionText(false, 12_000), /not active.*12 s ago.*5 s/);
  assert.match(gpsProtectionText(false, null), /no valid GPS time report seen/);

  // Manual override lifetime: next valid RMC report, never a fixed minute/seconds cap.
  assert.match(MANUAL_TAKEOVER_NOTE, /GPS takes over again on its next valid RMC time report/i);
  assert.match(MANUAL_TAKEOVER_NOTE, /no fixed time limit/i);
  assert.doesNotMatch(MANUAL_TAKEOVER_NOTE, /minute|seconds? cap|within \d+ s/i);
  assert.match(GPS_PROTECTION_ONLY_NOTE, /only while valid GPS reports are arriving/);

  // Link uncertainty is explicitly not the GPS/clock source's absolute accuracy; GPS residual delay is separate.
  assert.match(LINK_UNCERTAINTY_NOTE, /link measurement uncertainty/i);
  assert.match(LINK_UNCERTAINTY_NOTE, /not the radio clock's absolute accuracy/i);
  assert.match(GPS_SOURCE_NOTE, /uncalibrated residual delay/i);
  assert.match(GPS_SOURCE_NOTE, /separate from the link measurement uncertainty/i);

  const refused = gpsLockedRefusalText(1200);
  assert.match(refused, /refused/);
  assert.match(refused, /GPS time is protected/);
  assert.match(refused, /1\.2 s ago/);
  assert.doesNotMatch(refused, /applied|success/i);
  assert.match(gpsLockedRefusalText(null), /less than 5 s/);
  // A later measurement while still protected refreshes the refusal's age/text; once protection ends it clears.
  const still = updatedRefusal(refused, true, 4300);
  assert.ok(still);
  assert.equal(still.ageMs, 4300);
  assert.match(still.text, /4\.3 s ago/);
  assert.doesNotMatch(still.text, /1\.2 s ago/);
  assert.equal(updatedRefusal(refused, true, null)?.text, gpsLockedRefusalText(null));
  assert.equal(updatedRefusal(refused, false, 1200), null);
  assert.equal(updatedRefusal("", true, 1200), null);

  assert.equal(
    formatSetSuccess({ utc_ms: 1_793_542_123_456n, source: 2, gps_age_ms: null }),
    "The radio applied the change: clock set to 2026-11-01 14:08:43.456 UTC (Manual override).",
  );
});

test("clock action rules: disabled reasons and known GPS protection", () => {
  const base: ClockActionState = { connected: true, unsupported: false, measuring: false, setting: false, protectedByGps: false, gpsAgeMs: null };
  assert.equal(overrideDisabledReason(base), "");
  assert.equal(refreshDisabledReason(base), "");
  assert.match(overrideDisabledReason({ ...base, connected: false }), /Connect to a radio/);
  assert.match(overrideDisabledReason({ ...base, unsupported: true }), /doesn't support precise clock measurement or setting/);
  assert.match(overrideDisabledReason({ ...base, unsupported: true }), /CLOCK/);
  assert.equal(overrideDisabledReason({ ...base, measuring: true }), "Measuring the radio's clock…");
  assert.equal(overrideDisabledReason({ ...base, setting: true }), "Setting the radio's clock…");
  assert.equal(overrideDisabledReason({ ...base, measuring: true, setting: true }), "Setting the radio's clock…");
  assert.equal(refreshDisabledReason({ ...base, measuring: true }), "Measuring the radio's clock…");
  assert.equal(refreshDisabledReason({ ...base, setting: true }), "Setting the radio's clock…");
  assert.equal(refreshDisabledReason({ ...base, unsupported: true }), overrideDisabledReason({ ...base, unsupported: true }));

  // Known GPS protection disables the override (and explains age), but not the read-only refresh.
  const protectedState: ClockActionState = { ...base, protectedByGps: true, gpsAgeMs: 1200 };
  const why = overrideDisabledReason(protectedState);
  assert.match(why, /GPS protection is active/);
  assert.match(why, /1\.2 s ago/);
  assert.match(why, /within 5 s/);
  assert.match(why, /refused/);
  assert.match(overrideDisabledReason({ ...base, protectedByGps: true, gpsAgeMs: null }), /less than 5 s/);
  assert.equal(refreshDisabledReason(protectedState), "");
});
