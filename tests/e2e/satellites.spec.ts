// Satellites (SAT-2, SAT-3, SAT-13, SAT-15, SAT-18, SAT-21, SAT-26, SAT-27; LINK-63 – LINK-65) through the bridge: the
// list from bg7nzl.cn (tests/e2e/fixtures/satellites/sats.json: six satellites, one with only a 10 m
// transmitter the radio can't use), picks, your own satellite from a pasted TLE, a write (picks, info with the
// declination, no clock) read back from the radio, and the refresh on connect when the picks or the list changed, at
// most once a day. Simulator only: a
// test shouldn't rewrite a radio's satellites.
import { type Page, type Route } from "@playwright/test";
import { readFileSync } from "node:fs";
import { connect, disconnect, expect, onRadio, openConsole, shot, state, test } from "./helpers";
import { DATA, blockTiles } from "./sitedata";

test.skip(onRadio(), "rewrites the radio's satellites: simulator only");
test.afterEach(async ({ page }) => disconnect(page));

const long = 30_000;
const FIX = readFileSync(new URL("./fixtures/satellites/sats.json", import.meta.url), "utf8");
const day = 86_400;
const utc = (d: string) => Date.parse(`${d}T00:00:00Z`) / 1000;

/** The fixture built on `built`, every element epoch `shift` days later. */
function file(built: string, shift = 0): string {
  const f = JSON.parse(FIX);
  f.built = built;
  for (const s of f.satellites) s.elements.epoch = new Date(Date.parse(`${s.elements.epoch}Z`) + shift * day * 1000).toISOString().replace("Z", "");
  return JSON.stringify(f);
}

/** bg7nzl.cn's latest/sats.json from `body()` (asked again on every fetch); other data requests 404. */
async function serveSats(page: Page, body: () => string): Promise<string[]> {
  const asked: string[] = [];
  await blockTiles(page);
  const headers = { "Access-Control-Allow-Origin": "*" };
  await page.route("https://bg7nzl.cn/files/bt9000/latest/sats.json", async (route: Route) => {
    asked.push(new URL(route.request().url()).pathname.slice(1));
    return route.fulfill({ body: body(), contentType: "application/json", headers });
  });
  await page.route(`${DATA}/**`, (route: Route) => {
    asked.push(new URL(route.request().url()).pathname.slice(1));
    return route.fulfill({ status: 404, body: "Not Found", headers });
  });
  return asked;
}

type Held = { id: number; short: string; epoch: number }[];
const held = (page: Page) => state(page, (f: any) => (f.satellites.held as Held | null)?.map((s) => ({ id: s.id, short: s.short, epoch: s.epoch })) ?? null);
const info = (page: Page) => state(page, (f: any) => f.satellites.info as { decl: number | null; stamp: number; written: number } | null);
const toolbar = (page: Page) => page.getByRole("toolbar", { name: "Satellites" });
// one table (Alex, Nov 14, 2026): the list, sorted by next pass; "On the radio" says which the radio holds
const listRows = (page: Page) => page.getByRole("table", { name: "Satellites" }).locator("tbody tr");
const radioRows = (page: Page) => listRows(page).filter({ has: page.locator("td.onradio.yes") });

