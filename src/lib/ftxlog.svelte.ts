// FTX QSOs (the radio's flash log). Read them all, edit that copy, then write the copy back as the whole log:
// an empty record clears it and each remaining record is appended, oldest first. ADIF is of this copy.
import {
  ftxAdif,
  ftxBackup,
  ftxCheck,
  ftxFromRecord,
  ftxRecord,
  ftxRecordAny,
  ftxRestore,
  P,
  type FtxBackupRadio,
  type FtxQso,
  type FtxRestoreStats,
} from "./core";
import { download } from "./channels.svelte";
import { saveLine } from "./download";
import { RadioError, type Link } from "./link";
import { radio } from "./radio.svelte";

export type { FtxQso };

/** What the page shows before a restore writes: the backup's counts and records, how many records the radio holds,
 *  and whether the radio's record format could be checked (an empty log has no record to look at). */
export type FtxRestorePreview = {
  records: FtxQso[];
  stats: FtxRestoreStats;
  existing: number;
  formatChecked: boolean;
  /** Records the radio holds but did not return (unreadable in its flash): a restore clears them too. */
  notReturned: number;
};

const ADD = 0xffff;
const BAD_ARG = 3;
const V1_LEN = 53;
const V2_LEN = 64;

/** Every record the radio holds by index ascending (the radio's order, newest first), decoded. */
async function heldRecords(link: Link, progress?: (at: number) => void): Promise<FtxQso[]> {
  const map = await link.readMany(P.what.FTX_QSO, 0, 252, progress ? (at) => progress(at) : undefined);
  const rows: FtxQso[] = [];
  for (const i of [...map.keys()].sort((a, b) => a - b)) {
    const rec = map.get(i);
    const q = rec ? ftxFromRecord(rec) : null;
    if (q) rows.push(q);
  }
  return rows;
}

/** The radio's records as they came back, and `held`: the radio's own record count (the last `at` it answered). */
async function readForCheck(link: Link, progress?: (at: number) => void): Promise<{ held: number; map: Map<number, Uint8Array> }> {
  let held = 0;
  const map = await link.readMany(P.what.FTX_QSO, 0, 252, (at) => {
    held = at;
    progress?.(at);
  });
  return { held, map };
}

/** Why a restore must not write over this radio's log (its record format is not the current one, or that could not be
 *  checked); null when the log may be replaced. The same check runs at preview and again just before writing. */
function formatRefusal(held: number, map: Map<number, Uint8Array>): string | null {
  // The radio reports no records: there is nothing to lose and no record format to look at.
  if (held === 0) return null;
  const wrong = [...map.values()].find((rec) => rec.length !== V2_LEN);
  if (wrong) {
    return (
      `This radio's FTX records are not in the current format (a record is ${wrong.length} bytes, not ${V2_LEN}). ` +
      "Restoring would clear the log first and then fail to write the backup in. " +
      "Back this radio's records up first (Backup reads the old format), then update the radio's firmware, then restore."
    );
  }
  if (!map.size) {
    return (
      `The radio reports ${held} record${held === 1 ? "" : "s"}, but none could be read back, so its record format ` +
      "could not be checked. Restoring would clear the log first and could lose records that are still on the radio."
    );
  }
  return null;
}

/** `k records could not be read` with each reason, by record length ascending: a wrong length is not a known format,
 *  a known length that does not decode is a corrupt record. */
