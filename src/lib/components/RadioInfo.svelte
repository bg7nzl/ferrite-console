<script lang="ts">
  // What the radio said about itself: HELLO and INFO (firmware, build, callsign, the unique ID: LINK-35, LINK-35.1),
  // then the Clock block (FR-3/FR-4/FR-8/§7): read-only measurement, GPS protection/age, and the explicit one-shot
  // "Use computer time" override. The measurement state lives in clock.svelte.ts; formatting is pure in clock.ts.
  import { radio } from "../radio.svelte";
  import { clock } from "../clock.svelte";
  import {
    GPS_PROTECTION_ONLY_NOTE,
    GPS_SOURCE_NOTE,
    LINK_UNCERTAINTY_NOTE,
    MANUAL_TAKEOVER_NOTE,
    formatAge,
    formatDelayMs,
    formatOffset,
    formatSetSuccess,
    formatUncertainty,
    formatUtcMs,
    gpsProtectionText,
    overrideDisabledReason,
    radioTimeAtMeasurement,
    refreshDisabledReason,
    selectedSample,
    sourceLabel,
  } from "../clock";

  let copied = $state(false);
  async function copyId() {
    if (!radio.info?.uid_text) return;
    try {
      await navigator.clipboard.writeText(radio.info.uid_text);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      /* no clipboard */
    }
  }

  const build = $derived(radio.info?.build ?? radio.hello?.build ?? null);
  const link = $derived(
    radio.kind === "cable" && radio.baud ? `${radio.label}, ${radio.baud} baud` : radio.label,
  );

  const connected = $derived(radio.phase === "connected" && clock.link !== null);
  const measurement = $derived(clock.measurement);
  const offset = $derived(
    measurement && measurement.clock_valid && measurement.offset_ms !== null
      ? formatOffset(measurement.offset_ms, measurement.uncertainty_ms)
      : null,
  );
  const radioTime = $derived(measurement ? radioTimeAtMeasurement(measurement) : null);
  const sample = $derived(measurement ? selectedSample(measurement) : null);
  const protectedByGps = $derived(measurement?.protected === true || clock.refusal !== "");
  const gpsAgeMs = $derived(clock.refusalAgeMs ?? measurement?.gps_age_ms ?? null);
  const actions = $derived({
    connected,
    unsupported: clock.unsupported,
    measuring: clock.measuring,
    setting: clock.setting,
    protectedByGps,
    gpsAgeMs,
  });
  const overrideReason = $derived(overrideDisabledReason(actions));
  const refreshReason = $derived(refreshDisabledReason(actions));
</script>

