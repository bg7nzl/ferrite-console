// src/lib/sstv.ts: the radio's SSTV picture slots (ferrite manual 27a, SSTV-4).
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  BASE,
  FORMAT,
  fromIndexed,
  fromRgb332,
  H,
  PALETTE_LEN,
  PIXEL_INDEXED,
  PIXEL_RGB332,
  SLOT_SIZE,
  decodeHeader,
  encodeHeader,
  modeName,
  nameOf,
  pixelsAddr,
  paletteAddr,
  quantize,
  sendHeader,
  slotAddr,
  toRgb332,
  writePlan,
  type Header,
} from "../../src/lib/sstv.ts";

test("sstv: slot addresses (SSTV-4)", () => {
  // layout 4: three 21-sector slots at the end of layout 3's SSTV region
  assert.equal(BASE, 0x1c2000);
  assert.equal(SLOT_SIZE, 0x15000);
  assert.equal(slotAddr(0), 0x1c2000);
  assert.equal(slotAddr(1), 0x1d7000);
  assert.equal(slotAddr(2), 0x1ec000);
  assert.equal(slotAddr(2) + SLOT_SIZE - 1, 0x200fff);
  assert.equal(pixelsAddr(2), 0x1ec000 + 0x1000);
});

test("sstv: the header both ways, its bytes where SSTV-4.3 puts them", () => {
  const h: Header = { kind: 1, vis: 44, flags: 0xfe, width: 320, lines: 248, time: 1_800_000_000, freq: 14_580_000, name: "ISS", seq: 7, pixels: PIXEL_RGB332 };
  const b = encodeHeader(h);
  assert.equal(b.length, 64);
  assert.deepEqual([...b.subarray(0, 12)], [0x53, 0x53, 0x54, 0x56, FORMAT, 1, 44, 0xfe, 0x40, 0x01, 248, 0]);
  const d = new DataView(b.buffer);
  assert.equal(d.getUint32(12, true), 1_800_000_000);
  assert.equal(d.getUint32(16, true), 14_580_000);
  assert.deepEqual([...b.subarray(20, 24)], [0x49, 0x53, 0x53, 0]);
  assert.equal(d.getUint32(36, true), 7);
  assert.equal(b[40], PIXEL_RGB332);
  assert.ok(b.subarray(41).every((x) => x === 0xff));
  assert.deepEqual(decodeHeader(b), h);
  assert.equal(modeName(44), "Martin M1");
  assert.equal(modeName(0), "");
});

test("sstv: an empty slot, another format or a mismatched pixel format has no header", () => {
  assert.equal(decodeHeader(new Uint8Array(64).fill(0xff)), null);
  const b = encodeHeader(sendHeader("x.png", 0));
  b[4] = 1;
  assert.equal(decodeHeader(b), null);
  const wrong = encodeHeader({ ...sendHeader("x.png", 0), pixels: PIXEL_RGB332 });
  assert.equal(decodeHeader(wrong), null);
});

test("sstv: a picture to send's header: complete, 320 x 256, the name from the file", () => {
  const h = sendHeader("C:\\Pictures\\Field day at the park, 2026.jpeg", 1_800_000_000_500);
  assert.deepEqual(h, { kind: 2, vis: 0, flags: 0xfe, width: 320, lines: 256, time: 1_800_000_000, freq: 0, name: "Field day at the", seq: 0, pixels: PIXEL_INDEXED });
  assert.equal(nameOf("/a/b/café.png"), "caf");
});

test("sstv: RGB332 both ways", () => {
  const rgba = new Uint8ClampedArray([255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255]);
  const px = toRgb332(rgba);
  assert.deepEqual([...px], [0xe0, 0x1c, 0x03, 0xff, 0x00]);
  const back = fromRgb332(px);
  assert.equal(back[3], 255);
  assert.equal(back[0], 255);
  assert.equal(back[4], 255);
  assert.equal(back[8], 255);
});

test("sstv: a palette picture decodes back to RGBA", () => {
  const palette = new Uint8Array(PALETTE_LEN);
  palette.set([0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00], 0);
  const px = new Uint8Array([0, 1, 1, 0]);
  const rgba = fromIndexed(px, palette);
  assert.deepEqual([...rgba.subarray(0, 4)], [255, 0, 0, 255]);
  assert.deepEqual([...rgba.subarray(4, 8)], [0, 255, 0, 255]);
});

test("sstv: the quantiser keeps a two-colour picture and its palette", () => {
  const rgba = new Uint8ClampedArray(H * 320 * 4);
  for (let i = 0; i < H * 320; i++) {
    const c = i & 1 ? [255, 255, 255] : [0, 0, 0];
    rgba.set([c[0], c[1], c[2], 255], i * 4);
  }
  const q = quantize(rgba);
  assert.equal(q.pixels.length, H * 320);
  assert.equal(q.palette.length, PALETTE_LEN);
  assert.equal(new Set(q.pixels).size, 2);
  const back = fromIndexed(q.pixels, q.palette);
  assert.deepEqual([...back.subarray(0, 4)], [0, 0, 0, 255]);
  assert.deepEqual([...back.subarray(4, 8)], [255, 255, 255, 255]);
});

test("sstv: the write: 21 erases, the indexes in aligned 64-byte programs, the palette and header last", () => {
  const rgba = new Uint8ClampedArray(H * 320 * 4).fill(0xff);
  for (let i = 0; i < 320; i++) rgba.set([0x12, 0x34, 0x56, 0xff], i * 4);
  const h = sendHeader("test.png", 0);
  const { body, header, pixels } = writePlan(0, rgba, h);
  const erases = body.filter((o) => o.what === "erase");
  assert.equal(erases.length, 21);
  assert.equal(erases[0].addr, slotAddr(0));
  assert.equal(erases[20].addr, slotAddr(0) + 20 * 4096);
  assert.deepEqual([...erases[0].payload], [0, 0x00, 0x20, 0x1c, 0x00]);
  const progs = body.filter((o) => o.what === "program");
  assert.equal(pixels.length, H * 320);
  assert.ok(progs.length > 0);
  for (const p of progs) {
    assert.equal(p.payload[0], 1);
    assert.equal(p.addr % 64, 0);
    assert.equal(p.payload.length, 5 + 64);
  }
  assert.equal(progs[0].addr, pixelsAddr(0));
  assert.ok(header.length >= 2, "the palette's chunks and the header");
  assert.equal(header[0].addr, paletteAddr(0));
  assert.equal(header[header.length - 1].addr, slotAddr(0));
  assert.deepEqual(decodeHeader(header[header.length - 1].payload.subarray(5)), h);
  assert.throws(() => writePlan(1, rgba, h)); // a received slot
  assert.throws(() => writePlan(0, rgba.subarray(1), h));
});
