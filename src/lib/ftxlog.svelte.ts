// FTX QSOs (the radio's flash log). Read them all, edit that copy, then write the copy back as the whole log:
// an empty record clears it and each remaining record is appended, oldest first. ADIF is of this copy.
import { ftxAdif, ftxCheck, ftxFromRecord, ftxRecord, P, type FtxQso } from "./core";
import { download } from "./channels.svelte";
import { RadioError } from "./link";
import { radio } from "./radio.svelte";
import { satellites } from "./satellites.svelte";

export type { FtxQso };

const ADD = 0xffff;
const BAD_ARG = 3;

function linkError(e: unknown): string {
  if (e instanceof RadioError && e.status === BAD_ARG) {
    return "This radio's firmware does not support FTX QSO records over the link yet (bad argument). Update the radio's firmware.";
  }
  return (e as Error).message;
}

class FtxLog {
  /** Newest first, as the radio lists them. */
  rows = $state<FtxQso[]>([]);
  base = $state<FtxQso[] | null>(null);
  busy = $state("");
  error = $state("");
  notice = $state("");

  get pending() {
    return this.base !== null && JSON.stringify(this.rows) !== JSON.stringify(this.base);
  }

  async read() {
    const link = radio.connectedLink;
    if (!link) return;
    this.error = "";
    this.busy = "Reading FTX records";
    try {
      const map = await link.readMany(P.what.FTX_QSO, 0, 252, (at) => (this.busy = `Reading FTX records: ${at}`));
      const rows: FtxQso[] = [];
      for (let i = 0; i < 252; i++) {
        const rec = map.get(i);
        if (!rec) break;
        const q = ftxFromRecord(rec);
        if (q) rows.push(q);
      }
      this.rows = rows;
      this.base = rows.map((q) => ({ ...q }));
      this.notice = `${rows.length} record${rows.length === 1 ? "" : "s"}.`;
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  /** Replace the radio's log with `rows`. Clears it, then appends oldest first. */
  async write() {
    const link = radio.connectedLink;
    if (!link) return;
    const bad = this.rows.map(ftxCheck).find(Boolean);
    if (bad) {
      this.error = bad;
      return;
    }
    this.error = "";
    this.busy = "Writing FTX records";
    try {
      const recs = [
        { index: ADD, record: new Uint8Array() },
        ...[...this.rows].reverse().map((q) => ({ index: ADD, record: ftxRecord(q) })),
      ];
      await link.writeRecords(P.what.FTX_QSO, recs, (n) => (this.busy = `Writing FTX records: ${Math.max(0, n - 1)}`));
      this.base = this.rows.map((q) => ({ ...q }));
      this.notice = `Wrote ${this.rows.length} record${this.rows.length === 1 ? "" : "s"}.`;
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  add() {
    const now = Math.floor(Date.now() / 1000);
    this.rows = [
      {
        start: now,
        end: now + 45,
        myCall: radio.info?.callsign ?? "",
        peerCall: "",
        stage: 1,
        doubtful: true,
        rstSent: null,
        rstRcvd: null,
        myGrid: "",
        peerGrid: "",
        freq: 1_400_000 + 7_400,
        txHz: 1500,
        rxHz: 0,
        mode: 0,
      },
      ...this.rows,
    ];
  }

  remove(i: number) {
    this.rows = this.rows.filter((_, k) => k !== i);
  }

  patch(i: number, p: Partial<FtxQso>) {
    this.rows = this.rows.map((q, k) => (k === i ? { ...q, ...p } : q));
  }

  async exportAdi() {
    const rows = this.rows;
    if (rows.some((q) => q.mode === 15)) {
      this.error = "Set FT8 or FT4 on each unset record and write it back before exporting.";
      return;
    }
    if (this.pending) {
      this.error = "Write the records back before exporting.";
      return;
    }
    const who = (radio.info?.callsign || "radio").replace(/[^A-Za-z0-9-]/g, "");
    const day = new Date().toISOString().slice(0, 10);
    // RS-44's pair from the radio's own satellite list (the standard pair when it can't be read).
    const tps = await satellites.rs44Tps();
    try {
      await download(`ferrite-${who}-${day}.adi`, ftxAdif(rows, tps), "application/adif");
    } catch (e) {
      this.error = (e as Error).message;
    }
  }
}

export const ftxlog = new FtxLog();

export function mhzOf(freq: number): string {
  return (freq / 100_000).toFixed(5);
}

export function freqOf(mhz: string): number {
  const n = Number(mhz);
  return Number.isFinite(n) ? Math.round(n * 100_000) : 0;
}

export function utcFields(unix: number): { date: string; time: string } {
  if (!unix) return { date: "", time: "" };
  const d = new Date(unix * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return {
    date: `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())}`,
    time: `${p(d.getUTCHours())}:${p(d.getUTCMinutes())}:${p(d.getUTCSeconds())}`,
  };
}

export function unixOf(date: string, time: string): number {
  if (!date) return 0;
  const t = time || "00:00:00";
  const ms = Date.parse(`${date}T${t}Z`);
  return Number.isFinite(ms) ? Math.floor(ms / 1000) : 0;
}
