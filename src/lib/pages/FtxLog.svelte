<script lang="ts">
  // FTX QSOs kept on the radio. Read copies the whole log; edits stay here until Write, which clears the radio's
  // log and writes this list back, oldest first. Export ADI is this list, not a second read; ADIF uses each record's
  // protocol, propagation, satellite and frequencies.
  import { radio } from "../radio.svelte";
  import { ftxlog, freqOf, mhzOf, unixOf, utcFields, type FtxQso, type FtxRestorePreview } from "../ftxlog.svelte";
  import { ftxCheck, loadCore } from "../core";

  let coreUp = $state(false);
  void loadCore().then(() => (coreUp = true));
  let picked = $state(0);
  let fileInput: HTMLInputElement;
  let restore = $state<FtxRestorePreview | null>(null);
  const connected = $derived(radio.phase === "connected");
  const row = $derived(ftxlog.rows[picked]);
  const problem = $derived(coreUp && row ? ftxCheck(row) : "");
  const exportWhy = $derived(ftxlog.pending ? "Write the records back before exporting." : "");

  async function chose(e: Event) {
    const el = e.currentTarget as HTMLInputElement;
    const file = el.files?.[0];
    el.value = ""; // cleared so the same file can be picked again
    if (!file) return;
    try {
      await loadCore();
      restore = await ftxlog.previewRestore(await file.text());
    } catch (err) {
      ftxlog.error = (err as Error).message;
    }
  }

  async function confirmRestore() {
    const r = restore;
    restore = null;
    if (!r) return;
    await ftxlog.applyRestore(r.records, r.stats.unmappable);
  }

  function rst(v: string): number | null {
    const t = v.trim();
    if (!t) return null;
    const n = Number(t);
    return Number.isFinite(n) ? n : 0;
  }
  function setTime(q: FtxQso, which: "start" | "end", date: string, time: string) {
    const other = utcFields(which === "start" ? q.end : q.start);
    const d = date || (which === "start" ? "" : other.date);
    ftxlog.patch(picked, { [which]: unixOf(d, time) });
  }
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="FTX records">
    <div class="grp">
      <button class="btn" disabled={!connected || !!ftxlog.busy} onclick={() => ftxlog.read()}>Read</button>
      <button class="btn" disabled={!connected || !!ftxlog.busy || !ftxlog.pending} onclick={() => ftxlog.write()} title="Clears the radio's FTX log and writes this list">Write</button>
      <button class="btn" disabled={!!ftxlog.busy} onclick={() => { ftxlog.add(); picked = 0; }}>Add</button>
      <button class="btn" disabled={!ftxlog.rows.length || !!exportWhy} title={exportWhy} onclick={() => ftxlog.exportAdi()}>Export ADI</button>
      <button class="btn" disabled={!connected || !!ftxlog.busy} title="Read every record the radio holds, in any record format, and save it as a JSON backup" onclick={() => ftxlog.backup()}>Backup</button>
      <button class="btn" disabled={!connected || !!ftxlog.busy} title="Replace the radio's whole FTX log from a backup file (asks first)" onclick={() => fileInput.click()}>Restore</button>
    </div>
    <span class="dim">{ftxlog.busy || ftxlog.notice}{ftxlog.pending ? " · unwritten" : ""}</span>
  </div>
  <input bind:this={fileInput} type="file" accept=".json,application/json" hidden onchange={chose} />
  {#if ftxlog.error}<p class="problem" role="alert">{ftxlog.error}</p>{/if}
  {#if !connected}<p class="dim">Connect to read the radio's FTX records. Export ADI uses the list here.</p>{/if}

  <div class="split">
    <ul class="log" aria-label="FTX records">
      {#each ftxlog.rows as q, i (i)}
        <li>
          <button class="row" class:on={i === picked} onclick={() => (picked = i)}>
            <span class="mono">{q.peerCall || "(call)"}</span>
            <span class="dim">{mhzOf(q.txFreqHz)}</span>
            <span class="dim">{q.complete ? "confirmed" : "unconfirmed"}</span>
          </button>
        </li>
      {:else}
        <li class="dim">No records read yet.</li>
      {/each}
    </ul>

    {#if row}
      <form class="form" onsubmit={(e) => e.preventDefault()}>
        {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
        <label><span>Mode</span>
          <select class="mono" value={String(row.proto)} onchange={(e) => ftxlog.patch(picked, { proto: Number(e.currentTarget.value) })}>
            <option value="0">FT8</option>
            <option value="1">FT4</option>
          </select>
        </label>
        <label><span>Their call</span><input class="mono" value={row.peerCall} onchange={(e) => ftxlog.patch(picked, { peerCall: e.currentTarget.value })} /></label>
        <label><span>My call</span><input class="mono" value={row.myCall} onchange={(e) => ftxlog.patch(picked, { myCall: e.currentTarget.value })} /></label>
        <label><span>Start UTC</span>
          <span class="when">
            <input type="date" value={utcFields(row.start).date} onchange={(e) => setTime(row, "start", e.currentTarget.value, utcFields(row.start).time)} />
            <input type="time" step="1" value={utcFields(row.start).time} onchange={(e) => setTime(row, "start", utcFields(row.start).date, e.currentTarget.value)} />
          </span>
        </label>
        <label><span>End UTC</span>
          <span class="when">
            <input type="date" value={utcFields(row.end).date} onchange={(e) => setTime(row, "end", e.currentTarget.value, utcFields(row.end).time)} />
            <input type="time" step="1" value={utcFields(row.end).time} onchange={(e) => setTime(row, "end", utcFields(row.end).date, e.currentTarget.value)} />
          </span>
        </label>
        <label><span>TX MHz</span><input class="mono" value={mhzOf(row.txFreqHz)} onchange={(e) => ftxlog.patch(picked, { txFreqHz: freqOf(e.currentTarget.value) })} /></label>
        <label><span>RX MHz</span><input class="mono" value={mhzOf(row.rxCarrierHz)} onchange={(e) => ftxlog.patch(picked, { rxCarrierHz: freqOf(e.currentTarget.value) })} /></label>
        <label><span>TX offset Hz</span><input class="mono" value={row.txOffsetHz} onchange={(e) => ftxlog.patch(picked, { txOffsetHz: Number(e.currentTarget.value) || 0 })} /></label>
        <label><span>RX offset Hz</span><input class="mono" value={row.rxOffsetHz} onchange={(e) => ftxlog.patch(picked, { rxOffsetHz: Number(e.currentTarget.value) || 0 })} /></label>
        <label><span>Propagation</span><span class="dim">{row.prop ? "Satellite" : "Terrestrial"}</span></label>
        {#if row.prop}
          <label><span>Satellite</span><span class="dim mono">{row.submode ? `SAT${row.submode}` : "(unregistered)"}</span></label>
        {/if}
        <label><span>Their grid</span><input class="mono" maxlength="4" value={row.peerGrid} onchange={(e) => ftxlog.patch(picked, { peerGrid: e.currentTarget.value })} /></label>
        <label><span>My grid</span><input class="mono" maxlength="4" value={row.myGrid} onchange={(e) => ftxlog.patch(picked, { myGrid: e.currentTarget.value })} /></label>
        <label><span>RST sent</span><input class="mono" value={row.rstSent ?? ""} onchange={(e) => ftxlog.patch(picked, { rstSent: rst(e.currentTarget.value) })} /></label>
        <label><span>RST rcvd</span><input class="mono" value={row.rstRcvd ?? ""} onchange={(e) => ftxlog.patch(picked, { rstRcvd: rst(e.currentTarget.value) })} /></label>
        <label><span>Stage</span><input class="mono" value={row.stage} onchange={(e) => ftxlog.patch(picked, { stage: Number(e.currentTarget.value) || 0 })} /></label>
        <label class="check"><input type="checkbox" checked={row.complete} onchange={(e) => ftxlog.patch(picked, { complete: e.currentTarget.checked })} /> Confirmed</label>
        <button class="btn danger" type="button" onclick={() => { ftxlog.remove(picked); picked = Math.max(0, picked - 1); }}>Delete</button>
      </form>
    {/if}
  </div>
  <p class="dim foot">Write replaces the whole log on the radio. A record the radio saved and this list no longer has is deleted. ADIF uses each record's protocol, propagation, satellite and frequencies.</p>
</div>

{#if restore}
  <div class="overlay" role="presentation">
    <div class="dialog card" role="dialog" aria-modal="true" aria-labelledby="ftx-restore-title">
      <h2 id="ftx-restore-title">Restore FTX records</h2>
      <p>
        Replace the radio's {restore.existing} record{restore.existing === 1 ? "" : "s"} with the backup's {restore.stats.restorable} record{restore.stats.restorable === 1 ? "" : "s"}.
        The radio's log is cleared first, then each record is written back.
      </p>
      <p class="sub">
        The backup holds {restore.stats.sources.v1} record{restore.stats.sources.v1 === 1 ? "" : "s"} from the old record format and {restore.stats.sources.v2} record{restore.stats.sources.v2 === 1 ? "" : "s"} from the current one.
      </p>
      {#if restore.stats.unmappable}
        <p class="sub">
          {restore.stats.unmappable} of the backup's {restore.stats.total} records cannot be mapped to the current record format and will be skipped.
        </p>
      {/if}
      {#if !restore.formatChecked}
        <p class="sub">The radio's log is empty, so its record format could not be checked; there are no records on it to lose.</p>
      {/if}
      {#if restore.notReturned}
        <p class="sub">
          {restore.notReturned} of the radio's {restore.existing} records could not be read back and will be lost when the log is replaced.
        </p>
      {/if}
      {#if ftxlog.base === null ? ftxlog.rows.length > 0 : ftxlog.pending}
        <p class="sub">This page's unwritten changes will be discarded and replaced by what the radio holds after the restore.</p>
      {/if}
      <p class="sub">The radio's whole log is replaced. Back it up first if you want to keep it.</p>
      <div class="actions">
        <button class="btn" onclick={() => (restore = null)}>Cancel</button>
        <button class="btn danger" disabled={!connected || !!ftxlog.busy} onclick={confirmRestore}>Confirm</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .problem { margin: 10px 0 0; padding: 6px 10px; border: 1px solid var(--red); border-radius: 6px; color: var(--red); }
  .btn.danger { color: var(--red); }
  .btn.danger:hover { border-color: var(--red); }
  .overlay { position: fixed; inset: 0; background: rgb(0 0 0 / 0.55); display: grid; place-items: center; z-index: 30; padding: 16px; }
  .dialog { width: min(460px, 100%); display: flex; flex-direction: column; gap: 8px; }
  .dialog h2 { margin: 0; font-size: 16px; }
  .dialog p { margin: 0; }
  .actions { display: flex; gap: 10px; justify-content: flex-end; }
  .split { display: grid; grid-template-columns: minmax(16rem, 22rem) 1fr; gap: 1rem; align-items: start; }
  .log { list-style: none; margin: 0; padding: 0; max-height: 32rem; overflow: auto; }
  .row { display: flex; gap: 0.75rem; width: 100%; text-align: left; background: none; border: 0; padding: 0.35rem 0.4rem; color: inherit; }
  .row.on { background: var(--chip, #243); }
  .form { display: grid; gap: 0.45rem; max-width: 28rem; }
  label { display: grid; grid-template-columns: 7rem 1fr; gap: 0.5rem; align-items: center; }
  .when { display: flex; gap: 0.35rem; }
  .check { grid-template-columns: 1fr; }
  .foot { margin-top: 0.8rem; }
  @media (max-width: 800px) { .split { grid-template-columns: 1fr; } }
</style>
