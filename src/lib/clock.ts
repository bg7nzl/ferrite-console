// FR-3/FR-4/FR-8/§7: pure Clock block formatting and button-availability rules for Radio Info. No wasm, no state:
// the Svelte state module (`clock.svelte.ts`) owns the link/measurement lifecycle and this module turns one
// measurement or refusal into readable text. Offsets are radio time minus computer time (positive = radio fast);
// the `±` value is only the link's measurement uncertainty (`delay / 2`), never the clock source's absolute accuracy.
import type { ClockMeasurement, ClockSample, TimeSetAnswer } from "./core.ts";

/** While the Radio Info popover is visible, measure again this often (FR-3: 5–10 s). */
export const CLOCK_REFRESH_MS = 7000;
/** The radio's GPS protection window (FR-5/§7.1); Console only displays it, the radio enforces it. */
export const GPS_PROTECTION_MS = 5000;

export const CLOCK_UNSUPPORTED_NOTE =
  "This radio's firmware doesn't support precise clock measurement or setting; Console won't fall back to the old CLOCK request.";

/** Decision 13 / FR-5: a manual override lasts until the next valid GPS RMC report, with no fixed upper limit. */
export const MANUAL_TAKEOVER_NOTE =
  "GPS takes over again on its next valid RMC time report. There is no fixed time limit: with no sky or GPS off it can take longer.";

export const GPS_PROTECTION_ONLY_NOTE =
  "The 5 s GPS protection window applies only while valid GPS reports are arriving.";

export const GPS_SOURCE_NOTE =
  "GPS source accuracy includes the GPS module's uncalibrated residual delay (not measured or calibrated on this radio); that is separate from the link measurement uncertainty.";

export const LINK_UNCERTAINTY_NOTE =
  "± is the Console↔radio link measurement uncertainty (delay / 2), not the radio clock's absolute accuracy against UTC.";

const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;
const YEAR_MS = 365.25 * DAY_MS;

const trimNum = (value: number, decimals: number): string => {
  const v = Number.isFinite(value) ? value : 0;
  const s = v.toFixed(Math.max(0, Math.min(9, decimals)));
  return s.includes(".") ? s.replace(/\.?0+$/, "") : s;
};

/** The display step for an offset: the power of ten below the measurement uncertainty, so ms digits don't pretend
 *  to be more precise than the link bound (e.g. ±2 ms -> 1 ms steps; ±12 ms -> 10 ms steps). */
export function offsetStepMs(uncertaintyMs: number): number {
  const u = Number.isFinite(uncertaintyMs) && uncertaintyMs > 0 ? Math.abs(uncertaintyMs) : 1;
  return 10 ** Math.floor(Math.log10(u));
}

/** `± ... ms` for a link uncertainty: sensible significant digits, no false sub-ms tails. */
export function formatUncertainty(uncertaintyMs: number): string {
  const u = Number.isFinite(uncertaintyMs) ? Math.abs(uncertaintyMs) : 0;
  if (u >= 100) return `± ${Math.round(u)} ms`;
  if (u >= 10) return `± ${trimNum(u, 1)} ms`;
  if (u >= 1) return `± ${trimNum(u, 2)} ms`;
  if (u >= 0.01) return `± ${trimNum(u, 2)} ms`;
  return `± ${trimNum(u, 3)} ms`;
}

/** A round-trip delay in ms, to a readable precision (the raw full value stays in the precise details). */
export function formatDelayMs(delayMs: number): string {
  const d = Number.isFinite(delayMs) ? Math.abs(delayMs) : 0;
  if (d >= 100) return `${trimNum(d, 0)} ms`;
  if (d >= 10) return `${trimNum(d, 1)} ms`;
  if (d >= 1) return `${trimNum(d, 2)} ms`;
  return `${trimNum(d, 3)} ms`;
}

/** The raw measured offset with a sign, for the expandable precise values. */
export function formatExactOffset(offsetMs: number): string {
  if (!Number.isFinite(offsetMs)) return "not available";
  const v = Number(offsetMs.toFixed(3));
  if (Object.is(v, -0) || v === 0) return "0 ms";
  return `${v > 0 ? "+" : ""}${v} ms`;
}

