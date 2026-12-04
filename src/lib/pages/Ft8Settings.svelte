<script lang="ts">
  // FT8 › Settings: the radio's Hold-OK FT8 settings (Grid, TX offset, Hold offset, Power) via `what::FT8_CFG`.
  import { radio } from "../radio.svelte";
  import { ft8cfg } from "../ft8cfg.svelte";
  import { ft8CfgCheck, loadCore } from "../core";

  let coreUp = $state(false);
  void loadCore().then(() => (coreUp = true));
  const connected = $derived(radio.phase === "connected");
  const problem = $derived(coreUp && ft8cfg.cfg ? ft8CfgCheck(ft8cfg.cfg) : "");

  let autoRead = false;
  $effect(() => {
    if (connected && !ft8cfg.cfg && !ft8cfg.busy && !autoRead) {
      autoRead = true;
      void ft8cfg.read();
    }
    if (!connected) {
      autoRead = false;
      ft8cfg.forget();
    }
  });

  async function read() {
    if (ft8cfg.pending && !confirm("Read from the radio and drop the unwritten edits?")) return;
    await ft8cfg.read();
  }
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="FT8 settings">
    <div class="grp">
      <button class="btn" disabled={!connected || !!ft8cfg.busy} onclick={read}>Read</button>
      <button class="btn primary" disabled={!connected || !!ft8cfg.busy || !ft8cfg.pending || !!problem} onclick={() => ft8cfg.write()}>Write</button>
      <button class="btn quiet" disabled={!ft8cfg.pending || !!ft8cfg.busy} onclick={() => ft8cfg.revert()}>Undo</button>
    </div>
    <span class="dim">{ft8cfg.busy || ft8cfg.notice}{ft8cfg.pending ? " · unwritten" : ""}</span>
  </div>
  {#if ft8cfg.error}<p class="problem" role="alert">{ft8cfg.error}</p>{/if}
  {#if !connected}<p class="dim">Connect to read and edit the radio's FT8 settings.</p>{/if}

  {#if ft8cfg.cfg}
    {@const c = ft8cfg.cfg}
    <form class="form" onsubmit={(e) => e.preventDefault()}>
      {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
      <label>
        <span>Grid</span>
        <input
          class="mono"
          maxlength="6"
          placeholder="Auto (GPS)"
          value={c.grid}
          oninput={(e) => ft8cfg.patch({ grid: e.currentTarget.value })}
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
          oninput={(e) => ft8cfg.patch({ txHz: Number(e.currentTarget.value) || 0 })}
        />
        <span class="hint dim">Base audio tone (100–2600 Hz; default 1500 Hz).</span>
      </label>

      <label>
        <span>Hold offset</span>
        <select value={c.holdTx ? "1" : "0"} onchange={(e) => ft8cfg.patch({ holdTx: e.currentTarget.value === "1" })}>
          <option value="0">Off (follow reply Hz)</option>
          <option value="1">On (hold TX offset)</option>
        </select>
        <span class="hint dim">Off matches the station you reply to; On keeps TX offset fixed.</span>
      </label>

      <label>
        <span>Power</span>
        <select value={String(c.power)} onchange={(e) => ft8cfg.patch({ power: Number(e.currentTarget.value) })}>
          <option value="0">Low</option>
          <option value="1">Mid</option>
          <option value="2">High</option>
        </select>
        <span class="hint dim">FT8 TX power on 18 MHz and up.</span>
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