// LINK-1's requests, as the bridge's binary frames carry them (the cable runs uncompressed: COBS, CRC-16, then
// type, seq, payload). For the clock regression: what the radio is asked to write, not the page's text.
const MSG = { READ_MANY: 0x17, WRITE_MANY: 0x18, STREAM: 0x19, CLOCK: 0x63 } as const;
const WHAT = { SAT: 12, SAT_INFO: 13 } as const;
type Request = { ty: number; payload: Buffer };
const CRC16 = (b: Buffer): number => {
  let crc = 0xffff;
  for (const x of b) {
    crc ^= x << 8;
    for (let i = 0; i < 8; i++) crc = crc & 0x8000 ? ((crc << 1) ^ 0x1021) & 0xffff : (crc << 1) & 0xffff;
  }
  return crc;
};
const cobsDecode = (enc: Buffer): Buffer | null => {
  const out: number[] = [];
  for (let i = 0; i < enc.length; ) {
    const code = enc[i];
    if (code === 0 || i + code > enc.length) return null;
    for (let k = 1; k < code; k++) out.push(enc[i + k]);
    i += code;
    if (code < 0xff && i < enc.length) out.push(0);
  }
  return Buffer.from(out);
};
/** Every request Console writes to the bridge, decoded. */
function sentRequests(page: Page): Request[] {
  const out: Request[] = [];
  page.on("websocket", (ws) =>
    ws.on("framesent", (f) => {
      if (typeof f.payload === "string") return;
      const wire = Buffer.from(f.payload as Buffer);
      for (let start = 0; start < wire.length; ) {
        const end = wire.indexOf(0, start);
        if (end < 0) break;
        const seg = wire.subarray(start, end);
        start = end + 1;
        if (!seg.length) continue;
        const body = cobsDecode(seg);
        if (!body || body.length < 4 || CRC16(body.subarray(0, body.length - 2)) !== body.readUInt16LE(body.length - 2)) continue;
        out.push({ ty: body[0], payload: body.subarray(2, body.length - 2) });
      }
    }),
  );
  return out;
}
const clockRequests = (frames: Request[]) => frames.filter((f) => f.ty === MSG.CLOCK);
/** No CLOCK set (4-byte payload) or read went to the radio. */
function expectNoClock(frames: Request[], when: string) {
  expect(frames.filter((f) => f.ty === MSG.CLOCK && f.payload.length === 4), `a CLOCK setting went to the radio ${when}`).toEqual([]);
  expect(clockRequests(frames), `a CLOCK request went to the radio ${when}`).toEqual([]);
}
type WriteEntry = { what: number; index: number; len: number };
function writes(frames: Request[], what: number): WriteEntry[] {
  const out: WriteEntry[] = [];
  for (const f of frames) {
    if (f.ty !== MSG.WRITE_MANY || f.payload[0] !== what) continue;
    for (let o = 1; o + 3 <= f.payload.length; ) {
      const index = f.payload.readUInt16LE(o);
      const len = f.payload[o + 2];
      out.push({ what, index, len });
      o += 3 + len;
    }
  }
  return out;
}
const readMany = (frames: Request[], what: number) =>
  frames.some((f) => f.ty === MSG.STREAM && f.payload[0] === MSG.READ_MANY && f.payload[1] === what);
/** SAT (clear all, then records 0..n-1, 152 bytes each) and SAT_INFO (16 bytes) written whole and read back. */
function expectSatWritten(frames: Request[], n: number, when: string) {
  const sat = writes(frames, WHAT.SAT);
  expect(sat.map((e) => e.index), `the SAT records written ${when}`).toEqual([0xffff, ...Array.from({ length: n }, (_, i) => i)]);
  expect(sat.every((e) => (e.index === 0xffff ? e.len === 0 : e.len === 152)), `the SAT record lengths ${when}`).toBe(true);
  expect(writes(frames, WHAT.SAT_INFO), `the SAT_INFO written ${when}`).toEqual([{ what: WHAT.SAT_INFO, index: 0, len: 16 }]);
  expect(readMany(frames, WHAT.SAT), `SAT read back ${when}`).toBe(true);
  expect(readMany(frames, WHAT.SAT_INFO), `SAT_INFO read back ${when}`).toBe(true);
}

/** Connected on the Satellites page with the radio's satellites read. */
async function ready(page: Page) {
  await connect(page);
  await expect.poll(() => held(page), { timeout: long, message: "the radio's satellites read" }).not.toBeNull();
  await expect.poll(() => state(page, (f: any) => f.satellites.busy as string), { timeout: long }).toBe("");
}

