// Which satellites go on the radio (SAT-21, SAT-26, SAT-27; decision 485), with no Svelte or core so
// tests/unit/satpicks.test.ts runs it under Node. The radio keeps 32 (SAT-2).
//
// - The list: data.ferritefw.dev's satellites in the file's order, a custom one with the same catalogue number in its
//   place, then the other custom ones in the order added.
// - Picks: null until the owner changes one (the default: every custom satellite, then the two-way ones, so a new
//   two-way satellite in the file is picked by itself), then the ids the owner picked. Ids no longer listed drop out.

/** RS-44's catalogue number: the radio's RS44 screen finds this satellite by it, so its record is kept on the radio
 * and it is always picked (never unpicked). */
export const RS44 = 44909;

/** What the picks need of a satellite (a SatRow has it). */
export type PickSat = { id: number; status: string; tps: { up: number; kind: string }[] };

/** SAT-14.1: the SSTV bits of a record's flags byte (the link record's byte 1: transponder k at bit 2 + k). */
export const SSTV_BITS = 0x7c;

/**
 * SAT-26, SAT-21: a custom satellite's record as typed, with the starting flags the radio held for it (byte 1's other
 * bits: half duplex, Doppler on one side); its SSTV bits stay as typed (SAT-14.1, console#241).
 */
export function keepStarting(record: ArrayLike<number>, held: ArrayLike<number> | undefined): Uint8Array {
  const rec = new Uint8Array(record);
  if (held) rec[1] = (held[1] & ~SSTV_BITS) | (rec[1] & SSTV_BITS);
  return rec;
}

/** Two-way: a transponder with an uplink that isn't a beacon (the radio can transmit to it). */
export const twoWay = (s: PickSat) => s.tps.some((t) => t.up > 0 && t.kind !== "Beacon");

/** The file's satellites with the custom ones: a custom one takes the place of the file's with its number. */
export function merged<T extends PickSat>(file: T[], custom: T[]): T[] {
  const mine = new Map(custom.map((c) => [c.id, c]));
  const out = file.map((s) => mine.get(s.id) ?? s);
  const inFile = new Set(file.map((s) => s.id));
  return [...out, ...custom.filter((c) => !inFile.has(c.id))];
}

/** The picks cut to the radio's places: the ids kept, and every id left out (empty: nothing went). */
export type Fitted = { ids: number[]; dropped: number[] };

/**
 * `ids` cut to `max`. RS-44 keeps a place while the list has it and there is one: it is added at the end when `ids`
 * lacks it, and past `max` it takes the last kept place, moving that id out. `dropped` names every id left out (whether
 * the places simply ran out or one made room for RS-44), so the caller can tell the owner and keep the picks in step.
 */
export function fitPicks(list: PickSat[], ids: number[], max: number): Fitted {
  if (max <= 0) return { ids: [], dropped: [...ids] };
  const has = list.some((s) => s.id === RS44);
  const ordered = has && !ids.includes(RS44) ? [...ids, RS44] : ids;
  if (ordered.length <= max) return { ids: ordered, dropped: [] };
  const kept = ordered.slice(0, max);
  const dropped = ordered.slice(max);
  if (has && !kept.includes(RS44)) {
    const removed = kept.pop();
    kept.push(RS44);
    const at = dropped.indexOf(RS44);
    if (at >= 0) dropped.splice(at, 1);
    if (removed !== undefined) dropped.push(removed);
  }
  return { ids: kept, dropped };
}

/**
 * The default picks: every custom satellite, then the two-way ones in the list's order; past `max`, the custom ones
 * first, then active before the rest and voice before APRS (as Console 0.9.8 cut the list). A default may make room
 * for RS-44 quietly.
 */
export function defaults(list: PickSat[], customIds: Set<number>, max: number): number[] {
  if (max <= 0) return [];
  const rank = (s: PickSat) =>
    (customIds.has(s.id) ? 0 : 4) + (s.status === "active" ? 0 : 2) + (s.tps.some((t) => t.kind === "Voice") ? 0 : 1);
  const ranked = list
    .map((s, i) => ({ s, i }))
    .filter(({ s }) => customIds.has(s.id) || twoWay(s))
    .sort((a, b) => rank(a.s) - rank(b.s) || a.i - b.i)
    .map((x) => x.s.id);
  // RS-44 is always picked: fitPicks gives it a place when the list has it.
  return fitPicks(list, ranked, max).ids;
}

/**
 * The picked ids and the ones left out, in the list's order: the default while `stored` is null, else the stored ones
 * still listed. RS-44 is always among them while it is listed; `dropped` names every owner's pick the places had no
 * room for. The caller keeps the fitted ids (and says whose places went); only the default may leave them out quietly.
 */
export function picked(list: PickSat[], customIds: Set<number>, stored: number[] | null, max: number): Fitted {
  const want = new Set(stored ?? defaults(list, customIds, max));
  // RS-44 stays on the radio (the RS44 screen needs it): a stored pick that dropped it gets it back.
  if (list.some((s) => s.id === RS44)) want.add(RS44);
  const ids = list.filter((s) => want.has(s.id)).map((s) => s.id);
  return fitPicks(list, ids, max);
}

/**
 * A tick changed: the new picks (from then on stored), or why not: past `max` is refused (the radio keeps 32;
 * untick one first). `name` for the message.
 */
export function toggle(
  list: PickSat[],
  customIds: Set<number>,
  stored: number[] | null,
  id: number,
  on: boolean,
  max: number,
  name = "it",
): { picks: number[] } | { refused: string } {
  if (id === RS44 && !on) return { refused: "RS-44 stays on the radio: the RS44 screen needs it." };
  const now = picked(list, customIds, stored, max).ids;
  if (on === now.includes(id)) return { picks: now };
  if (!on) return { picks: now.filter((x) => x !== id) };
  if (now.length >= max) return { refused: `The radio keeps ${max} satellites and ${now.length} are picked: untick one before picking ${name}.` };
  const want = new Set([...now, id]);
  return { picks: list.filter((s) => want.has(s.id)).map((s) => s.id) };
}