<div class="card">
  <div class="label">Radio</div>
  {#if radio.info}
    <dl>
      <dt>Firmware</dt>
      <dd>{radio.info.firmware}</dd>
      <dt>Build</dt>
      <dd>
        {build ? build.name : "not given"}{#if build?.unofficial}<span
            class="tag dry"
            title="Not an official FerriteFW release (SELF-5.1)">Unofficial firmware</span>{/if}{#if build?.bench}<span class="tag">bench</span>{/if}{#if build?.dry}<span
            class="tag dry"
            title="Dry TX on: the PA drive held at 0 (TX-48)">dry TX</span
          >{/if}
      </dd>
      <dt>Callsign</dt>
      <dd>{radio.info.callsign || "–"}</dd>
      <dt>Unique ID</dt>
      <dd>
        {#if radio.info.uid_text}
          <button class="uid" onclick={copyId} title="Copy">{radio.info.uid_text}</button>
          {#if copied}<span class="ok">copied</span>{/if}
        {:else}
          not given
        {/if}
      </dd>
      <dt>Holds</dt>
      <dd>{radio.info.channels} channels, {radio.info.zones} zones, {radio.info.presets} presets</dd>
      <dt>Link</dt>
      <dd>{link} · protocol {radio.hello?.protocol ?? "?"}</dd>
    </dl>
  {:else}
    <p class="none">Not connected.</p>
  {/if}

  <section class="clock" data-clock aria-label="Clock">
    <div class="label">Clock</div>
    {#if !connected}
      <p class="none">Not connected. Connect a radio to measure or set its clock.</p>
    {:else if clock.unsupported}
      <p class="status" data-clock-status>Unsupported precise clock measurement</p>
    {:else}
      {#if clock.setting}
        <p class="meta" role="status" data-clock-busy>Setting the radio's clock…</p>
      {:else if clock.measuring}
        <p class="meta" role="status" data-clock-busy>Measuring the radio's clock…</p>
      {/if}
      {#if clock.measureError}
        <p class="err" role="alert" data-clock-error>{clock.measureError}</p>
      {/if}
      {#if clock.refusal}
        <p class="err" role="alert" data-clock-refusal>{clock.refusal}</p>
      {/if}
      {#if clock.setError}
        <p class="err" role="alert" data-clock-error>{clock.setError}</p>
      {/if}
      {#if clock.setAnswer}
        <p class="ok" role="status" data-clock-set>{formatSetSuccess(clock.setAnswer)}</p>
      {/if}

      {#if measurement}
        <dl class="clockdl">
          <dt>Status</dt>
          <dd data-clock-status>
            {sourceLabel(measurement.clock_valid, measurement.source)}{#if measurement.clock_valid && measurement.source === 1 && measurement.gps_age_ms !== null}{" "}
              · last valid GPS report {formatAge(measurement.gps_age_ms)} ago{/if}{#if measurement.protected} · protected{/if}{#if measurement.clock_valid && measurement.source === 2}{" "}
              · GPS takes over on its next valid RMC report{/if}
          </dd>
          {#if radioTime}
            <dt>Radio time (T2 → T3)</dt>
            <dd data-clock-radio-time>{radioTime.t2} → {radioTime.t3}</dd>
          {/if}
          {#if offset}
            <dt>Offset</dt>
            <dd data-clock-offset>{offset.summary}</dd>
          {:else}
            <dt>Offset</dt>
            <dd data-clock-offset>Not calculated while the radio's clock is not set.</dd>
          {/if}
          <dt>Measured</dt>
          <dd data-clock-measured>{formatUtcMs(measurement.measured_at_ms)}</dd>
          <dt>Link</dt>
          <dd data-clock-link>
            Round-trip delay {formatDelayMs(measurement.delay_ms)} · link measurement uncertainty {formatUncertainty(measurement.uncertainty_ms)} (delay / 2)
          </dd>
          <dt>GPS</dt>
          <dd data-clock-gps>{gpsProtectionText(measurement.protected, measurement.gps_age_ms)}</dd>
        </dl>
        <p class="sub" data-clock-uncertainty-note>{LINK_UNCERTAINTY_NOTE}</p>
        {#if measurement.clock_valid && measurement.source === 1}
          <p class="sub" data-clock-gps-note>{GPS_SOURCE_NOTE}</p>
        {/if}
        {#if measurement.clock_valid && measurement.source === 2}
          <p class="note" data-clock-manual>{MANUAL_TAKEOVER_NOTE}</p>
        {/if}
        <p class="sub" data-clock-protection-note>{GPS_PROTECTION_ONLY_NOTE}</p>
        {#if offset || sample}
          <details class="precise" data-clock-precise>
            <summary>Precise values</summary>
            {#if offset}<p>Offset (radio − computer): {offset.exact}</p>{/if}
            <p>
              Delay {formatDelayMs(measurement.delay_ms)} ({measurement.delay_ms.toFixed(3)} ms); uncertainty
              {formatUncertainty(measurement.uncertainty_ms)} ({measurement.uncertainty_ms.toFixed(3)} ms)
            </p>
            {#if sample}
              <p>
                Selected sample {measurement.selected + 1} of {measurement.samples.length}: T2 tick {sample.t2_tick}, T3 tick {sample.t3_tick}
              </p>
            {/if}
          </details>
        {/if}
      {:else if !clock.measuring && !clock.measureError}
        <p class="none">No measurement yet.</p>
      {/if}
    {/if}

    <div class="actions">
      <button
        class="btn"
        data-clock-refresh
        disabled={!!refreshReason}
        title={refreshReason || "Measure the radio's clock again (read-only)"}
        onclick={() => clock.refresh()}>Refresh</button
      >
      <button
        class="btn"
        data-clock-override
        disabled={!!overrideReason}
        title={overrideReason || "Set the radio's clock to this computer's time once, after re-measuring"}
        onclick={() => clock.override()}>Use computer time</button
      >
    </div>
    {#if overrideReason}
      <p class="sub reason" data-clock-reason>{overrideReason}</p>
    {/if}
  </section>
</div>

<style>
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 14px;
    margin: 10px 0 0;
  }
  dt {
    color: var(--sub);
  }
  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .uid {
    background: none;
    border: 0;
    padding: 0;
    cursor: copy;
    font-weight: 700;
    letter-spacing: 0.04em;
  }
  .uid:hover {
    color: var(--blue);
  }
  .tag {
    margin-left: 8px;
    font-size: 11px;
    border: 1px solid var(--line);
    border-radius: 4px;
    padding: 0 5px;
    color: var(--sub);
  }
  .tag.dry {
    color: var(--amber);
    border-color: var(--amber);
  }
  .ok {
    margin-left: 8px;
    color: var(--green);
    font-size: 12px;
  }
  .clock .ok {
    margin: 0;
  }
  .none {
    margin: 8px 0 0;
    color: var(--sub);
  }
  .clock {
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .clock .label {
    margin: 0;
  }
  .clockdl {
    margin: 0;
    gap: 4px 14px;
    font-size: 13px;
  }
  .status {
    margin: 0;
    font-weight: 500;
  }
  .meta {
    margin: 0;
    color: var(--sub);
    font-size: 12px;
  }
  .err {
    margin: 0;
    color: var(--red);
    font-size: 12px;
  }
  .sub {
    margin: 0;
    color: var(--sub);
    font-size: 12px;
  }
  .note {
    margin: 0;
    color: var(--amber);
    font-size: 12px;
  }
  .reason {
    margin: 0;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .precise {
    font-size: 12px;
    color: var(--sub);
  }
  .precise summary {
    cursor: pointer;
  }
  .precise p {
    margin: 4px 0 0;
    overflow-wrap: anywhere;
  }
</style>
