// SSTV pictures on the radio (ferrite manual chapter 27a, SSTV-4): three slots at the end of layout 3's SSTV
// region, each a 64-byte header and 320 x 256 one-byte rows. Slot 0 holds the picture to send (Console writes it
// as 8-bit palette indexes, with the 256-entry RGB565 palette after its header); slots 1 and 2 hold the two newest
// received pictures as RGB332 (3 red, 3 green, 2 blue bits). Pure: the slots' addresses, the header both ways,
// the pixels both ways, the cover crop, and the raw writes (`DATA_WRITE` ERASE and PROGRAM, LINK-60) that put a
// picture in a slot.

export const BASE = 0x1c2000;
export const SLOT_SIZE = 0x15000;
export const SLOTS = 3;
/** Slot 0: the picture to send; 1 and 2: received. */
export const SEND_SLOTS = [0];
export const RECEIVED_SLOTS = [1, 2];
export const SECTOR = 4096;
export const SECTORS = SLOT_SIZE / SECTOR; // 21
export const PIXELS_AT = 0x1000;
export const W = 320;
export const H = 256;
/** One row: one byte a pixel, an RGB332 value or a palette index. */
export const ROW = W;
export const HEADER_LEN = 64;
export const PALETTE_AT = HEADER_LEN;
export const PALETTE_LEN = 256 * 2;
/** `lines` while a picture is still being received. */
export const RECEIVING = 0xffff;
export const KIND_RECEIVED = 1;
export const KIND_SEND = 2;
/** The header format: layout 3's RGB565 pictures were format 1. */
export const FORMAT = 2;
export const PIXEL_RGB332 = 1;
export const PIXEL_INDEXED = 2;
/** The layout whose picture slots this file reads and writes. */
export const PICTURES_LAYOUT = 4;
const PAGE = 256;
/** The most bytes one PROGRAM carries (ferrite-core `link::data::PROGRAM_MAX`). */
const PROGRAM_MAX = 64;

/** The first Ferrite with the picture slots: before it any `DATA_WRITE` starts an update (LINK-61), so Console
 *  writes pictures only to this or newer (reading is safe on any). 0.9.6 is the first release that carries SSTV. */
export const PICTURES_FROM = "0.9.6";

export const slotAddr = (k: number) => BASE + k * SLOT_SIZE;
export const pixelsAddr = (k: number) => slotAddr(k) + PIXELS_AT;
export const paletteAddr = (k: number) => slotAddr(k) + PALETTE_AT;

/** SSTV-2: the modes by their VIS code. */
export const MODES: Record<number, string> = { 8: "Robot 36", 44: "Martin M1", 60: "Scottie S1", 99: "PD90", 95: "PD120" };
export const modeName = (vis: number) => (vis === 0 ? "" : (MODES[vis] ?? `VIS ${vis}`));

export type Header = {
  kind: number;
  vis: number;
  flags: number;
  width: number;
  lines: number;
  /** UTC seconds, 0 unknown. */
  time: number;
  freq: number;
  name: string;
  seq: number;
  /** `PIXEL_RGB332` for a received picture, `PIXEL_INDEXED` for a picture to send. */
  pixels: number;
};

/** Bit 0 of flags clear: the picture is complete. */
export const complete = (h: Header) => (h.flags & 1) === 0;

/** SSTV-4.3: the header from a slot's first bytes; null for an empty slot (no magic) or another format. */
export function decodeHeader(b: Uint8Array): Header | null {
  if (b.length < 41 || b[0] !== 0x53 || b[1] !== 0x53 || b[2] !== 0x54 || b[3] !== 0x56 || b[4] !== FORMAT) return null;
  const pixels = b[40];
  if ((pixels !== PIXEL_RGB332 && pixels !== PIXEL_INDEXED) || (b[5] === KIND_SEND) !== (pixels === PIXEL_INDEXED) || (b[5] !== KIND_SEND && b[5] !== KIND_RECEIVED)) return null;
  const d = new DataView(b.buffer, b.byteOffset, b.byteLength);
  let name = "";
  for (let i = 20; i < 36 && b[i]; i++) name += String.fromCharCode(b[i]);
  return {
    kind: b[5],
    vis: b[6],
    flags: b[7],
    width: d.getUint16(8, true),
    lines: d.getUint16(10, true),
    time: d.getUint32(12, true),
    freq: d.getUint32(16, true),
    name,
    seq: d.getUint32(36, true),
    pixels,
  };
}

