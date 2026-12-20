// src/lib/mapfiles.ts: the tile map's source layer file names grouped into tiles, missing layers named, and MAP_INFO's
// answer decoded.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  LAYER_SUFFIX,
  MAP_LAYERS,
  allComplete,
  decodeMapInfo,
  groupMapFiles,
  isTileZip,
  missingText,
  parseMapFileName,
} from "../../src/lib/mapfiles.ts";

const enc = (s: string) => new TextEncoder().encode(s);

test("mapfiles: each layer suffix and the tile id from its prefix", () => {
  assert.deepEqual(MAP_LAYERS, ["roads", "hyda", "resa", "rail", "poi"]);
  assert.deepEqual(parseMapFileName("f49c001004_roads_best.bin"), { id: "f49c001004", layer: "roads" });
  assert.deepEqual(parseMapFileName("f49c001004_water_res_hyda.bin"), { id: "f49c001004", layer: "hyda" });
  assert.deepEqual(parseMapFileName("f49c001004_water_res_resa.bin"), { id: "f49c001004", layer: "resa" });
  assert.deepEqual(parseMapFileName("f49c001004_rail.bin"), { id: "f49c001004", layer: "rail" });
  assert.deepEqual(parseMapFileName("f49c001004_poi.bin"), { id: "f49c001004", layer: "poi" });
  // A path only contributes its file name.
  assert.deepEqual(parseMapFileName("tiles/f49c001004_poi.bin"), { id: "f49c001004", layer: "poi" });
  assert.deepEqual(parseMapFileName("C:\\tiles\\f49c001004_poi.bin"), { id: "f49c001004", layer: "poi" });
  // No prefix, or a file that isn't a layer, is ignored.
  assert.equal(parseMapFileName("_roads_best.bin"), null);
  assert.equal(parseMapFileName("f49c001004.txt"), null);
  assert.equal(parseMapFileName("notes.md"), null);
  for (const layer of MAP_LAYERS) assert.ok(LAYER_SUFFIX[layer].endsWith(".bin"));
});

test("mapfiles: files group by tile and the missing layers are named", () => {
  const g = groupMapFiles([
    { name: "t1_rail.bin", bytes: enc("r1") },
    { name: "t1_poi.bin", bytes: enc("p1") },
    { name: "t2_water_res_hyda.bin", bytes: enc("h2") },
    { name: "notes.txt", bytes: enc("x") },
  ]);
  assert.deepEqual(g.ignored, ["notes.txt"]);
  assert.deepEqual(g.duplicates, []);
  assert.deepEqual(
    g.tiles.map((t) => t.id),
    ["t1", "t2"],
  );
  const t1 = g.tiles[0];
  assert.deepEqual([...t1.missing], ["roads", "hyda", "resa"]);
  assert.equal(new TextDecoder().decode(t1.layers.rail), "r1");
  assert.equal(t1.files.poi, "t1_poi.bin");
  assert.equal(missingText(t1), "Roads, Water (hyda), Residential (resa)");
  const t2 = g.tiles[1];
  assert.deepEqual([...t2.missing], ["roads", "resa", "rail", "poi"]);
  assert.equal(t2.layers.hyda?.length, 2);
});

test("mapfiles: a complete tile has nothing missing, and a repeated layer is kept once", () => {
  const files = MAP_LAYERS.map((l) => ({ name: `abc${LAYER_SUFFIX[l]}`, bytes: enc(l) }));
  files.push({ name: "abc_poi.bin", bytes: enc("again") });
  const g = groupMapFiles(files);
  assert.equal(g.tiles.length, 1);
  assert.deepEqual([...g.tiles[0].missing], []);
  assert.equal(missingText(g.tiles[0]), "");
  assert.equal(new TextDecoder().decode(g.tiles[0].layers.poi), "poi");
  assert.deepEqual(g.duplicates, ["abc_poi.bin"]);
});

test("mapfiles: a Tianditu tile zip is recognised by its file name", () => {
  assert.equal(isTileZip("f49c001004.zip"), true);
  assert.equal(isTileZip("tiles/f49c001004.ZIP"), true);
  assert.equal(isTileZip("C:\\tiles\\f49c001004.zip"), true);
  assert.equal(isTileZip(".zip"), false);
  assert.equal(isTileZip("f49c001004_roads_best.bin"), false);
  assert.equal(isTileZip("f49c001004.zip.txt"), false);
  assert.equal(parseMapFileName("f49c001004.zip"), null);
});

test("mapfiles: a zip tile is complete beside a half-complete layer tile", () => {
  const zip = enc("PK\u0003\u0004");
  const g = groupMapFiles([
    { name: "f49c001004.zip", bytes: zip },
    { name: "t1_rail.bin", bytes: enc("r1") },
    { name: "t1_poi.bin", bytes: enc("p1") },
    { name: "notes.txt", bytes: enc("x") },
  ]);
  assert.deepEqual(g.ignored, ["notes.txt"]);
  assert.deepEqual(g.duplicates, []);
  assert.deepEqual(
    g.tiles.map((t) => t.id),
    ["f49c001004", "t1"],
  );
  const z = g.tiles[0];
  assert.equal(z.zip, zip);
  assert.equal(z.layers, undefined);
  assert.deepEqual([...z.missing], []);
  assert.equal(missingText(z), "");
  assert.equal(allComplete([z]), true);
  const t1 = g.tiles[1];
  assert.deepEqual([...t1.missing], ["roads", "hyda", "resa"]);
  assert.equal(allComplete(g.tiles), false);
});

test("mapfiles: MAP_INFO decodes its 13-byte little-endian record", () => {
  const b = new Uint8Array(13);
  b[0] = 1;
  b[1] = 1;
  const d = new DataView(b.buffer);
  d.setUint16(2, 4, true);
  d.setUint32(4, 9, true);
  d.setUint32(8, 691_000, true);
  b[12] = 0;
  assert.deepEqual(decodeMapInfo(b), { state: 1, version: 1, tiles: 4, generation: 9, total_len: 691_000, error: 0 });
  assert.equal(decodeMapInfo(b.subarray(0, 12)), null);
});
