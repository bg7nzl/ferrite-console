// The FTX decoder log (`what::FTX_LOG`): the sent and received messages the radio kept, newest first. Read only:
// the status record (held / lost / capacity) by READ at index 0, then every record by READ_MANY from index 0. The
// CSV and JSON exports are of the records read here. This is not the QSO log (`ftxlog.svelte.ts`).
import {
  ftxLogCsv,
  ftxLogFromRecord,
  ftxLogJson,
  parseFtxLogStatus,
  P,
  type FtxLogEntry,
  type FtxLogStatus,
} from "./core";
import { download, stamp } from "./channels.svelte";
import { RadioError } from "./link";
import { radio } from "./radio.svelte";

export type { FtxLogEntry, FtxLogStatus };

const BAD_ARG = 3;

function linkError(e: unknown): string {
  if (e instanceof RadioError && e.status === BAD_ARG) {
    return "This radio's firmware does not support the FTX decoder log over the link yet (bad argument). Update the radio's firmware.";
  }
  return (e as Error).message;
}

export function modeName(mode: number): string {
  return mode === 0 ? "FT8" : mode === 1 ? "FT4" : `mode ${mode}`;
}

class FtxDecode {
  /** Records read from the radio, by index (0 is the newest). */
  rows = $state<FtxLogEntry[]>([]);
  /** The radio's FTX log status: records held, lost and the ring's capacity. */
  status = $state<FtxLogStatus | null>(null);
  busy = $state("");
  error = $state("");
  notice = $state("");
  readAt = $state(0);

  async read() {
    const link = radio.connectedLink;
    if (!link) return;
    this.error = "";
    this.busy = "Reading FTX decoder log";
    try {
      const stRec = await link.readRecord(P.what.FTX_LOG, 0);
      const status = stRec ? parseFtxLogStatus(stRec) : null;
      if (!status) throw new Error("The radio's FTX log status record didn't parse.");
      this.status = status;
      const map = await link.readMany(P.what.FTX_LOG, 0, status.held, (at, got) => {
        this.busy = `Reading FTX decoder log: ${got} of ${status.held} (index ${at})`;
      });
      const rows: FtxLogEntry[] = [];
      for (let i = 0; i < status.held; i++) {
        const rec = map.get(i);
        if (!rec) continue;
        const e = ftxLogFromRecord(i, rec);
        if (e) rows.push(e);
      }
      rows.sort((a, b) => a.index - b.index);
      this.rows = rows;
      this.readAt = Date.now();
      this.notice = `${rows.length} record${rows.length === 1 ? "" : "s"}${rows.length !== status.held ? ` of ${status.held} held` : ""}.`;
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  private fileBase() {
    const who = (radio.info?.callsign || "radio").replace(/[^A-Za-z0-9-]/g, "");
    return `ferrite-${who}-${stamp()}-ftx-log`;
  }

  exportCsv() {
    void download(`${this.fileBase()}.csv`, ftxLogCsv(this.rows), "text/csv").catch((e) => (this.error = (e as Error).message));
  }

  exportJson() {
    void download(`${this.fileBase()}.json`, ftxLogJson(this.rows), "application/json").catch((e) => (this.error = (e as Error).message));
  }
}

export const ftxdecode = new FtxDecode();