/** SSTV-4.3: 64 bytes, the rest 0xFF. */
export function encodeHeader(h: Header): Uint8Array {
  const b = new Uint8Array(HEADER_LEN).fill(0xff);
  const d = new DataView(b.buffer);
  b.set([0x53, 0x53, 0x54, 0x56, FORMAT, h.kind, h.vis, h.flags]);
  d.setUint16(8, h.width, true);
  d.setUint16(10, h.lines, true);
  d.setUint32(12, h.time, true);
  d.setUint32(16, h.freq, true);
  b.fill(0, 20, 36);
  const n = asciiName(h.name);
  for (let i = 0; i < n.length; i++) b[20 + i] = n.charCodeAt(i);
  d.setUint32(36, h.seq, true);
  b[40] = h.pixels;
  return b;
}

/** A name the header holds: printable ASCII, at most 16. */
export const asciiName = (s: string) => s.replace(/[^\x20-\x7e]/g, "").slice(0, 16);

/** A file's base name, for a picture to send: no folder, no extension, printable ASCII, at most 16. */
export const nameOf = (file: string) => asciiName((file.split(/[\\/]/).pop() ?? "").replace(/\.[^.]*$/, ""));

const rgb565 = (r: number, g: number, b: number) => ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
const r5 = (v: number) => v >> 11;
const g6 = (v: number) => (v >> 5) & 63;
const b5 = (v: number) => v & 31;
const r8 = (v: number) => (r5(v) << 3) | (r5(v) >> 2);
const g8 = (v: number) => (g6(v) << 2) | (g6(v) >> 4);
const b8 = (v: number) => (b5(v) << 3) | (b5(v) >> 2);

/** RGBA (a canvas's ImageData) to RGB565 little-endian, 2 bytes a pixel. */
export function toRgb565(rgba: Uint8ClampedArray | Uint8Array): Uint8Array {
  const n = rgba.length >> 2;
  const out = new Uint8Array(n * 2);
  for (let i = 0; i < n; i++) {
    const v = rgb565(rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]);
    out[i * 2] = v & 0xff;
    out[i * 2 + 1] = v >> 8;
  }
  return out;
}

/** RGB565 little-endian to RGBA (opaque), each channel's top bits repeated into its low ones. */
export function fromRgb565(px: Uint8Array): Uint8ClampedArray<ArrayBuffer> {
  const n = px.length >> 1;
  const out = new Uint8ClampedArray(n * 4);
  for (let i = 0; i < n; i++) {
    const v = px[i * 2] | (px[i * 2 + 1] << 8);
    out[i * 4] = r8(v);
    out[i * 4 + 1] = g8(v);
    out[i * 4 + 2] = b8(v);
    out[i * 4 + 3] = 255;
  }
  return out;
}

/** RGBA to the one-byte RGB332 a received picture stores. */
export function toRgb332(rgba: Uint8ClampedArray | Uint8Array): Uint8Array {
  const n = rgba.length >> 2;
  const out = new Uint8Array(n);
  for (let i = 0; i < n; i++) out[i] = ((rgba[i * 4] >> 5) << 5) | ((rgba[i * 4 + 1] >> 5) << 2) | (rgba[i * 4 + 2] >> 6);
  return out;
}

/** RGB332 to RGBA (opaque), through the same RGB565 the radio draws. */
export function fromRgb332(px: Uint8Array): Uint8ClampedArray<ArrayBuffer> {
  const out = new Uint8ClampedArray(px.length * 4);
  for (let i = 0; i < px.length; i++) {
    const v = px[i];
    const r = ((v >> 5) & 7) * 31 / 7;
    const g = ((v >> 2) & 7) * 63 / 7;
    const b = (v & 3) * 31 / 3;
    const c = (Math.floor(r) << 11) | (Math.floor(g) << 5) | Math.floor(b);
    out[i * 4] = r8(c);
    out[i * 4 + 1] = g8(c);
    out[i * 4 + 2] = b8(c);
    out[i * 4 + 3] = 255;
  }
  return out;
}

