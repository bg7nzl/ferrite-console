// Channels & Zones as Svelte state: the set read from the radio (`base`), the table being edited (`table`), and the
// flows around them: read (READ records over the link, part by part), write (a fresh read kept in memory as the
// backup first, LINK-21.2, then the diff, then the write session on confirm), CHIRP CSV in and out, files back in.
// Unwritten edits are kept in IndexedDB (restored on the next visit); each table edit can be undone (`undo`).
// Every record layout, check, diff and conversion is the Rust core's; this file only moves them and the files.
import { saveAs, saveDownload, type SaveResult } from "./download";
import { backupFailed } from "./backupError";
import { debugLog } from "./debuglog";
import {
  P,
  arrangeApply,
  arrangeInsert,
  arrangeMoveBlock,
  arrangeRenumber,
  type Arranged,
  backupFile,
  checkPreset,
  chirpExport,
  chirpImport,
  type ChirpNewZone,
  decodePresets,
  decodeSet,
  finishNameFonts,
  NAME_FONT_FILES,
  setNameFont,
  newChannel,
  newPreset,
  newZone,
  normalizeChannel,
  channelWithShift,
  channelWithTx,
  normalizePreset,
  normalizeZone,
  positionFromRecord,
  positionRecord,
  presetSkipsFromRecord,
  presetSkipsRecord,
  presetsFile,
  presetsPlan,
  presetsRestore,
  restoreFile,
  settingsHome,
  settingsPlan,
  settingsWithHome,
  writePlan,
  zoneSplit,
  type Channel,
  type ChannelSet,
  type ChirpImport,
  type LibraryAdded,
  type Plan,
  type Preset,
  type PresetPlan,
  type Zone,
} from "./core";
import { intoChirpZone } from "./chirpzone";
import { moveMap, orderMap, zoneMap } from "./reorder";
import { WriteError } from "./link";
import { prewrite, type Kept as Backup } from "./prewrite";
import { partRadio, radio } from "./radio.svelte";

/** A read's progress; total 0 is an indeterminate bar (how much is to come isn't known yet). */
export type Progress = { label: string; done: number; total: number };

/** CHANUTF: the naming fonts, fetched once from `fonts/` under the build's base (scripts/fonts.mjs copies them) and loaded into the core. */
let nameFonts: Promise<void> | null = null;
export function ensureNameFonts(): Promise<void> {
  nameFonts ??= (async () => {
    for (let i = 0; i < NAME_FONT_FILES.length; i++) {
      const r = await fetch(`${import.meta.env.BASE_URL}fonts/${NAME_FONT_FILES[i]}`);
      if (!r.ok) throw new Error(`name font ${NAME_FONT_FILES[i]}: HTTP ${r.status}`);
      setNameFont(i, new Uint8Array(await r.arrayBuffer()));
    }
    finishNameFonts();
  })().catch((e) => {
    nameFonts = null;
    throw e;
  });
  return nameFonts;
}

