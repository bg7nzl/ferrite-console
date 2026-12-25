// Which satellites go on the radio (SAT-27, SAT-26): the default picks, the 32 places, custom satellites in the list.
import { test } from "node:test";
import assert from "node:assert/strict";
import { defaults, fitPicks, keepStarting, merged, picked, RS44, toggle, twoWay, type PickSat } from "../../src/lib/satpicks.ts";

const voice = (id: number, status = "active"): PickSat => ({ id, status, tps: [{ up: 145_850_000, kind: "Voice" }] });
const listen = (id: number): PickSat => ({ id, status: "active", tps: [{ up: 0, kind: "Beacon" }] });
const aprs = (id: number): PickSat => ({ id, status: "active", tps: [{ up: 145_825_000, kind: "APRS" }] });
const none = new Set<number>();

test("SAT-27: two-way satellites picked to start, receive-only ones off", () => {
  assert.equal(twoWay(voice(1)), true);
  assert.equal(twoWay(aprs(1)), true);
  assert.equal(twoWay(listen(1)), false);
  assert.equal(twoWay({ id: 1, status: "active", tps: [{ up: 145_000_000, kind: "Beacon" }] }), false);
  const list = [voice(1), listen(2), aprs(3), listen(4)];
  assert.deepEqual(picked(list, none, null, 32).ids, [1, 3]);
});

test("SAT-27: a new two-way satellite in the file is picked only while the owner never changed the picks", () => {
  const list = [voice(1), voice(2)];
  const grown = [voice(1), voice(2), voice(5)];
  assert.deepEqual(picked(grown, none, null, 32).ids, [1, 2, 5], "the default follows the file");
  const r = toggle(list, none, null, 2, false, 32);
  assert.ok("picks" in r);
  assert.deepEqual(r.picks, [1]);
  assert.deepEqual(picked(grown, none, r.picks, 32).ids, [1], "changed once: the new one stays off");
});

test("SAT-27: picks of satellites no longer listed drop out quietly", () => {
  assert.deepEqual(picked([voice(1), listen(4)], none, [1, 4, 9], 32).ids, [1, 4]);
});

test("SAT-27: the 32 places: picking past them is refused with the reason; the default stops at 32", () => {
  const list = Array.from({ length: 40 }, (_, i) => voice(i + 1, i < 35 ? "active" : "unknown"));
  const d = picked(list, none, null, 32).ids;
  assert.equal(d.length, 32);
  const r = toggle(list, none, null, 40, true, 32, "SO-50");
  assert.ok("refused" in r);
  assert.match(r.refused, /keeps 32 satellites and 32 are picked: untick one before picking SO-50/);
  const off = toggle(list, none, null, 1, false, 32);
  assert.ok("picks" in off);
  const on = toggle(list, none, off.picks, 40, true, 32);
  assert.ok("picks" in on);
  assert.equal(on.picks.length, 32);
  assert.ok(on.picks.includes(40) && !on.picks.includes(1));
  // past 32 by default: the active ones first, voice before APRS
  const mix = [...Array.from({ length: 31 }, (_, i) => voice(i + 1, "unknown")), aprs(50), voice(60)];
  const dm = defaults(mix, none, 32);
  assert.equal(dm.length, 32);
  assert.ok(dm.includes(60) && dm.includes(50) && !dm.includes(31));
});

const rs44 = (): PickSat => ({ id: RS44, status: "unknown", tps: [{ up: 0, kind: "Beacon" }] });

test("RS-44: always picked, whatever the stored picks; cancelling it is refused", () => {
  const list = [voice(1), rs44(), voice(3)];
  assert.deepEqual(picked(list, none, null, 32).ids, [1, RS44, 3], "the default has it");
  assert.ok(defaults(list, none, 32).includes(RS44));
  assert.deepEqual(picked(list, none, [1, 3], 32).ids, [1, RS44, 3], "a stored list without it gets it back");
  assert.deepEqual(picked(list, none, [3], 32).ids, [RS44, 3], "in the list's order");
  const r = toggle(list, none, [1, RS44, 3], RS44, false, 32, "RS-44");
  assert.ok("refused" in r);
  assert.match(r.refused, /RS-44/);
  // The other satellites still tick and untick.
  const off = toggle(list, none, [1, RS44, 3], 3, false, 32);
  assert.ok("picks" in off);
  assert.deepEqual(off.picks, [1, RS44]);
  const on = toggle(list, none, [1, RS44], 3, true, 32);
  assert.ok("picks" in on);
  assert.deepEqual(on.picks, [1, RS44, 3]);
});