/** A connect may skip the auto-sync only when the radio already holds the same picks and data as new as the file. */
async function expectHeldCurrent(page: Page, n: number) {
  const s = await state(page, (f: any) => ({
    held: (f.satellites.held as { id: number }[] | null)?.map((x) => x.id).sort((a, b) => a - b) ?? [],
    picks: (f.satellites.toWrite as { id: number }[]).map((x) => x.id).sort((a, b) => a - b),
    built: f.satellites.file?.built as number | undefined,
    stamp: f.satellites.info?.stamp as number | undefined,
  }));
  expect(s.picks.length, "no auto-write only when n satellites are already picked").toBe(n);
  expect(s.held, "the radio already holds the same picked set").toEqual(s.picks);
  expect(typeof s.built, "satellite list loaded").toBe("number");
  expect(typeof s.stamp, "the radio's SAT_INFO was read").toBe("number");
  expect(s.stamp!).toBeGreaterThanOrEqual(s.built!);
}

/** On connect: either the full auto-write happened, or the radio proves it already holds the current picks/file. */
async function expectConnectSync(page: Page, frames: Request[], n: number) {
  if ([...writes(frames, WHAT.SAT), ...writes(frames, WHAT.SAT_INFO)].length) {
    expectSatWritten(frames, n, "auto-syncing on connect");
  } else {
    await expectHeldCurrent(page, n);
  }
}

/** Write with the toolbar; the page's note says how many. */
async function write(page: Page, n: number) {
  await toolbar(page).getByRole("button", { name: "Write to radio" }).click();
  const done = page.locator(".pg-banner.ok");
  await expect(done).toContainText(`Wrote ${n} satellite${n === 1 ? "" : "s"};`, { timeout: long });
  await expect(done).not.toContainText("clock");
}

test("the list: only what an FM handheld can work, all written, with the declination, read back", async ({ page }, info_) => {
  const sent = sentRequests(page);
  await serveSats(page, () => file("2026-10-31"));
  await openConsole(page, "satellites");
  await page.evaluate(() => ((window as any).ferrite.library.placeText = "49.2827, -123.1207"));
  await expect(page.getByRole("checkbox", { name: "Set the radio's clock on connect" })).toHaveCount(0);
  await expect(listRows(page)).toHaveCount(5);
  await expect(page.getByRole("table", { name: "Satellites" })).not.toContainText("TEVEL2-8");
  await expect(page.locator("[data-status]")).toContainText("List of 2026-10-31: 5 satellites an FM handheld can work.");
  // SAT-27: every one picked to start (all two-way)
  await expect(page.getByRole("checkbox", { name: /^Pick / })).toHaveCount(5);
  await expect(page.locator('[data-k="picks"]')).toContainText("Picked for the radio: 5 of 32");
  await expect(listRows(page).filter({ hasText: "SO-50" })).toContainText("tone 67.0 (arm 74.4)");
  await ready(page);
  expectNoClock(sent, "connecting");
  // A fresh radio auto-syncs on connect; a shared worker simulator may already hold these picks and fresh data.
  await expectConnectSync(page, sent, 5);
  await shot(page, info_, "satellites-01-list");
  const before = Math.floor(Date.now() / 1000);
  const at = sent.length;
  await write(page, 5);
  expectNoClock(sent.slice(at), "writing the satellites");
  expectSatWritten(sent.slice(at), 5, "writing the satellites");
  await expect(page.locator(".pg-banner.ok")).toContainText(/declination \d+\.\d° [EW] at /);
  await expect(radioRows(page)).toHaveCount(5);
  const listed = await state(page, (f: any) => f.satellites.file.sats.map((s: { id: number }) => s.id) as number[]);
  expect((await held(page))!.map((s) => s.id)).toEqual(listed); // the whole list, in its order
  await expect(page.locator('[data-k="radio-state"]')).toContainText("The radio has your picks (5 satellites).");
  // sorted by next pass: up now first, then the soonest
  const order = await listRows(page).locator("td.pass").allTextContents();
  const up = order.filter((t) => t.startsWith("Up now")).length;
  expect(order.slice(0, up).every((t) => t.startsWith("Up now"))).toBe(true);
  await expect(radioRows(page).filter({ hasText: "SO-50" })).toContainText("arm 74.4");
  const i = (await info(page))!;
  expect(i.stamp).toBe(utc("2026-10-31"));
  expect(i.written).toBeGreaterThanOrEqual(before);
  expect(i.decl).not.toBeNull();
  await expect(page.locator("[data-radio-info]")).toContainText("5 of 32 satellites · declination");
  await expect(page.locator("[data-radio-info]")).not.toContainText("radio clock");
  await shot(page, info_, "satellites-02-written");
});

