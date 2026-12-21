// APRS tile map (APRS map v2 §10, TMAP_FORMAT.md): tile layer files packed into one TMAP image in the core, written
// to the radio over MAP_WRITE (the USB cable only), checked by the radio and again by a read-back CRC.
import { MapImage, P, mapCheck, type MapManifest } from "./core";
import { ensureNameFonts } from "./channels.svelte";
import { debugLog } from "./debuglog";
import { RadioError, type Link } from "./link";
import { allComplete, decodeMapInfo, groupMapFiles, isTileZip, missingText, parseMapFileName, type MapInfo, type MapTile } from "./mapfiles";
import { radio } from "./radio.svelte";
import { sleep } from "./transport/types";

/** The layout MAP sits in; the firmware refuses map writes while the chip's data is in another. */
export const MAP_LAYOUT = 4;
/** A MAP_WRITE answer waits until the store queues the job (the flash work is polled after). */
const MAP_WRITE_TIMEOUT_MS = 5_000;
/** Busy means the store's queue is full or a job is still running: ask again like `data` does. */
const BUSY_RETRY_MS = 20_000;
const BUSY_GAP_MS = 20;
/** FINISH makes the radio read the whole image back and hash it before it programs the header. */
const VERIFY_POLL_MS = 200;
const VERIFY_TIMEOUT_MS = 30_000;

class MapAborted extends Error {
  constructor() {
    super("the map write was aborted");
  }
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

const infoErrorText = (code: number) =>
  code === P.map.ERR_CRC
    ? "the radio's CRC check of the image failed"
    : code === P.map.ERR_FLASH
      ? "the radio couldn't write its flash"
      : code === P.map.ERR_ABORTED
        ? "the radio aborted the write"
        : `the radio reported error ${code}`;

class Maps {
  /** The grouped tile files, ready to pack. */
  tiles = $state.raw<MapTile[]>([]);
  manifest = $state.raw<MapManifest | null>(null);
  busy = $state("");
  /** `PROGRAM` pieces sent of the image's `total` (the progress bar). */
  done = $state(0);
  total = $state(0);
  error = $state("");
  notice = $state("");
  /** What the radio's MAP_INFO says it holds; null when not read or the firmware is too old to answer. */
  held = $state.raw<MapInfo | null>(null);
  /** MAP_INFO answered `unknown type` (status 2): firmware before the map-write link family. */
  tooOld = $state(false);
  /** Non-layer files in the last selection or drop, named in the notice. */
  ignored = $state<string[]>([]);
  /** The last write failed (or was aborted); the packed image stays so Write can be tried again. */
  failed = $state(false);
  /** The last write's read-back CRC matched the packer's. */
  verified = $state(false);
  /** A `.tmap` file checked by the core's validator, for looking at an image already saved somewhere. */
  checked = $state.raw<{ name: string; manifest: MapManifest } | null>(null);
  /** A write is running now (the Abort button acts on it). */
  writing = $state(false);

  /** The packed image (reactive, so the page's Write gate sees it change). */
  private image = $state.raw<MapImage | null>(null);
  private aborting = false;
  /** The last generation packed or read from the radio, so the next pack uses previous + 1. */
  private lastGeneration = 0;

  /** What to tell the page when Write is unavailable, or "" when it can run. */
  writeBlock(): string {
    const link = radio.connectedLink;
    if (!link) return "Connect the radio first.";
    if (radio.kind !== "cable") return "The map is written over the USB cable only: connect the radio by its cable.";
    if ((link.caps & P.caps.MAP) === 0) return "This radio's firmware doesn't take map writes yet: update it first.";
    const l = radio.hello?.layouts;
    if (!l || l.firmware !== MAP_LAYOUT || l.chip !== MAP_LAYOUT) {
      return `Writing the map needs layout ${MAP_LAYOUT}: finish the update first (this radio stores layout ${l?.firmware ?? "?"}, its data is in layout ${l?.chip ?? "?"}).`;
    }
    // Read all three before deciding: a short-circuit leaves the unread ones out of the page's derived, which
    // then never learns that a tile set was packed or that the radio answered.
    const hasImage = this.image !== null;
    const hasManifest = this.manifest !== null;
    const held = this.held;
    if (!hasImage || !hasManifest) return "Pack the tile files first.";
    if (held && held.version !== P.map.version) {
      return `This radio's firmware reads map format version ${held.version}; Console packs version ${P.map.version}. Update the radio's firmware first.`;
    }
    return "";
  }

  /** Drops what the radio held after a disconnect (the picked tiles and packed image stay). */
  forget() {
    if (this.writing) return;
    this.held = null;
    this.tooOld = false;
  }

