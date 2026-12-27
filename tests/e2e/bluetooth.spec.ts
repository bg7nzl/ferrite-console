// Live View over Bluetooth (LINK-47, LINK-48 retired in the firmware): the simulator's Bluetooth side through a
// bridge paced as the BT513 is (20-byte writes 25 ms apart, ~960 B/s back). The firmware refuses a SUBSCRIBE asking
// for Live View's UI events (bit 4) with UnknownType; Console drops only that bit, keeps the event log and the radio
// state subscribed, and reads the screen by `UI` text readback (0x33) instead.
import { type Page } from "@playwright/test";
import { connect, disconnect, expect, expectScreen, bluetoothBridge, openConsole, screenId, shot, state, test } from "./helpers";

test.afterEach(async ({ page }) => disconnect(page));

const MSG = { UI: 0x33, SUBSCRIBE: 0x50 } as const;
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
type Request = { ty: number; payload: Buffer };
/** Every request Console writes to the bridge, decoded (COBS, CRC-16; short requests such as SUBSCRIBE and UI go
 *  plain even where link compression shrinks longer ones). */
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
const subscribeMasks = (frames: Request[]) => frames.filter((f) => f.ty === MSG.SUBSCRIBE && f.payload.length > 0).map((f) => f.payload[0]);

test("bluetooth: Live View polls the text readback, keeping the event log and state subscribed", async ({ page }, info) => {
  const url = await bluetoothBridge();
  test.skip(!url, "the simulator only");
  test.setTimeout(120_000);
  const sent = sentRequests(page);
  await openConsole(page, "live", url!);
  await connect(page, 45_000); // Bluetooth's paced first screen, under a full run's load
  await expect(page.getByRole("status")).toContainText("Bluetooth");
  // The connect's own errands done first (SAT-21's satellites written again with fresh elements: Live View waits
  // while Console is busy).
  await expect.poll(() => state(page, (f) => !f.radio.busy), { timeout: 45_000 }).toBe(true);
  // The firmware refuses Live View's UI events (bit 4): Console falls back to the text readback, while the panel's
  // event log (8, LINK-57) and the radio state (16, LINK-67) stay subscribed.
  await expect
    .poll(
      () =>
        state(page, (f) => {
          const r = f.radio;
          return [r.noLiveEvents as boolean, r.liveByEvents as boolean, (r.subMask as number) & 4, ((r.subMask as number) & 8) !== 0, ((r.subMask as number) & 16) !== 0];
        }),
      { timeout: 20_000 },
    )
    .toEqual([true, false, 0, true, true]);
  await expectScreen(page, "Home");
  const ui = await state(page, (f) => f.radio.ui);
  expect(ui.cards.length).toBeGreaterThan(0);

  // the screen comes from the UI text readback (0x33), not Live View events: it keeps arriving (not a 60 s wait)
  const polled = count(sent, MSG.UI);
  await expect.poll(() => count(sent, MSG.UI), { timeout: 20_000 }).toBeGreaterThan(polled);
  // one refused SUBSCRIBE (with bit 4) at the first try (at most one link-timeout resend), never repeated
  await expect.poll(() => subscribeMasks(sent).filter((m) => (m & 4) !== 0).length, { timeout: 20_000 }).toBeLessThanOrEqual(2);
  expect(subscribeMasks(sent).filter((m) => (m & 4) !== 0).length, "the refused SUBSCRIBE went at least once").toBeGreaterThanOrEqual(1);

  const n = sent.length;
  const uiBefore = count(sent, MSG.UI);
  await page.waitForTimeout(6000);
  // renewals without bit 4, no SUBSCRIBE asking for the retired UI events again, and text readbacks keep coming
  expect(subscribeMasks(sent.slice(n)).filter((m) => (m & 4) !== 0), "no SUBSCRIBE asks for the retired Live View events").toEqual([]);
  expect(count(sent, MSG.UI), "UI text readbacks keep coming").toBeGreaterThan(uiBefore);
  await shot(page, info, "bt-01-home");

  await page.getByRole("button", { name: "OK (MENU)", exact: true }).click();
  await expect.poll(() => screenId(page), { timeout: 15_000 }).not.toBe("Home");
  await shot(page, info, "bt-02-menu");

  await page.getByRole("button", { name: "BACK", exact: true }).click();
  await expectScreen(page, "Home");
  await shot(page, info, "bt-03-home-again");
});

test("bluetooth: Read from radio on Channels shows its progress part-way", async ({ page }) => {
  const url = await bluetoothBridge();
  test.skip(!url, "the simulator only");
  test.setTimeout(120_000);
  await openConsole(page, "channels", url!);
  await connect(page);
  const toolbar = page.getByRole("toolbar", { name: "Channels" });
  const read = toolbar.getByRole("button", { name: "Read from radio" });
  // the page reads on open: that one done first
  await expect.poll(() => state(page, (f) => !!f.channels.base && !f.channels.progress), { timeout: 90_000 }).toBe(true);
  await expect(read).toBeEnabled();
  await read.click();
  const drop = page.getByRole("button", { name: "Read and discard" });
  if (await drop.isVisible()) await drop.click();
  // a determinate bar with some of it done and some to come, seen while the read runs (Bluetooth: seconds)
  const bar = page.getByRole("progressbar");
  await expect
    .poll(
      async () => {
        const [now, max] = await Promise.all([bar.getAttribute("aria-valuenow", { timeout: 1000 }).catch(() => null), bar.getAttribute("aria-valuemax", { timeout: 1000 }).catch(() => null)]);
        return now !== null && max !== null && Number(now) > 0 && Number(now) < Number(max);
      },
      { timeout: 60_000, intervals: [50] },
    )
    .toBe(true);
  await expect(bar).toHaveCount(0, { timeout: 90_000 });
  await expect(read).toBeEnabled();
});
