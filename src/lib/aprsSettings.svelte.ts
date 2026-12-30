// APRS settings as Svelte state: MENU 0 5 as the link changes it. The APRS record (LINK-43) read from the radio
// (`base`) with the values of MENU 0 5's settings no record carries (`baseExtras`: the symbol, comment, ambiguity,
// Mic-E, telemetry, TX delay and level, read with the terminal's `dump`), beside its settings record (its region
// decides "the region's" frequency); the record and values being edited, and the view of them as MENU 0 5 shows
// them. As Radio Settings: a fresh read kept in memory as the backup first (LINK-21.2), then the diff (with ferrite's dry run), the
// write on confirm (the record's session, then the `set` lines), then a read back. Every value, choice and check is
// the core's (ferrite's own App and link session).
import {
  aprsBackup,
  aprsMerge,
  aprsPlan,
  aprsRecordLen,
  aprsRestore,
  aprsSatId,
  aprsSatSetCommand,
  aprsSet,
  aprsView,
  P,
  type AprsView,
  type Extras,
  type Merged,
  type SatRow,
  type SettingItem,
} from "./core";
import { backupFailed } from "./backupError";
import { RadioError, WriteError } from "./link";
import { prewrite, type Kept } from "./prewrite";
import { partRadio, radio } from "./radio.svelte";
import { readAprsSatellites } from "./satellites.svelte";
import { readExtras, reviewStep, same, sendCmds, type SettingsWriteStep } from "./settings.svelte";

class AprsSettings {
  /** The radio's settings record (for its region), read with the APRS record. */
  settingsRec = $state.raw<Uint8Array>(new Uint8Array());
  base = $state.raw<Uint8Array | null>(null);
  baseExtras = $state.raw<Extras>({});
  record = $state.raw<Uint8Array | null>(null);
  extras = $state.raw<Extras>({});
  view = $state.raw<AprsView | null>(null);
  /** R2: the radio's loaded satellites and those qualified for 0 5 4 4 (2 m simplex APRS). */
  loadedSats = $state.raw<SatRow[]>([]);
  qualifiedSats = $state.raw<SatRow[]>([]);
  baseValues = $state.raw<Record<string, string>>({});
  source = $state("");
  busy = $state("");
  error = $state("");
  refused = $state<Record<string, string>>({});
  write = $state<SettingsWriteStep | null>(null);
  /** `base` is a read from the radio: the write merges the edits onto the radio's record then (LINK-21.1). */
  baseFromRadio = false;
  /** The editor holds a loaded file: it is written whole. */
  whole = false;

  get dirty(): Set<string> {
    const out = new Set<string>();
    if (!this.view || !this.base) return out;
    for (const i of this.view.items) if (this.baseValues[i.id] !== undefined && this.baseValues[i.id] !== i.value) out.add(i.id);
    if (!out.size && !same(this.base, this.record)) out.add("other");
    return out;
  }

  get lengthOk() {
    return !this.base || this.base.length === aprsRecordLen();
  }

  /** R2: a satellite's name as 0 5 4 4 shows it: the radio's stored name, else `NORAD id` when not in the radio's
   * attached list (the device shows Off there; either fallback is consistent, and the record keeps its id). */
  private satLabel(id: number): string {
    if (id === 0) return "Off";
    const s = this.loadedSats.find((x) => x.id === id) ?? this.qualifiedSats.find((x) => x.id === id);
    return s ? s.short || s.name : `NORAD ${id}`;
  }

  /** R2: 0 5 4 4 as a dropdown: Off plus the radio's qualified satellites (names shown, mapped to NORAD ids). */
  private satView(view: AprsView, record: Uint8Array): AprsView {
    const i = view.items.find((x) => x.id === "0 5 4 4");
    if (!i) return view;
    const id = aprsSatId(record);
    const choices = ["Off", ...this.qualifiedSats.map((s) => this.satLabel(s.id))];
    return {
      ...view,
      items: view.items.map((x): SettingItem =>
        x.id === "0 5 4 4"
          ? { ...x, kind: "pick", value: this.satLabel(id), choices, hint: "", note: "" }
          : x,
      ),
    };
  }

  private show(record: Uint8Array, extras: Extras) {
    this.record = record;
    this.extras = extras;
    this.view = this.satView(aprsView(this.settingsRec, record, extras), record);
  }