  /** Reads dropped or selected files, groups them into tiles and keeps their bytes. */
  async add(files: File[]): Promise<void> {
    if (this.writing) return;
    this.error = this.notice = "";
    this.failed = this.verified = false;
    this.manifest = null;
    this.image = null;
    this.done = this.total = 0;
    const wanted = files.filter((f) => parseMapFileName(f.name) || isTileZip(f.name));
    const ignored = files.filter((f) => !parseMapFileName(f.name) && !isTileZip(f.name)).map((f) => f.name);
    if (!wanted.length) {
      this.tiles = [];
      this.ignored = ignored;
      if (files.length) {
        this.error = "No tile files in that selection: choose a Tianditu tile .zip or <tile>_roads_best.bin, _water_res_hyda.bin, _water_res_resa.bin, _rail.bin and _poi.bin.";
      }
      return;
    }
    try {
      const inputs = await Promise.all(wanted.map(async (f) => ({ name: f.name, bytes: new Uint8Array(await f.arrayBuffer()) })));
      const g = groupMapFiles(inputs);
      this.tiles = g.tiles;
      this.ignored = [...ignored, ...g.ignored].sort();
      if (g.duplicates.length) {
        this.error = `Two files for the same tile layer: ${g.duplicates.join(", ")}.`;
      } else if (this.ignored.length) {
        const n = this.ignored.length;
        this.notice = `Ignored ${n} file${n === 1 ? "" : "s"} that ${n === 1 ? "isn't a tile layer" : "aren't tile layers"}: ${this.ignored.join(", ")}.`;
      }
    } catch (e) {
      this.tiles = [];
      this.ignored = ignored;
      this.error = `The tile files didn't read: ${errText(e)}`;
    }
  }

  /** Packs the tiles with the core's TMAP packer and keeps the manifest. */
  async pack(): Promise<void> {
    if (this.writing) return;
    this.error = this.notice = "";
    this.failed = this.verified = false;
    this.done = this.total = 0;
    if (!this.tiles.length) {
      this.error = "Choose tile layer files first.";
      return;
    }
    if (!allComplete(this.tiles)) {
      const missing = this.tiles.filter((t) => t.missing.length).map((t) => `${t.id} (${missingText(t)})`);
      this.error = `Some tiles are missing layers: ${missing.join("; ")}.`;
      return;
    }
    radio.busy = this.busy = "Packing map";
    try {
      await ensureNameFonts();
      const img = new MapImage();
      for (const t of this.tiles) {
        if (t.zip !== undefined) {
          t.id = img.addZip(t.zip).id;
        } else {
          img.add_tile(t.id, t.layers!.roads!, t.layers!.hyda!, t.layers!.resa!, t.layers!.rail!, t.layers!.poi!);
        }
      }
      this.tiles = [...this.tiles];
      const prev = Math.max(this.held?.generation ?? 0, this.lastGeneration);
      const generation = ((prev + 1) >>> 0) || 1;
      img.pack(generation);
      this.lastGeneration = generation;
      this.image = img;
      this.manifest = JSON.parse(img.manifest()) as MapManifest;
      this.notice = `Packed ${this.tiles.length} tile${this.tiles.length === 1 ? "" : "s"}: ${this.manifest.total_len.toLocaleString()} bytes, generation ${this.manifest.generation}.`;
    } catch (e) {
      this.image = null;
      this.manifest = null;
      this.error = `The map didn't pack: ${errText(e)}`;
    } finally {
      radio.busy = this.busy = "";
    }
  }

  /** Validates a dropped or chosen `.tmap` image and keeps its manifest with its file name. */
  async check(file: File): Promise<void> {
    if (this.writing) return;
    this.error = this.notice = "";
    try {
      const m = mapCheck(new Uint8Array(await file.arrayBuffer()));
      this.checked = { name: file.name, manifest: m };
      this.notice = `Checked ${file.name}: ${m.tiles.length} tile${m.tiles.length === 1 ? "" : "s"}, ${m.total_len.toLocaleString()} bytes, generation ${m.generation}.`;
    } catch (e) {
      this.checked = null;
      this.error = `${file.name} isn't a valid TMAP image: ${errText(e)}`;
    }
  }

  private async readInfo(link: Link): Promise<MapInfo> {
    const rest = await link.ok(P.msg.MAP_INFO);
    const info = decodeMapInfo(rest);
    if (!info) throw new Error(`the radio's MAP_INFO answer is ${rest.length} bytes, not 13`);
    return info;
  }

