<script lang="ts">
  // APRS tile map (APRS map v2 §10, docs/TMAP_FORMAT.md): pick tile layer files, pack them into a TMAP v1 image,
  // write it to the radio's MAP region over the cable, then verify the read-back CRC.
  import { untrack } from "svelte";
  import { P } from "../core";
  import { MAP_LAYOUT, maps } from "../map.svelte";
  import { allComplete, LAYER_LABEL, MAP_LAYERS, missingText, type MapInfo } from "../mapfiles";
  import { radio } from "../radio.svelte";

  const connected = $derived(radio.phase === "connected");
  const busy = $derived(!!maps.busy || !!radio.busy);
  const blockReason = $derived(maps.writeBlock());
  const canWrite = $derived(!blockReason);
  const pct = $derived(maps.total ? Math.round((100 * maps.done) / maps.total) : 0);
  const manifest = $derived(maps.manifest);
  const skippedRn = $derived((manifest?.tiles ?? []).flatMap((t) => t.skipped_rn.map((rn) => ({ id: t.id, rn }))));
  const fffdNames = $derived((manifest?.tiles ?? []).flatMap((t) => t.fffd_names.map((name) => ({ id: t.id, name }))));

  $effect(() => {
    const link = radio.connectedLink;
    if (link) untrack(() => void maps.refresh());
    else maps.forget();
  });

  let over = $state(false);

  async function picked(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    input.value = "";
    if (files.length) await maps.add(files);
  }

  async function dropped(e: DragEvent) {
    e.preventDefault();
    over = false;
    const files = Array.from(e.dataTransfer?.files ?? []);
    if (files.length) await maps.add(files);
  }

  async function checks(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    input.value = "";
    if (f) await maps.check(f);
  }

  const s = (n: number) => (n === 1 ? "" : "s");
  const heldTitle = (h: MapInfo) =>
    h.state === P.map.STATE_VALID
      ? "A valid map image"
      : h.state === P.map.STATE_WRITING
        ? "Writing an image"
        : "No valid map image";
  const errText = (code: number) =>
    code === P.map.ERR_FLASH
      ? "flash write failed"
      : code === P.map.ERR_CRC
        ? "CRC mismatch"
        : code === P.map.ERR_ABORTED
          ? "aborted"
          : code === P.map.ERR_NONE
            ? ""
            : `error ${code}`;
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="Tile map">
    <div class="grp">
      <button class="btn" disabled={!connected || busy} onclick={() => maps.refresh()} title="Read what the radio holds">Refresh</button>
      <button
        class="btn"
        disabled={!connected || (!maps.writing && maps.held?.state !== P.map.STATE_WRITING)}
        onclick={() => maps.abort()} title="Stop the running map write">Abort</button>
      <label class="btn"
        >Check a .tmap…<input type="file" accept=".tmap" hidden disabled={busy} aria-label="TMAP image file" onchange={checks} /></label
      >
    </div>
  </div>

  <div class="pg-status" aria-live="polite" data-status>
    {#if maps.busy}
      <span>{maps.busy}…{#if maps.total} {pct} %{/if}</span>
    {:else if !connected}
      <span>Connect a radio to see and write its map image.</span>
    {:else}
      <span>Pick the five layer files of each tile or a Tianditu tile zip, pack them, then write the image to the radio.</span>
    {/if}
  </div>
  {#if maps.error}<div class="pg-banner" role="alert" data-k="map-error">{maps.error}</div>{/if}
  {#if maps.notice}<div class="pg-banner ok" aria-live="polite" data-k="map-notice">{maps.notice}</div>{/if}
  {#if maps.verified}<div class="pg-banner ok" data-k="verified">Verified: the image read back with the packer's CRC.</div>{/if}

  <section class="notice" aria-label="Map data notice" data-k="map-data-notice">
    <p>
      本功能仅提供数据处理与写入，不提供任何地图数据。请自行登录天地图数据下载页（<a href="https://cloudcenter.tianditu.gov.cn/dataDownload" target="_blank" rel="noopener noreferrer">https://cloudcenter.tianditu.gov.cn/dataDownload</a>），注册并下载 1:25 万公众版底图压缩包，再用本软件选择该压缩包，写入你自己控制的设备。
    </p>
    <p>
      写入的数据仅限本人自用：不得转让、分发、出租或公开共享，也不得作为对外产品、服务或客户交付物的一部分。公开使用前，须依法完成地图审核并注明来源。设备转交、出售或报废前，请先删除其中的地图数据。
    </p>
  </section>

  <section aria-label="Tile files">
    <h3>Tile files</h3>
    <p class="sub small">
      Each tile is a Tianditu tile zip, dropped directly, or five files sharing a prefix: `&lt;tile&gt;_roads_best.bin`,
      `_water_res_hyda.bin`, `_water_res_resa.bin`, `_rail.bin` and `_poi.bin`. Choose them all or drop them here.
    </p>
    <label
      class="drop"
      class:dragging={over}
      ondragover={(e) => {
        e.preventDefault();
        over = true;
      }}
      ondragleave={() => (over = false)}
      ondrop={dropped}
    >
      <input type="file" multiple accept=".bin,.zip" hidden aria-label="Tile files" disabled={busy} onchange={picked} />
      <span class="what">Tile files</span>
      <span>{over ? "Drop them here" : "Drop the .bin or .zip files here, or click to choose them"}</span>
    </label>
    {#if maps.ignored.length && !maps.tiles.length}
      <p class="sub small">Ignored: {maps.ignored.join(", ")}</p>
    {/if}
    {#if maps.tiles.length}
      <div class="grid">
        {#each maps.tiles as t (t.id)}
          <div class="pic" data-tile={t.id}>
            <div class="cap">
              <b class="mono">{t.zipFile ?? t.id}</b>
              {#if t.missing.length}<span class="tag amber">{t.missing.length} missing</span>{:else}<span class="tag">ready</span>{/if}
            </div>
            {#if t.zip}
              <ul class="layers">
                <li>
                  <span>Tianditu tile zip</span>
                  <span class="sub">{t.zip.length.toLocaleString()} B</span>
                </li>
              </ul>
            {:else}
              <ul class="layers">
                {#each MAP_LAYERS as l (l)}
                  {@const bytes = t.layers?.[l]}
                  <li class:absent={bytes === undefined} title={t.files?.[l] ?? "missing"}>
                    <span>{LAYER_LABEL[l]}</span>
                    {#if bytes !== undefined}<span class="sub">{bytes.length.toLocaleString()} B</span>{:else}<span class="sub">missing</span>{/if}
                  </li>
                {/each}
              </ul>
              {#if t.missing.length}<p class="sub small" data-k="missing">Missing: {missingText(t)}</p>{/if}
            {/if}
          </div>
        {/each}
      </div>
    {/if}
    <div class="acts pack">
      <button class="btn primary" disabled={!maps.tiles.length || !allComplete(maps.tiles) || busy} onclick={() => maps.pack()}>Pack</button>
      {#if maps.tiles.length && !allComplete(maps.tiles)}<span class="sub small">Every tile needs all five layers before packing.</span>{/if}
    </div>
  </section>

  {#if maps.checked}
    <section aria-label="Checked image">
      <h3>Checked image</h3>
      <p class="sub small" data-k="checked">
        <b>{maps.checked.name}</b>: {maps.checked.manifest.tiles.length} tile{s(maps.checked.manifest.tiles.length)}, {maps.checked.manifest.total_len.toLocaleString()} bytes,
        generation {maps.checked.manifest.generation}, CRC 0x{maps.checked.manifest.image_crc32.toString(16).padStart(8, "0")}.
      </p>
    </section>
  {/if}

  {#if manifest}
    <section aria-label="Manifest">
      <h3>Manifest</h3>
      <div class="summary">
        <p data-k="total">
          <b>Total:</b> {manifest.total_len.toLocaleString()} bytes of {P.map.len.toLocaleString()} ({Math.round((100 * manifest.total_len) / P.map.len)} %), generation
          {manifest.generation}, CRC 0x{manifest.image_crc32.toString(16).padStart(8, "0")}.
        </p>
        <p class="sub small">
          Header + directory {manifest.size_table.header_dir.toLocaleString()} B · layers {manifest.size_table.layers.toLocaleString()} B (roads
          {manifest.size_table.roads.toLocaleString()}, hyda {manifest.size_table.hyda.toLocaleString()}, resa {manifest.size_table.resa.toLocaleString()}, rail
          {manifest.size_table.rail.toLocaleString()}, poi {manifest.size_table.poi.toLocaleString()}) · anchors {manifest.size_table.anchors.toLocaleString()} B · text
          {manifest.size_table.text.toLocaleString()} B · glyphs {manifest.size_table.glyphs.toLocaleString()} B · padding {manifest.size_table.padding.toLocaleString()} B
        </p>
        <p class="small" data-k="glyphs">
          <b>Glyphs:</b> {manifest.glyphs.count} ({manifest.glyphs.ascent} px ascent, {manifest.glyphs.descent} px descent, {manifest.glyphs.seg.len.toLocaleString()} B).
        </p>
        <div class="modes">
          <b>Class modes:</b>
          {#each manifest.class_modes as m (m.class)}
            <span class="mode" class:fallback={!m.utf8} data-k={`mode-${m.class}`}>
              <b>{m.class}</b> {m.utf8 ? "UTF-8" : "pinyin"}{#if !m.utf8 && m.reason}<span class="sub"> — {m.reason}</span>{/if}
            </span>
          {/each}
        </div>
        <p class="small" data-k="skipped-rn">
          <b>Skipped non-ASCII road numbers:</b>
          {#if skippedRn.length}
            {skippedRn.map((x) => `${x.rn} (${x.id})`).join(", ")}
          {:else}none{/if}
        </p>
        <p class="small" data-k="fffd">
          <b>Names with U+FFFD:</b>
          {#if fffdNames.length}
            {fffdNames.map((x) => `${x.name} (${x.id})`).join(", ")}
          {:else}none{/if}
        </p>
        <p class="sub small">
          Tiles: {manifest.tiles.map((t) => `${t.id} (${t.n_anchors} anchors, ${t.n_names} names)`).join(", ")}
        </p>
      </div>
    </section>
  {/if}

  <section aria-label="On the radio">
    <h3>On the radio</h3>
    {#if !connected}
      <p class="sub">Connect a radio to see what map image it holds.</p>
    {:else if maps.tooOld}
      <div class="pg-banner warn" data-k="too-old">This radio's firmware doesn't know the map link yet (MAP_INFO answered unknown type): update it first.</div>
    {:else if !maps.held}
      <p class="sub">Not read yet: Refresh asks the radio what map image it holds.</p>
    {:else}
      {@const h = maps.held}
      <div class="held" data-k="held">
        <p>
          <b>{heldTitle(h)}</b>
          {#if h.error !== P.map.ERR_NONE}<span class="tag amber">{errText(h.error)}</span>{/if}
        </p>
        <p class="sub small">
          Format version {h.version}{#if h.state === P.map.STATE_VALID}: {h.tiles} tile{s(h.tiles)}, generation {h.generation}, {h.total_len.toLocaleString()} bytes{/if}.
        </p>
      </div>
    {/if}
  </section>

  <section aria-label="Write to the radio">
    <h3>Write to the radio</h3>
    <p class="sub small">
      The map is written over the USB cable only, on layout {MAP_LAYOUT}, through its own link path; the radio checks the image's CRC before it keeps the new
      header. Keep the cable in until it says done.
    </p>
    {#if blockReason}<div class="pg-banner warn" data-k="write-blocked">{blockReason}</div>{/if}
    {#if maps.writing}
      <div class="progress" role="group" aria-label="Writing the map">
        <div
          class="bar"
          role="progressbar"
          aria-label="Map pieces sent"
          aria-valuemin="0"
          aria-valuemax={maps.total || undefined}
          aria-valuenow={maps.total ? maps.done : undefined}
        >
          <div style:width={maps.total ? `${(100 * maps.done) / maps.total}%` : undefined}></div>
        </div>
        <span>{maps.busy}… {maps.done.toLocaleString()} / {maps.total.toLocaleString()} pieces ({pct} %)</span>
      </div>
    {/if}
    <div class="acts">
      <button class="btn primary" disabled={!canWrite || busy} title={blockReason || "Write the packed map to the radio"} onclick={() => maps.write()}>
        {maps.failed ? "Retry write" : "Write to radio"}
      </button>
    </div>
  </section>
</div>

<style>
  h3 {
    margin: 8px 0 4px;
    font-size: 15px;
  }
  .small {
    font-size: 12px;
  }
  .notice {
    margin: 8px 0;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--surface);
    font-size: 13px;
    line-height: 1.6;
  }
  .notice p {
    margin: 0 0 6px;
  }
  .notice p:last-child {
    margin-bottom: 0;
  }
  .notice a {
    color: inherit;
  }
  .mono {
    font-family: var(--mono, monospace);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: 12px;
    margin-top: 8px;
  }
  .pic {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--surface);
  }
  .cap {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: baseline;
    font-size: 13px;
  }
  .tag {
    font-size: 11px;
    padding: 1px 6px;
    border: 1px solid var(--line);
    border-radius: 999px;
    color: var(--sub);
  }
  .tag.amber {
    border-color: var(--amber);
    color: var(--amber);
  }
  .layers {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 12px;
  }
  .layers li {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .layers li.absent span:first-child {
    color: var(--dim);
  }
  .drop {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 16px;
    border: 1px dashed var(--line);
    border-radius: 8px;
    text-align: center;
    cursor: pointer;
    color: var(--sub);
    overflow-wrap: anywhere;
  }
  .drop .what {
    color: var(--text);
    font-weight: 600;
  }
  .drop:hover,
  .drop.dragging {
    background: var(--raised);
    border-color: var(--blue);
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .acts.pack {
    margin-top: 10px;
  }
  .summary {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--surface);
    font-size: 13px;
  }
  .summary p {
    margin: 0;
  }
  .modes {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 12px;
    align-items: baseline;
    font-size: 12px;
  }
  .mode.fallback {
    color: var(--amber);
  }
  .held {
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--surface);
  }
  .held p {
    margin: 0 0 4px;
  }
  .progress {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
    font-size: 13px;
    margin-bottom: 8px;
  }
  .bar {
    width: 240px;
    max-width: 100%;
    height: 6px;
    border-radius: 3px;
    background: var(--raised);
    overflow: hidden;
  }
  .bar div {
    height: 100%;
    background: var(--blue);
  }
  .pg-banner.ok {
    border-color: var(--green);
    color: var(--text);
  }
</style>
