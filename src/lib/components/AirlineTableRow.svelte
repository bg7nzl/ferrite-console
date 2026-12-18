<script lang="ts">
  // ACARS-6.1 (ferrite decision 495): the radio's airline table beside data.ferritefw.dev's latest list, in Radio
  // Settings' ACARS group, with a button that writes the latest list over the cable (as an update's parts go: the
  // radio restarts with it). The state and the writes are airlines.svelte.ts's.
  import { airlines } from "../airlines.svelte";
  import { radio } from "../radio.svelte";

  const connected = $derived(radio.phase === "connected");
  const cable = $derived(connected && radio.kind === "cable");
  const count = (t: { rows: number } | null | undefined) => (t === undefined ? "–" : t ? `${t.rows} airlines` : "none");

  // Read both sides once connected (again after a reconnect).
  let asked = false;
  $effect(() => {
    if (connected && !asked) {
      asked = true;
      void airlines.refresh();
    }
    if (!connected) asked = false;
  });

  const why = $derived(
    !connected
      ? "Connect the radio to see its table."
      : !cable
        ? "Writing it needs the cable (Bluetooth can't write it)."
        : airlines.same
          ? "The radio has the latest list."
          : !airlines.latest
            ? "The latest list hasn't loaded."
            : "",
  );
</script>

<div class="air" data-k="airline-table">
  <div class="line">
    <span class="name">Airline table</span>
    <span class="vals">
      <span>On the radio: <b data-k="airline-radio">{count(airlines.radioTable)}</b></span>
      <span>Latest: <b data-k="airline-latest">{count(airlines.latest ?? undefined)}</b>{airlines.latestKept ? " (kept copy, offline)" : ""}</span>
    </span>
    <button
      class="btn"
      disabled={!!airlines.busy || !cable || !airlines.latest || airlines.same}
      title={why || "Writes data.ferritefw.dev's latest list to the radio; it restarts with it"}
      onclick={() => airlines.update()}>Update airline table</button
    >
  </div>
  <p class="note">
    {#if airlines.busy}{airlines.busy}{:else if airlines.error}<span class="err">{airlines.error}</span>{:else}Names the airline on ACARS messages (Tools › ACARS). Every Cementite update carries the list too. {why}{/if}
  </p>
</div>

<style>
  .air {
    margin-top: 8px;
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--surface);
    padding: 8px 14px;
    font-size: 13px;
  }
  .line {
    display: grid;
    grid-template-columns: 1fr auto auto;
    align-items: center;
    gap: 4px 16px;
  }
  .vals {
    display: flex;
    gap: 16px;
    color: var(--sub);
    flex-wrap: wrap;
  }
  .vals b {
    color: var(--text);
    font-weight: 500;
  }
  .note {
    margin: 4px 0 0;
    color: var(--dim);
    font-size: 12px;
  }
  .err {
    color: var(--red);
  }
  @media (max-width: 700px) {
    .line {
      grid-template-columns: 1fr;
    }
  }
</style>