  /** What MAP_INFO reports, in words for an error line. */
  private heldText(info: MapInfo): string {
    const err = info.error !== P.map.ERR_NONE ? ` (${infoErrorText(info.error)})` : "";
    if (info.state === P.map.STATE_VALID) {
      return `a valid image (generation ${info.generation}, ${info.tiles} tile${info.tiles === 1 ? "" : "s"}, ${info.total_len.toLocaleString()} bytes)${err}`;
    }
    if (info.state === P.map.STATE_WRITING) return `a write in progress${err}`;
    return `no valid map image${err}`;
  }

  /** MAP_INFO: what the radio holds now, or that its firmware is too old to answer. */
  async refresh(): Promise<void> {
    const link = radio.connectedLink;
    if (!link) {
      this.held = null;
      this.tooOld = false;
      return;
    }
    if (this.writing) return;
    try {
      const info = await this.readInfo(link);
      this.held = info;
      this.tooOld = false;
      if (info.generation > this.lastGeneration) this.lastGeneration = info.generation;
      this.error = "";
    } catch (e) {
      if (e instanceof RadioError && e.status === 2) {
        this.held = null;
        this.tooOld = true;
        this.error = "";
      } else {
        this.held = null;
        this.error = `The radio's map state didn't read: ${errText(e)}`;
      }
    }
  }

  /** One MAP_WRITE request, asking again while the radio is Busy (its store queue full) like raw data writes do. */
  private async mapRequest(link: Link, payload: Uint8Array): Promise<void> {
    const until = performance.now() + BUSY_RETRY_MS;
    for (;;) {
      if (this.aborting) throw new MapAborted();
      const { status, rest } = await link.ask(P.msg.MAP_WRITE, payload, MAP_WRITE_TIMEOUT_MS);
      if (status === 0) return;
      if (status === 7 && performance.now() < until) {
        await sleep(BUSY_GAP_MS);
        continue;
      }
      throw new RadioError(P.msg.MAP_WRITE, status, rest);
    }
  }

  private async sendAbort(link: Link): Promise<void> {
    const until = performance.now() + P.timing.busy_retry_ms;
    const payload = new Uint8Array([P.map.ABORT]);
    for (;;) {
      const { status, rest } = await link.ask(P.msg.MAP_WRITE, payload, MAP_WRITE_TIMEOUT_MS);
      if (status === 0) return;
      if (status === 7 && performance.now() < until) {
        await sleep(P.timing.busy_sleep_ms);
        continue;
      }
      throw new RadioError(P.msg.MAP_WRITE, status, rest);
    }
  }

  /** After FINISH: wait through the radio's read-back CRC check until the new image is valid. */
  private async waitWritten(link: Link, manifest: MapManifest): Promise<MapInfo> {
    const end = performance.now() + VERIFY_TIMEOUT_MS;
    const matches = (i: MapInfo) =>
      i.version === P.map.version &&
      i.generation === manifest.generation &&
      i.total_len === manifest.total_len &&
      i.tiles === manifest.tiles.length;
    for (;;) {
      if (this.aborting) throw new MapAborted();
      const info = await this.readInfo(link);
      if (info.state === P.map.STATE_WRITING || (info.state === P.map.STATE_VALID && !matches(info))) {
        if (performance.now() > end) {
          throw new Error(
            info.state === P.map.STATE_WRITING
              ? `the radio is still checking the image after ${VERIFY_TIMEOUT_MS / 1000} s`
              : "the radio still holds a different image",
          );
        }
        await sleep(VERIFY_POLL_MS);
        continue;
      }
      if (info.state !== P.map.STATE_VALID) {
        throw new Error(info.error !== P.map.ERR_NONE ? infoErrorText(info.error) : "the radio reports no valid map image");
      }
      if (info.error !== P.map.ERR_NONE) throw new Error(infoErrorText(info.error));
      return info;
    }
  }

