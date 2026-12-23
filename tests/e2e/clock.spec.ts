// FR-3/FR-4/FR-8/§7: the Radio Info Clock block over the simulator's real time protocol and the demo radio's
// missing capability. Checks frame-level behaviour (TIMEs sent, boundaries, no CLOCK fallback) and the UI copy.
import { type Page } from "@playwright/test";
import { connect, disconnect, expect, expectScreen, onRadio, openConsole, screenId, state, test } from "./helpers";

test.skip(onRadio(), "the clock simulator and demo hooks need the preview build");
test.afterEach(async ({ page }) => disconnect(page));

const MSG = { CLOCK: 0x63, TIME_SYNC: 0x67, TIME_SET: 0x68 } as const;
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

/** Every request Console writes to the bridge, decoded (uncompressed cable: COBS, CRC-16, type, seq, payload). */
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

const count = (frames: Request[], ty: number) => frames.filter((f) => f.ty === ty).length;
const syncs = (frames: Request[]) => count(frames, MSG.TIME_SYNC);

/** The connect-triggered measurement has completed (its 5 frames are only counted when sent, before answers). */
async function connectedMeasured(page: Page) {
  await expect
    .poll(() => page.evaluate(() => !!(window as any).ferrite.radio.connectedLink?.lastClockMeasurement), { timeout: 10_000 })
    .toBe(true);
  await page.waitForTimeout(150); // let the state module's finally clear its in-flight measurement
}

/** The connect's existing SAT-21 satellite read/update holds `radio.busy`; let it finish before clock busy checks. */
async function connectWorkSettled(page: Page) {
  await expect.poll(() => page.evaluate(() => (window as any).ferrite.satellites?.held !== null && (window as any).ferrite.satellites?.held !== undefined), { timeout: 30_000 }).toBe(true);
  await expect.poll(() => state(page, (f: any) => [f.satellites.busy as string, f.radio.busy as string]), { timeout: 30_000 }).toEqual(["", ""]);
}

test("clock: measures once on connect, immediately on open, every 7 s while visible, stops on Esc", async ({ page }) => {
  const sent = sentRequests(page);
  await openConsole(page, "live");
  await connect(page);
  // One read-only measurement on the new connection (five TIME_SYNC samples), no TIME_SET and no CLOCK.
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(5);
  await connectedMeasured(page);
  await connectWorkSettled(page);
  expect(count(sent, MSG.TIME_SET)).toBe(0);
  expect(count(sent, MSG.CLOCK)).toBe(0);
  expect(await state(page, (f) => f.radio.busy)).toBe("");

  await page.getByRole("button", { name: "Radio", exact: true }).click();
  const pop = page.locator("#radio-info");
  await expect(pop).toBeVisible();
  const clock = page.locator("[data-clock]");
  // Opening the native popover measures at once, still without holding Live View's busy flag.
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(10);
  expect(await state(page, (f) => f.radio.busy)).toBe("");
  await expect(clock.locator("[data-clock-status]")).toContainText("Not set");
  await expect(clock.locator("[data-clock-offset]")).toContainText("Not calculated");
  await expect(clock.locator("[data-clock-offset]")).not.toContainText(/year/i);
  await expect(clock.locator("[data-clock-link]")).toContainText("link measurement uncertainty");
  // Live View is not held: no radio.busy, the screen is still read.
  expect(await state(page, (f) => f.radio.busy)).toBe("");
  await expectScreen(page, "Home");

  // Visible: the next refresh is about 7 s later.
  await expect.poll(() => syncs(sent), { timeout: 12_000 }).toBe(15);

  // Esc closes the native popover: the timer stops and no new measurement is scheduled.
  await page.keyboard.press("Escape");
  await expect(pop).toBeHidden();
  const atClose = syncs(sent);
  await page.waitForTimeout(7600);
  expect(syncs(sent)).toBe(atClose);
  expect(count(sent, MSG.TIME_SET)).toBe(0);
  expect(count(sent, MSG.CLOCK)).toBe(0);
  // Live View keys still work after the popover.
  await page.getByRole("button", { name: "OK (MENU)", exact: true }).click();
  await expect.poll(() => screenId(page), { timeout: 10_000 }).not.toBe("Home");
});

test("clock: light dismiss closes Radio Info and stops measuring", async ({ page }) => {
  const sent = sentRequests(page);
  await openConsole(page, "live");
  await connect(page);
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(5);
  await connectedMeasured(page);
  await connectWorkSettled(page);
  await page.getByRole("button", { name: "Radio", exact: true }).click();
  const pop = page.locator("#radio-info");
  await expect(pop).toBeVisible();
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(10);

  // A click on the popover backdrop is the native light dismiss (same toggle event as Esc).
  await page.mouse.click(5, 5);
  await expect(pop).toBeHidden();
  const atClose = syncs(sent);
  await page.waitForTimeout(7600);
  expect(syncs(sent)).toBe(atClose);
});

