<script lang="ts">
  // APRS › Map: the heard stations with a position, and the radio's own, on OpenStreetMap (Leaflet from a pinned CDN
  // version; the tiles attributed on the map). Live with the heard list's events. `?call=` centres a station,
  // `?at=lat,lon` a place (the Event Log's positions), `?wp=name` a waypoint. Otherwise it centres on you: the radio's
  // own position, or the browser's location when the radio has none (asked once; refused or unavailable falls back
  // to the stations). The radio's waypoints (GPS-10, as APRS › Waypoints holds them, unwritten edits too) are a layer
  // of their own, switched on and off here (remembered on this computer).
  import { untrack } from "svelte";
  import { aprs, ago, compass, distance, distText } from "../aprs.svelte";
  import { beaconlog } from "../beaconlog.svelte";
  import { degrees, SOURCE_WORDS, waypoints } from "../lists.svelte";
  import { canLocate, here as computerHere } from "../here";
  import { radio } from "../radio.svelte";
  import { ATTRIBUTION, loadLeaflet, TILES, type Leaflet, type LLayer, type LMap, type LMarker } from "../leaflet";
  import { route } from "../route.svelte";

  let el: HTMLDivElement;
  let L = $state<Leaflet | null>(null);
  let map: LMap | null = null;
  let layers: LLayer[] = [];
  let mapError = $state("");
  let wpNote = $state("");
  let now = $state(Date.now());
  let confirmClear = $state(false);
  const connected = $derived(radio.phase === "connected");

  function clearBeaconLog() {
    confirmClear = false;
    void beaconlog.clear();
  }
  const WP_KEY = "ferrite.map.waypoints";
  let showWp = $state((() => {
    try {
      return localStorage.getItem(WP_KEY) !== "off";
    } catch {
      return true;
    }
  })());
  $effect(() => {
    try {
      localStorage.setItem(WP_KEY, showWp ? "on" : "off");
    } catch {
      /* storage blocked: on for this visit */
    }
  });
  $effect(() => {
    if (connected && waypoints.ready) waypoints.ensure();
  });
  const TRACK_KEY = "ferrite.map.beacontrack";
  const POINTS_KEY = "ferrite.map.beaconpoints";
  const POINT_COUNTS = [20, 50, 100, 200, 500];
  let showTrack = $state((() => {
    try {
      return localStorage.getItem(TRACK_KEY) !== "off";
    } catch {
      return true;
    }
  })());
  let trackN = $state((() => {
    try {
      const n = Number(localStorage.getItem(POINTS_KEY));
      return POINT_COUNTS.includes(n) ? n : 100;
    } catch {
      return 100;
    }
  })());
  $effect(() => {
    try {
      localStorage.setItem(TRACK_KEY, showTrack ? "on" : "off");
    } catch {
      /* storage blocked: on for this visit */
    }
  });
  $effect(() => {
    try {
      localStorage.setItem(POINTS_KEY, String(trackN));
    } catch {
      /* storage blocked: 100 for this visit */
    }
  });
  $effect(() => {
    if (!radio.connectedLink || !showTrack) untrack(() => beaconlog.forget());
  });
  $effect(() => {
    const link = radio.connectedLink;
    const n = trackN;
    if (link && showTrack) untrack(() => void beaconlog.loadRecent(n));
  });
  const track = $derived(showTrack ? beaconlog.recent : []);
  const wps = $derived(showWp ? waypoints.items : []);
  const wpFocus = $derived(route.params.get("wp"));

  $effect(() => aprs.use());
  $effect(() => {
    if (connected) aprs.ensure();
  });
  $effect(() => {
    const t = setInterval(() => (now = Date.now()), 15_000);
    return () => clearInterval(t);
  });

  $effect(() => {
    let gone = false;
    loadLeaflet()
      .then((l) => {
        if (gone) return;
        map = l.map(el, { worldCopyJump: true }).setView([45.42, -75.69], 9);
        l.tileLayer(TILES, { maxZoom: 18, attribution: ATTRIBUTION }).addTo(map);
        // Decision 396: a right-click adds a waypoint there, on top (unwritten until Write, as APRS › Waypoints)
        map.on("contextmenu", (e) => {
          if (!e.latlng || waypoints.items.length >= waypoints.max) return;
          (e.originalEvent as Event | undefined)?.preventDefault();
          const name = `Waypoint ${waypoints.items.length + 1}`;
          waypoints.add(name, [e.latlng.lat, e.latlng.lng]);
          showWp = true;
          wpNote = `Added ${name}: rename it in Waypoints, then Write.`;
        });
        L = l;
      })
      .catch((e) => (mapError = (e as Error).message));
    return () => {
      gone = true;
      map?.remove();
      map = null;
    };
  });

  const placed = $derived(aprs.stations.filter((s) => s.lat !== null && s.lon !== null));
  const at = $derived.by(() => {
    const a = route.params.get("at")?.split(",").map(Number);
    return a && a.length === 2 && a.every(Number.isFinite) ? ([a[0], a[1]] as [number, number]) : null;
  });
  const focus = $derived(route.params.get("call")?.toUpperCase() ?? null);
  let here = $state<[number, number] | null>(null);
  $effect(() => {
    if (aprs.me || here || !canLocate) return;
    computerHere().then((p) => (here = [p.lat, p.lon]), () => {}); // decision 398: the Mac app's too
  });
  let fitted = "";

  const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);

  // The markers again whenever the stations, the radio's place or the focus change.
  $effect(() => {
    const l = L;
    const m = map;
    if (!l || !m) return;
    for (const x of layers) x.remove();
    layers = [];
    const pts: [number, number][] = [];
    // The radio's recent beacons, oldest first: the track line, then a dot at each point, under the other markers.
    const trackPts: [number, number][] = track.map((p) => [p.lat, p.lon]);
    for (const ll of trackPts) pts.push(ll);
    if (trackPts.length > 1) {
      layers.push(l.polyline(trackPts, { color: "#d02090", weight: 3, opacity: 0.8, className: "aprs-track-line" }).addTo(m));
    }
    for (const ll of trackPts) {
      layers.push(
        l.circleMarker(ll, { radius: 3, color: "#d02090", weight: 1, fillColor: "#d02090", fillOpacity: 0.8, className: "aprs-track-point" }).addTo(m),
      );
    }
    for (const s of placed) {
      const ll: [number, number] = [s.lat!, s.lon!];
      pts.push(ll);
      const d = aprs.me ? distance(aprs.me, { lat: s.lat!, lon: s.lon! }) : null;
      const mk = l
        .circleMarker(ll, { radius: s.call.toUpperCase() === focus ? 9 : 6, color: "#0057c2", weight: 2, fillColor: "#4da3ff", fillOpacity: 0.85, className: "aprs-station" })
        .addTo(m)
        .bindTooltip(esc(s.call), { permanent: placed.length <= 25, direction: "right", className: "aprs-label" })
        .bindPopup(
          `<b>${esc(s.call)}</b> · ${esc(s.symbol_name)}<br>${esc(ago(s.at, now))}, heard ${s.times}×${d ? `<br>${distText(d.km, aprs.units)} ${compass(d.deg)}` : ""}<br>${esc(s.path || "direct")}${s.comment ? `<br>${esc(s.comment)}` : ""}`,
        );
      if (s.call.toUpperCase() === focus) mk.openPopup();
      layers.push(mk);
    }
    if (aprs.me) {
      const ll: [number, number] = [aprs.me.lat, aprs.me.lon];
      pts.push(ll);
      layers.push(
        l
          .circleMarker(ll, { radius: 8, color: "#7a2", weight: 3, fillColor: "#7ce38b", fillOpacity: 0.9, className: "aprs-me" })
          .addTo(m)
          .bindTooltip(`This radio (${esc(aprs.me.from)})`, { direction: "right" }),
      );
    }
    if (!aprs.me && here) {
      layers.push(
        l
          .circleMarker(here, { radius: 7, color: "#7a2", weight: 2, fillColor: "#7ce38b", fillOpacity: 0.5, className: "aprs-here" })
          .addTo(m)
          .bindTooltip("You (this computer's location)", { direction: "right" }),
      );
    }
    if (at) {
      layers.push(l.marker(at, { title: "From the Event Log" }).addTo(m).bindTooltip(`${at[0].toFixed(4)}, ${at[1].toFixed(4)}`));
    }
    // The waypoints: a diamond each, named; the one asked for (`?wp=`) opened.
    let wpAt: [number, number] | null = null;
    for (const w of wps) {
      const ll = degrees(w);
      pts.push(ll);
      const d = aprs.me ? distance(aprs.me, { lat: ll[0], lon: ll[1] }) : null;
      const mk = l
        .marker(ll, { icon: l.divIcon({ className: "aprs-wp", html: "<span></span>", iconSize: [14, 14] }), title: w.name, keyboard: false, draggable: true })
        .addTo(m)
        .bindTooltip(esc(w.name), { permanent: wps.length <= 25, direction: "right", className: "aprs-label wp-label" })
        .bindPopup(
          `<b>${esc(w.name)}</b> · waypoint<br>${ll[0].toFixed(5)}, ${ll[1].toFixed(5)}${d ? `<br>${distText(d.km, aprs.units)} ${compass(d.deg)}` : ""}<br>${esc(SOURCE_WORDS[w.source] ?? w.source)}`,
        );
      // Decision 396: dragged, it moves (unwritten until Write)
      mk.on("dragend", () => {
        const p = (mk as unknown as LMarker).getLatLng();
        waypoints.edit(w.key, { lat: Math.round(p.lat * 1e7), lon: Math.round(p.lng * 1e7) });
        wpNote = `Moved ${w.name}: Write in Waypoints to put it on the radio.`;
      });
      if (wpFocus && w.name === wpFocus) {
        mk.openPopup();
        wpAt = ll;
      }
      layers.push(mk);
    }
    // Fit once per kind of view: the focus (a station, a place), the track, or everything.
    const you: [number, number] | null = aprs.me ? [aprs.me.lat, aprs.me.lon] : here;
    const trackFit = showTrack && trackPts.length > 1 ? String(trackN) : "";
    const key = `${focus ?? ""}|${at?.join(",") ?? ""}|${wpAt?.join(",") ?? ""}|${you ? "you" : pts.length > 0}|${trackFit}`;
    if (key !== fitted) {
      fitted = key;
      const f = focus ? placed.find((s) => s.call.toUpperCase() === focus) : null;
      if (wpAt) m.setView(wpAt, 13);
      else if (f) m.setView([f.lat!, f.lon!], 13);
      else if (at) m.setView(at, 13);
      else if (showTrack && trackPts.length > 1) m.fitBounds(trackPts, { padding: [30, 30], maxZoom: 13 });
      else if (you) m.setView(you, 11);
      else if (pts.length > 1) m.fitBounds(pts, { padding: [30, 30], maxZoom: 13 });
      else if (pts.length === 1) m.setView(pts[0], 12);
    }
  });
