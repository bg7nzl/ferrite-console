<script lang="ts">
  // FTX › Settings: the radio's Hold-OK FTX settings (Grid, TX offset, Hold offset, Power, Modulation) via
  // `what::FT8_CFG`.
  import { radio } from "../radio.svelte";
  import { ftxcfg } from "../ftxcfg.svelte";
  import { ftxCfgCheck, loadCore } from "../core";

  let coreUp = $state(false);
  void loadCore().then(() => (coreUp = true));
  const connected = $derived(radio.phase === "connected");
  const problem = $derived(coreUp && ftxcfg.cfg ? ftxCfgCheck(ftxcfg.cfg) : "");

  let autoRead = false;
  $effect(() => {
    if (connected && !ftxcfg.cfg && !ftxcfg.busy && !autoRead) {
      autoRead = true;
      void ftxcfg.read();
    }
    if (!connected) {
      autoRead = false;
      ftxcfg.forget();
    }
  });

  async function read() {
    if (ftxcfg.pending && !confirm("Read from the radio and drop the unwritten edits?")) return;
    await ftxcfg.read();
  }
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="FTX settings">
    <div class="grp">
      <button class="btn" disabled={!connected || !!ftxcfg.busy} onclick={read}>Read</button>
      <button class="btn primary" disabled={!connected || !!ftxcfg.busy || !ftxcfg.pending || !!problem} onclick={() => ftxcfg.write()}>Write</button>
      <button class="btn quiet" disabled={!ftxcfg.pending || !!ftxcfg.busy} onclick={() => ftxcfg.revert()}>Undo</button>
    </div>
    <span class="dim">{ftxcfg.busy || ftxcfg.notice}{ftxcfg.pending ? " · unwritten" : ""}</span>
  </div>
  {#if ftxcfg.error}<p class="problem" role="alert">{ftxcfg.error}</p>{/if}
  {#if !connected}<p class="dim">Connect to read and edit the radio's FTX settings.</p>{/if}

  {#if ftxcfg.cfg}
    {@const c = ftxcfg.cfg}
    <form class="form" onsubmit={(e) => e.preventDefault()}>
      {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
      <label>
        <span>Grid</span>
        <input
          class="mono"
          maxlength="6"
          placeholder="Auto (GPS)"
          value={c.grid}
          oninput={(e) => ftxcfg.patch({ grid: e.currentTarget.value })}
        />
        <span class="hint dim">4 or 6 char Maidenhead locator (e.g. OL63), or blank for Auto (GPS / fixed position).</span>
      </label>

      <label>
        <span>TX offset (Hz)</span>
        <input
          class="mono"
          type="number"
          min="100"
          max="2600"
          step="50"
          value={c.txHz}
          oninput={(e) => ftxcfg.patch({ txHz: Number(e.currentTarget.value) || 0 })}
        />
        <span class="hint dim">Base audio tone (100–2600 Hz; default 1500 Hz).</span>
      </label>

      <label>
        <span>Hold offset</span>
        <select value={c.holdTx ? "1" : "0"} onchange={(e) => ftxcfg.patch({ holdTx: e.currentTarget.value === "1" })}>
          <option value="0">Off (follow reply Hz)</option>
          <option value="1">On (hold TX offset)</option>
        </select>
        <span class="hint dim">Off matches the station you reply to; On keeps TX offset fixed.</span>
      </label>

      <label>
        <span>Power</span>
        <select value={String(c.power)} onchange={(e) => ftxcfg.patch({ power: Number(e.currentTarget.value) })}>
          <option value="0">Low</option>
          <option value="1">Mid</option>
          <option value="2">High</option>
        </select>
        <span class="hint dim">FTX TX power on 18 MHz and up.</span>
      </label>

      <label>
        <span>Modulation</span>
        <select value={String(c.shape)} onchange={(e) => ftxcfg.patch({ shape: Number(e.currentTarget.value) })}>
          <option value="0">FSK</option>
          <option value="1">GFSK-1</option>
          <option value="2">GFSK-2</option>
        </select>
        <span class="hint dim">FSK steps the carrier to each tone; GFSK keeps one carrier and smooths the tones.</span>
      </label>
    </form>
  {/if}
  <p class="dim foot">Callsign and UTC clock are radio-wide settings (see Radio Settings and the clock sync).</p>
</div>

<style>
  .form {
    display: grid;
    gap: 0.85rem;
    max-width: 34rem;
  }
  label {
    display: grid;
    grid-template-columns: 8.5rem 1fr;
    gap: 0.25rem 0.75rem;
    align-items: center;
  }
  .hint {
    grid-column: 2;
    font-size: 12px;
  }
  .foot {
    margin-top: 1rem;
    font-size: 12px;
  }
  @media (max-width: 640px) {
    label {
      grid-template-columns: 1fr;
    }
    .hint {
      grid-column: 1;
    }
  }
</style>