test("SAT-21: a connect puts the picks on the radio when its set differs or the list is newer, once a day; a radio with none gets it too", async ({ page }) => {
  const sent = sentRequests(page);
  let body = file("2026-10-30");
  await serveSats(page, () => body);
  await openConsole(page, "satellites");
  await expect(listRows(page)).toHaveCount(5);
  await ready(page);
  expectNoClock(sent, "connecting");
  await expectConnectSync(page, sent, 5);
  const at = sent.length;
  await write(page, 5);
  expectNoClock(sent.slice(at), "writing the satellites");
  expectSatWritten(sent.slice(at), 5, "writing the satellites");
  const was = (await held(page))!;
  expect(was.length).toBe(5);
  expect((await info(page))!.stamp).toBe(utc("2026-10-30"));
  await disconnect(page);

  // Two days on, a newer list (every epoch a day later): the connect writes it, no prompt.
  body = file("2026-11-01", 1);
  await page.clock.setSystemTime(Date.now() + 2 * day * 1000);
  await page.goto("about:blank"); // a new visit: nothing kept in memory
  const auto = sent.length;
  await openConsole(page, "live");
  await ready(page);
  const toast = page.locator("[data-sat-toast]");
  await expect(toast).toContainText("Updated the radio's 5 satellites with fresh elements (data of 2026-11-01).", { timeout: long });
  await expect.poll(async () => (await info(page))?.stamp, { timeout: long }).toBe(utc("2026-11-01"));
  expectNoClock(sent.slice(auto), "auto-syncing on connect");
  expectSatWritten(sent.slice(auto), 5, "auto-syncing on connect");
  const now = (await held(page))!;
  expect(now.map((s) => s.id)).toEqual(was.map((s) => s.id));
  expect(now.map((s) => s.epoch - was.find((w) => w.id === s.id)!.epoch)).toEqual([day, day, day, day, day]);
  const written = (await info(page))!.written;
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await disconnect(page);

  // An even newer list at once: written under a day ago, so no second write.
  body = file("2026-11-02", 2);
  const none = sent.length;
  await ready(page);
  await page.waitForTimeout(3000);
  await expect(toast).toHaveCount(0);
  expect((await info(page))!.written).toBe(written);
  expectNoClock(sent.slice(none), "connecting");

  // A radio holding none, a day later: it gets the picks.
  await page.evaluate(() => (window as any).ferrite.radio.connectedLink.writeRecords(12, [{ index: 0xffff, record: new Uint8Array() }]));
  await disconnect(page);
  await page.clock.setSystemTime(Date.now() + 4 * day * 1000);
  const again = sent.length;
  await ready(page);
  await expect(toast).toContainText("Put your 5 picked satellites on the radio", { timeout: long });
  await expect.poll(async () => (await held(page))?.length, { timeout: long }).toBe(5);
  expectNoClock(sent.slice(again), "auto-syncing on connect");
  expectSatWritten(sent.slice(again), 5, "auto-syncing on connect");
  expectNoClock(sent, "through the SAT-21 flow");
});

