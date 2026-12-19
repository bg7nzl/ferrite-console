// Satellite mode's satellites (manual chapter 28a: SAT-2, SAT-3, SAT-13, SAT-15, SAT-18, SAT-21, SAT-26, SAT-27;
// LINK-63 – LINK-65): data.ferritefw.dev's satellites/sats.json (through sitedata.ts, kept for offline use), the
// FM-workable list with the owner's own satellites (SAT-26, from a pasted TLE), the picks (SAT-27: which go on the
// radio, 32 at most), what the radio holds (READ_MANY of SAT and SAT_INFO), and the write: the clock, then the picked
// satellites (clear all, records 0..n-1 in order), then the info record with the WMM2025 declination at the radio's
// position. With "Keep satellites up to date" on, each connect writes the picks when they or the file changed
// (SAT-21: at most once a day).
import { untrack } from "svelte";
import {
  P,
  clockOf,
  loadCore,
  parsePlace,
  satHeld,
  satInfoOf,
  satInfoRecord,
  satsParse,
  satsRefresh,
  satsSyncDue,
  satCustom,
  type SatCustom,
  wmmDeclination,
  type RadioClock,
  type SatInfo,
  type SatRow,
  type SatsFile,
} from "./core";
import type { Link } from "./link";
import { radio } from "./radio.svelte";
import { radioPlace } from "./radioplace";
import { library } from "./library.svelte";
import { sites } from "./sites.svelte";
import { merged, picked, toggle, RS44 } from "./satpicks";
import { fetchRs44, rs44Custom, upsertCustom } from "./satrs44";

const AUTO_KEY = "satsAutoSync";
const CLOCK_KEY = "clockOnConnect";
/** SAT-27: the picked catalogue numbers (absent: the default, never changed). */
const PICKS_KEY = "satsPicks";
/** SAT-26: the owner's own satellites, as typed (`SatCustom[]`). */
const CUSTOM_KEY = "satsCustom";

function stored<T>(key: string, ok: (v: unknown) => boolean): T | null {
  try {
    const t = localStorage.getItem(key);
    const v = t === null ? null : JSON.parse(t);
    return ok(v) ? (v as T) : null;
  } catch {
    return null;
  }
}

function keep(key: string, v: unknown) {
  try {
    if (v === null) localStorage.removeItem(key);
    else localStorage.setItem(key, JSON.stringify(v));
  } catch {
    /* not kept */
  }
}

export { ISS, ageDays, ageLevel, declText } from "./satage";
import { declText } from "./satage";

function storedClock(): boolean {
  try {
    return localStorage.getItem(CLOCK_KEY) !== "off";
  } catch {
    return true;
  }
}

function storedAuto(): boolean {
  try {
    return localStorage.getItem(AUTO_KEY) !== "off";
  } catch {
    return true;
  }
}

const nowS = () => Math.floor(Date.now() / 1000);

