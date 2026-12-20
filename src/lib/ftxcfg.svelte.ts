// FTX internal settings (`what::FT8_CFG`): Grid, TX offset, Hold offset, Power, Modulation (Hold-OK menu on the
// radio).
import { ftxCfgCheck, ftxCfgFromRecord, ftxCfgRecord, P, type FtxCfg } from "./core";
import { RadioError } from "./link";
import { radio } from "./radio.svelte";

export type { FtxCfg };

const BAD_ARG = 3;

function linkError(e: unknown): string {
  if (e instanceof RadioError && e.status === BAD_ARG) {
    return "This radio's firmware does not support FTX settings over the link yet (bad argument). Update the radio's firmware.";
  }
  return (e as Error).message;
}

class FtxSettingsStore {
  cfg = $state<FtxCfg | null>(null);
  base = $state<FtxCfg | null>(null);
  busy = $state("");
  error = $state("");
  notice = $state("");

  get pending() {
    return this.cfg !== null && this.base !== null && JSON.stringify(this.cfg) !== JSON.stringify(this.base);
  }

  async read() {
    const link = radio.connectedLink;
    if (!link) return;
    this.error = "";
    this.busy = "Reading FTX settings";
    try {
      const rec = await link.readRecord(P.what.FT8_CFG, 0);
      const c = rec ? ftxCfgFromRecord(rec) : null;
      if (!c) throw new Error("The radio's FTX settings record didn't parse.");
      this.cfg = c;
      this.base = { ...c };
      this.notice = "Read from radio.";
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  async write() {
    const link = radio.connectedLink;
    if (!link || !this.cfg) return;
    const bad = ftxCfgCheck(this.cfg);
    if (bad) {
      this.error = bad;
      return;
    }
    this.error = "";
    this.busy = "Writing FTX settings";
    try {
      const rec = ftxCfgRecord(this.cfg);
      await link.writeRecord(P.what.FT8_CFG, 0, rec);
      const saved = ftxCfgFromRecord(rec) ?? { ...this.cfg };
      this.cfg = saved;
      this.base = { ...saved };
      this.notice = "Written to radio.";
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  patch(p: Partial<FtxCfg>) {
    if (!this.cfg) return;
    this.cfg = { ...this.cfg, ...p };
  }

  revert() {
    if (!this.base) return;
    this.cfg = { ...this.base };
    this.error = "";
  }

  forget() {
    this.cfg = null;
    this.base = null;
    this.error = "";
    this.notice = "";
  }
}

export const ftxcfg = new FtxSettingsStore();
