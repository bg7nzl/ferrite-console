// RS-44 (NORAD 44909): the radio's RS44 screen finds its record by that catalogue number and needs one transponder
// whose uplink and downlink add up to 581.605 MHz. It is a custom satellite in Console, kept up to date from CelesTrak
// with this page's button. No Svelte and no runtime core here, so tests/unit/satrs44.test.ts runs it under Node.
import type { SatCustom } from "./core";
import { RS44 } from "./satpicks.ts";

/** RS-44's catalogue number (the radio's RS44 screen's; kept with the picks, which always include it). */
export { RS44 };

/** CelesTrak's elements for one catalogue number, as a name line and lines 1 and 2. */
export const RS44_URL = `https://celestrak.org/NORAD/elements/gp.php?CATNR=${RS44}&FORMAT=TLE`;

/** A TLE as read: `text` the three lines as kept (the name from the file). */
export type Tle = { id: number; name: string; line1: string; line2: string; text: string };

/**
 * A TLE (the name line, then lines 1 and 2) as kept. Throws when the answer isn't one: CelesTrak answers a bad
 * request in plain text too ("No GP data found"), which must not become a satellite.
 */
export function parseTle(text: string): Tle {
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.trimEnd())
    .filter((l) => l.trim().length > 0);
  if (lines.length < 3) throw new Error(`the answer has ${lines.length} line${lines.length === 1 ? "" : "s"}, not a TLE (a name line and lines 1 and 2)`);
  const [rawName, line1, line2] = lines;
  const m1 = /^1 (\d{5})/.exec(line1);
  const m2 = /^2 (\d{5})/.exec(line2);
  if (!m1 || !m2) throw new Error("lines 1 and 2 aren't a TLE");
  const id = Number(m1[1]);
  if (id !== Number(m2[1])) throw new Error(`lines 1 and 2 name different satellites (${m1[1]} and ${m2[1]})`);
  const name = rawName.trim();
  return { id, name, line1, line2, text: [name, line1, line2].join("\n") };
}

/** A TLE for RS-44, checked to be its own (CelesTrak's answer is not taken for another satellite). */
export function parseRs44(text: string): Tle {
  const t = parseTle(text);
  if (t.id !== RS44) throw new Error(`CelesTrak answered for catalogue number ${t.id}, not ${RS44}`);
  return t;
}

/** RS-44's elements from CelesTrak; throws what went wrong (offline, an error status, a bad answer). */
export async function fetchRs44(f: typeof fetch = globalThis.fetch): Promise<Tle> {
  let r: Response;
  try {
    r = await f(RS44_URL, { cache: "no-cache" });
  } catch {
    throw new Error("CelesTrak can't be reached (offline, or it is down)");
  }
  if (!r.ok) throw new Error(`CelesTrak answered ${r.status} ${r.statusText}`.trim());
  return parseRs44(await r.text());
}

/** The catalogue number a pasted TLE names (lines 1 and 2), or null when it isn't one. */
export function tleNorad(tle: string): number | null {
  try {
    return parseTle(tle).id;
  } catch {
    return null;
  }
}

/**
 * RS-44 as a custom satellite: its elements, the name on the radio, and the one FM transponder the RS44 screen
 * needs (145.965 up, 435.640 down: single frequencies, not a range).
 */
export function rs44Custom(t: Tle): SatCustom {
  return {
    tle: t.text,
    short: "RS-44",
    tps: [{ desc: "", mode: "FM", down: "435.640", up: "145.965", tone: "" }],
  };
}

/**
 * The custom satellites with `c` in the place of the one with catalogue number `id` (the first, and any duplicates
 * dropped), or added when there is none: RS-44 stays one record.
 */
export function upsertCustom(customs: SatCustom[], c: SatCustom, id = RS44): SatCustom[] {
  const out: SatCustom[] = [];
  let put = false;
  for (const x of customs) {
    if (tleNorad(x.tle) !== id) out.push(x);
    else if (!put) {
      out.push(c);
      put = true;
    }
  }
  if (!put) out.push(c);
  return out;
}