function unreadable(bad: number[]): string {
  const counts = new Map<number, number>();
  for (const len of bad) counts.set(len, (counts.get(len) ?? 0) + 1);
  const reasons = [...counts.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([len, k]) => {
      if (len !== V1_LEN && len !== V2_LEN) return `${k} of an unknown length ${len}`;
      return k === 1 ? `1 not a valid ${len}-byte record` : `${k} not valid ${len}-byte records`;
    });
  return `${bad.length} record${bad.length === 1 ? "" : "s"} could not be read: ${reasons.join(", ")}`;
}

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
        complete: false,
        rstSent: null,
        rstRcvd: null,
        myGrid: "",
        peerGrid: "",
        txFreqHz: 14_074_000,
        txOffsetHz: 1500,
        rxCarrierHz: 14_074_000,
        rxOffsetHz: 0,
        proto: 0,
        prop: 0,
        submode: 0,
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
    if (this.pending) {
      this.error = "Write the records back before exporting.";
      return;
    }
    const who = (radio.info?.callsign || "radio").replace(/[^A-Za-z0-9-]/g, "");
    const day = new Date().toISOString().slice(0, 10);
    try {
      await download(`ferrite-${who}-${day}.adi`, ftxAdif(rows), "application/adif");
    } catch (e) {
      this.error = (e as Error).message;
    }
  }

  /** Read the whole log in every format Console knows and download it as a backup JSON file. */
  async backup() {
    const link = radio.connectedLink;
    if (!link) {
      this.error = "Not connected: nothing was read from the radio.";
      return;
    }
    this.error = "";
    this.notice = "";
    this.busy = "Reading FTX records";
    try {
      const { held, map } = await readForCheck(link, (at) => (this.busy = `Reading FTX records: ${at}`));
      const indexes = [...map.keys()].sort((a, b) => a - b);
      const items: string[] = [];
      const bad: number[] = [];
      for (const i of indexes) {
        const rec = map.get(i);
        if (!rec) continue;
        const text = ftxRecordAny(rec);
        if (text === "null") bad.push(rec.length);
        else items.push(text);
      }
      const n = (k: number, one: string) => `${k} ${one}${k === 1 ? "" : "s"}`;
      // Records the radio holds but did not return: a gap in the middle or a damaged record at the old end.
      const notReturned = Math.max(0, held - map.size);
      if (!items.length) {
        if (held === 0) {
          this.error = "The radio's log is empty — nothing to back up.";
        } else {
          const why: string[] = [];
          if (bad.length) why.push(unreadable(bad));
          if (notReturned) why.push(`${n(notReturned, "record")} held by the radio could not be returned`);
          this.error = `${why.join("; ")}.`;
        }
        return;
      }
      const info = radio.info;
      const from: FtxBackupRadio = {
        callsign: info?.callsign ?? "",
        firmware: [info?.firmware, info?.build?.name].filter(Boolean).join(" "),
        model: "",
      };
      this.busy = "Backing up FTX records";
      const now = new Date();
      const text = ftxBackup(`[${items.join(",")}]`, from, now.toISOString());
      const doc = JSON.parse(text) as { count: number; sources: { v1: number; v2: number }; unmappable: number };
      const who = (radio.info?.callsign || "radio").replace(/[^A-Za-z0-9-]/g, "");
      const day = now.toISOString().slice(0, 10);
      const details = [
        `${doc.sources.v1} v1, ${doc.sources.v2} v2, ${doc.unmappable} unmappable skipped on restore`,
        ...(bad.length ? [unreadable(bad)] : []),
        `${n(notReturned, "record")} held by the radio but not returned`,
      ].join(", ");
      // "Saved" only when it is: a browser download may still be held back or asked about (download.ts).
      const saved = await download(`ferrite-ftx-records-${who}-${day}.json`, text, "application/json");
      this.notice = saveLine(saved, "Backed up", `${n(doc.count, "record")} (${details})`);
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  /** Check a backup file against the radio before anything is written; null when refused (the reason is in `error`). */
  async previewRestore(text: string): Promise<FtxRestorePreview | null> {
    const link = radio.connectedLink;
    if (!link) {
      this.error = "Not connected: the backup was not checked.";
      return null;
    }
    this.error = "";
    this.busy = "Checking the backup";
    try {
      const { records, stats } = ftxRestore(text);
      this.busy = "Reading FTX records";
      const { held, map } = await readForCheck(link, (at) => (this.busy = `Reading FTX records: ${at}`));
      const refusal = formatRefusal(held, map);
      if (refusal) {
        this.error = refusal;
        return null;
      }
      // Defensive again on this side: the core has already checked these.
      if (records.length < 1 || records.length > 252) {
        this.error = `The backup has ${records.length} restorable records; the radio's log holds 1 to 252.`;
        return null;
      }
      const bad = records.map(ftxCheck).find(Boolean);
      if (bad) {
        this.error = `The backup has a record the radio would refuse: ${bad}`;
        return null;
      }
      return { records, stats, existing: held, formatChecked: held > 0, notReturned: Math.max(0, held - map.size) };
    } catch (e) {
      this.error = linkError(e);
      return null;
    } finally {
      this.busy = "";
    }
  }

  /** Write the backup's records over the radio's log (clear, then oldest first), and read it back to check. */
  async applyRestore(records: FtxQso[], unmappable = 0) {
    const link = radio.connectedLink;
    if (!link) {
      this.error = "Not connected: nothing was sent to the radio.";
      return;
    }
    this.error = "";
    this.busy = "Restoring FTX records";
    const n = (k: number) => `${k} record${k === 1 ? "" : "s"}`;
    const skipped = unmappable ? `; ${unmappable} unmappable record${unmappable === 1 ? "" : "s"} skipped` : "";
    // False until the write is entered: a failure before that has not touched the radio's log.
    let writing = false;
    try {
      // Check the radio's record format again just before writing: since the preview the link may have reconnected
      // to another radio, or one with an older firmware that would take the clear and then refuse the records.
      this.busy = "Reading FTX records";
      const before = await readForCheck(link, (at) => (this.busy = `Reading FTX records: ${at}`));
      const refusal = formatRefusal(before.held, before.map);
      if (refusal) {
        this.error = refusal;
        return;
      }
      this.notice = "";
      const recs = [
        { index: ADD, record: new Uint8Array() },
        ...[...records].sort((a, b) => a.start - b.start).map((q) => ({ index: ADD, record: ftxRecord(q) })),
      ];
      writing = true;
      await link.writeRecords(P.what.FTX_QSO, recs, (done) => (this.busy = `Restoring FTX records: ${Math.max(0, done - 1)}`));
      this.busy = "Reading FTX records";
      let readAt = 0;
      const held = await heldRecords(link, (at) => {
        readAt = at;
        this.busy = `Reading FTX records: ${at}`;
      });
      this.rows = held;
      this.base = held.map((q) => ({ ...q }));
      if (held.length === records.length && readAt === records.length) {
        this.notice = `Restored ${n(records.length)}; the radio now holds ${held.length}${skipped}.`;
      } else {
        this.error =
          `Restored ${n(records.length)}, but the radio reports ${n(readAt)} and ${n(held.length)} could be read back${skipped}: ` +
          "the log may be incomplete. Back the radio's records up first, then try again.";
      }
    } catch (e) {
      // The clear command goes out first: from here the radio's log may be empty or only partly written.
      let now = "";
      if (writing) {
        try {
          const held = await heldRecords(link);
          this.rows = held;
          this.base = held.map((q) => ({ ...q }));
          now = ` The radio now holds ${n(held.length)}.`;
        } catch {
          // Leave the list as it was: whether the radio's log changed could not be read back.
        }
      }
      const state = writing
        ? "The radio's log may be empty or only partly written; back it up first, then try again."
        : "Nothing was sent to the radio, and this page's list is unchanged.";
      this.error = `${linkError(e)} ${state}${now}`;
    } finally {
      this.busy = "";
    }
  }
}

export const ftxlog = new FtxLog();

export function mhzOf(hz: number): string {
  return (hz / 1_000_000).toFixed(6);
}

export function freqOf(mhz: string): number {
  const n = Number(mhz);
  return Number.isFinite(n) ? Math.round(n * 1_000_000) : 0;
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
