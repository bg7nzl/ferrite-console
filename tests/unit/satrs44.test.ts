// RS-44's update (NORAD 44909): CelesTrak's answer read as a TLE, the custom satellite with the RS44 screen's
// frequencies, and the upsert that keeps it one record.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fetchRs44, parseRs44, parseTle, RS44, rs44Custom, tleNorad, upsertCustom, type Tle } from "../../src/lib/satrs44.ts";

const TLE = [
  "RS-44 & BREEZE-KM R/B   ",
  "1 44909U 19096E   26342.65949350  .00000049  00000+0  14146-3 0  9990",
  "2 44909  82.5217 223.7612 0218464  96.3984 266.2043 12.79750551324666",
].join("\n");
const ISS = [
  "ISS (ZARYA)",
  "1 25544U 98067A   26304.75703384  .00006360  00000+0  12291-3 0  9994",
  "2 25544  51.6332 344.2755 0007028 332.5119  27.5497 15.49131714592920",
].join("\n");

const tle = (text: string): Tle => parseTle(text);

test("RS-44: CelesTrak's three lines read as the name and the two element lines", () => {
  const t = tle(TLE);
  assert.equal(t.id, 44909);
  assert.equal(t.name, "RS-44 & BREEZE-KM R/B", "the name line's trailing spaces go");
  assert.equal(t.line1, "1 44909U 19096E   26342.65949350  .00000049  00000+0  14146-3 0  9990");
  assert.equal(t.line2, "2 44909  82.5217 223.7612 0218464  96.3984 266.2043 12.79750551324666");
  assert.equal(t.text, ["RS-44 & BREEZE-KM R/B", t.line1, t.line2].join("\n"));
  assert.equal(tleNorad(TLE), 44909);
});

test("RS-44: an empty, short or non-TLE answer throws instead of becoming a satellite", () => {
  assert.throws(() => tle(""), /not a TLE/);
  assert.throws(() => tle("No GP data found"), /not a TLE/);
  assert.throws(() => tle(`${TLE.split("\n")[0]}\n${TLE.split("\n")[1]}`), /not a TLE/);
  assert.throws(() => tle(`RS-44\n1 44909U ...\nnot line two`), /lines 1 and 2 aren't a TLE/);
  assert.throws(() => tle(`${ISS.split("\n")[0]}\n${ISS.split("\n")[1]}\n${TLE.split("\n")[2]}`), /different satellites/);
  assert.equal(tleNorad("nonsense"), null);
});

test("RS-44: an answer for another satellite is refused", () => {
  assert.equal(parseRs44(TLE).id, RS44);
  assert.throws(() => parseRs44(ISS), /not 44909/);
});

test("RS-44: a failed fetch throws with the reason, and no record can come of it", async () => {
  const reply = (body: string, init?: ResponseInit) => async () => new Response(body, init);
  // Offline (the fetch itself failed).
  await assert.rejects(
    fetchRs44(async () => {
      throw new TypeError("Failed to fetch");
    }),
    /CelesTrak can't be reached/,
  );
  // A non-2xx answer.
  await assert.rejects(fetchRs44(reply("", { status: 503, statusText: "Service Unavailable" })), /503 Service Unavailable/);
  // A body that isn't a usable TLE: empty, short, or another satellite.
  await assert.rejects(fetchRs44(reply("")), /not a TLE/);
  await assert.rejects(fetchRs44(reply(TLE.split("\n").slice(0, 2).join("\n"))), /not a TLE/);
  await assert.rejects(fetchRs44(reply(ISS)), /not 44909/);
  // fetchRs44 rejected: it returns no Tle, so rs44Custom/upsertCustom are never reached and no record appears.
});

test("RS-44: the custom satellite has the one FM transponder the RS44 screen finds (single frequencies)", () => {
  const c = rs44Custom(tle(TLE));
  assert.equal(c.short, "RS-44");
  assert.equal(c.tle, tle(TLE).text);
  assert.deepEqual(c.tps, [{ desc: "", mode: "FM", down: "435.640", up: "145.965", tone: "" }]);
});

test("RS-44: upsert replaces its record by catalogue number, never adds a second", () => {
  const mine: { tle: string; short: string; tps: { desc: string; mode: "FM" | "APRS"; down: string; up: string; tone: string }[] } = {
    tle: TLE.replace("26342", "26341"),
    short: "RS-44",
    tps: [],
  };
  const other = { tle: ISS, short: "ISS", tps: [] };
  const fresh = rs44Custom(tle(TLE));
  const once = upsertCustom([mine, other], fresh);
  assert.equal(once.length, 2, "one RS-44 and the ISS");
  assert.equal(once[0], fresh, "the RS-44 in its old place");
  assert.equal(once[1], other);
  const twice = upsertCustom([mine, other, { ...mine, short: "dup" }], fresh);
  assert.equal(twice.length, 2, "a duplicate RS-44 is dropped");
  assert.deepEqual(upsertCustom([], fresh), [fresh], "none before: added");
});