</script>

<div class="pg">
  <div class="pg-bar" role="toolbar" aria-label="Beacon log">
    <div class="grp">
      <button class="btn" disabled={!connected || !!beaconlog.busy} title="Read the radio's beacon history and save it as a GPX track" onclick={() => beaconlog.exportGpx()}>Export GPX</button>
      <button class="btn danger" disabled={!connected || !!beaconlog.busy} title="Clear the beacon history on the radio (asks first)" onclick={() => (confirmClear = true)}>Clear…</button>
    </div>
    <div class="grp">
      <label class="track-toggle" title="Show the radio's recent beacon positions and the track between them">
        <input type="checkbox" bind:checked={showTrack} aria-label="Show beacon track" />
        Track
      </label>
      <label class="track-n">
        Points
        <select bind:value={trackN} disabled={!connected || !!beaconlog.busy} aria-label="Recent beacon points">
          {#each POINT_COUNTS as n}<option value={n}>{n}</option>{/each}
        </select>
      </label>
      <button
        class="btn"
        disabled={!connected || !!beaconlog.busy}
        title="Read the most recent beacon positions from the radio"
        onclick={() => beaconlog.loadRecent(trackN)}>Refresh</button
      >
    </div>
    <span class="dim">{beaconlog.busy || beaconlog.notice}</span>
  </div>
  {#if beaconlog.error}<p class="problem" role="alert">{beaconlog.error}</p>{/if}
  <div class="pg-status" aria-live="polite" data-status>
    {#if aprs.busy}
      <span>{aprs.busy}…</span>
    {:else if aprs.loaded}
      <span>{placed.length} of {aprs.stations.length} heard stations have a position{radio.subMask & 1 ? " · live" : ""}.</span>
      {#if aprs.me}<span>Green: this radio ({aprs.me.from}).</span>{/if}
    {:else if !connected}
      <span>Connect to put the stations the radio heard on the map.</span>
    {/if}
    {#if waypoints.items.length || waypoints.base}
      <label class="wp-toggle" title="The radio's waypoints (APRS › Waypoints), as diamonds">
        <input type="checkbox" bind:checked={showWp} aria-label="Show waypoints" />
        <span class="wp-key" aria-hidden="true"></span> Waypoints ({waypoints.items.length})
      </label>
      <span class="sub" data-k="wp-note">{wpNote || "Right-click the map to add a waypoint; drag one to move it."}</span>
    {/if}
  </div>
  {#if mapError}<div class="pg-banner warn">{mapError}</div>{/if}
  {#if aprs.error}<div class="pg-banner">{aprs.error}</div>{/if}
  <div class="map" bind:this={el} data-map={L ? "ready" : "loading"} data-markers={placed.length + (aprs.me ? 1 : 0)} data-waypoints={wps.length} data-track={track.length} aria-label="Map of heard stations"></div>
</div>

{#if confirmClear}
  <div class="overlay" role="presentation">
    <div class="dialog card" role="dialog" aria-modal="true" aria-labelledby="beacon-clear-title">
      <h2 id="beacon-clear-title">Clear beacon log</h2>
      <p>Clear every beacon record the radio holds? This cannot be undone.</p>
      <div class="actions">
        <button class="btn" onclick={() => (confirmClear = false)}>Cancel</button>
        <button class="btn danger" disabled={!connected || !!beaconlog.busy} onclick={clearBeaconLog}>Confirm</button>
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
  .map {
    height: calc(100vh - 170px);
    min-height: 360px;
    border: 1px solid var(--line);
    border-radius: 10px;
    overflow: hidden;
    background: var(--surface);
  }
  .map :global(.aprs-label) {
    font: 600 11px "JetBrains Mono", monospace;
    padding: 1px 4px;
  }
  .map :global(.aprs-wp span),
  .wp-key {
    display: block;
    width: 10px;
    height: 10px;
    margin: 2px;
    transform: rotate(45deg);
    background: #f2b33d;
    border: 2px solid #8a5a00;
    box-sizing: border-box;
  }
  .wp-key {
    display: inline-block;
    margin: 0 2px 0 0;
    vertical-align: -1px;
  }
  .map :global(.wp-label) {
    color: #6b4500;
  }
  .wp-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    cursor: pointer;
  }
  .track-toggle,
  .track-n {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
  .track-toggle input {
    height: auto;
    padding: 0;
  }
  .map :global(.leaflet-popup-content) {
    font: 12px/1.4 "JetBrains Mono", monospace;
  }
</style>