test("RS-44: kept when the picked list is full; the places stay the radio's", () => {
  const list = [rs44(), ...Array.from({ length: 40 }, (_, i) => voice(i + 1))];
  const stored = list.slice(1, 33).map((s) => s.id);
  const fit = picked(list, none, stored, 32);
  assert.equal(fit.ids.length, 32);
  assert.ok(fit.ids.includes(RS44), "a full stored list keeps it");
  assert.ok(!fit.ids.includes(list[32].id), "the last picked is cut");
  assert.deepEqual(fit.dropped, [list[32].id], "with RS-44 already in the kept prefix, the cut one is still reported");
  const d = defaults(list, none, 32);
  assert.equal(d.length, 32);
  assert.ok(d.includes(RS44));
});

test("RS-44: in the kept prefix, not at the list's end, it still names the owner's pick that went", () => {
  const list = [...Array.from({ length: 15 }, (_, i) => voice(i + 1)), rs44(), ...Array.from({ length: 25 }, (_, i) => voice(i + 16))];
  assert.equal(list[15].id, RS44, "RS-44 is in the middle, inside the first 32");
  const stored = [...Array.from({ length: 15 }, (_, i) => i + 1), ...Array.from({ length: 17 }, (_, i) => i + 16)]; // 32 voices, no RS-44
  const fit = picked(list, none, stored, 32);
  assert.equal(fit.ids.length, 32);
  assert.ok(fit.ids.includes(RS44));
  assert.deepEqual(fit.dropped, [32], "the id past the kept prefix is reported, not silently cut");
  assert.ok(!fit.ids.includes(32));
});

test("RS-44: at the end of the list (a custom one merged after the file) it takes the last place, and says whose", () => {
  const file = Array.from({ length: 32 }, (_, i) => voice(i + 1));
  const list = merged(file, [rs44()]);
  assert.equal(list[list.length - 1].id, RS44, "a custom satellite the file lacks is appended last");
  const stored = file.map((s) => s.id); // 32, not RS-44
  const fitted = fitPicks(list, list.map((s) => s.id), 32);
  assert.deepEqual(fitted.dropped, [32], "the last of the picks made room");
  const fit = picked(list, none, stored, 32);
  assert.equal(fit.ids.length, 32);
  assert.ok(fit.ids.includes(RS44));
  assert.deepEqual(fit.dropped, [32], "the owner's pick that made room is named");
  assert.ok(!fit.ids.includes(32));
  // Kept as the fitted picks (as Console persists them), the tick and a re-pick agree: untick one, pick it again.
  const off = toggle(list, none, fit.ids, 1, false, 32);
  assert.ok("picks" in off);
  const back = toggle(list, none, off.picks, 32, true, 32);
  assert.ok("picks" in back);
  assert.deepEqual(back.picks, [...Array.from({ length: 31 }, (_, i) => i + 2), RS44]);
  assert.ok(back.picks.includes(32) && back.picks.includes(RS44));
});

test("SAT-26: a custom satellite takes the place of the file's with its number, is picked to start, and comes first past 32", () => {
  const file = [voice(1), listen(2), voice(3)];
  const mine = [{ ...listen(2), status: "unknown" }, listen(7)];
  const list = merged(file, mine);
  assert.deepEqual(list.map((s) => s.id), [1, 2, 3, 7]);
  assert.equal(list[1].status, "unknown", "the custom one in the file's place");
  const ids = new Set([2, 7]);
  assert.deepEqual(picked(list, ids, null, 32).ids, [1, 2, 3, 7], "custom ones picked though receive only");
  assert.deepEqual(picked(list, ids, null, 3).ids, [1, 2, 7], "past the places: custom first");
});

test("SAT-26, SAT-14.1 (console#241): a custom satellite's SSTV bits as typed win over the radio's old flags byte", () => {
  // typed: SSTV on transmitter 2 (bit 3), nothing else; the radio held half duplex + 70 cm-only Doppler, no SSTV
  const typed = [0, 0b0000_1000, 1, 0];
  const held = [0, 0b0000_0011, 1, 0];
  assert.deepEqual([...keepStarting(typed, held)], [0, 0b0000_1011, 1, 0]);
  // an SSTV bit the radio held that the satellite no longer has goes
  assert.deepEqual([...keepStarting([0, 0, 1, 0], [0, 0b0000_0101, 1, 0])], [0, 0b0000_0001, 1, 0]);
  // nothing held: as typed, and a copy
  const r = [0, 0b0000_0100, 1, 0];
  const out = keepStarting(r, undefined);
  assert.deepEqual([...out], r);
  assert.notEqual(out as unknown, r as unknown);
});
