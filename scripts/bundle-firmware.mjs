// The Install and Back to stock pages' bundled files: the Ferrite release (when given), the reader image and the
// restorer, copied into public/firmware/ with a manifest of their SHA-256s (UPD-15), which the pages check before
// using any. public/firmware/ is generated, never committed.
// The reader and restorer default to the signed Ferrite v0.9.10 release images kept in firmware/ (upstream release
// assets), so backup and Back to stock work without a network or an upstream checkout. The Ferrite release is its
// update file, .ffw (ferrite decision 335: the image and its SPI parts; a CI release's signature is inside it,
// checked by core/src/ffw.rs). A local build's .ffw is unsigned: Console takes it only with "Allow unsigned files"
// on. A bare image signed by Ferrite's CI (the reader) has <image>.minisig beside it: copied too, and its text goes
// in the manifest entry as `minisig` (core/src/signature.rs).
//   node scripts/bundle-firmware.mjs [--no-ferrite] [ferrite.ffw] [reader.btf] [restorer.btf]
// --no-ferrite writes a manifest without a firmware image (the desktop CI builds; Install takes a file under
// Advanced). Default ferrite: ../ferrite/target/ferrite-tx.ffw (tools/mkbtf.sh tx). The old C reader still works:
//   node scripts/bundle-firmware.mjs ../ferrite/target/ferrite-tx.btf ../fw/build/target/hwtest.btf
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const noFerrite = args.includes("--no-ferrite");
const [ferriteArg, readerArg, restorerArg] = args.filter((a) => !a.startsWith("--"));
const ferrite = ferriteArg ?? join(root, "../ferrite/target/ferrite-tx.ffw");
const reader = readerArg ?? join(root, "firmware/ferrite-reader.btf");
// BACKUP-13: the restorer (Back to stock without Ferrite running)
const restorer = restorerArg ?? join(root, "firmware/ferrite-restorer.btf");
const out = join(root, "public/firmware");
// Only what the manifest lists: older runs' leftovers (bench or test images) never ride along.
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });

function entry(path) {
  const b = readFileSync(path);
  writeFileSync(join(out, basename(path)), b);
  const e = { file: basename(path), sha256: createHash("sha256").update(b).digest("hex"), bytes: b.length };
  if (existsSync(`${path}.minisig`)) {
    e.minisig = readFileSync(`${path}.minisig`, "utf8");
    writeFileSync(join(out, `${basename(path)}.minisig`), e.minisig);
  }
  return e;
}

// The version Ferrite carries ("v0.1.0"): a .ffw's manifest says it; else read from its workspace (the image itself
// is encrypted in the .btf).
let version;
if (noFerrite || !ferrite.endsWith(".ffw")) {
  const cargoPath = join(root, "../ferrite/Cargo.toml");
  version = existsSync(cargoPath) ? `v${readFileSync(cargoPath, "utf8").match(/^version\s*=\s*"([^"]+)"/m)?.[1] ?? "?"}` : "v0.9.10";
} else {
  // manifest.json is the zip's first entry, stored: its bytes follow the 30-byte local header and the name.
  const z = readFileSync(ferrite);
  const at = 30 + z.readUInt16LE(26) + z.readUInt16LE(28);
  version = `v${JSON.parse(z.subarray(at, at + z.readUInt32LE(18)).toString("utf8")).version}`;
}
// The reader's version: Ferrite's for its own reader (built from the same workspace), "hwtest" for the C one.
const readerVersion = basename(reader).startsWith("ferrite-reader") ? `ferrite-reader ${version}` : "hwtest";
const manifest = {};
if (!noFerrite) manifest.ferrite = { version, ...entry(ferrite) };
manifest.reader = { version: readerVersion, ...entry(reader) };
if (existsSync(restorer)) manifest.restorer = { version: `ferrite-restorer ${version}`, ...entry(restorer) };
writeFileSync(join(out, "manifest.json"), JSON.stringify(manifest, null, 1) + "\n");
const signed = (e) => (e.minisig || e.file.endsWith(".ffw") ? (e.file.endsWith(".ffw") ? " (its signature inside, if a release)" : " (signed)") : "");
const parts = [];
if (manifest.ferrite) parts.push(`${manifest.ferrite.file} (${version})${signed(manifest.ferrite)}`);
parts.push(`${manifest.reader.file}${signed(manifest.reader)}`);
parts.push(manifest.restorer ? `${manifest.restorer.file}${signed(manifest.restorer)}` : "no restorer");
console.log(`public/firmware: ${parts.join(", ")}`);