/** Whether a name needs the Noto fonts (anything outside the radio's own CHAN-31 set). */
function needsNameFonts(name: string): boolean {
  return [...name].some((c) => !/[A-Za-z0-9 \-.\/_#+&()'!]/.test(c));
}
const CHAN31_NAME = /^[A-Za-z0-9 \-.\/_#+&()'!]*$/;
/** CHANUTF: whether a name needs the v3 name pool (not pure CHAN-31, or more than 16 UTF-8 bytes). */
function nameNeedsPool(name: string): boolean {
  const n = name.replace(/ +$/, "");
  return new TextEncoder().encode(n).length > 16 || !CHAN31_NAME.test(n);
}
/** CHAN-17: the radio's home channel (1-4000), null for none, undefined when not known (not read: a demo radio). */
export type Home = number | null | undefined;
/** The home channel a write sets (`home N` on the terminal after the records: the settings record isn't the table's). */
export type HomeOp = { from: number | null; to: number | null };
/** A read: the set with its positions (LINK-53), its home channel, and its range presets (null: the radio didn't
 *  give them) with their skip lists (LINK-58). */
export type ReadResult = { set: ChannelSet; home: Home; presets: Preset[] | null };
/** The table, its home channel and the range presets, as the undo list keeps them. */
type Snap = { set: ChannelSet; home: Home; presets: Preset[] };
/** The write dialog's steps. */
/** The range presets' part of a write (null when the table has none to write). */
type Pre = { presets: PresetPlan | null };
export type WriteStep =
  | { step: "backup" }
  | ({ step: "review"; plan: Plan; home: HomeOp | null; fresh: ChannelSet; kept: Backup; drifted: boolean } & Pre)
  | ({ step: "writing"; plan: Plan; home: HomeOp | null; done: number } & Pre)
  | ({ step: "done"; plan: Plan; home: HomeOp | null; verified: boolean; error: string; written: number; kept: Backup } & Pre);

/** How many changes a write makes: the plan's records, the positions, the range presets and the home channel. */
export const writeCount = (w: { plan: Plan; home: HomeOp | null } & Pre) =>
  w.plan.ops.length + w.plan.positions.length + (w.presets?.ops.length ?? 0) + (w.presets?.skips.length ?? 0) + (w.home ? 1 : 0);

const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v));
/** JSON with keys sorted: the core's objects come with keys in either struct or sorted order. `name_ref` is an
 *  internal v3 pool pointer that changes on a rewrite (and an edited name has none until read back): it is not
 *  part of what the table shows or what the radio's read back is checked against. */
const canon = (v: unknown): string =>
  JSON.stringify(v, (k, x) =>
    k === "name_ref"
      ? undefined
      : x && typeof x === "object" && !Array.isArray(x)
        ? Object.fromEntries(Object.keys(x).sort().map((key) => [key, x[key]]))
        : x,
  );
const sameJson = (a: unknown, b: unknown) => canon(a) === canon(b);
/** A preset's record as the diff compares it: its fields, not its place in the list or where it was read. */
const presetRecord = (p: Preset | undefined) => p && { name: p.name, low: p.low, high: p.high, step: p.step, mode: p.mode, resume: p.resume };
/** A preset as the table's changes count it: its record and its skip list (SCAN-10). */
const presetFields = (p: Preset | undefined) => p && { ...presetRecord(p), skips: p.skips ?? [] };

/** For the debug log: which zones and channels the read back has differently from the table (the first 12, their
 *  fields). */
function readBackDiff(back: ChannelSet, want: ChannelSet): string {
  const out: string[] = [];
  const fields = (a: Record<string, unknown> | undefined, b: Record<string, unknown> | undefined) =>
    a && b
      ? Object.keys({ ...a, ...b })
          .filter((k) => k !== "name_ref" && JSON.stringify(a[k]) !== JSON.stringify(b[k]))
          .map((k) => `${k} ${JSON.stringify(a[k])}->${JSON.stringify(b[k])}`)
          .join(", ")
      : a
        ? "missing in the table"
        : "missing on the radio";
  const by = <T extends { number: number }>(xs: T[]) => new Map(xs.map((x) => [x.number, x]));
  for (const [what, a, b] of [["zone", by(back.zones), by(want.zones)], ["channel", by(back.channels), by(want.channels)]] as const) {
    const nums = [...new Set([...a.keys(), ...b.keys()])].sort((x, y) => x - y);
    const bad = nums.filter((n) => !sameJson(a.get(n), b.get(n))); // key order is no difference (console#40)
    if (bad.length) out.push(`${bad.length} ${what}s: ${bad.slice(0, 12).map((n) => `${n} (${fields(a.get(n) as never, b.get(n) as never)})`).join("; ")}`);
  }
  return out.join(" | ") || "(no record differs: the order or a field Console adds)";
}

/** A file to the user's downloads without asking where (the desktop app: its Downloads folder, download.ts). */
export function download(name: string, text: string, type: string): Promise<SaveResult> {
  return saveDownload(name, new Blob([text], { type }));
}

/** The channels part's JSON, as far as Console counts it (core/src/plan.rs `Backup`). */
export type ChannelsFile = { format: string; version: number; zones: unknown[]; channels: unknown[] };

/** A channel's `pos` as an object to spread: none leaves the key out (the core's JSON has no `pos` without one). */
const posOf = (p: [number, number] | undefined): { pos?: [number, number] } => (p ? { pos: p } : {});

export function stamp(d = new Date()) {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}

class Channels {
  /** What the radio held when last read (or written and read back); null before a read. */
  base = $state<ChannelSet | null>(null);
  /** The table: the set being edited. */
  table = $state<ChannelSet>({ zones: [], channels: [] });
  /** The home channel as read (CHAN-17: in the settings record, read with the channels). */
  baseHome = $state<Home>(undefined);
  /** The home channel the table wants: it follows its channel through swaps and renumbers (CHAN-18). */
  home = $state<Home>(undefined);
  /** The range presets as read (MENU 0 1 4); null before a read, or from a radio that didn't give them. */
  basePresets = $state<Preset[] | null>(null);
  /** The range presets being edited, numbered in order. */
  presets = $state<Preset[]>([]);
  /** Where the table came from, for the status line. */
  source = $state("");
  progress = $state<Progress | null>(null);
  error = $state("");
  /** Notes from the last read or import. */
  notes = $state<string[]>([]);
  write = $state<WriteStep | null>(null);
  imported = $state<(ChirpImport & { file: string }) | null>(null);
  /** The table before each edit, newest last, for `undo` (not kept across visits). */
  history = $state.raw<Snap[]>([]);
  /** Unwritten changes brought back from the last visit (for the notice), 0 once seen to. */
  restored = $state(0);
  /** False until the last visit's edits are looked for (the page's auto-read waits for it). */
  ready = $state(typeof indexedDB === "undefined");
  #reading: Promise<void> | null = null;

  #dirty = $derived.by(() => {
    const base = this.base ?? { zones: [], channels: [] };
    const bc = new Map(base.channels.map((c) => [c.number, c]));
    const tc = new Set(this.table.channels.map((c) => c.number));
    const changed = new Set<number>();
    for (const c of this.table.channels) if (!sameJson(bc.get(c.number), c)) changed.add(c.number);
    const deleted = base.channels.filter((c) => !tc.has(c.number)).length;
    const zones = new Set<number>();
    for (const z of this.table.zones) if (!sameJson(base.zones[z.number - 1], z)) zones.add(z.number);
    const zonesDeleted = Math.max(0, base.zones.length - this.table.zones.length);
    const home = this.homeChanged;
    // Range presets: by where each was read (origin), so one deleted doesn't count the ones after it as changed.
    const bp = this.basePresets ?? [];
    const presets = new Set<number>();
    for (const p of this.presets) if (!p.origin || !sameJson(presetFields(bp[p.origin - 1]), presetFields(p))) presets.add(p.number);
    const kept = new Set(this.presets.map((p) => p.origin));
    const presetsDeleted = bp.filter((p) => !kept.has(p.number)).length;
    const count = changed.size + deleted + zones.size + zonesDeleted + presets.size + presetsDeleted + (home ? 1 : 0);
    return { changed, deleted, zones, zonesDeleted, presets, presetsDeleted, home, count, any: count > 0 };
  });

  /** CHAN-35: the table's zones (indices) holding their 256 channels: the editors mark them and step over them. */
  #full = $derived.by(() => {
    const cap = P?.limits?.zoneCap ?? 256;
    const n = new Map<number, number>();
    for (const c of this.table.channels) if (c.zone !== null) n.set(c.zone, (n.get(c.zone) ?? 0) + 1);
    return new Set([...n].filter(([, k]) => k >= cap).map(([z]) => z));
  });

  get fullZones(): Set<number> {
    return this.#full;
  }

  /** Whether the table's home channel differs from the one read (only when both are known). */
  get homeChanged() {
    return this.home !== undefined && this.baseHome !== undefined && this.home !== this.baseHome;
  }

  /** Rows (by number) that differ from what was read: changed, added; and how many were deleted. */
  get dirty() {
    return this.#dirty;
  }

  /** How many changes Write would make (channels and zones changed, added or deleted). */
  get pending() {
    return this.#dirty.count;
  }

  /** The table as it is now onto the undo list: called before each edit. */
  private remember() {
    this.history = [
      ...this.history.slice(-99),
      { set: clone($state.snapshot(this.table) as ChannelSet), home: this.home, presets: clone($state.snapshot(this.presets) as Preset[]) },
    ];
  }

  /** The last edit undone. */
  undo() {
    const prev = this.history.at(-1);
    if (!prev) return;
    this.history = this.history.slice(0, -1);
    this.table = prev.set;
    this.home = prev.home;
    this.presets = prev.presets;
  }

  private fileBase() {
    const i = radio.info;
    const who = (i?.callsign || i?.uid_text?.replace(/\s/g, "").slice(0, 10) || "radio").replace(/[^A-Za-z0-9-]/g, "");
    return `ferrite-${who}-${stamp()}`;
  }

  /** Every zone and channel on the radio, read record by record, and its home channel (CHAN-17, from the settings
   *  record). Holds the link (the Live View pauses). */
  async readRadio(): Promise<ReadResult> {
    const link = radio.connectedLink;
    if (!link) throw new Error("Connect to a radio first.");
    const { ZONE, CHANNEL, POSITION } = P.what;
    radio.busy = "Reading channels";
    // Something shows at once (an indeterminate bar: total 0), before INFO's answer.
    this.progress = { label: "Reading zones…", done: 0, total: 0 };
    try {
      const info = await link.info();
      // LINK-40: several whole records an answer; the progress moves as each answer arrives.
      const zmap = info.zones
        ? await link.readMany(ZONE, 0, info.zones, (_at, got) => {
            this.progress = { label: `Reading zones: ${got} of ${info.zones}`, done: got, total: info.zones };
          })
        : new Map<number, Uint8Array>();
      this.progress = { label: "Reading channels…", done: 0, total: info.channels || 0 };
      const max = P.limits.channels;
      const cmap = await link.readMany(CHANNEL, 0, max, (at, got) => {
        // By count (INFO's channels); by number only when the radio didn't say how many.
        this.progress = info.channels
          ? { label: `Reading channels: ${got} of ${info.channels}`, done: got, total: info.channels }
          : { label: `Reading channels: at ${Math.min(at, max)} of ${max}`, done: at, total: max };
      });
      // console#40: a read short of INFO's count is no read: a backup or a verify missing channels would take the
      // missing ones as deleted.
      if (info.channels && cmap.size !== info.channels)
        throw new Error(`Read ${cmap.size} of the ${info.channels} channels the radio says it has: read again, and if it keeps happening, save the debug info.`);
      const zones: Uint8Array[] = [];
      for (let i = 0; i < info.zones; i++) {
        const r = zmap.get(i);
        if (!r) throw new Error(`Zone ${i + 1} wasn't there (the radio said ${info.zones} zones).`);
        zones.push(r);
      }
      const chans = [...cmap.entries()].sort((x, y) => x[0] - y[0]).map(([, r]) => r);
      // CHANUTF: v3 names point into the name pool; read it over DATA_READ when the radio has the capability and
      // any channel record uses a pointer (name field at byte 8, tag 0xF1).
      let pool: Uint8Array | undefined;
      if ((link.caps & P.caps.CHAN_UTF8) !== 0 && chans.some((r) => r.length >= 24 && r[8] === 0xf1)) {
        this.progress = { label: "Reading names…", done: 0, total: 0 };
        pool = await link.dataReadAll(P.name.pool.start, P.name.pool.len);
      }
      const { set, bad } = decodeSet(zones, chans, pool);
      this.notes = bad;
      // LINK-53: positions. A read lists only the channels that have one.
      this.progress = { label: "Reading positions…", done: 0, total: 0 };
      const posmap = await link.readMany(POSITION, 0, max, (at, got) => {
        // How many have one isn't known before the end: the count so far, the bar by channel number.
        this.progress = { label: `Reading positions: ${got}`, done: Math.min(at, max), total: max };
      });
      for (const c of set.channels) {
        const r = posmap.get(c.number - 1);
        const p = r ? positionFromRecord(r) : null;
        if (p) c.pos = p;
      }
      // Range presets (MENU 0 1 4): INFO says how many.
      let presets: Preset[] | null = null;
      try {
        this.progress = { label: "Reading range presets…", done: 0, total: info.presets || 0 };
        const pmap = info.presets ? await link.readMany(P.what.PRESET, 0, info.presets) : new Map<number, Uint8Array>();
        const recs = [...pmap.entries()].sort((x, y) => x[0] - y[0]).map(([, r]) => r);
        const got = decodePresets(recs);
        presets = got.presets;
        this.notes = [...this.notes, ...got.bad];
      } catch {
        presets = null; // a radio that doesn't give them: the table's stay as they are, and none are written
      }
      // LINK-58: each preset's skipped frequencies (a read lists the presets that have any).
      if (presets?.length) {
        this.progress = { label: "Reading skipped frequencies…", done: 0, total: 0 };
        const smap = await link.readMany(P.what.PRESET_SKIPS, 0, presets.length);
        for (const [i, r] of smap) {
          if (!presets[i]) continue;
          // A blank entry (erased flash: 0xFFFFFFFF, or 0) is no frequency: left out, and said so.
          const all = presetSkipsFromRecord(r) ?? [];
          presets[i].skips = all.filter((f) => f !== 0xffffffff && f !== 0);
          const blank = all.length - presets[i].skips.length;
          if (blank) this.notes = [...this.notes, `range preset ${i + 1}: ${blank} blank skipped ${blank === 1 ? "frequency" : "frequencies"} left out (Write with a list of its own clears them on the radio)`];
        }
      }
      let home: Home;
      try {
        const rec = await link.readRecord(P.what.SETTINGS, 0);
        home = rec ? settingsHome(rec) : undefined;
      } catch {
        home = undefined; // a radio without the record (the demo radio): the home channel isn't known
      }
      return { set, home, presets };
    } finally {
      radio.busy = "";
      this.progress = null;
    }
  }

  /** Read into the table (and base). Unwritten edits are dropped: the caller asks first. A read already going is
   *  joined, not started again. */
  read(): Promise<void> {
    this.#reading ??= (async () => {
      this.error = "";
      try {
        const { set, home, presets } = await this.readRadio();
        this.base = clone(set);
        this.table = clone(set);
        this.baseHome = this.home = home;
        this.basePresets = presets;
        this.presets = clone(presets ?? []);
        this.history = [];
        this.restored = 0;
        this.source = `Read from ${radio.label} at ${new Date().toLocaleTimeString()}`;
      } catch (e) {
        this.error = (e as Error).message;
      } finally {
        this.#reading = null;
      }
    })();
    return this.#reading;
  }

  /** LINK-21.2: a fresh read, kept in memory as the write's backup (a .ferrite's channels part, with the range
   *  presets when the radio gave them); no file. */
  async backupRadio(): Promise<ReadResult & { kept: Backup }> {
    const { set, home, presets } = await this.readRadio();
    const saved = new Date().toISOString();
    const r = partRadio();
    const parts = presets ? { channels: backupFile(set, saved, r), presets: presetsFile(presets, saved, r) } : { channels: backupFile(set, saved, r) };
    return { set, home, presets, kept: prewrite.keep("channels", parts, radio.label) };
  }

  /** The range presets as `.ferrite`'s presets.json, unwritten changes too. */
  presetsText(saved: string, radio: Record<string, string>): string {
    return presetsFile($state.snapshot(this.presets) as Preset[], saved, radio);
  }

  /** presets.json (a codeplug's part) into the table as unwritten changes: each takes the place of the radio's preset
   *  with its number (keeping that one's skipped frequencies); true when loaded, else `error` says why. */
  loadPresets(text: string, name: string): boolean {
    this.error = "";
    try {
      const r = presetsRestore(text);
      const have = this.basePresets?.length ?? 0;
      this.remember();
      this.presets = r.presets.map((p, i) => ({ ...p, number: i + 1, ...(i < have ? { origin: i + 1 } : {}) }));
      return true;
    } catch (e) {
      this.error = `${name}: ${(e as Error).message}`;
      return false;
    }
  }

  /** The table as the channels part's JSON (the backup format: `.ferrite`'s channels.json), unwritten changes too. */
  fileText(saved: string, radio: Record<string, string>): string {
    return backupFile($state.snapshot(this.table) as ChannelSet, saved, radio);
  }

  /** A backup file (or a codeplug's channels.json) into the table as unwritten changes (Write then shows the diff
   *  against the radio): true when loaded, else `error` says why. */
  loadFile(text: string, name: string): boolean {
    this.error = "";
    try {
      const r = restoreFile(text);
      // CHAN-35: a zone holds 256 channels; a file from before (layout 2 had no limit) has its long zones split as
      // the radio's own update splits them, said in the notes (undo puts the table back).
      const split = zoneSplit(r.set);
      this.remember();
      this.table = split.set;
      this.source = `Loaded ${name} (saved ${r.saved}${r.radio.callsign ? `, ${r.radio.callsign}` : ""})`;
      this.notes = split.notes;
      return true;
    } catch (e) {
      this.error = `${name}: ${(e as Error).message}`;
      return false;
    }
  }

  /** Step 1 of a write: a fresh read, kept in memory as the backup (LINK-21.2), then the plan against it for review. */
  async startWrite() {
    this.error = "";
    this.write = { step: "backup" };
    try {
      // A scan stopped first: a scanning radio answers late, and the write stopped part way through (Nov 16, 2026).
      const link = radio.connectedLink;
      if (link) {
        try {
          await link.stopScans();
        } catch (e) {
          throw new Error(`stopping the scan: ${(e as Error).message}`);
        }
        // CHANUTF-8: old firmware has no name pool, glyph pack or v3 records: refuse instead of writing a v2 record
        // that would mangle the name or a v3 one it doesn't understand.
        if ((link.caps & P.caps.CHAN_UTF8) === 0) {
          const names = this.table.channels.filter((c) => nameNeedsPool(c.name));
          if (names.length) {
            const list = names.slice(0, 5).map((c) => `Ch ${c.number} ${JSON.stringify(c.name)}`).join(", ");
            const more = names.length > 5 ? ` and ${names.length - 5} more` : "";
            throw new Error(
              `This radio's firmware doesn't support UTF-8 channel names: update it, or use names of 16 English characters or fewer (${list}${more}).`,
            );
          }
        }
      }
      const { set: fresh, home: freshHome, presets: freshPresets, kept } = await this.backupRadio();
      if (this.table.channels.some((c) => needsNameFonts(c.name))) {
        this.progress = { label: "Loading name fonts…", done: 0, total: 0 };
        await ensureNameFonts();
      }
      const plan = writePlan(fresh, this.table);
      // Range presets: only to a radio that gave them, and only when the table's differ from what it holds now.
      const want = $state.snapshot(this.presets) as Preset[];
      const presets = freshPresets ? presetsPlan(freshPresets, this.presetsAgainst(freshPresets, want)) : null;
      const drifted = (!!this.base && !sameJson(this.base, fresh)) || (!!this.basePresets && !!freshPresets && !sameJson(this.basePresets, freshPresets));
      // The home channel goes only when the table moved it (a swap or renumber here), and only where the radio's differs.
      const to = this.home ?? null;
      const home = this.homeChanged && freshHome !== undefined && freshHome !== to ? { from: freshHome, to } : null;
      this.write = {
        step: "review",
        plan,
        home,
        fresh,
        kept,
        drifted,
        presets: presets && (presets.ops.length || presets.problems.length || presets.skips.length) ? presets : null,
      };
    } catch (e) {
      this.write = null;
      this.error = backupFailed(e);
    }
  }

  /** Step 2, on confirm: the write session, then a read back to check. */
  async commitWrite() {
    const w = this.write;
    const link = radio.connectedLink;
    if (!w || w.step !== "review" || !link || w.plan.problems.length) return;
    const { plan, home, presets, kept } = w;
    this.write = { step: "writing", plan, home, done: 0, presets };
    debugLog(`write: ${plan.ops.length} ops (${plan.changes.length} changes), ${plan.positions.length} positions, presets ${presets?.ops.length ?? 0}, home ${home ? "yes" : "no"}; via ${radio.kind} ${radio.baud ?? ""}`);
    let error = "";
    let written = writeCount(w);
    radio.busy = "Writing channels";
    try {
      if (plan.ops.length) {
        await link.writeSession(new Uint8Array(plan.begin), plan.ops, (done) => {
          this.write = { step: "writing", plan, home, done, presets };
        });
      }
      // LINK-53: positions after the records they belong to (a new channel must be there first).
      if (plan.positions.length) {
        const want = new Map(this.table.channels.map((c) => [c.number, c.pos]));
        const recs = plan.positions.map((n) => ({ index: n - 1, record: positionRecord(want.get(n)) }));
        try {
          await link.writePositions(recs, (done) => {
            this.write = { step: "writing", plan, home, done: plan.ops.length + done, presets };
          });
        } catch (e) {
          throw new Error(`positions: ${(e as Error).message}`);
        }
      }
      // Range presets, in a session of their own (deletions first: each kept one keeps its skipped frequencies).
      if (presets?.ops.length) {
        const before = plan.ops.length + plan.positions.length;
        try {
          await link.writeSession(new Uint8Array(presets.begin), presets.ops, (done) => {
            this.write = { step: "writing", plan, home, done: before + done, presets };
          });
        } catch (e) {
          throw new Error(`range presets: ${(e as Error).message}`);
        }
      }
      // LINK-58: the skip lists after the presets (a list stays with the preset in its place).
      if (presets?.skips.length) {
        const before = plan.ops.length + plan.positions.length + presets.ops.length;
        try {
          await link.writeRecords(
            P.what.PRESET_SKIPS,
            presets.skips.map(([index, r]) => ({ index, record: new Uint8Array(r) })),
            (done) => (this.write = { step: "writing", plan, home, done: before + done, presets }),
          );
        } catch (e) {
          throw new Error(`skipped frequencies: ${(e as Error).message}`);
        }
      }
      // After the records (home N needs channel N on the radio): the settings record with it (decision 347).
      if (home) {
        const rec = await link.readRecord(P.what.SETTINGS, 0);
        if (!rec) throw new Error("home channel: the radio has no settings record");
        const p = settingsPlan(rec, {}, settingsWithHome(rec, home.to ?? null), {});
        if (p.problems.length) throw new Error(`home channel: ${p.problems[0].error}`);
        if (p.ops.length) await link.writeSession(new Uint8Array(p.begin), p.ops, () => {});
        this.write = { step: "writing", plan, home, done: writeCount(w), presets };
      }
    } catch (e) {
      error = (e as Error).message;
      // what the progress reached when it isn't a WriteError (it said "55 of 55" for a write stopped part way)
      written = e instanceof WriteError ? e.done : this.write?.step === "writing" ? this.write.done : 0;
      debugLog(`write: STOPPED after ${written} of ${writeCount(w)}: ${error}${e instanceof WriteError ? ` (at ${e.op.what} ${e.op.number})` : ""}`);
    } finally {
      radio.busy = "";
    }
    let verified = false;
    try {
      const { set: back, home: backHome, presets: backPresets } = await this.readRadio();
      this.base = clone(back);
      this.baseHome = backHome;
      const cmp = presetFields;
      const presetsSame = !backPresets || sameJson(backPresets.map(cmp), ($state.snapshot(this.presets) as Preset[]).map((p) => cmp(this.tidy(p))));
      verified = !error && sameJson(back, this.table) && (this.home === undefined || backHome === this.home) && presetsSame;
      if (!verified) debugLog(`write: read back DIFFERS: ${readBackDiff(back, this.table)}${presetsSame ? "" : "; range presets differ"}${this.home !== undefined && backHome !== this.home ? `; home ${backHome} not ${this.home}` : ""}`);
      else debugLog("write: read back matches");
      if (backPresets) this.basePresets = backPresets;
      // console#40: the table becomes the radio's only when the read back matched it. Otherwise it keeps the edits:
      // against the fresh read back (the base), Write shows what didn't reach the radio, to try again.
      if (verified) {
        this.table = clone(back);
        this.home = backHome;
        if (backPresets) this.presets = clone(backPresets);
        this.history = [];
        this.restored = 0;
      }
      const at = new Date().toLocaleTimeString();
      this.source = verified ? `Written to ${radio.label} and read back at ${at}` : `Written to ${radio.label} at ${at}, not verified: your edits are kept`;
    } catch (e) {
      error ||= `the read back failed: ${(e as Error).message}`;
    }
    this.write = { step: "done", plan, home, verified, error, written, presets, kept };
  }

  closeWrite() {
    this.write = null;
  }

  /** CHIRP CSV: parse a file for review (applied with `applyImport`). */
  importChirp(text: string, file: string) {
    this.error = "";
    try {
      this.imported = { ...chirpImport(text, this.table.zones), file };
      debugLog(`import ${file}: ${this.imported.channels.length} channels, ${this.imported.skipped} skipped, ${this.imported.notes.length} notes; header "${text.split(/\r?\n/)[0].slice(0, 200)}"`);
    } catch (e) {
      this.error = `${file}: ${(e as Error).message}`;
      debugLog(`import ${file}: refused: ${(e as Error).message}; header "${text.split(/\r?\n/)[0].slice(0, 200)}"`);
    }
  }

  /** The import into the table: by number over what is there, or replacing every channel. `split`: zones the import
   *  takes past 256 channels (CHAN-35) are split over new zones (" 2", " 3"), said in the notes. */
  applyImport(replace: boolean, split = true) {
    const imp = this.imported;
    if (!imp) return;
    this.remember();
    const z = this.chirpZone(replace);
    this.table.zones = z.zones;
    this.table.channels = this.merged(replace, z.channels);
    this.source = `${imp.channels.length} channels imported from ${imp.file}${replace ? " (replacing all)" : ""}`;
    this.notes = imp.notes;
    if (split) {
      const r = zoneSplit($state.snapshot(this.table) as ChannelSet);
      if (r.notes.length) {
        this.table = r.set;
        this.notes = [...this.notes, ...r.notes];
      }
    }
    this.imported = null;
  }

  /** The table as the import would leave it (by number, or replacing every channel), before any split. */
  importPreview(replace: boolean): ChannelSet {
    const z = this.chirpZone(replace);
    return { zones: z.zones, channels: this.merged(replace, z.channels) };
  }

  /** The import's channels that name no zone, in the zone CHIRP (`intoChirpZone`). Over 256, the import's split
   *  makes CHIRP 2, CHIRP 3 ... */
  chirpZone(replace = false): { zones: Zone[]; channels: Channel[] } {
    const imp = this.imported;
    // Merge: the table's channels keep their own zone where the file names none (an export and import changes nothing)
    const kept = replace ? undefined : new Map(this.table.channels.map((c) => [c.number, c.zone]));
    return intoChirpZone($state.snapshot(this.table.zones) as Zone[], (imp ? $state.snapshot(imp.channels) : []) as Channel[], P.limits.zones, newZone, kept);
  }

  private merged(replace: boolean, imported: Channel[]): Channel[] {
    const imp = this.imported;
    if (!imp) return this.table.channels;
    const byNum = new Map(((replace ? [] : $state.snapshot(this.table.channels)) as Channel[]).map((c) => [c.number, c]));
    for (const c of imported) {
      // Merge: what CHIRP's columns can't hold stays as the table had it (an export and import changes nothing).
      const was = byNum.get(c.number);
      byNum.set(
        c.number,
        was
          ? { ...c, squelch: was.squelch, busy: was.busy, reverse: was.reverse, aprs: was.aprs, hidden: was.hidden, end_tone: was.end_tone, tail: was.tail, keep: was.keep, ...posOf(c.pos ?? was.pos) }
          : c,
      );
    }
    return [...byNum.values()].sort((a, b) => a.number - b.number);
  }

  /** The import as new channels in a new zone (the core numbered them: `chirpNewZone`). */
  applyImportNewZone(nz: ChirpNewZone) {
    const imp = this.imported;
    if (!imp || !nz.zones.length || nz.room || nz.name_error) return;
    this.remember();
    this.table.zones = [...this.table.zones, ...nz.zones];
    this.table.channels = [...this.table.channels, ...nz.channels].sort((a, b) => a.number - b.number);
    const where = nz.zones.length === 1 ? `new zone "${nz.zones[0].name}"` : `${nz.zones.length} new zones ("${nz.zones[0].name}" to "${nz.zones[nz.zones.length - 1].name}", ${P.limits.zoneCap} a zone)`;
    this.source = `${nz.channels.length} channels imported from ${imp.file} as ${nz.numbers} in ${where}`;
    this.notes = imp.notes;
    this.imported = null;
  }

  /** The library's channels and new zones into the table (the core numbered and checked them). */
  addLibrary(a: LibraryAdded, what: string) {
    this.error = "";
    this.remember();
    this.table.zones = [...this.table.zones, ...a.zones];
    this.table.channels = [...this.table.channels, ...a.channels].sort((x, y) => x.number - y.number);
    const z = a.zones.length ? `, ${a.zones.length} new ${a.zones.length === 1 ? "zone" : "zones"}` : "";
    const sk = a.skipped ? `, ${a.skipped} skipped` : "";
    this.source = `${a.channels.length} channels added from ${what}${z}${sk}`;
    this.notes = a.notes;
  }

  async exportChirp() {
    this.error = "";
    try {
      // The save dialog (desktop, Chrome) or a download; console#106: "saved" only when it is.
      const out = chirpExport(this.table);
      const r = await saveAs(`${this.fileBase()}-chirp.csv`, new Blob([out.text], { type: "text/csv" }));
      if (r.status === "cancelled") {
        this.source = "CHIRP export not saved: cancelled";
        return;
      }
      // Issue #85: say what didn't go in (channels left out, priority CHIRP can't carry), never only "Exported"
      const n = `${out.channels} ${out.channels === 1 ? "channel" : "channels"}`;
      const left = out.left_out.length ? `; ${out.left_out.length} left out` : "";
      this.source =
        r.status === "saved" ? `Exported ${n} as CHIRP CSV${left}: ${r.name}` : `Saving ${n} as CHIRP CSV${left}: ${r.name} — check your browser's downloads`;
      this.notes = out.notes;
    } catch (e) {
      this.error = `CHIRP export: ${(e as Error).message ?? e}`;
    }
  }

  // ---- range presets (MENU 0 1 4) ----

  /** The table's presets against what the radio holds now: when the radio's changed since the read (a preset added or
   *  deleted there), the ones read keep their place only where the radio still has the same one there. */
  private presetsAgainst(fresh: Preset[], want: Preset[]): Preset[] {
    const base = this.basePresets ?? [];
    return want.map((p) => {
      if (!p.origin) return p;
      const was = base[p.origin - 1];
      const now = fresh[p.origin - 1];
      return was && now && sameJson(presetRecord(was), presetRecord(now)) ? p : { ...p, origin: undefined };
    });
  }

  /** A preset as the radio would hold it (the core's words and MHz), or as typed when the radio would refuse it. */
  private tidy(p: Preset): Preset {
    try {
      return { ...normalizePreset(p), number: p.number, ...(p.origin ? { origin: p.origin } : {}) };
    } catch {
      return p;
    }
  }

  /** Why the radio would refuse this preset, or undefined. */
  presetProblem(p: Preset): string | undefined {
    return checkPreset(p);
  }

  /** One field of a preset, normalised by the core as the radio would hold it; a value that doesn't parse stays as
   *  typed (the row says what is wrong). */
  editPreset<K extends "name" | "low" | "high" | "step" | "mode" | "resume">(number: number, k: K, v: string) {
    const i = this.presets.findIndex((p) => p.number === number);
    if (i < 0) return;
    const was = $state.snapshot(this.presets[i]) as Preset;
    const next = this.tidy({ ...was, [k]: v });
    if (sameJson(was, next)) return;
    this.remember();
    this.presets[i] = next;
  }

  /** SCAN-10: a preset's skipped frequencies (10 Hz), in order; checked as the radio checks them when written. */
  setPresetSkips(number: number, skips: number[]) {
    const i = this.presets.findIndex((p) => p.number === number);
    if (i < 0 || sameJson(this.presets[i].skips ?? [], skips)) return;
    this.remember();
    this.presets[i] = { ...($state.snapshot(this.presets[i]) as Preset), skips: [...skips] };
  }

  /** A new preset at the end (2 m's band, as the radio's own new one): its number, or null when 16 are there. */
  addPreset(max = 16): number | null {
    const n = this.presets.length + 1;
    if (n > max) return null;
    this.remember();
    this.presets = [...this.presets, newPreset(n, `Range ${n}`)];
    return n;
  }

  /** A preset out of the table (its skipped frequencies go with it on Write); the ones after it move up. */
  deletePreset(number: number) {
    this.remember();
    this.presets = this.presets.filter((p) => p.number !== number).map((p, i) => ({ ...p, number: i + 1 }));
  }

  // ---- table edits ----

  setChannel(number: number, c: Channel) {
    const i = this.table.channels.findIndex((x) => x.number === number);
    if (i < 0 || sameJson(this.table.channels[i], c)) return;
    this.remember();
    this.table.channels[i] = c;
  }

  /** One field of a channel, normalised by the core as the radio would hold it; a value that doesn't parse stays as
   *  typed (the row's marker says what is wrong). */
  edit<K extends keyof Channel>(number: number, k: K, v: Channel[K]) {
    const c = this.table.channels.find((x) => x.number === number);
    if (!c) return;
    if (k === "zone" && v !== c.zone) {
      // CHAN-35: not into a full zone.
      const why = this.zoneFull(v as number | null, [number]);
      if (why) {
        this.error = why;
        return;
      }
    }
    const next = { ...($state.snapshot(c) as Channel), [k]: v };
    if (k === "name") delete next.name_ref; // an edited name gets a fresh pool record on write
    let out = next;
    try {
      out = normalizeChannel(next);
    } catch {
      /* kept as typed */
    }
    this.setChannel(number, out);
  }

  /** TX or the shift typed (Console shows RX and TX; the shift follows, or sets TX). Returns why not, the channel
   * left as it was. */
  editTx(number: number, how: "tx" | "shift", text: string): string | null {
    const c = this.table.channels.find((x) => x.number === number);
    if (!c) return null;
    try {
      const snap = $state.snapshot(c) as Channel;
      this.setChannel(number, how === "tx" ? channelWithTx(snap, text) : channelWithShift(snap, text));
      return null;
    } catch (e) {
      return (e as Error).message;
    }
  }

  /** One change to several channels (the bulk bar), each through the core's normalising as a row edit is; one undo. */
  setMany(numbers: Iterable<number>, patch: Partial<Channel>): string {
    let want = new Set(numbers);
    let note = "";
    if (patch.zone !== undefined && patch.zone !== null) {
      // CHAN-35: as many as the zone has room for, in number order; the rest stay where they are.
      const z = patch.zone;
      const there = this.table.channels.filter((c) => c.zone === z).length;
      const entering = this.table.channels.filter((c) => want.has(c.number) && c.zone !== z).map((c) => c.number);
      const room = Math.max(0, P.limits.zoneCap - there);
      if (entering.length > room) {
        const keep = new Set(entering.slice(0, room));
        want = new Set([...want].filter((n) => keep.has(n) || this.table.channels.some((c) => c.number === n && c.zone === z)));
        note = `${this.zoneLabel(z)} is full (${P.limits.zoneCap} channels at most): moved ${room} of ${entering.length}.`;
        this.error = note;
        if (!room) return note;
      }
    }
    this.remember();
    this.table.channels = this.table.channels.map((c) => {
      if (!want.has(c.number)) return c;
      const next = { ...($state.snapshot(c) as Channel), ...patch };
      if (patch.name !== undefined) delete next.name_ref;
      try {
        return normalizeChannel(next);
      } catch {
        return next; // kept as set: the row's marker says what is wrong
      }
    });
    return note;
  }

  /** A zone's name as the refusals say it: "Zone 3 Repeaters". */
  private zoneLabel(z: number) {
    const v = this.table.zones[z];
    return `Zone ${z + 1}${v ? ` ${v.name}` : ""}`;
  }

  /** CHAN-35: why channels `numbers` can't go into zone `zone` (index; null: no zone, never full), or "". */
  zoneFull(zone: number | null, numbers: number[] = []): string {
    if (zone === null) return "";
    const moving = new Set(numbers);
    const there = this.table.channels.filter((c) => c.zone === zone && !moving.has(c.number)).length;
    const entering = this.table.channels.filter((c) => moving.has(c.number)).length;
    return there + entering > P.limits.zoneCap ? `${this.zoneLabel(zone)} is full (${P.limits.zoneCap} channels at most).` : "";
  }

  /** Channels in each zone of the table, by index (the editors mark a full zone). */
  zoneCounts(): number[] {
    const n = this.table.zones.map(() => 0);
    for (const c of this.table.channels) if (c.zone !== null && c.zone < n.length) n[c.zone]++;
    return n;
  }

  addChannel(): number | null {
    const used = new Set(this.table.channels.map((c) => c.number));
    let n = 1;
    while (used.has(n)) n++;
    if (n > P.limits.channels) return null;
    this.remember();
    this.table.channels = [...this.table.channels, newChannel(n, "146.52")].sort((a, b) => a.number - b.number);
    return n;
  }

  /** Channels out of the table (undoable): how many went. */
  deleteChannels(numbers: Iterable<number>): number {
    const gone = new Set(numbers);
    const before = this.table.channels.length;
    this.remember();
    this.table.channels = this.table.channels.filter((c) => !gone.has(c.number));
    if (this.home != null && gone.has(this.home)) this.home = null; // CHAN-18: deleting the channel clears it
    return before - this.table.channels.length;
  }

  /** A channel to another number. A free one is a renumber; a used one is taken, and the channels from there towards
   *  the old place move one along as far as the first free number (reorder.ts `moveMap`). One undo. The renumbered
   *  channels' numbers (old -> new), empty when it was refused, with the refusal's words. */
  move(from: number, to: number): { moved: Map<number, number>; why: string } {
    if (!(Number.isInteger(to) && to >= 1 && to <= P.limits.channels)) return { moved: new Map(), why: `Channels are 1 to ${P.limits.channels}.` };
    if (!this.table.channels.some((c) => c.number === from)) return { moved: new Map(), why: "" };
    const moved = moveMap(
      this.table.channels.map((c) => c.number),
      from,
      to,
    );
    this.renumberAll(moved);
    return { moved, why: "" };
  }

  /** In zone `zone` (its index), the channel at place `from` (in number order) moved to place `to`: the zone's own
   *  numbers shared out again in the new order, so no channel outside it changes (the ▲ ▼ and drag of the Zones tab).
   *  One undo; the renumbered channels. */
  moveInZone(zone: number, from: number, to: number): Map<number, number> {
    const nums = this.table.channels.filter((c) => c.zone === zone).map((c) => c.number);
    const moved = orderMap(nums, from, to);
    this.renumberAll(moved);
    return moved;
  }

  /** Two channels trade numbers, one undo. */
  swap(a: number, b: number) {
    if (a === b || !this.table.channels.some((c) => c.number === a) || !this.table.channels.some((c) => c.number === b)) return;
    this.renumberAll(
      new Map([
        [a, b],
        [b, a],
      ]),
    );
  }

  /** Channels renumbered by `map` (old -> new; a renumbering, so no two end on one number), one undo. What names a
   *  channel by number goes with it: the zones' priority channels and the home channel (CHAN-18; the core's
   *  `arrange::apply`). */
  private renumberAll(map: Map<number, number>) {
    if (!map.size) return;
    this.take(arrangeApply(this.snap(), this.home ?? null, map));
  }

  /** The table as plain JSON for the core. */
  private snap(): ChannelSet {
    return $state.snapshot(this.table) as ChannelSet;
  }

  /** An arrangement into the table, one undo (nothing when nothing moved and nothing was added). The home channel
   *  follows only when it is known (undefined stays undefined: not read). */
  private take(a: Arranged) {
    if (!a.moved.length && a.added === null) return;
    this.remember();
    this.table = a.set;
    if (this.home !== undefined) this.home = a.home;
  }

  /** The renumber's preview (console#104): every channel top to bottom from 1, gaps closed; nothing changed yet. */
  renumberPreview(): Arranged {
    return arrangeRenumber(this.snap(), this.home ?? null, 1);
  }

  /** Every channel renumbered top to bottom from 1, closing the gaps (one undo): the renumbered channels (old -> new). */
  renumber(): Map<number, number> {
    const a = this.renumberPreview();
    this.take(a);
    return new Map(a.moved.map((m) => [m.from, m.to]));
  }

  /** A new channel at number `at` (console#55, #104): the channels from there move one along as far as the first free
   *  number. It joins zone `zone` (the row's) when that has room, else no zone. One undo; its number and the
   *  renumbered channels, or the refusal's words. */
  insertAt(at: number, zone: number | null = null): { added: number | null; moved: Map<number, number>; why: string } {
    const z = zone !== null && (this.zoneCounts()[zone] ?? P.limits.zoneCap) < P.limits.zoneCap ? zone : null; // CHAN-35
    try {
      const a = arrangeInsert(this.snap(), this.home ?? null, at, { ...newChannel(at, "146.52"), zone: z });
      this.take(a);
      return { added: a.added, moved: new Map(a.moved.map((m) => [m.from, m.to])), why: "" };
    } catch (e) {
      return { added: null, moved: new Map(), why: (e as Error).message };
    }
  }

  /** What `moveBlock` would do, nothing changed: the channels that would change number, or why not. */
  moveBlockPreview(picked: number[], start: number): { moved: { from: number; to: number }[]; why: string } {
    if (!(Number.isInteger(start) && start >= 1 && start <= P.limits.channels)) return { moved: [], why: `Channels are 1 to ${P.limits.channels}.` };
    try {
      return { moved: arrangeMoveBlock(this.snap(), this.home ?? null, picked, start).moved, why: "" };
    } catch (e) {
      return { moved: [], why: (e as Error).message };
    }
  }

  /** Channels `picked` moved together to continuous numbers from `start`, in their order (console#104): the ones in
   *  the way move one along as far as the first free number. One undo; the renumbered channels, or the refusal. */
  moveBlock(picked: Iterable<number>, start: number): { moved: Map<number, number>; why: string } {
    if (!(Number.isInteger(start) && start >= 1 && start <= P.limits.channels)) return { moved: new Map(), why: `Channels are 1 to ${P.limits.channels}.` };
    try {
      const a = arrangeMoveBlock(this.snap(), this.home ?? null, [...picked], start);
      this.take(a);
      return { moved: new Map(a.moved.map((m) => [m.from, m.to])), why: "" };
    } catch (e) {
      return { moved: new Map(), why: (e as Error).message };
    }
  }

  /** Zone `from` (its number) to place `to`: the zones it passes move one along, and every channel keeps its zone
   *  (its zone index follows). One undo. */
  moveZone(from: number, to: number) {
    const n = this.table.zones.length;
    const map = zoneMap(n, from - 1, to - 1);
    if (!map.size) return;
    this.remember();
    const zones = [...this.table.zones];
    const [z] = zones.splice(from - 1, 1);
    zones.splice(to - 1, 0, z);
    this.table.zones = zones.map((z, i) => ({ ...z, number: i + 1 }));
    for (const c of this.table.channels) if (c.zone !== null && map.has(c.zone)) c.zone = map.get(c.zone)!;
  }

  /** Channels into a zone (its index; null for no zone): a channel is in one zone at most, so this moves it. A zone
   *  holds 256 (CHAN-35): as many as fit go, in number order; the refusal's words, or "" when all went. */
  moveToZone(numbers: Iterable<number>, zone: number | null): string {
    return this.setMany(numbers, { zone });
  }

  /** A new zone at the end (zones are numbered in order), named `name` (checked as the radio would): "" when added,
   *  else why not. */
  addZone(name?: string, max = P.limits.zones): string {
    const n = this.table.zones.length + 1;
    if (n > max) return `At most ${max} zones.`;
    let z = newZone(n, name ?? `Zone ${n}`);
    try {
      z = normalizeZone(z);
    } catch (e) {
      return (e as Error).message;
    }
    this.remember();
    this.table.zones = [...this.table.zones, z];
    return "";
  }

  setZone(number: number, z: Zone) {
    if (sameJson(this.table.zones[number - 1], z)) return;
    this.remember();
    this.table.zones[number - 1] = z;
  }

  /** CHAN-12: a zone goes, its channels to no zone; the zones after it move up one (and their channels with them). */
  deleteZone(number: number) {
    const idx = number - 1;
    this.remember();
    this.table.zones = this.table.zones.filter((_, i) => i !== idx).map((z, i) => ({ ...z, number: i + 1 }));
    for (const c of this.table.channels) {
      if (c.zone === idx) c.zone = null;
      else if (c.zone !== null && c.zone > idx) c.zone -= 1;
    }
  }

  /** Every unwritten change dropped: back to what was read (an empty table when nothing was). Undoable. */
  revert() {
    this.remember();
    this.table = this.base ? clone(this.base) : { zones: [], channels: [] };
    this.home = this.baseHome;
    this.presets = clone(this.basePresets ?? []);
    this.restored = 0;
    this.source = this.base ? "Changes discarded: the table as read" : "";
  }

  // ---- unwritten edits kept across visits (IndexedDB: the table can be 4000 channels) ----

  /** The last visit's unwritten edits back into the table, when there were any and nothing is here yet. */
  async restore() {
    try {
      const saved = await kept.get();
      if (saved && !this.base && !this.table.channels.length && !this.table.zones.length) {
        this.base = saved.base;
        this.table = saved.table;
        this.baseHome = saved.baseHome;
        this.home = saved.home;
        this.basePresets = saved.basePresets ?? null;
        this.presets = saved.presets ?? [];
        this.source = `Restored from your last visit (${new Date(saved.at).toLocaleString()})`;
        this.restored = this.pending;
        if (!this.restored) void kept.clear().catch(() => {});
      }
    } catch {
      /* nothing kept, or storage blocked: nothing to restore */
    } finally {
      this.ready = true;
    }
  }

  /** Keeps the table while it has unwritten changes, and forgets it once it hasn't (written, read or discarded). */
  keep() {
    let timer: ReturnType<typeof setTimeout> | undefined;
    $effect.root(() => {
      $effect(() => {
        const n = this.pending;
        if (!this.ready) return;
        const snap = n
          ? {
              base: $state.snapshot(this.base),
              table: $state.snapshot(this.table),
              baseHome: this.baseHome,
              home: this.home,
              basePresets: $state.snapshot(this.basePresets),
              presets: $state.snapshot(this.presets),
              at: Date.now(),
            }
          : null;
        clearTimeout(timer);
        timer = setTimeout(() => void (snap ? kept.put(snap as Kept) : kept.clear()).catch(() => {}), 250);
      });
    });
    // A page closed with changes not written asks first.
    window.addEventListener("beforeunload", (e) => {
      if (this.pending) {
        e.preventDefault();
        e.returnValue = "";
      }
    });
  }
}

