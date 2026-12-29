// The radio's beacon log (`what::BEACON_LOG`): READ at index 0 is the status (held u16, capacity u16, little-endian),
// READ_MANY from index 0 is newest first, 8-byte records, and adding an empty record clears it.
import { P } from "./core";
import { decodeBeacon, type BeaconPoint } from "./beaconlog";
import { saveAs, saveLine } from "./download";
import { toTrackGpx } from "./gpx";
import { RadioError, type Link } from "./link";
import { radio } from "./radio.svelte";

const ADD = 0xffff;
const BAD_ARG = 3;
const CLEAR_TIMEOUT_MS = 30_000;
const CLEAR_POLL_MS = 120;

function linkError(e: unknown): string {
  if (e instanceof RadioError && e.status === BAD_ARG) {
    return "This radio's firmware does not support the beacon log over the link yet (bad argument). Update the radio's firmware.";
  }
  return (e as Error).message;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

async function readHeld(link: Link): Promise<number> {
  const rec = await link.readRecord(P.what.BEACON_LOG, 0);
  if (!rec || rec.length < 4) throw new Error("The radio's beacon log status record didn't parse.");
  return new DataView(rec.buffer, rec.byteOffset, rec.byteLength).getUint16(0, true);
}

/** Decodable records, oldest first; with a limit, only the newest `limit` records (records read from index 0 are newest first). */
async function readPoints(
  link: Link,
  limit: number | null = null,
  progress?: (got: number, held: number) => void,
): Promise<BeaconPoint[]> {
  const held = await readHeld(link);
  const end = limit === null ? held : Math.min(limit, held);
  progress?.(0, held);
  const map = await link.readMany(P.what.BEACON_LOG, 0, end, (_, got) => progress?.(got, held));
  const points: BeaconPoint[] = [];
  for (const rec of map.values()) {
    const p = decodeBeacon(rec);
    if (p) points.push(p);
  }
  points.sort((a, b) => a.time - b.time);
  return points;
}

class BeaconLog {
  busy = $state("");
  error = $state("");
  notice = $state("");
  recent = $state<BeaconPoint[]>([]);

  async loadRecent(n: number) {
    const link = radio.connectedLink;
    if (!link || this.busy) return;
    this.error = "";
    this.notice = "";
    this.busy = "Reading recent beacons";
    try {
      this.recent = await readPoints(link, n);
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  forget() {
    this.recent = [];
    this.error = "";
    this.notice = "";
  }

  async exportGpx() {
    const link = radio.connectedLink;
    if (!link) {
      this.error = "Not connected: nothing was read from the radio.";
      return;
    }
    this.error = "";
    this.notice = "";
    const now = new Date();
    const p = (n: number) => String(n).padStart(2, "0");
    const stamp = `${now.getUTCFullYear()}${p(now.getUTCMonth() + 1)}${p(now.getUTCDate())}-${p(now.getUTCHours())}${p(now.getUTCMinutes())}${p(now.getUTCSeconds())}Z`;
    let count = 0;
    try {
      const r = await saveAs(
        `beacon-log-${stamp}.gpx`,
        async () => {
          this.busy = "Reading beacon log";
          const points = await readPoints(link, null, (got, held) => (this.busy = `Reading beacon log: ${got} / ${held}`));
          count = points.length;
          return new Blob([toTrackGpx(points)], { type: "application/gpx+xml" });
        },
        { type: "application/gpx+xml" },
      );
      this.notice = saveLine(r, "Saved", `${count} point${count === 1 ? "" : "s"}`);
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  async clear() {
    const link = radio.connectedLink;
    if (!link) {
      this.error = "Not connected: nothing was sent to the radio.";
      return;
    }
    this.error = "";
    this.notice = "";
    this.busy = "Clearing beacon log";
    try {
      await link.writeRecords(P.what.BEACON_LOG, [{ index: ADD, record: new Uint8Array() }]);
      const deadline = Date.now() + CLEAR_TIMEOUT_MS;
      for (;;) {
        const held = await readHeld(link);
        if (held === 0) break;
        if (Date.now() >= deadline) {
          throw new Error(`The radio still reports ${held} beacon record${held === 1 ? "" : "s"} after 30 s.`);
        }
        this.busy = `Clearing beacon log: ${held} left`;
        await sleep(CLEAR_POLL_MS);
      }
      this.recent = [];
      this.notice = "Beacon log cleared.";
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }
}

export const beaconlog = new BeaconLog();
