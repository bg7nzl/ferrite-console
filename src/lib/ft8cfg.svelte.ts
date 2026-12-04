// FT8 internal settings (`what::FT8_CFG`): Grid, TX offset, Hold offset, Power (Hold-OK menu on the radio).
import { ft8CfgCheck, ft8CfgFromRecord, ft8CfgRecord, P, type Ft8Cfg } from "./core";
import { RadioError } from "./link";
import { radio } from "./radio.svelte";

export type { Ft8Cfg };

const BAD_ARG = 3;

function linkError(e: unknown): string {
  if (e instanceof RadioError && e.status === BAD_ARG) {
    return "This radio's firmware does not support FT8 settings over the link yet (bad argument). Update to the latest ft8-dev firmware.";
  }
  return (e as Error).message;
}

class Ft8SettingsStore {
  cfg = $state<Ft8Cfg | null>(null);
  base = $state<Ft8Cfg | null>(null);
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
    this.busy = "Reading FT8 settings";
    try {
      const rec = await link.readRecord(P.what.FT8_CFG, 0);
      const c = rec ? ft8CfgFromRecord(rec) : null;
      if (!c) throw new Error("The radio's FT8 settings record didn't parse.");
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
    const bad = ft8CfgCheck(this.cfg);
    if (bad) {
      this.error = bad;
      return;
    }
    this.error = "";
    this.busy = "Writing FT8 settings";
    try {
      const rec = ft8CfgRecord(this.cfg);
      await link.writeRecord(P.what.FT8_CFG, 0, rec);
      const saved = ft8CfgFromRecord(rec) ?? { ...this.cfg };
      this.cfg = saved;
      this.base = { ...saved };
      this.notice = "Written to radio.";
    } catch (e) {
      this.error = linkError(e);
    } finally {
      this.busy = "";
    }
  }

  patch(p: Partial<Ft8Cfg>) {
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

export const ft8cfg = new Ft8SettingsStore();