  /** Writes the packed image: BEGIN, every PROGRAM piece, FINISH, poll MAP_INFO, then compare the read-back CRC. */
  async write(): Promise<void> {
    if (this.writing) return;
    const link = radio.connectedLink;
    this.error = this.notice = "";
    this.failed = this.verified = false;
    if (!link) return void (this.error = "Connect the radio first.");
    if (radio.kind !== "cable") return void (this.error = "The map is written over the USB cable only: connect the radio by its cable.");
    if ((link.caps & P.caps.MAP) === 0) return void (this.error = "This radio's firmware doesn't take map writes yet: update it first.");
    const l = radio.hello?.layouts;
    if (!l || l.firmware !== MAP_LAYOUT || l.chip !== MAP_LAYOUT) {
      this.error = `Writing the map needs layout ${MAP_LAYOUT}: finish the update first (this radio stores layout ${l?.firmware ?? "?"}, its data is in layout ${l?.chip ?? "?"}).`;
      return;
    }
    const img = this.image;
    const manifest = this.manifest;
    if (!img || !manifest) return void (this.error = "Pack the tile files first.");

    const totalChunks = img.chunks();
    this.done = 0;
    this.total = totalChunks;
    // Before the first await: a double click must not send a second BEGIN.
    this.writing = true;
    this.aborting = false;
    radio.busy = this.busy = "Writing map";
    let finishAccepted = false;
    try {
      let info: MapInfo;
      try {
        info = await this.readInfo(link);
        this.held = info;
        this.tooOld = false;
      } catch (e) {
        if (e instanceof RadioError && e.status === 2) {
          this.tooOld = true;
          this.error = "This radio's firmware doesn't know the map link yet: update it first.";
        } else {
          this.error = `The radio's map state didn't read: ${errText(e)}`;
        }
        return;
      }
      if (info.version !== P.map.version) {
        this.error = `This radio reads map format version ${info.version}; Console packs version ${P.map.version}. Update the radio or Console so they match.`;
        return;
      }
      if (info.state === P.map.STATE_VALID && info.generation === manifest.generation) {
        this.error = `The radio already holds generation ${manifest.generation} of this map: pack again so the new image has a new generation before writing.`;
        return;
      }
      try {
        await this.mapRequest(link, img.begin());
        for (let i = 0; i < totalChunks; i++) {
          await this.mapRequest(link, img.program(i));
          this.done = i + 1;
        }
        await this.mapRequest(link, img.finish());
        finishAccepted = true;
        this.busy = radio.busy = "Checking map";
        const checked = await this.waitWritten(link, manifest);
        if (this.aborting) throw new MapAborted();
        // The radio checked what it programmed before the header; this reads the whole region back by CRC.
        const want = img.crc();
        const got = await link.dataCrc(P.map.start, img.total_len());
        if (this.aborting) throw new MapAborted();
        if (got !== want) {
          throw new Error(
            `the image read back differently (CRC 0x${got.toString(16).padStart(8, "0")}, expected 0x${want.toString(16).padStart(8, "0")})`,
          );
        }
        this.held = checked;
        this.verified = true;
        this.done = totalChunks;
        this.notice = `Wrote ${manifest.tiles.length} tile${manifest.tiles.length === 1 ? "" : "s"} (${manifest.total_len.toLocaleString()} bytes, generation ${manifest.generation}). The radio's check and the read-back CRC agree.`;
        debugLog(`map: wrote ${manifest.tiles.length} tiles, ${manifest.total_len} bytes, crc ${want.toString(16)}`);
      } catch (e) {
        const wasAborted = e instanceof MapAborted;
        let failure = e;
        // Once the radio accepted FINISH it may already hold the new image: ABORT would only destroy it.
        if (!finishAccepted) {
          try {
            await this.sendAbort(link);
          } catch (abortErr) {
            failure = new Error(`${errText(e)} (and aborting it failed: ${errText(abortErr)})`);
          }
        }
        let after: MapInfo | null = null;
        try {
          after = await this.readInfo(link);
          this.held = after;
        } catch {
          // keep the held state we had
        }
        if (finishAccepted) {
          const report = after ? this.heldText(after) : "the radio's MAP_INFO didn't answer";
          if (wasAborted) {
            this.notice = `Stopped after the radio accepted FINISH. The radio reports ${report}.`;
          } else {
            this.failed = true;
            this.error = `The map didn't verify: ${errText(failure)}. The radio reports ${report}.`;
            debugLog(`map: write failed after FINISH: ${errText(failure)}`);
          }
        } else if (wasAborted) {
          this.notice = "The map write was aborted.";
        } else {
          this.failed = true;
          this.error = `The map didn't write: ${errText(failure)}. Write it again.`;
          debugLog(`map: write failed: ${errText(failure)}`);
        }
      }
    } finally {
      this.writing = false;
      this.aborting = false;
      radio.busy = this.busy = "";
    }
  }

  /** Stops a running write (the loop sends ABORT on its next step), or sends ABORT when one isn't running. */
  async abort(): Promise<void> {
    const link = radio.connectedLink;
    if (!link) return void (this.error = "Connect the radio first.");
    if ((link.caps & P.caps.MAP) === 0) return void (this.error = "This radio's firmware doesn't take map writes yet: update it first.");
    this.aborting = true;
    if (this.writing) return;
    this.error = this.notice = "";
    try {
      await this.sendAbort(link);
      this.failed = false;
      this.notice = "The map write was aborted.";
      await this.refresh();
    } catch (e) {
      this.error = `The map write didn't stop: ${errText(e)}`;
    } finally {
      this.aborting = false;
    }
  }
}

export const maps = new Maps();
