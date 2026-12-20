// The tile map's source layer files (`docs/TMAP_FORMAT.md` §5): each tile is five `.bin` files sharing a prefix, and
// the radio's `MAP_INFO` answer. Pure helpers, so the page and the node tests share them.

export type MapLayer = "roads" | "hyda" | "resa" | "rail" | "poi";

/** The five layers in the order the packer and the manifest list them. */
export const MAP_LAYERS: readonly MapLayer[] = ["roads", "hyda", "resa", "rail", "poi"];

export const LAYER_SUFFIX: Record<MapLayer, string> = {
  roads: "_roads_best.bin",
  hyda: "_water_res_hyda.bin",
  resa: "_water_res_resa.bin",
  rail: "_rail.bin",
  poi: "_poi.bin",
};

export const LAYER_LABEL: Record<MapLayer, string> = {
  roads: "Roads",
  hyda: "Water (hyda)",
  resa: "Residential (resa)",
  rail: "Rail",
  poi: "POI",
};

export type ParsedMapName = { id: string; layer: MapLayer };

/** The tile id and layer a source file's name carries, or null when it isn't one of the five layer files. */
export function parseMapFileName(name: string): ParsedMapName | null {
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  const file = slash >= 0 ? name.slice(slash + 1) : name;
  for (const layer of MAP_LAYERS) {
    const suffix = LAYER_SUFFIX[layer];
    if (file.endsWith(suffix) && file.length > suffix.length) {
      return { id: file.slice(0, file.length - suffix.length), layer };
    }
  }
  return null;
}

/** Whether a file's name is a Tianditu tile `.zip` (only the file name is looked at, not the folders). */
export function isTileZip(name: string): boolean {
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  const file = slash >= 0 ? name.slice(slash + 1) : name;
  return file.length > 4 && file.toLowerCase().endsWith(".zip");
}

const baseName = (name: string) => {
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  return slash >= 0 ? name.slice(slash + 1) : name;
};

export type MapFileInput = { name: string; bytes: Uint8Array };

export type MapTile = {
  id: string;
  /** The bytes of each layer picked, keyed by layer; absent for a zip tile. */
  layers?: Partial<Record<MapLayer, Uint8Array>>;
  /** The file each picked layer came from; absent for a zip tile. */
  files?: Partial<Record<MapLayer, string>>;
  /** The layers this tile still needs before it can be packed; empty for a zip tile. */
  missing: MapLayer[];
  /** A Tianditu tile zip's bytes (converted by the core when packed instead of layers). */
  zip?: Uint8Array;
  /** The zip file's name when the tile is one, for the page to show. */
  zipFile?: string;
};

export type GroupedMap = {
  tiles: MapTile[];
  /** Names that aren't one of the five layer files or a tile zip. */
  ignored: string[];
  /** Names whose tile and layer were already given by an earlier file (the earlier one is kept). */
  duplicates: string[];
};

/** Groups source files into tiles by `<prefix>` and says which layer each tile still misses. */
export function groupMapFiles(files: MapFileInput[]): GroupedMap {
  const byId = new Map<string, MapTile>();
  const ignored: string[] = [];
  const duplicates: string[] = [];
  for (const f of files) {
    if (isTileZip(f.name)) {
      const id = baseName(f.name).slice(0, -4);
      if (byId.has(id)) {
        duplicates.push(f.name);
        continue;
      }
      byId.set(id, { id, missing: [], zip: f.bytes, zipFile: f.name });
      continue;
    }
    const parsed = parseMapFileName(f.name);
    if (!parsed) {
      ignored.push(f.name);
      continue;
    }
    let tile = byId.get(parsed.id);
    if (tile?.zip !== undefined) {
      duplicates.push(f.name);
      continue;
    }
    if (!tile) {
      tile = { id: parsed.id, layers: {}, files: {}, missing: [] };
      byId.set(parsed.id, tile);
    }
    const layers = tile.layers!;
    const names = tile.files!;
    if (layers[parsed.layer] !== undefined) {
      duplicates.push(f.name);
      continue;
    }
    layers[parsed.layer] = f.bytes;
    names[parsed.layer] = f.name;
  }
  const tiles = [...byId.values()].sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  for (const t of tiles) t.missing = t.zip !== undefined ? [] : MAP_LAYERS.filter((l) => t.layers?.[l] === undefined);
  return { tiles, ignored, duplicates };
}

/** What a tile still misses, as the page lists it ("Rail, POI"), or "" when every layer is there. */
export function missingText(tile: MapTile): string {
  return tile.missing.map((l) => LAYER_LABEL[l]).join(", ");
}

/** Whether every tile picked has all five layers (or is a tile zip, which brings its own). */
export function allComplete(tiles: MapTile[]): boolean {
  return tiles.length > 0 && tiles.every((t) => t.zip !== undefined || t.missing.length === 0);
}

/** `MAP_INFO`'s 13-byte answer (`APRS_MAP_V2_DESIGN.md` §10). */
export type MapInfo = {
  state: number;
  version: number;
  tiles: number;
  generation: number;
  total_len: number;
  error: number;
};

export function decodeMapInfo(b: Uint8Array): MapInfo | null {
  if (b.length !== 13) return null;
  const d = new DataView(b.buffer, b.byteOffset, b.byteLength);
  return {
    state: b[0],
    version: b[1],
    tiles: d.getUint16(2, true),
    generation: d.getUint32(4, true),
    total_len: d.getUint32(8, true),
    error: b[12],
  };
}