/** Palette indexes to RGBA (opaque); `palette` is the 512 little-endian RGB565 bytes after a send header. */
export function fromIndexed(px: Uint8Array, palette: Uint8Array): Uint8ClampedArray<ArrayBuffer> {
  const out = new Uint8ClampedArray(px.length * 4);
  for (let i = 0; i < px.length; i++) {
    const at = px[i] * 2;
    const v = at + 1 < palette.length ? palette[at] | (palette[at + 1] << 8) : 0;
    out[i * 4] = r8(v);
    out[i * 4 + 1] = g8(v);
    out[i * 4 + 2] = b8(v);
    out[i * 4 + 3] = 255;
  }
  return out;
}

/** A picture quantised for the send slot: one index a pixel and the palette the indexes name. */
export type Quantized = { pixels: Uint8Array; palette: Uint8Array };

/** Median-cut 256-colour quantisation of RGBA pixels, as the radio's send slot stores them. */
export function quantize(rgba: Uint8ClampedArray | Uint8Array): Quantized {
  const hist = new Uint32Array(65536);
  const n = rgba.length >> 2;
  const values = new Uint16Array(n);
  for (let i = 0; i < n; i++) {
    const v = rgb565(rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]);
    values[i] = v;
    hist[v]++;
  }
  const colors: number[] = [];
  for (let v = 0; v < hist.length; v++) if (hist[v]) colors.push(v);
  const boxes: number[][] = colors.length ? [colors] : [[0]];
  while (boxes.length < 256) {
    let best = -1;
    let bestScore = 0;
    let bestChannel = 0;
    for (let i = 0; i < boxes.length; i++) {
      let lo = [31, 63, 31];
      let hi = [0, 0, 0];
      let count = 0;
      for (const v of boxes[i]) {
        const c = [r5(v), g6(v), b5(v)];
        for (let k = 0; k < 3; k++) {
          lo[k] = Math.min(lo[k], c[k]);
          hi[k] = Math.max(hi[k], c[k]);
        }
        count += hist[v];
      }
      const ranges = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
      const channel = ranges.indexOf(Math.max(...ranges));
      const range = ranges[channel];
      const score = range * count;
      if (range > 0 && score > bestScore) {
        best = i;
        bestScore = score;
        bestChannel = channel;
      }
    }
    if (best < 0) break;
    const box = boxes[best].sort((a, b) => [r5(a), g6(a), b5(a)][bestChannel] - [r5(b), g6(b), b5(b)][bestChannel]);
    const total = box.reduce((sum, v) => sum + hist[v], 0);
    let acc = 0;
    let cut = 0;
    for (; cut < box.length; cut++) {
      acc += hist[box[cut]];
      if (acc * 2 >= total) {
        cut++;
        break;
      }
    }
    if (cut === 0 || cut === box.length) cut = Math.max(1, Math.floor(box.length / 2));
    boxes.splice(best, 1, box.slice(0, cut), box.slice(cut));
  }
  const entries = new Uint16Array(256);
  boxes.forEach((box, i) => {
    let r = 0;
    let g = 0;
    let b = 0;
    let count = 0;
    for (const v of box) {
      const w = hist[v] || 1;
      r += r8(v) * w;
      g += g8(v) * w;
      b += b8(v) * w;
      count += w;
    }
    entries[i] = rgb565(Math.round(r / count), Math.round(g / count), Math.round(b / count));
  });
  const nearest = new Int16Array(65536).fill(-1);
  const pixels = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    const v = values[i];
    let at = nearest[v];
    if (at < 0) {
      let best = 0;
      let bestD = Infinity;
      for (let k = 0; k < 256; k++) {
        const d = (r8(v) - r8(entries[k])) ** 2 + (g8(v) - g8(entries[k])) ** 2 + (b8(v) - b8(entries[k])) ** 2;
        if (d < bestD) {
          best = k;
          bestD = d;
        }
      }
      at = best;
      nearest[v] = best;
    }
    pixels[i] = at;
  }
  const palette = new Uint8Array(PALETTE_LEN);
  for (let i = 0; i < 256; i++) {
    palette[i * 2] = entries[i] & 0xff;
    palette[i * 2 + 1] = entries[i] >> 8;
  }
  return { pixels, palette };
}

