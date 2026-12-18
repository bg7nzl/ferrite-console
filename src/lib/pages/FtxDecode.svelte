<script lang="ts">
  // FTX › Decoder log: the sent and received messages the radio's FTX decoder kept (`what::FTX_LOG`), newest first.
  // Read only: Read fetches the status (held / lost / capacity) and the records, shown page by page by index.
  import { radio } from "../radio.svelte";
  import { ftxdecode, modeName } from "../ftxdecode.svelte";
  import { loadCore } from "../core";

  let coreUp = $state(false);
  void loadCore().then(() => (coreUp = true));
  const connected = $derived(radio.phase === "connected");
  const PAGE = 50;
  let pageNo = $state(0);
  const pages = $derived(Math.max(1, Math.ceil(ftxdecode.rows.length / PAGE)));
  const shown = $derived(ftxdecode.rows.slice(pageNo * PAGE, (pageNo + 1) * PAGE));
  const status = $derived(ftxdecode.status);

  $effect(() => {
    if (pageNo >= pages) pageNo = pages - 1;
  });
  $effect(() => {
    if (!connected) ftxdecode.status = null;
  });
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="FTX decoder log">
    <div class="grp">
      <button class="btn" disabled={!connected || !!ftxdecode.busy} onclick={() => { pageNo = 0; void ftxdecode.read(); }}>Read</button>
      <button class="btn" disabled={!coreUp || !ftxdecode.rows.length} onclick={() => ftxdecode.exportCsv()} title="The records read, as a CSV file">Export CSV</button>
      <button class="btn" disabled={!coreUp || !ftxdecode.rows.length} onclick={() => ftxdecode.exportJson()} title="The records read, as a JSON file">Export JSON</button>
    </div>
    <span class="dim">{ftxdecode.busy || ftxdecode.notice}</span>
  </div>
  {#if ftxdecode.error}<p class="problem" role="alert">{ftxdecode.error}</p>{/if}
  {#if !connected}<p class="dim">Connect to read the radio's FTX decoder log.</p>{/if}

  <div class="pg-status" aria-live="polite" data-status>
    {#if ftxdecode.busy}
      <span>{ftxdecode.busy}…</span>
    {:else if status}
      <span>
        {status.held} of {status.capacity} held{status.lost ? ` · ${status.lost} lost` : ""}{ftxdecode.rows.length ? ` · ${ftxdecode.rows.length} read` : ""}.
      </span>
    {:else if connected}
      <span>Press Read to see the FTX decoder log.</span>
    {/if}
  </div>

  {#if ftxdecode.rows.length}
    <div class="pg-bar pager" role="toolbar" aria-label="Pages">
      <div class="grp">
        <button class="btn quiet" disabled={pageNo === 0} onclick={() => (pageNo = Math.max(0, pageNo - 1))}>Previous</button>
        <button class="btn quiet" disabled={pageNo + 1 >= pages} onclick={() => (pageNo = Math.min(pages - 1, pageNo + 1))}>Next</button>
      </div>
      <span class="dim">Page {pageNo + 1} of {pages} · index {pageNo * PAGE}–{Math.min(ftxdecode.rows.length, (pageNo + 1) * PAGE) - 1}</span>
    </div>
    <div class="pg-scroll">
      <table class="tbl" aria-label="FTX decoder log">
        <thead>
          <tr>
            <th>#</th>
            <th>UTC slot</th>
            <th>Dir</th>
            <th>Mode</th>
            <th>Frequency (Hz)</th>
            <th>dt (ms)</th>
            <th>Offset (Hz)</th>
            <th>Text</th>
          </tr>
        </thead>
        <tbody>
          {#each shown as r (r.index)}
            <tr>
              <td class="mono">{r.index}</td>
              <td class="mono">{r.utc_slot}</td>
              <td>{r.is_rx ? "RX" : "TX"}</td>
              <td>{modeName(r.mode)}</td>
              <td class="mono">{r.freq}</td>
              <td class="mono">{r.dt}</td>
              <td class="mono">{r.offset}</td>
              <td class="mono">{r.text}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else if connected && !ftxdecode.busy}
    <p class="dim">No records read yet.</p>
  {/if}
</div>

<style>
  .pager { margin-top: 0; }
  .problem { margin: 10px 0 0; padding: 6px 10px; border: 1px solid var(--red); border-radius: 6px; color: var(--red); }
</style>