test("SAT-23: one list sorted by next pass; the map shows the satellite picked in its menu or a row clicked", async ({ page }) => {
  await serveSats(page, () => file("2026-10-31"));
  await openConsole(page, "satellites");
  await page.evaluate(() => ((window as any).ferrite.library.placeText = "49.2827, -123.1207"));
  await expect(listRows(page)).toHaveCount(5);
  await ready(page);
  const menu = page.getByRole("combobox", { name: "Satellite on the map" });
  const caption = page.locator('[data-k="satmap"]');
  await expect(menu).toBeVisible();
  // SAT-23: each satellite's next pass over the place, and the map's passes
  await expect(page.getByRole("table", { name: "Satellites" }).locator("td.pass").first()).toHaveText(/(Up now until|Today|Tomorrow|[A-Z][a-z]{2}) .*\d+°|none in 2 days/);
  await expect(page.locator('[data-k="pass"]')).toContainText(/Next over you|Over you now|No pass/);
  // the menu
  await menu.selectOption({ label: "SO-50" });
  await expect(menu.locator("option:checked")).toHaveText("SO-50");
  await expect(caption).toContainText("km up");
  // a row in the list
  await listRows(page).filter({ hasText: "AO-27" }).locator("td.pass").click();
  await expect(menu.locator("option:checked")).toHaveText("AO-27");
  // one table, no second list of the radio's
  await expect(page.getByRole("table")).toHaveCount(1);
  // sorted by next pass: the passes' times never go backwards (no-pass rows last)
  const keys = await listRows(page).evaluateAll((trs) => trs.map((tr) => tr.querySelector("td.pass")?.textContent ?? ""));
  const firstNone = keys.findIndex((k) => k.startsWith("none") || k === "–");
  if (firstNone >= 0) expect(keys.slice(firstNone).every((k) => k.startsWith("none") || k === "–")).toBe(true);
});

/** A TLE line with its checksum (SAT-26: digits added, a minus as 1, modulo 10). */
const sum = (l: string) => l + ([...l].reduce((a, c) => a + (c === "-" ? 1 : /\d/.test(c) ? +c : 0), 0) % 10);
/** SO-50's element set under another catalogue number, checksums right. */
const tleFor = (name: string, id: number) =>
  [
    name,
    sum(`1 ${id}U 02058C   26304.82911449  .00000904  00000+0  12403-3 0  999`),
    sum(`2 ${id}  64.5527  66.1378 0068979 237.1936 122.2515 14.8329683828472`),
  ].join("\n");

/** The fixture with a receive-only satellite (an SSTV downlink, no uplink) at the end. */
function withListenOnly(built: string): string {
  const f = JSON.parse(file(built));
  const so50 = f.satellites.find((s: { id: number }) => s.id === 27607);
  f.satellites.push({
    ...so50,
    id: 99001,
    name: "LISTEN-1",
    short: "LISTEN-1",
    transmitters: [{ desc: "SSTV", mode: "FM", up: null, down: [435000000, 435000000], tone: null }],
  });
  return JSON.stringify(f);
}

