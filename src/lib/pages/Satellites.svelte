<script lang="ts">
  import WritesNote from "../components/WritesNote.svelte";
  // Satellites (manual chapter 28a; SAT-2, SAT-9, SAT-13, SAT-15, SAT-18, SAT-21, SAT-26, SAT-27): the satellites an
  // FM handheld can work, from data.ferritefw.dev (CelesTrak's elements, SatNOGS DB's transponders), your own from a
  // pasted TLE, and what the radio holds. A tick per satellite picks it for the radio (32 places); Write puts the
  // picked ones on it with its clock and the magnetic declination.
  import { satellites, ageDays, ageLevel, declText } from "../satellites.svelte";
  import { radio } from "../radio.svelte";
  import { loadCore, P, satNextPasses, type SatCustomTp, type SatPass, type SatRow, type SatTp } from "../core";
  import { RS44, twoWay } from "../satpicks";
  import SatMap from "../components/SatMap.svelte";
  import { library } from "../library.svelte";
  import { canLocate, here } from "../here";
  import { passShort } from "../satpass";

  let coreUp = $state(false);
  void loadCore().then(() => {
    coreUp = true;
    void satellites.loadFile();
  });
  let now = $state(Date.now() / 1000);
  $effect(() => {
    const t = setInterval(() => (now = Date.now() / 1000), 60_000);
    return () => clearInterval(t);
  });

  const connected = $derived(radio.phase === "connected");
  const supported = $derived(connected && coreUp && satellites.supported);
  $effect(() => {
    if (supported) satellites.ensure();
  });
  const busy = $derived(!!satellites.busy);
  const max = $derived(coreUp ? P.limits.sats : 32);
  const file = $derived(satellites.file);
  // SAT-23: the satellite shown on the map: picked in the map's menu or by a click on its row; to start, the top of
  // the list (the next over you)
  let shown = $state(0);
  const choices = $derived.by(() => {
    const seen = new Set<number>();
    const out: SatRow[] = [];
    for (const s of [...satellites.list, ...(satellites.held ?? [])]) if (!seen.has(s.id) && seen.add(s.id)) out.push(s);
    return out;
  });
  // SAT-23: passes over the Near me place, else over this computer (decision 398)
  let mine = $state<{ lat: number; lon: number } | null>(null);
  let locNote = $state("");
  $effect(() => {
    if (!library.place && !mine && !locNote && canLocate)
      here().then(
        (p) => (mine = p),
        (e) => (locNote = (e as Error).message),
      );
  });
  const place = $derived(library.place ?? mine);
  const placeNote = $derived(!place && canLocate && !locNote ? "Finding where you are…" : locNote);
  // each satellite's next pass (the tables' column), again each minute
  const next = $derived.by(() => {
    const m = new Map<number, SatPass | null>();
    if (!coreUp || !place || !choices.length) return m;
    const t = Math.floor(now);
    satNextPasses(choices.map((c) => c.record), t, place).forEach((p, i) => m.set(choices[i].id, p));
    return m;
  });
  const passCell = (id: number) => (next.has(id) ? passShort(next.get(id) ?? null, Math.floor(now)) : "–");
  // the orbit data's age, in words (the TLE epoch): passes drift as it ages
  const age = (s: SatRow) => {
    const d = ageDays(s.epoch, now);
    return d === 0 ? "today" : d === 1 ? "1 day" : `${d} days`;
  };
  const retryPlace = () => {
    locNote = "";
  };
  const show = (id: number) => {
    shown = id;
    document.querySelector('[aria-label="On the map"]')?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  };

  // One list (Alex, Nov 14, 2026: two lists confused): the file's satellites and yours (SAT-26), each with its tick
  // (SAT-27), then any the radio holds that the list doesn't (added in the terminal), each marked whether the radio
  // has it
  const heldIds = $derived(new Set((satellites.held ?? []).map((s) => s.id)));
  const pickedIds = $derived(new Set(satellites.pickedIds));
  const customIds = $derived(new Set(satellites.customRows.map((s) => s.id)));
  const rows = $derived.by(() => {
    const listed = satellites.list;
    const ids = new Set(listed.map((s) => s.id));
    const all = [...listed.map((s) => ({ s, only: false })), ...(satellites.held ?? []).filter((h) => !ids.has(h.id)).map((s) => ({ s, only: true }))];
    // by next pass (Alex): up now first (by when it sets), then the soonest; none within two days, or no place, last
    const key = (id: number) => {
      const p = next.get(id);
      return p ? (p.aos <= now ? p.los - 1e10 : p.aos) : Infinity;
    };
    return all.map((r, i) => ({ ...r, i })).sort((a, b) => key(a.s.id) - key(b.s.id) || a.i - b.i);
  });
  const onMap = $derived(
    choices.find((s) => s.id === shown) ?? rows[0]?.s ?? null,
  );
  // where the radio stands against the list
  const radioState = $derived.by(() => {
    if (!connected) return "Connect a radio to put your picks on it.";
    if (!satellites.held) return supported ? "Reading the radio's satellites…" : "This radio's firmware has no satellites over the link: update Ferrite.";
    const held = satellites.held;
    if (!held.length) return "The radio holds no satellites yet: Write puts your picks on it.";
    const listed = satellites.toWrite;
    const same = listed.length === held.length && listed.every((s) => heldIds.has(s.id));
    const stamp = satellites.info?.stamp ?? 0;
    if (same && file && stamp >= file.built) return `The radio has your picks (${held.length} satellites).`;
    if (same) return `The radio has your ${held.length} picks with older data: Write updates them${satellites.auto ? " (and the next connect does by itself)" : ""}.`;
    return `The radio holds ${held.length} satellites, not your picks: Write puts them on it${satellites.auto ? " (and the next connect does by itself)" : ""}.`;
  });

  const mhz = (hz: number) => (hz / 1e6).toFixed(3);
  const tpText = (t: SatTp) =>
    `${t.kind} ↓${mhz(t.down)}${t.up ? ` ↑${mhz(t.up)}` : " (receive only)"}${t.tone ? ` tone ${t.tone}` : ""}${t.arm ? ` (arm ${t.arm})` : ""}`;
  const ageTag = (s: SatRow) => ["green", "amber", "red"][ageLevel(s.id, s.epoch, now)];
  const pickBox = (s: SatRow, on: boolean, e: Event & { currentTarget: HTMLInputElement }) => {
    if (!satellites.pick(s.id, on)) e.currentTarget.checked = !on;
  };

  // SAT-26: your own satellite: a pasted TLE and its transmitters (no uplink: receive only)
  const blankTp = (): SatCustomTp => ({ desc: "", mode: "FM", down: "", up: "", tone: "" });
  let formOpen = $state(false);
  let editing = $state<number | null>(null);
  let tle = $state("");
  let short = $state("");
  let tps = $state<SatCustomTp[]>([blankTp()]);
  let formError = $state("");
  let customNote = $state("");
  const openForm = (id: number | null = null) => {
    const c = id === null ? null : satellites.customOf(id);
    editing = c ? id : null;
    tle = c?.tle ?? "";
    short = c?.short ?? "";
    tps = c ? c.tps.map((t) => ({ ...t })) : [blankTp()];
    formError = "";
    formOpen = true;
    queueMicrotask(() => document.querySelector('[aria-label="Your satellite"]')?.scrollIntoView({ behavior: "smooth", block: "nearest" }));
  };
  const saveForm = async () => {
    formError = "";
    try {
      const note = await satellites.saveCustom({ tle, short, tps: $state.snapshot(tps) }, editing);
      customNote = `${editing === null ? "Added" : "Saved"} your satellite.${note ? " " + note : ""}`;
      formOpen = false;
    } catch (e) {
      formError = (e as Error).message;
    }
  };
  const remove = (s: SatRow) => {
    satellites.removeCustom(s.id);
    customNote = `Removed ${s.short}.`;
  };
  const date = (t: number) => (t ? new Date(t * 1000).toISOString().slice(0, 16).replace("T", " ") + " UTC" : "never");