class Satellites {
  /** sats.json read (the workable satellites); its text for SAT-21's refresh. */
  file = $state.raw<SatsFile | null>(null);
  private fileText = "";
  fileError = $state("");
  /** The file came from the offline copy (the server couldn't be reached). */
  fileKept = $state(false);
  loadingFile = $state(false);
  /** What the radio holds: its satellites (null: not read), the info record, its clock. */
  held = $state.raw<SatRow[] | null>(null);
  info = $state.raw<SatInfo | null>(null);
  clock = $state.raw<RadioClock | null>(null);
  /** The link the radio's list was read on. */
  private heldFor: Link | null = null;
  busy = $state("");
  error = $state("");
  /** The page's note after a write. */
  notice = $state("");
  /** SAT-21's note after a rewrite on connect (shown as a toast on any page). */
  toast = $state("");
  /** "Keep satellites up to date" (SAT-21), on to start. */
  #auto = $state(storedAuto());
  get auto() {
    return this.#auto;
  }
  set auto(v: boolean) {
    this.#auto = v;
    try {
      localStorage.setItem(AUTO_KEY, v ? "on" : "off");
    } catch {
      /* not kept */
    }
  }
  /** "Set the radio's clock on connect" (LINK-65), on to start: a radio that loses its clock at power-off (GPS-23)
   * gets this computer's time at each connect, unless its clock is already from GPS. */
  #setClock = $state(storedClock());
  get setClock() {
    return this.#setClock;
  }
  set setClock(v: boolean) {
    this.#setClock = v;
    try {
      localStorage.setItem(CLOCK_KEY, v ? "on" : "off");
    } catch {
      /* not kept */
    }
  }
  /** SAT-26: the owner's satellites as typed (kept with Console's settings) and as rows (once the core is up). */
  #custom = $state.raw<SatCustom[]>(stored<SatCustom[]>(CUSTOM_KEY, Array.isArray) ?? []);
  get custom(): SatCustom[] {
    return this.#custom;
  }
  customRows = $state.raw<SatRow[]>([]);
  /** SAT-27: the picks (null: the default, never changed). */
  #picks = $state.raw<number[] | null>(stored<number[]>(PICKS_KEY, (v) => Array.isArray(v) && v.every((x) => typeof x === "number")));
  get picksChanged(): boolean {
    return this.#picks !== null;
  }
  private setPicks(v: number[] | null) {
    this.#picks = v;
    keep(PICKS_KEY, v);
  }
  /** A pick refused (past 32) or a custom satellite's note. */
  pickNote = $state("");
  /** RS-44's update: in flight, its error (the record and pick stay), its note. */
  rs44Busy = $state(false);
  rs44Error = $state("");
  rs44Note = $state("");

  /** The link each connect's check ran for (once a connection). */
  private syncedFor: Link | null = null;

  /** A radio is connected: it takes satellites (LINK-63). */
  get supported(): boolean {
    return !!radio.connectedLink;
  }

  /** sats.json (once; again by `loadFile(true)`). */
  async loadFile(again = false): Promise<SatsFile | null> {
    if (this.file && !again) return this.file;
    this.loadingFile = true;
    this.fileError = "";
    try {
      await loadCore();
      this.rebuildCustom();
      const { text, kept } = await sites.client.sats();
      const f = satsParse(text);
      this.fileText = text;
      this.fileKept = kept;
      this.file = f;
      this.reconcilePicks();
      return f;
    } catch (e) {
      this.fileError = `The satellite list didn't load: ${(e as Error).message}`;
      return null;
    } finally {
      this.loadingFile = false;
    }
  }

  /** The places on the radio (SAT-2). */
  get max(): number {
    return P?.limits?.sats ?? 32; // read before the core has loaded too (the page's first draw)
  }

  private get customIds(): Set<number> {
    return new Set(this.customRows.map((c) => c.id));
  }

  /** The list (SAT-26, SAT-27): the file's satellites, a custom one in the place of the file's with its number, then
   * the other custom ones. */
  get list(): SatRow[] {
    return merged(this.file?.sats ?? [], this.customRows);
  }