test("SAT-26, SAT-27: your own satellite from a TLE, picks kept, and the sync writes the picked set", async ({ page }, info_) => {
  const sent = sentRequests(page);
  let body = withListenOnly("2026-10-31");
  await serveSats(page, () => body);
  await openConsole(page, "satellites");
  await expect(listRows(page)).toHaveCount(6);
  const pick = (name: string) => page.getByRole("checkbox", { name: `Pick ${name}`, exact: true });
  const picks = page.locator('[data-k="picks"]');
  // two-way picked to start, receive only off
  await expect(listRows(page).filter({ hasText: "LISTEN-1" })).toContainText("receive only");
  await expect(pick("LISTEN-1")).not.toBeChecked();
  await expect(pick("SO-50")).toBeChecked();
  await expect(picks).toContainText("5 of 32");

  // your own: the checksum checked, then the band, then added and picked
  await page.getByRole("button", { name: "Add your own satellite" }).click();
  const form = page.getByRole("region", { name: "Your satellite" });
  const good = tleFor("MYSAT 1", 99900);
  await form.getByLabel("TLE").fill(good.replace("64.5527", "64.5528"));
  await form.getByLabel("Downlink 1").fill("29.400");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(form.locator('[data-k="custom-error"]')).toContainText("Line 2's checksum doesn't match");
  await form.getByLabel("TLE").fill(good);
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(form.locator('[data-k="custom-error"]')).toContainText("the downlink 29.400 MHz is outside what the radio receives for a satellite (64-630 and 756-1300 MHz)");
  // SAT-28: off 2 m and 70 cm only receive only: with an uplink, refused
  await form.getByLabel("Downlink 1").fill("401.500");
  await form.getByLabel("Uplink 1").fill("145.850");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(form.locator('[data-k="custom-error"]')).toContainText("leave the uplink empty to listen only");
  await form.getByLabel("Uplink 1").fill("");
  await shot(page, info_, "satellites-03-own-form");
  await form.getByLabel("Downlink 1").fill("435.300");
  await form.getByLabel("Name on the radio").fill("MYSAT");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(page.locator('[data-k="custom-note"]')).toContainText("Added your satellite.");
  const mine = listRows(page).filter({ hasText: "MYSAT" });
  await expect(mine).toContainText("yours");
  await expect(mine).toContainText("Beacon ↓435.300 (receive only)");
  await expect(mine.locator("td").nth(4)).toContainText(/day|today/); // its data age, like the others
  await expect(pick("MYSAT")).toBeChecked();
  await expect(picks).toContainText("6 of 32");

  // one with the number of a satellite on the list takes its place
  await page.getByRole("button", { name: "Add your own satellite" }).click();
  await form.getByLabel("TLE").fill(tleFor("SAUDISAT 1C (SO-50)", 27607));
  await form.getByLabel("Name on the radio").fill("MY SO-50");
  await form.getByLabel("Downlink 1").fill("436.795");
  await form.getByLabel("Uplink 1").fill("145.850");
  await form.getByLabel("Tone 1").fill("67.0");
  await form.getByRole("button", { name: "Add", exact: true }).click();
  await expect(page.locator('[data-k="custom-note"]')).toContainText("SO-50 (catalogue number 27607) is on the list too: yours takes its place");
  await expect(listRows(page)).toHaveCount(7);
  await expect(pick("MY SO-50")).toBeChecked();

  // the picks changed: one off, the receive-only one on
  await pick("AO-27").uncheck();
  await pick("LISTEN-1").check();
  await expect(picks).toContainText("6 of 32 (your picks)");

  await shot(page, info_, "satellites-04-picks");
  // Write puts the picked set on the radio, yours as typed
  await ready(page);
  const at = sent.length;
  await write(page, 6);
  expectNoClock(sent.slice(at), "writing your picks");
  expectSatWritten(sent.slice(at), 6, "writing your picks");
  const want = [25544, 26931, 27607, 61781, 99001, 99900];
  expect((await held(page))!.map((s) => s.id).sort((a, b) => a - b)).toEqual(want);
  expect((await held(page))!.find((s) => s.id === 27607)!.short).toBe("MY SO-50");
  expect((await held(page))!.find((s) => s.id === 99900)!.short).toBe("MYSAT");
  await expect(page.locator('[data-k="radio-state"]')).toContainText("The radio has your picks (6 satellites).");
  await disconnect(page);

  // kept with Console's settings: a new visit has them; one picked off, the sync two days later writes the rest
  await page.goto("about:blank");
  await openConsole(page, "satellites");
  await expect(listRows(page)).toHaveCount(7);
  await expect(pick("AO-27")).not.toBeChecked();
  await expect(pick("LISTEN-1")).toBeChecked();
  await expect(pick("MYSAT")).toBeChecked();
  await mine.getByRole("button", { name: "Remove" }).click();
  await expect(listRows(page)).toHaveCount(6);
  await expect(picks).toContainText("5 of 32");
  // a satellite gone from the file drops out of the picks quietly
  body = file("2026-11-01");
  await page.getByRole("button", { name: "Reload list" }).click();
  await expect(listRows(page)).toHaveCount(5);
  await expect(picks).toContainText("4 of 32");
  await page.clock.setSystemTime(Date.now() + 2 * day * 1000);
  await openConsole(page, "live");
  await ready(page);
  await expect(page.locator("[data-sat-toast]")).toContainText("Put your 4 picked satellites on the radio", { timeout: long });
  await expect.poll(async () => (await held(page))?.map((s) => s.id).sort((a, b) => a - b), { timeout: long }).toEqual([25544, 26931, 27607, 61781]);
  expect((await held(page))!.find((s) => s.id === 27607)!.short).toBe("MY SO-50");
  expectNoClock(sent, "through the SAT-26/27 flow");
});
