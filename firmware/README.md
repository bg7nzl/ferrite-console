# Vendored reader and restorer

The signed Ferrite v0.9.10 images that Console bundles for the Install page's backup and
Back to stock. Kept here so a build does not depend on the upstream release still being
available. `scripts/bundle-firmware.mjs` copies them into `public/firmware/` and checks
their minisign signatures with Ferrite's public key (`core/src/signature.rs`).

- `ferrite-reader.btf` + `ferrite-reader.btf.minisig` — the read-only backup reader.
- `ferrite-restorer.btf` + `ferrite-restorer.btf.minisig` — Back to stock without
  Ferrite running.

Source: <https://github.com/FerriteFW/ferrite/releases/tag/v0.9.10>. Licence:
PolyForm Noncommercial 1.0.0 (see the repository's `LICENSE.md`).