/** A readable duration for an already-rounded offset magnitude, in the largest suitable unit. */
export function formatOffsetMagnitude(magnitudeMs: number, stepMs: number): string {
  const ms = Math.abs(Number.isFinite(magnitudeMs) ? magnitudeMs : 0);
  const exp = Math.floor(Math.log10(Number.isFinite(stepMs) && stepMs > 0 ? stepMs : 1));
  if (ms < 1000) return `${trimNum(ms, Math.max(0, -exp))} ms`;
  if (ms < 60_000) return `${trimNum(ms / 1000, Math.max(0, 3 - exp))} s`;
  if (ms < HOUR_MS) {
    const m = Math.floor(ms / 60_000);
    const rem = ms - m * 60_000;
    if (rem < 0.5) return `${m} min`;
    return `${m} min ${trimNum(rem / 1000, Math.max(0, 3 - exp))} s`;
  }
  if (ms < DAY_MS) {
    const h = Math.floor(ms / HOUR_MS);
    const rem = ms - h * HOUR_MS;
    const m = Math.floor(rem / 60_000);
    return m === 0 ? `${h} h` : `${h} h ${m} min`;
  }
  if (ms < YEAR_MS) {
    const d = Math.floor(ms / DAY_MS);
    const rem = ms - d * DAY_MS;
    const h = Math.floor(rem / HOUR_MS);
    return h === 0 ? `${d} d` : `${d} d ${h} h`;
  }
  const y = Math.floor(ms / YEAR_MS);
  const rem = ms - y * YEAR_MS;
  const d = Math.floor(rem / DAY_MS);
  return d === 0 ? `${y} y` : `${y} y ${d} d`;
}

export type OffsetText = {
  direction: "fast" | "slow" | "same";
  /** Rounded magnitude, e.g. "1.234 s" or "2 min 5 s". */
  magnitude: string;
  /** "Radio is 1.234 s fast" or "Radio clock matches the computer". */
  line: string;
  /** The line with the link uncertainty appended, e.g. "Radio is 1.234 s fast ± 2 ms". */
  summary: string;
  /** "± 2 ms". */
  uncertainty: string;
  /** Raw measured offset in ms, for the precise values details. */
  exact: string;
};

/** FR-3: offset = radio − computer, positive fast. The display rounds to the measurement's uncertainty so a
 *  millisecond readout never claims more precision than the link can support. */
export function formatOffset(offsetMs: number, uncertaintyMs: number): OffsetText {
  const offset = Number.isFinite(offsetMs) ? offsetMs : 0;
  const step = offsetStepMs(uncertaintyMs);
  const rounded = Math.round(Math.abs(offset) / step) * step;
  const magnitude = formatOffsetMagnitude(rounded, step);
  const direction = rounded === 0 ? "same" : offset > 0 ? "fast" : "slow";
  const line = direction === "same" ? "Radio clock matches the computer" : `Radio is ${magnitude} ${direction}`;
  const uncertainty = formatUncertainty(uncertaintyMs);
  return {
    direction,
    magnitude,
    line,
    summary: `${line} ${uncertainty}`,
    uncertainty,
    exact: formatExactOffset(offset),
  };
}

/** A fresh GPS report's age (or any elapsed time) in readable units. */
export function formatAge(ageMs: number | bigint | null | undefined): string {
  if (ageMs === null || ageMs === undefined) return "none";
  const n = typeof ageMs === "bigint" ? Number(ageMs) : ageMs;
  if (!Number.isFinite(n)) return "none";
  const ms = Math.max(0, n);
  if (ms < 1000) return `${trimNum(ms, 0)} ms`;
  if (ms < 60_000) return `${trimNum(ms / 1000, ms < 10_000 ? 2 : 1)} s`;
  if (ms < HOUR_MS) {
    const m = Math.floor(ms / 60_000);
    const s = Math.floor((ms - m * 60_000) / 1000);
    return s === 0 ? `${m} min` : `${m} min ${s} s`;
  }
  if (ms < DAY_MS) {
    const h = Math.floor(ms / HOUR_MS);
    const m = Math.floor((ms - h * HOUR_MS) / 60_000);
    return m === 0 ? `${h} h` : `${h} h ${m} min`;
  }
  const d = Math.floor(ms / DAY_MS);
  const h = Math.floor((ms - d * DAY_MS) / HOUR_MS);
  return h === 0 ? `${d} d` : `${d} d ${h} h`;
}

/** A radio or computer UTC timestamp as `YYYY-MM-DD HH:MM:SS.mmm UTC`. */
export function formatUtcMs(ms: number | bigint | null | undefined): string {
  if (ms === null || ms === undefined) return "not set";
  const n = typeof ms === "bigint" ? Number(ms) : ms;
  if (!Number.isFinite(n)) return "not set";
  const d = new Date(n);
  if (Number.isNaN(d.getTime())) return "not set";
  const iso = d.toISOString();
  return `${iso.slice(0, 10)} ${iso.slice(11, 23)} UTC`;
}

export type RadioTimeAtMeasurement = { t2: string; t3: string };

/** FR-10/§7.1: the selected sample's measurement-time radio clock at T2/T3 (never a Console-side extrapolation to
 *  "now"; a future trim's frequency offset makes that invalid). Null when the radio's clock is not set. */