test("clock: disconnect stops the session; a new connection measures once again", async ({ page }) => {
  const sent = sentRequests(page);
  await openConsole(page, "live");
  await connect(page);
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(5);
  await connectedMeasured(page);
  await connectWorkSettled(page);

  // Count the clock calls on this link to see the visible-period timer fire once and then stop.
  await page.evaluate(() => {
    const link = (window as any).ferrite.radio.connectedLink;
    const orig = link.measureClock.bind(link);
    (window as any).__clockCalls = 0;
    link.measureClock = (...a: unknown[]) => {
      (window as any).__clockCalls++;
      return orig(...a);
    };
  });
  await page.getByRole("button", { name: "Radio", exact: true }).click();
  const pop = page.locator("#radio-info");
  await expect(pop).toBeVisible();
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(10);
  await expect.poll(() => page.evaluate(() => (window as any).__clockCalls)).toBe(1);
  await expect.poll(() => page.evaluate(() => (window as any).__clockCalls), { timeout: 12_000 }).toBe(2);

  const calls = await page.evaluate(() => (window as any).__clockCalls as number);
  await page.evaluate(() => (window as any).ferrite.radio.disconnect());
  await expect(page.getByRole("status")).toContainText("Disconnected", { timeout: 10_000 });
  await page.keyboard.press("Escape"); // close the popover if it stayed up
  await page.waitForTimeout(7600);
  expect(await page.evaluate(() => (window as any).__clockCalls)).toBe(calls);

  // A brand-new connection measures its clock once (five samples), still read-only.
  const opened = sent.length;
  await page.getByRole("button", { name: "Bridge", exact: true }).click();
  await expect(page.getByRole("status")).toContainText("Connected: Bridge", { timeout: 20_000 });
  await expect.poll(() => syncs(sent.slice(opened)), { timeout: 10_000 }).toBe(5);
  expect(count(sent.slice(opened), MSG.TIME_SET)).toBe(0);
  expect(count(sent.slice(opened), MSG.CLOCK)).toBe(0);
});

test("clock: Use computer time re-measures, sends one TIME_SET and re-measures", async ({ page }) => {
  const sent = sentRequests(page);
  await openConsole(page, "live");
  await connect(page);
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(5);
  await connectedMeasured(page);
  await connectWorkSettled(page);
  await page.getByRole("button", { name: "Radio", exact: true }).click();
  const pop = page.locator("#radio-info");
  await expect(pop).toBeVisible();
  const clock = page.locator("[data-clock]");
  await expect.poll(() => syncs(sent), { timeout: 10_000 }).toBe(10);
  await expect(clock.locator("[data-clock-status]")).toContainText("Not set");

  const override = clock.getByRole("button", { name: "Use computer time", exact: true });
  await expect(override).toBeEnabled();
  const at = sent.length;
  await override.click();
  // Success is only shown after the radio applies it and the immediate re-measurement returns the manual state.
  await expect(clock.locator("[data-clock-status]")).toContainText("Manual override", { timeout: 10_000 });
  await expect(clock.locator("[data-clock-manual]")).toContainText("GPS takes over again on its next valid RMC time report");
  await expect(clock.locator("[data-clock-radio-time]")).toContainText("UTC");
  await expect(clock.locator("[data-clock-offset]")).toContainText(/Radio (is|clock matches)/);
  await expect(clock.locator("[data-clock-link]")).toContainText("link measurement uncertainty");
  await expect(clock.locator("[data-clock-set]")).toContainText("The radio applied the change");

  await expect.poll(() => count(sent.slice(at), MSG.TIME_SET), { timeout: 10_000 }).toBe(1);
  await expect.poll(() => syncs(sent.slice(at)), { timeout: 10_000 }).toBeGreaterThanOrEqual(10);
  const tail = sent.slice(at);
  const seq = tail.map((f) => f.ty).filter((ty) => ty === MSG.TIME_SYNC || ty === MSG.TIME_SET);
  expect(seq.filter((ty) => ty === MSG.TIME_SET)).toHaveLength(1);
  const setAt = seq.indexOf(MSG.TIME_SET);
  expect(seq.slice(0, setAt).filter((ty) => ty === MSG.TIME_SYNC).length).toBeGreaterThanOrEqual(5);
  expect(seq.slice(setAt + 1).filter((ty) => ty === MSG.TIME_SYNC).length).toBeGreaterThanOrEqual(5);
  const set = tail.find((f) => f.ty === MSG.TIME_SET)!;
  expect(set.payload.length).toBe(9);
  expect(set.payload[0], "the simulator's clock starts unset: ABSOLUTE mode").toBe(0);
  expect(count(sent, MSG.CLOCK)).toBe(0);
  expect(await state(page, (f) => f.radio.busy)).toBe("");

  // Live View keeps working after the explicit override.
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "OK (MENU)", exact: true }).click();
  await expect.poll(() => screenId(page), { timeout: 10_000 }).not.toBe("Home");
});

test("clock: unsupported firmware says so and never falls back to CLOCK", async ({ page }) => {
  await page.goto("/?demo#/live");
  await expect(page.getByRole("status")).toContainText("Connected: Demo radio", { timeout: 20_000 });
  await page.getByRole("button", { name: "Radio", exact: true }).click();
  const pop = page.locator("#radio-info");
  await expect(pop).toBeVisible();
  const clock = page.locator("[data-clock]");
  await expect(clock.locator("[data-clock-status]")).toContainText("Unsupported");
  await expect(clock.locator("[data-clock-reason]")).toContainText("doesn't support precise clock measurement or setting");
  await expect(clock.getByRole("button", { name: "Refresh", exact: true })).toBeDisabled();
  await expect(clock.getByRole("button", { name: "Use computer time", exact: true })).toBeDisabled();
  // No legacy CLOCK request was tried; the link's capability check rejected the measurement instead.
  const logs = await page.evaluate(() => (window as any).ferrite.debugLines().join("\n"));
  expect(logs).not.toMatch(/link CLOCK/);
  expect(logs).not.toMatch(/link TIME_SET/);
  expect(await page.evaluate(() => (window as any).ferrite.radio.connectedLink.lastClockMeasurement)).toBeNull();
});