/**
 * The part of a `w` x `h` picture that fills 320 x 256 (cover: scaled to fill, the overflow cut evenly from both
 * sides, never stretched): the source rectangle to draw.
 */
export function coverRect(w: number, h: number): { sx: number; sy: number; sw: number; sh: number } {
  if (w * H > h * W) {
    const sw = (h * W) / H;
    return { sx: (w - sw) / 2, sy: 0, sw, sh: h };
  }
  const sh = (w * H) / W;
  return { sx: 0, sy: (h - sh) / 2, sw: w, sh };
}

/** One raw write: its `DATA_WRITE` payload, and what it is (for progress). */
export type Op = { what: "erase" | "program"; addr: number; payload: Uint8Array };

const erase = (addr: number): Op => {
  const p = new Uint8Array(5);
  new DataView(p.buffer).setUint32(1, addr, true);
  return { what: "erase", addr, payload: p };
};

const program = (addr: number, bytes: Uint8Array): Op => {
  const p = new Uint8Array(5 + bytes.length);
  p[0] = 1;
  new DataView(p.buffer).setUint32(1, addr, true);
  p.set(bytes, 5);
  return { what: "program", addr, payload: p };
};

/** PROGRAMs for `bytes` at `addr`, aligned chunks of 64 inside one page; chunks all 0xFF skipped (erased already). */
function programs(addr: number, bytes: Uint8Array): Op[] {
  const out: Op[] = [];
  for (let o = 0; o < bytes.length; ) {
    const a = addr + o;
    const n = Math.min(PROGRAM_MAX - (a % PROGRAM_MAX), PAGE - (a % PAGE), bytes.length - o);
    const piece = bytes.subarray(o, o + n);
    if (piece.some((x) => x !== 0xff)) out.push(program(a, piece));
    o += n;
  }
  return out;
}

/**
 * SSTV-4.5: an RGBA picture into slot `k` (0) as a picture to send: the slot's 21 sectors erased, the palette
 * indexes programmed, then the palette and the header last (a cut write leaves an empty slot, never a header over
 * half a picture). `pixels` is what the caller's CRC read-back compares.
 */
export function writePlan(k: number, rgba: Uint8ClampedArray | Uint8Array, h: Header): { body: Op[]; header: Op[]; pixels: Uint8Array } {
  if (!SEND_SLOTS.includes(k)) throw new Error(`Slot ${k} isn't a slot to send from.`);
  if (rgba.length !== W * H * 4) throw new Error(`A picture is ${W * H * 4} RGBA bytes, not ${rgba.length}.`);
  if (h.pixels !== PIXEL_INDEXED) throw new Error("A picture to send is stored as palette indexes.");
  const q = quantize(rgba);
  const body: Op[] = [];
  for (let s = 0; s < SECTORS; s++) body.push(erase(slotAddr(k) + s * SECTOR));
  body.push(...programs(pixelsAddr(k), q.pixels));
  return { body, header: [...programs(paletteAddr(k), q.palette), ...programs(slotAddr(k), encodeHeader(h))], pixels: q.pixels };
}

/** The header of a picture to send (SSTV-4.5): complete, 320 x 256, the time now. */
export const sendHeader = (name: string, now = Date.now()): Header => ({
  kind: KIND_SEND,
  vis: 0,
  flags: 0xfe,
  width: W,
  lines: H,
  time: Math.floor(now / 1000),
  freq: 0,
  name: nameOf(name),
  seq: 0,
  pixels: PIXEL_INDEXED,
});