  /** R2: read the radio's satellites for 0 5 4 4's choices and names; an older radio without them gives none. */
  private async loadSats() {
    const link = radio.connectedLink;
    if (!link) {
      this.loadedSats = [];
      this.qualifiedSats = [];
    } else {
      try {
        const { loaded, qualified } = await readAprsSatellites(link);
        this.loadedSats = loaded;
        this.qualifiedSats = qualified;
      } catch {
        this.loadedSats = [];
        this.qualifiedSats = [];
      }
    }
    if (this.record) this.view = this.satView(aprsView(this.settingsRec, this.record, this.extras), this.record);
  }

  /** The APRS record (READ what 5) and the terminal-backed values (the dump), and the settings record once a
   * connection (for the region). */
  async readRadio(): Promise<{ record: Uint8Array; extras: Extras }> {
    const link = radio.connectedLink;
    if (!link) throw new Error("Connect to a radio first.");
    radio.busy = this.busy = "Reading APRS settings";
    try {
      if (!this.settingsRec.length) this.settingsRec = (await link.readRecord(P.what.SETTINGS, 0)) ?? new Uint8Array();
      let r: Uint8Array | null;
      try {
        r = await link.readRecord(P.what.APRS, 0);
      } catch (e) {
        if (e instanceof RadioError && e.status === 3) throw new Error("This radio's firmware has no APRS record over the link yet (LINK-43): update it.");
        throw e;
      }
      if (!r) throw new Error("The radio has no APRS record.");
      return { record: r, extras: await readExtras(link) };
    } finally {
      radio.busy = this.busy = "";
    }
  }

  private took(r: Uint8Array, extras: Extras, source: string, fromRadio = true) {
    this.base = r;
    this.baseFromRadio = fromRadio;
    this.whole = false;
    this.baseExtras = extras;
    this.show(r, extras);
    this.baseValues = Object.fromEntries(this.view!.items.map((i) => [i.id, i.value]));
    this.refused = {};
    this.source = source;
  }

  async read() {
    this.error = "";
    try {
      const { record, extras } = await this.readRadio();
      await this.loadSats();
      this.took(record, extras, `Read from ${radio.label} at ${new Date().toLocaleTimeString()}`);
    } catch (e) {
      this.error = (e as Error).message;
    }
  }

  /** R2: the dropdown's label back to its NORAD id (Off is 0); null when it names no satellite we know. */
  satIdOf(label: string): number | null {
    if (label === "Off") return 0;
    const s =
      this.qualifiedSats.find((x) => this.satLabel(x.id) === label) ??
      this.loadedSats.find((x) => this.satLabel(x.id) === label);
    if (s) return s.id;
    const m = /^NORAD (\d+)$/.exec(label);
    return m ? Number(m[1]) : null;
  }

  /** R2, 0 5 4 4: bind a satellite (0 = Off) by the terminal command `set 0 5 4 4 <id>`, then read the APRS record
   * back as the radio wrote it; the radio itself fills the nominal frequency snapshot from its satellite table. */
  async setSat(id: number) {
    const link = radio.connectedLink;
    if (!link) {
      this.refused = { ...this.refused, "0 5 4 4": "Connect to a radio first." };
      return;
    }
    this.error = "";
    const refused = { ...this.refused };
    delete refused["0 5 4 4"];
    this.refused = refused;
    radio.busy = this.busy = "Setting APRS satellite";
    let err = "";
    try {
      err = await sendCmds(link, [aprsSatSetCommand(id)]);
    } finally {
      radio.busy = this.busy = "";
    }
    if (err) {
      this.refused = { ...this.refused, "0 5 4 4": err };
      return;
    }
    try {
      const { record, extras } = await this.readRadio();
      this.took(record, extras, `Satellite set on ${radio.label} at ${new Date().toLocaleTimeString()}`);
    } catch (e) {
      this.error = (e as Error).message;
    }
  }

  /** R2, 0 5 4 4: the page's dropdown choice written and read back. */
  async setSatByName(label: string) {
    if (this.dirty.size) {
      this.refused = { ...this.refused, "0 5 4 4": "Write or undo the other changes first." };
      return;
    }
    const id = this.satIdOf(label);
    if (id === null) {
      this.refused = { ...this.refused, "0 5 4 4": `Sat name: ${label} isn't a qualified satellite` };
      return;
    }
    await this.setSat(id);
  }