</script>

<div class="pg">
  <WritesNote />
  <div class="pg-bar" role="toolbar" aria-label="Satellites">
    <div class="grp">
      <button class="btn" disabled={!supported || busy} onclick={() => satellites.readRadio().catch(() => {})} title="Read the radio's satellites">Read from radio</button>
      <button
        class="btn primary"
        disabled={!supported || busy || !file || !satellites.toWrite.length || !!radio.writeRefusal}
        onclick={() => ((customNote = ""), satellites.write())}
        title="Write the satellite list to the radio, with its clock and the magnetic declination at its position">Write to radio</button
      >
    </div>
    <div class="grp">
      <button class="btn quiet" disabled={satellites.loadingFile} onclick={() => satellites.loadFile(true)} title="Fetch the satellite list again">Reload list</button>
      <button
        class="btn"
        disabled={satellites.rs44Busy}
        onclick={() => satellites.updateRs44()}
        title="Fetch RS-44's latest elements from CelesTrak and keep it on the radio with its 145.965/435.640 MHz FM transponder">Update RS-44</button
      >
    </div>
    <div class="grp">
      <label class="check" title="On each connect, a radio holding satellites gets fresh elements when the list is newer (at most once a day)">
        <input type="checkbox" checked={satellites.auto} onchange={(e) => (satellites.auto = e.currentTarget.checked)} />
        Keep satellites up to date
      </label>
      <label class="check" title="On each connect, the radio's clock is set from this computer (a radio loses its clock when switched off), unless it already has GPS time">
        <input type="checkbox" checked={satellites.setClock} onchange={(e) => (satellites.setClock = e.currentTarget.checked)} />
        Set the radio's clock on connect
      </label>
    </div>
  </div>

  <div class="pg-status" aria-live="polite" data-status>
    {#if satellites.busy}
      <span>{satellites.busy}…</span>
    {:else if satellites.loadingFile}
      <span>Loading the satellite list…</span>
    {:else if file}
      <span
        >List of {file.built_text}{satellites.fileKept ? " (the copy kept on this computer: the server couldn't be reached)" : ""}: {file.sats.length} satellites an FM handheld can work{satellites.customRows.length
          ? `, and ${satellites.customRows.length} of your own`
          : ""}.</span
      >
    {/if}
  </div>
  <div class="pg-status" data-k="radio-state"><span>{radioState}</span></div>
  {#if file || satellites.customRows.length}
    <div class="pg-status picks" data-k="picks">
      <span
        >Picked for the radio: <b>{satellites.pickedIds.length} of {max}</b>{satellites.picksChanged
          ? " (your picks)"
          : " (to start: the two-way satellites and your own; receive-only ones are off until you tick them)"}.</span
      >
      {#if satellites.picksChanged}<button class="btn quiet" onclick={() => satellites.resetPicks()} title="Pick the two-way satellites and your own again, following the list as it changes">Back to the default picks</button>{/if}
      <button class="btn quiet" onclick={() => openForm()} disabled={formOpen && editing === null}>Add your own satellite</button>
    </div>
  {/if}
  {#if satellites.pickNote}<div class="pg-banner" role="alert" data-k="pick-note">{satellites.pickNote}</div>{/if}
  {#if customNote}<div class="pg-banner ok" aria-live="polite" data-k="custom-note">{customNote}</div>{/if}
  {#if satellites.rs44Error}<div class="pg-banner" role="alert" data-k="rs44-error">{satellites.rs44Error}</div>{/if}
  {#if satellites.rs44Note}<div class="pg-banner ok" aria-live="polite" data-k="rs44-note">{satellites.rs44Note}</div>{/if}

  {#if formOpen}
    <section class="custom" aria-label="Your satellite">
      <h3>{editing === null ? "Add your own satellite" : "Edit your satellite"}</h3>
      <label class="field">
        <span>TLE: the name line, then lines 1 and 2</span>
        <textarea rows="3" spellcheck="false" bind:value={tle} aria-label="TLE" placeholder={"SO-50\n1 27607U 02058C   26304.82911449 ...\n2 27607  64.5527  66.1378 ..."}></textarea>
      </label>
      <label class="field">
        <span>Name on the radio (optional, 16 characters)</span>
        <input type="text" maxlength="16" bind:value={short} aria-label="Name on the radio" placeholder="the TLE's name" />
      </label>
      <table class="tbl tps" aria-label="Transmitters">
        <thead><tr><th>Mode</th><th>Downlink MHz</th><th>Uplink MHz</th><th>Tone Hz</th><th>Description</th><th></th></tr></thead>
        <tbody>
          {#each tps as t, k (k)}
            <tr>
              <td
                ><select bind:value={t.mode} aria-label="Mode {k + 1}"><option value="FM">FM</option><option value="APRS">APRS</option></select></td
              >
              <td><input type="text" inputmode="decimal" bind:value={t.down} aria-label="Downlink {k + 1}" placeholder="436.795" /></td>
              <td><input type="text" inputmode="decimal" bind:value={t.up} aria-label="Uplink {k + 1}" placeholder="none: receive only" /></td>
              <td><input type="text" inputmode="decimal" bind:value={t.tone} aria-label="Tone {k + 1}" placeholder="none" /></td>
              <td><input type="text" bind:value={t.desc} aria-label="Description {k + 1}" /></td>
              <td>{#if tps.length > 1}<button class="btn quiet" onclick={() => (tps = tps.filter((_, i) => i !== k))} aria-label="Remove transmitter {k + 1}">Remove</button>{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      <p class="sub small">
        With an uplink, 2 m and 70 cm only (144-148 and 430-440 MHz). No uplink: receive only, on any frequency the radio receives (64-630 and 756-1300 MHz; outside 2 m and 70 cm it needs Ferrite 0.9.9 on the radio). Up to five transmitters. Your satellite's elements
        aren't updated from the list: paste a fresh TLE when its data age turns amber.
      </p>
      {#if formError}<p class="problem" role="alert" data-k="custom-error">{formError}</p>{/if}
      <div class="row">
        <button class="btn" disabled={tps.length >= 5} onclick={() => (tps = [...tps, blankTp()])}>Add a transmitter</button>
        <button class="btn primary" onclick={saveForm}>{editing === null ? "Add" : "Save"}</button>
        <button class="btn quiet" onclick={() => (formOpen = false)}>Cancel</button>
      </div>
    </section>
  {/if}
  {#if satellites.fileError}<div class="pg-banner">{satellites.fileError}</div>{/if}
  {#if satellites.error}<div class="pg-banner">{satellites.error}</div>{/if}
  {#if satellites.notice}<div class="pg-banner ok" aria-live="polite">{satellites.notice}</div>{/if}

  {#if onMap && coreUp}
    <section aria-label="On the map">
      <SatMap sat={onMap} choices={rows.map((r) => r.s)} onpick={(id) => (shown = id)} {place} {placeNote} />
      <p class="sub small" data-k="pass-place">
        {#if place}
          Passes over {library.place ? "the Near me place" : "this computer's location"} ({place.lat.toFixed(2)}, {place.lon.toFixed(2)}).
        {:else if placeNote && placeNote !== "Finding where you are…"}
          No passes: {placeNote}
          {#if canLocate}<button class="btn quiet" onclick={retryPlace}>Try again</button>{/if}
        {:else if canLocate}
          Finding where you are, for the passes…
        {:else}
          No passes: set a place in Channels › Add channels › Near me.
        {/if}
      </p>
    </section>
  {/if}

  <section aria-label="Satellites">
    {#if rows.length}
      <div class="pg-scroll">
        <table class="tbl" aria-label="Satellites">
          <thead
            ><tr
              ><th title="Picked for the radio ({max} places)">Pick</th><th>Name</th><th>Next pass</th><th title="Whether the radio holds it">On the radio</th><th title="How old its orbit data is: passes drift as it ages">Data age</th><th>Transponders</th><th>NORAD</th></tr
            ></thead
          >
          <tbody>
            {#each rows as { s, only } (s.id)}
              <tr class="pickable" class:shown={onMap?.id === s.id} data-sat={s.id} title="Show on the map" onclick={() => show(s.id)}>
                <td class="pick" onclick={(e) => e.stopPropagation()}
                  >{#if !only}{#if s.id === RS44}<input
                        type="checkbox"
                        aria-label="Pick {s.short}"
                        checked
                        disabled
                        title="RS-44 stays on the radio: the RS44 screen needs it"
                      />{:else}<input
                        type="checkbox"
                        aria-label="Pick {s.short}"
                        checked={pickedIds.has(s.id)}
                        onchange={(e) => pickBox(s, e.currentTarget.checked, e)}
                      />{/if}{/if}</td
                >
                <td
                  ><span class="nm">{s.short}</span>{#if customIds.has(s.id)}<span class="tag blue dim-tag">yours</span>{:else if s.status !== "active" && !only}<span class="tag dim-tag"
                      >{s.status}</span
                    >{/if}{#if !only && !twoWay(s)}<span class="tag dim-tag">receive only</span>{/if}{#if s.name !== s.short}<span class="full sub small">{s.name}</span>{/if}{#if customIds.has(s.id)}<span
                      class="mine"
                      >{#if s.id === RS44}<button class="btn quiet" disabled title="RS-44 is pinned: use Update RS-44">Edit</button><button
                          class="btn quiet"
                          disabled
                          title="RS-44 is pinned: use Update RS-44">Remove</button
                        >{:else}<button class="btn quiet" onclick={(e) => (e.stopPropagation(), openForm(s.id))}>Edit</button><button
                          class="btn quiet"
                          onclick={(e) => (e.stopPropagation(), remove(s))}>Remove</button
                        >{/if}</span
                    >{/if}</td
                >
                <td class="nowrap pass" class:up={next.get(s.id)?.aos !== undefined && next.get(s.id)!.aos <= now}>{passCell(s.id)}</td>
                <td class="nowrap onradio" class:yes={heldIds.has(s.id)}
                  >{!satellites.held ? "–" : only ? "only there" : heldIds.has(s.id) ? "yes" : "not yet"}</td
                >
                <td class="nowrap"><span class={`tag ${ageTag(s)}`} title="Orbit data from {date(s.epoch)}: amber past 7 days (3 for the ISS), red past 30">{age(s)}</span></td>
                <td>{s.tps.map(tpText).join(" · ")}{#if s.dropped}<span class="sub small"> (+{s.dropped} the radio can't use)</span>{/if}</td>
                <td class="num dim">{s.id}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if connected && satellites.held}
        <p class="sub small" data-radio-info>
          On the radio: {satellites.held.length} of {max} satellites · declination {declText(satellites.info?.decl ?? null)} · list of {satellites.info?.stamp
            ? new Date(satellites.info.stamp * 1000).toISOString().slice(0, 10)
            : "unknown"} · written {date(satellites.info?.written ?? 0)} · radio clock {satellites.clock?.now ? `${date(satellites.clock.now)} (${satellites.clock.source === "GPS" ? "GPS" : "set"})` : "not set"}
        </p>
      {/if}
      <p class="sub small">
        Tick the satellites to put on the radio: it keeps {max}. Click a satellite to show it on the map. Only 2 m and 70 cm FM and APRS transponders are listed: the radio works nothing else. Data age: how old its orbit
        data is; passes drift as it ages, and Reload list fetches fresh data. Writing keeps each satellite's own settings on the radio (trim, FD/HD, transponder, power).
      </p>
      {#if file}<p class="dim small">{file.attribution} {file.licence}.</p>{/if}
    {:else if !satellites.fileError}
      <p class="sub">Loading…</p>
    {/if}
  </section>
</div>

<style>
  .small {
    font-size: 12px;
  }
  .check {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    font-size: 13px;
    cursor: pointer;
  }
  td.onradio {
    color: var(--sub);
  }
  td.onradio.yes {
    color: var(--green);
  }
  .dim-tag {
    margin-left: 6px;
    font-size: 11px;
    color: var(--sub);
  }
  .nm {
    white-space: nowrap;
  }
  td.pass.up {
    color: var(--green);
  }
  tr.pickable {
    cursor: pointer;
  }
  tr.pickable:hover td {
    background: var(--raised);
  }
  tr.shown td {
    box-shadow: inset 0 -1px 0 var(--blue);
  }
  tr.shown .nm {
    color: var(--blue);
  }
  .full {
    display: block;
  }
  td.pick {
    width: 1%;
  }
  .picks {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .mine {
    display: inline-flex;
    gap: 4px;
    margin-left: 6px;
  }
  .mine .btn {
    padding: 2px 8px;
    font-size: 12px;
  }
  .custom {
    border: 1px solid var(--line);
    border-radius: 6px;
    padding: 12px;
    margin: 8px 0;
  }
  .custom h3 {
    margin: 0;
    font-size: 14px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 10px;
  }
  .field > span {
    color: var(--sub);
    font-size: 11px;
  }
  .custom textarea {
    font-family: inherit;
    font-size: 12px;
    white-space: pre;
    overflow-x: auto;
  }
  .custom input[type="text"] {
    width: 100%;
    min-width: 70px;
  }
  .tps {
    margin-top: 10px;
  }
  .row {
    display: flex;
    gap: 8px;
    margin-top: 10px;
    flex-wrap: wrap;
  }
  .problem {
    color: var(--red);
    margin: 8px 0 0;
  }
  .pg-banner.ok {
    border-color: var(--green);
    color: var(--text);
  }
</style>