type Kept = { base: ChannelSet | null; table: ChannelSet; baseHome?: Home; home?: Home; basePresets?: Preset[] | null; presets?: Preset[]; at: number };

/** One record in IndexedDB: the working table and what it was read as. */
const kept = (() => {
  const open = () =>
    new Promise<IDBDatabase>((ok, fail) => {
      const r = indexedDB.open("ferrite-console-channels", 1);
      r.onupgradeneeded = () => r.result.createObjectStore("kv");
      r.onsuccess = () => ok(r.result);
      r.onerror = () => fail(r.error);
    });
  const run = async <T>(mode: IDBTransactionMode, f: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> => {
    const db = await open();
    try {
      return await new Promise<T>((ok, fail) => {
        const q = f(db.transaction("kv", mode).objectStore("kv"));
        q.onsuccess = () => ok(q.result);
        q.onerror = () => fail(q.error);
      });
    } finally {
      db.close();
    }
  };
  return {
    get: () => run<Kept | undefined>("readonly", (s) => s.get("working")),
    put: (v: Kept) => run("readwrite", (s) => s.put(v, "working")),
    clear: () => run("readwrite", (s) => s.delete("working")),
  };
})();

export const channels = new Channels();
if (typeof indexedDB !== "undefined" && typeof window !== "undefined") {
  channels.keep();
  void channels.restore();
}