export function radioTimeAtMeasurement(m: ClockMeasurement): RadioTimeAtMeasurement | null {
  if (!m.clock_valid) return null;
  const s: ClockSample | undefined = m.samples[m.selected];
  if (!s) return null;
  return { t2: formatUtcMs(s.utc_t2_ms), t3: formatUtcMs(s.utc_t3_ms) };
}

/** The selected sample (its ticks and timestamp stay viewable in precise values). */
export function selectedSample(m: ClockMeasurement): ClockSample | null {
  return m.samples[m.selected] ?? null;
}

/** Radio clock ownership for the status row. */
export function sourceLabel(clockValid: boolean, source: number): string {
  if (!clockValid) return "Not set";
  if (source === 1) return "GPS time";
  if (source === 2) return "Manual override";
  return "Set";
}

/** The radio's GPS protection state and fresh-report age. */
export function gpsProtectionText(protectedFlag: boolean, gpsAgeMs: number | bigint | null | undefined): string {
  const age = gpsAgeMs === null || gpsAgeMs === undefined ? null : formatAge(gpsAgeMs);
  if (protectedFlag) {
    return age
      ? `GPS protection: active (last valid GPS report ${age} ago; manual changes are refused within 5 s of a valid report).`
      : "GPS protection: active (a valid GPS report arrived less than 5 s ago; manual changes are refused).";
  }
  if (age) return `GPS protection: not active (last valid GPS report ${age} ago; protection lasts 5 s after a valid report).`;
  return "GPS protection: no valid GPS time report seen.";
}

/** The radio's final `GpsLocked` refusal (FR-4/§6.3): shown instead of any success. */
export function gpsLockedRefusalText(gpsAgeMs: number | bigint | null | undefined): string {
  const age = gpsAgeMs === null || gpsAgeMs === undefined ? null : formatAge(gpsAgeMs);
  return age
    ? `The radio refused the change: GPS time is protected (last valid GPS report ${age} ago; a valid report under 5 s old refuses manual changes).`
    : "The radio refused the change: GPS time is protected (a valid GPS report arrived less than 5 s ago; manual changes are refused).";
}

/** After a new measurement: a previous refusal is cleared once protection is gone, or refreshed to the new measured
 *  GPS age while protection is still active. No refusal is invented when none was shown. */
export function updatedRefusal(
  refusalText: string,
  protectedFlag: boolean,
  gpsAgeMs: number | null,
): { text: string; ageMs: number | null } | null {
  if (!refusalText) return null;
  if (!protectedFlag) return null;
  const age = gpsAgeMs === null || gpsAgeMs === undefined ? null : gpsAgeMs;
  return { text: gpsLockedRefusalText(age), ageMs: age };
}

/** The radio's TIME_SET success answer, acknowledged without implying it stays forever (decision 13). */
export function formatSetSuccess(ans: TimeSetAnswer): string {
  const label = sourceLabel(true, ans.source);
  return `The radio applied the change: clock set to ${formatUtcMs(ans.utc_ms)} (${label}).`;
}

export type ClockActionState = {
  connected: boolean;
  unsupported: boolean;
  measuring: boolean;
  setting: boolean;
  /** `measurement.protected` or a `GpsLocked` refusal just seen. */
  protectedByGps: boolean;
  gpsAgeMs?: number | null;
};

const protectedReason = (gpsAgeMs?: number | null): string => {
  const age = gpsAgeMs === null || gpsAgeMs === undefined ? null : formatAge(gpsAgeMs);
  return age
    ? `GPS protection is active: last valid GPS report ${age} ago; manual changes are refused within 5 s of a valid report.`
    : "GPS protection is active: a valid GPS report arrived less than 5 s ago; manual changes are refused.";
};

/** FR-3/FR-4/§7.1: why "Use computer time" cannot be pressed, or "" when it can. */
export function overrideDisabledReason(s: ClockActionState): string {
  if (!s.connected) return "Connect to a radio to measure or set its clock.";
  if (s.unsupported) return CLOCK_UNSUPPORTED_NOTE;
  if (s.setting) return "Setting the radio's clock…";
  if (s.measuring) return "Measuring the radio's clock…";
  if (s.protectedByGps) return protectedReason(s.gpsAgeMs);
  return "";
}

/** Why "Refresh" cannot be pressed, or "" when it can (read-only, so GPS protection does not block it). */
export function refreshDisabledReason(s: ClockActionState): string {
  if (!s.connected) return "Connect to a radio to measure its clock.";
  if (s.unsupported) return CLOCK_UNSUPPORTED_NOTE;
  if (s.setting) return "Setting the radio's clock…";
  if (s.measuring) return "Measuring the radio's clock…";
  return "";
}