  /** SAT-27: the picked catalogue numbers, in the list's order. */
  get pickedIds(): number[] {
    return picked(this.list, this.customIds, this.#picks, this.max).ids;
  }

  /**
   * SAT-27: the owner's stored picks, made to fit again after RS-44 needs a place: the picks are kept (so the ticks
   * show what is on the radio) and `pickNote` names every satellite left out, which the owner can pick back.
   * The default picks (never stored) make room quietly.
   */
  private reconcilePicks() {
    if (this.#picks === null) return;
    const { ids, dropped } = picked(this.list, this.customIds, this.#picks, this.max);
    if (!dropped.length) return;
    const name = (id: number) => this.list.find((s) => s.id === id)?.short ?? String(id);
    const names = dropped.map(name);
    const whose = names.length > 3 ? `${names.slice(0, 3).join(", ")} and ${names.length - 3} more` : names.join(", ");
    this.setPicks(ids);
    this.pickNote = `RS-44 took the last place: ${whose} ${dropped.length === 1 ? "is" : "are"} no longer picked.`;
  }

  /** What Write and the sync put on the radio (SAT-27): the picked satellites, in the list's order. */
  get toWrite(): SatRow[] {
    const list = this.list;
    const ids = new Set(this.pickedIds);
    // RS-44 is never left off (the RS44 screen needs it), even if the picks somehow omit it.
    if (list.some((s) => s.id === RS44)) ids.add(RS44);
    return list.filter((s) => ids.has(s.id));
  }

  /** SAT-27: a tick changed; past the radio's places it is refused, and `pickNote` says why. */
  pick(id: number, on: boolean) {
    const name = this.list.find((s) => s.id === id)?.short ?? String(id);
    const r = toggle(this.list, this.customIds, this.#picks, id, on, this.max, name);
    if ("refused" in r) {
      this.pickNote = r.refused;
      return false;
    }
    this.pickNote = "";
    this.setPicks(r.picks);
    return true;
  }

  /** SAT-27: back to the default picks (the custom and two-way satellites, following the file). */
  resetPicks() {
    this.pickNote = "";
    this.setPicks(null);
  }

  /** SAT-26: the custom satellites as rows again (one that no longer reads is left out). */
  private rebuildCustom() {
    this.#built = this.#custom.map((c) => {
      try {
        return satCustom(c);
      } catch {
        return null; // kept as typed (a later Console may read it)
      }
    });
    this.customRows = this.#built.filter((r): r is SatRow => !!r);
    this.reconcilePicks();
  }
  /** Each custom satellite's row (null: doesn't read), by its place in `custom`. */
  #built: (SatRow | null)[] = [];
  private customIndex(id: number): number {
    return this.#built.findIndex((r) => r?.id === id);
  }

  /**
   * SAT-26: add (or, with `was`, replace) a custom satellite: checked by the core (the TLE's checksums, the bands),
   * kept with Console's settings, picked when there's room. Throws what to fix; returns a note for the page.
   */
  async saveCustom(c: SatCustom, was: number | null = null): Promise<string> {
    await loadCore();
    const row = satCustom(c); // throws what to fix
    if (row.id !== was && this.customRows.some((r) => r.id === row.id))
      throw new Error(`You already added catalogue number ${row.id}: edit that one instead.`);
    const at = was === null ? -1 : this.customIndex(was);
    this.#custom = at < 0 ? [...this.#custom, c] : this.#custom.map((x, i) => (i === at ? c : x));
    keep(CUSTOM_KEY, this.#custom);
    this.rebuildCustom();
    const listed = this.file?.sats.find((s) => s.id === row.id);
    const notes: string[] = [];
    if (listed) notes.push(`${listed.short} (catalogue number ${row.id}) is on the list too: yours takes its place; remove yours to have the list's back.`);
    if (was === null && this.#picks !== null) {
      // the default picks every custom satellite already; changed picks get it when there's room
      const r = toggle(this.list, this.customIds, this.#picks, row.id, true, this.max, row.short);
      if ("picks" in r) this.setPicks(r.picks);
      else notes.push(`Not picked: ${r.refused}`);
    } else if (was === null && !this.pickedIds.includes(row.id)) {
      notes.push(`Not picked: the radio keeps ${this.max} satellites and the picks are full.`);
    }
    if (was !== null && was !== row.id && this.#picks?.includes(was)) this.setPicks(this.#picks.map((x) => (x === was ? row.id : x)));
    return notes.join(" ");
  }

  /**
   * RS-44 (NORAD 44909), the "Update RS-44" button: its elements from CelesTrak as a custom satellite (the RS44
   * screen's frequencies), replacing the one it already has, and kept with Console's settings. A failed fetch (offline,
   * CelesTrak down, a bad answer) leaves the record and its pick exactly as they were.
   */
  async updateRs44(): Promise<void> {
    if (this.rs44Busy) return;
    this.rs44Busy = true;
    this.rs44Error = "";
    this.rs44Note = "";
    try {
      const t = await fetchRs44();
      const c = rs44Custom(t);
      await loadCore();
      const row = satCustom(c); // throws what to fix (its checksums, the bands)
      this.#custom = upsertCustom(this.#custom, c);
      keep(CUSTOM_KEY, this.#custom);
      this.rebuildCustom();
      // the pinned pick follows on its own; reconcilePicks (in rebuildCustom) makes a stored full list room for it
      const data = new Date(row.epoch * 1000).toISOString().slice(0, 16).replace("T", " ");
      this.rs44Note = `RS-44 updated (${t.name}): elements of ${data} UTC, 145.965 ↑ 435.640 ↓ FM.`;
    } catch (e) {
      this.rs44Error = `RS-44 wasn't updated: ${(e as Error).message}. The record and its pick stay as they were.`;
    } finally {
      this.rs44Busy = false;
    }
  }

  /** SAT-26: remove a custom satellite (its pick goes with it; the list's own satellite with its number comes back). */
  removeCustom(id: number) {
    const i = this.customIndex(id);
    if (i < 0) return;
    this.#custom = this.#custom.filter((_, k) => k !== i);
    keep(CUSTOM_KEY, this.#custom);
    this.rebuildCustom();
  }

  /** The typed form of a custom satellite (for Edit). */
  customOf(id: number): SatCustom | null {
    const i = this.customIndex(id);
    return i < 0 ? null : this.#custom[i];
  }

  /** The list's records for the radio, each keeping the starting settings the radio holds for it (by NORAD number). */
  private records(rows: SatRow[]): Uint8Array[] {
    const held = new Map((this.held ?? []).map((h) => [h.id, h]));
    const mine = this.customIds;
    return rows.map((r) => {
      const h = held.get(r.id);
      if (mine.has(r.id)) {
        // SAT-26: a custom satellite as typed (never refreshed from the file), with the starting flags the radio held
        // (the link record's byte 1)
        const rec = new Uint8Array(r.record);
        if (h) rec[1] = h.record[1];
        return rec;
      }
      return h ? satsRefresh(this.fileText, [new Uint8Array(h.record)])[0] : new Uint8Array(r.record);
    });
  }

  /** Reads once a connection is up (the page open); with Keep up to date on, the connect's own check reads instead. */
  ensure() {
    const link = radio.connectedLink;
    if (!link || this.heldFor === link || this.busy || !this.supported) return;
    if (this.auto && this.syncedFor !== link) return;
    untrack(() => void this.readRadio().catch(() => {}));
  }

  /** The radio's satellites, info record and clock. Holds the link (the Live View pauses). */
  async readRadio(): Promise<void> {
    const link = radio.connectedLink;
    if (!link) throw new Error("Connect to a radio first.");
    if (!this.supported) throw new Error("This radio's firmware has no satellites over the link: update Cementite.");
    this.heldFor = link;
    this.error = "";
    radio.busy = this.busy = "Reading satellites";
    try {
      await this.readOn(link);
    } catch (e) {
      this.error = (e as Error).message;
      throw e;
    } finally {
      radio.busy = this.busy = "";
    }
  }

  private async readOn(link: Link) {
    const recs = await link.readMany(P.what.SAT, 0, P.limits.sats);
    const held: SatRow[] = [];
    for (const [i, r] of [...recs].sort((a, b) => a[0] - b[0])) {
      const s = r.length ? satHeld(r) : null;
      if (s && i < P.limits.sats) held.push(s);
    }
    const info = (await link.readMany(P.what.SAT_INFO, 0, 1)).get(0);
    const c = await link.ok(P.msg.CLOCK);
    this.held = held;
    this.info = info?.length ? satInfoOf(info) : null;
    this.clock = clockOf(c);
  }

  /**
   * The radio's position for the declination (SAT-18): its GPS fix, else its fixed position (MENU 0 6 9), else the
   * place set in Near me. Null when none.
   */
  private async position(link: Link): Promise<{ lat: number; lon: number; from: string } | null> {
    try {
      const r = await radioPlace(link);
      if (r) return { lat: r.place.lat, lon: r.place.lon, from: r.gps ? "the radio's GPS" : "the radio's fixed position" };
    } catch {
      /* Near me's */
    }
    const p = library.place;
    return p ? { lat: p.lat, lon: p.lon, from: "the place set in Near me" } : null;
  }

  /**
   * RS-44's transponders as the radio holds them ([up, down] Hz each), for the FTX log's ADIF export: the radio's list
   * is read here when it hasn't been on this link. Null when there is no radio to ask, another read is running, or the
   * read fails (the export then takes RS-44's standard pair).
   */
  async rs44Tps(): Promise<[number, number][] | null> {
    const link = radio.connectedLink;
    if (!link || this.busy) return null;
    if (this.heldFor !== link || this.held === null) {
      try {
        await this.readRadio();
      } catch {
        return null;
      }
    }
    if (this.heldFor !== link || radio.connectedLink !== link) return null;
    return this.held?.find((s) => s.id === RS44)?.tps.map((t): [number, number] => [t.up, t.down]) ?? null;
  }

  /**
   * SAT-3, LINK-63 – LINK-65: the clock, the list (clear all, then records 0..n-1 in order) and the info record with
   * the declination and the file's build time. Returns where the declination came from (or that there was none).
   */
  private async writeOn(link: Link, records: Uint8Array[], stamp: number): Promise<string> {
    const clock = new Uint8Array(4);
    new DataView(clock.buffer).setUint32(0, nowS(), true);
    await link.ok(P.msg.CLOCK, clock);
    const pos = await this.position(link);
    const decl = pos ? wmmDeclination(pos.lat, pos.lon, nowS()) : null;
    await link.writeRecords(P.what.SAT, [{ index: P.satAll, record: new Uint8Array() }, ...records.map((record, index) => ({ index, record }))]);
    await link.writeRecords(P.what.SAT_INFO, [{ index: 0, record: satInfoRecord(decl, stamp, nowS()) }]);
    await this.readOn(link);
    return pos ? `declination ${declText(decl)} at ${pos.from}` : "no declination (the radio has no position: set one in Near me, or MENU 0 6 9)";
  }

  /** Writes the list to the radio (the page's Write). */
  async write(): Promise<void> {
    const link = radio.connectedLink;
    const f = this.file;
    if (!link || !f || !this.supported) return;
    const rows = this.toWrite;
    this.error = "";
    this.notice = "";
    radio.busy = this.busy = `Writing ${rows.length} satellites`;
    try {
      const how = await this.writeOn(link, this.records(rows), f.built);
      this.heldFor = link;
      this.notice = `Wrote ${rows.length} ${rows.length === 1 ? "satellite" : "satellites"} and set the radio's clock; ${how}.`;
    } catch (e) {
      this.error = `The satellites didn't write: ${(e as Error).message}`;
    } finally {
      radio.busy = this.busy = "";
    }
  }

  /**
   * SAT-21, on each connect: the picked satellites (SAT-27) go on the radio (with the declination and clock) when the radio's set
   * isn't the picked set (a radio holding none too) or the list is newer than its data, and Console last wrote them more
   * than a day ago; each keeps the starting settings the radio held for it. No prompt; a toast says so. Quiet when
   * anything fails (the page shows errors when opened).
   */
  async connected(link: Link) {
    if (this.syncedFor === link) return;
    this.syncedFor = link;
    let busy = false;
    try {
      await loadCore();
      if (this.supported && this.setClock) {
        try {
          const c = clockOf(await link.ok(P.msg.CLOCK));
          if (c?.source !== "GPS") {
            const t = new Uint8Array(4);
            new DataView(t.buffer).setUint32(0, nowS(), true);
            await link.ok(P.msg.CLOCK, t);
          }
        } catch {
          /* the radio keeps its own clock */
        }
      }
      if (!this.supported || !this.auto) return;
      busy = true;
      radio.busy = this.busy = "Checking the radio's satellites";
      await this.readOn(link);
      this.heldFor = link;
      const held = this.held ?? [];
      const f = await this.loadFile(true);
      if (!f || radio.connectedLink !== link) return;
      const rows = this.toWrite;
      const ids = (l: { id: number }[]) => l.map((s) => s.id).sort((a, b) => a - b).join(",");
      const same = ids(held) === ids(rows);
      if (!rows.length || !satsSyncDue(f.built, same, this.info, nowS())) return;
      radio.busy = this.busy = "Updating the radio's satellites";
      await this.writeOn(link, this.records(rows), f.built);
      this.toast = same
        ? `Updated the radio's ${rows.length} satellites with fresh elements (data of ${f.built_text}).`
        : `Put your ${rows.length} picked satellites on the radio (data of ${f.built_text}).`;
    } catch {
      /* the page shows what's wrong when opened */
    } finally {
      if (busy) radio.busy = this.busy = "";
    }
  }
}

export const satellites = new Satellites();
