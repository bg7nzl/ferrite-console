<script lang="ts">
  // FTX QSOs kept on the radio. Read copies the whole log; edits stay here until Write, which clears the radio's
  // log and writes this list back, oldest first. Export ADI is this list, not a second read; RS-44's transponder pair
  // comes from the radio's own satellite list.
  import { radio } from "../radio.svelte";
  import { ftxlog, freqOf, mhzOf, unixOf, utcFields, type FtxQso } from "../ftxlog.svelte";
  import { ftxCheck, loadCore } from "../core";

  let coreUp = $state(false);
  void loadCore().then(() => (coreUp = true));
  let picked = $state(0);
  const connected = $derived(radio.phase === "connected");
  const row = $derived(ftxlog.rows[picked]);
  const problem = $derived(coreUp && row ? ftxCheck(row) : "");
  const unset = $derived(ftxlog.rows.some((q) => q.mode === 15));
  const exportWhy = $derived(
    unset
      ? "Set FT8 or FT4 on each unset record and write it back before exporting."
      : ftxlog.pending
        ? "Write the records back before exporting."
        : "",
  );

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
    </div>
    <span class="dim">{ftxlog.busy || ftxlog.notice}{ftxlog.pending ? " · unwritten" : ""}</span>
  </div>
  {#if ftxlog.error}<p class="problem" role="alert">{ftxlog.error}</p>{/if}
  {#if !connected}<p class="dim">Connect to read the radio's FTX records. Export ADI uses the list here.</p>{/if}

  <div class="split">
    <ul class="log" aria-label="FTX records">
      {#each ftxlog.rows as q, i (i)}
        <li>
          <button class="row" class:on={i === picked} onclick={() => (picked = i)}>
            <span class="mono">{q.peerCall || "(call)"}</span>
            <span class="dim">{mhzOf(q.freq)}</span>
            <span class="dim">{q.doubtful ? "unconfirmed" : "confirmed"}</span>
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
          <select class="mono" value={String(row.mode)} onchange={(e) => ftxlog.patch(picked, { mode: Number(e.currentTarget.value) })}>
            {#if row.mode === 15}
              <option value="15">Unknown</option>
            {:else if row.mode > 1}
              <option value={String(row.mode)}>{row.mode}</option>
            {/if}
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
        <label><span>MHz</span><input class="mono" value={mhzOf(row.freq)} onchange={(e) => ftxlog.patch(picked, { freq: freqOf(e.currentTarget.value) })} /></label>
        <label><span>Their grid</span><input class="mono" maxlength="4" value={row.peerGrid} onchange={(e) => ftxlog.patch(picked, { peerGrid: e.currentTarget.value })} /></label>
        <label><span>My grid</span><input class="mono" maxlength="4" value={row.myGrid} onchange={(e) => ftxlog.patch(picked, { myGrid: e.currentTarget.value })} /></label>
        <label><span>RST sent</span><input class="mono" value={row.rstSent ?? ""} onchange={(e) => ftxlog.patch(picked, { rstSent: rst(e.currentTarget.value) })} /></label>
        <label><span>RST rcvd</span><input class="mono" value={row.rstRcvd ?? ""} onchange={(e) => ftxlog.patch(picked, { rstRcvd: rst(e.currentTarget.value) })} /></label>
        <label><span>Stage</span><input class="mono" value={row.stage} onchange={(e) => ftxlog.patch(picked, { stage: Number(e.currentTarget.value) || 0 })} /></label>
        <label><span>TX Hz</span><input class="mono" value={row.txHz} onchange={(e) => ftxlog.patch(picked, { txHz: Number(e.currentTarget.value) || 0 })} /></label>
        <label><span>RX Hz</span><input class="mono" value={row.rxHz} onchange={(e) => ftxlog.patch(picked, { rxHz: Number(e.currentTarget.value) || 0 })} /></label>
        <label class="check"><input type="checkbox" checked={!row.doubtful} onchange={(e) => ftxlog.patch(picked, { doubtful: !e.currentTarget.checked })} /> Confirmed</label>
        <button class="btn danger" type="button" onclick={() => { ftxlog.remove(picked); picked = Math.max(0, picked - 1); }}>Delete</button>
      </form>
    {/if}
  </div>
  <p class="dim foot">Write replaces the whole log on the radio. A record the radio saved and this list no longer has is deleted. An unset mode is 15. Choose FT8 or FT4 and write that back before Export ADI. An RS-44 QSO (FT4 on one of RS-44's downlink dials) exports as a satellite QSO: the uplink in FREQ and BAND, the downlink in FREQ_RX and BAND_RX.</p>
</div>

<style>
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