  change(id: string, value: string) {
    if (id === "0 5 4 4") {
      // sent by the radio's own `set` (setSatByName), never patched into the record
      void this.setSatByName(value);
      return;
    }
    if (!this.record) return;
    const refused = { ...this.refused };
    delete refused[id];
    try {
      const e = aprsSet(this.settingsRec, this.record, this.extras, id, value);
      this.show(e.record, e.extras);
    } catch (e) {
      refused[id] = (e as Error).message;
      this.view = this.satView(aprsView(this.settingsRec, this.record, this.extras), this.record);
    }
    this.refused = refused;
  }

  revert() {
    if (!this.base) return;
    this.show(this.base, this.baseExtras);
    this.whole = false;
    this.refused = {};
    this.source = "Edits undone: as read";
  }

  /** LINK-21.2: a fresh read, kept in memory as the write's backup (a .ferrite's APRS part); no file. */
  async backupRadio(): Promise<{ record: Uint8Array; extras: Extras; kept: Kept }> {
    const { record, extras } = await this.readRadio();
    const kept = prewrite.keep("aprs", { aprs: aprsBackup(this.settingsRec, record, extras, new Date().toISOString(), partRadio()) }, radio.label);
    return { record, extras, kept };
  }

  /** A backup file (or a codeplug's aprs.json) into the editor as unwritten changes (true when loaded); a value the
   * file lacks (a file from before it) stays as read. */
  loadFile(text: string, name: string): boolean {
    this.error = "";
    try {
      const r = aprsRestore(text);
      const rec = new Uint8Array(r.record);
      const extras = { ...this.extras, ...r.extras };
      if (!this.base) this.took(rec, extras, "", false);
      else this.show(rec, extras);
      this.whole = true;
      this.source = `Loaded ${name} (saved ${r.saved}${r.radio.callsign ? `, ${r.radio.callsign}` : ""})`;
      return true;
    } catch (e) {
      this.error = `${name}: ${(e as Error).message}`;
      return false;
    }
  }

  async startWrite() {
    if (!this.record) return;
    this.error = "";
    this.write = { step: "backup" };
    try {
      const { record: fresh, extras, kept } = await this.backupRadio();
      // LINK-21.1: the edits on the radio's record as it is now; what the radio changed since the read stays.
      const m: Merged =
        this.base && this.baseFromRadio
          ? aprsMerge(this.settingsRec, this.base, this.baseExtras, this.record, this.extras, fresh, extras, this.whole)
          : { record: this.record, extras: this.extras, radio: [], overridden: [] };
      const plan = aprsPlan(this.settingsRec, fresh, extras, m.record, m.extras);
      this.write = reviewStep(plan, fresh, kept, m, this.whole);
    } catch (e) {
      this.write = null;
      this.error = backupFailed(e);
    }
  }

  async commitWrite() {
    const w = this.write;
    const link = radio.connectedLink;
    if (!w || w.step !== "review" || !link || w.plan.problems.length || !(w.plan.ops.length || w.plan.cmds.length)) return;
    const plan = w.plan;
    const want = w.want;
    const wantEx = w.wantEx;
    const kept = w.kept;
    this.write = { step: "writing", plan };
    let error = "";
    radio.busy = this.busy = "Writing APRS settings";
    try {
      if (plan.ops.length) await link.writeSession(new Uint8Array(plan.begin), plan.ops, () => {});
      error = await sendCmds(link, plan.cmds);
    } catch (e) {
      error = e instanceof WriteError ? e.reason.message : (e as Error).message;
    } finally {
      radio.busy = this.busy = "";
    }
    let verified = false;
    try {
      const back = await this.readRadio();
      verified = !error && same(back.record, want) && !aprsPlan(this.settingsRec, back.record, back.extras, want, wantEx).changes.length;
      // A failed write leaves `base` the editor's read: the next write merges the same edits onto the radio again.
      if (!error) this.took(back.record, back.extras, `Written to ${radio.label} and read back at ${new Date().toLocaleTimeString()}`);
    } catch (e) {
      error ||= `the read back failed: ${(e as Error).message}`;
    }
    this.write = { step: "done", plan, verified, error, kept };
  }

  closeWrite() {
    this.write = null;
  }

  /** A new connection: the settings record is read again with the next read. */
  forget() {
    this.settingsRec = new Uint8Array();
    this.loadedSats = [];
    this.qualifiedSats = [];
  }
}

export const aprsSettings = new AprsSettings();
