// src/lib/gpx.ts: waypoints to and from GPX (GPS-10, decision 396).
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseGpx, toGpx, toTrackGpx } from "../../src/lib/gpx.ts";

test("gpx: waypoints in, names cut to 16, nameless numbered, bad positions out, tracks ignored", () => {
  const text = `<?xml version="1.0"?><gpx version="1.1">
    <wpt lat="49.2827" lon="-123.1207"><ele>70</ele><name>Vancouver &amp; Co</name></wpt>
    <wpt lon='-122.5' lat='48.9'><name><![CDATA[A very long waypoint name here]]></name></wpt>
    <wpt lat="47.1" lon="-121.2"/>
    <wpt lat="95" lon="10"><name>Off the map</name></wpt>
    <trk><trkseg><trkpt lat="1" lon="2"><name>track</name></trkpt></trkseg></trk>
  </gpx>`;
  assert.deepEqual(parseGpx(text), [
    { name: "Vancouver & Co", lat: 49.2827, lon: -123.1207 },
    { name: "A very long wayp", lat: 48.9, lon: -122.5 },
    { name: "WP 3", lat: 47.1, lon: -121.2 },
  ]);
});

test("gpx: what goes out reads back the same", () => {
  const pts = [
    { name: "Home <base>", lat: 49.25, lon: -123.1 },
    { name: "Peak", lat: -33.8568, lon: 151.2153 },
  ];
  assert.deepEqual(parseGpx(toGpx(pts)), pts);
  assert.match(toGpx(pts), /^<\?xml[\s\S]*<gpx version="1.1"/);
});

test("gpx: a track keeps its points in order with ISO times and 7-decimal coordinates", () => {
  const pts = [
    { time: 1_798_162_970_000, lat: 23.1290624, lon: 113.3202944 },
    { time: 1_798_162_975_000, lat: 23.129472, lon: 113.3211136 },
  ];
  const text = toTrackGpx(pts);
  assert.match(text, /^<\?xml[^\n]*\n<gpx version="1.1"[\s\S]*<trk>\n    <name>[\s\S]*<trkseg>/);
  const times = [...text.matchAll(/<time>([^<]+)<\/time>/g)].map((m) => m[1]);
  assert.deepEqual(times, ["2026-12-25T01:42:50.000Z", "2026-12-25T01:42:55.000Z"]);
  assert.ok(times[0] < times[1]);
  assert.match(text, /<trkpt lat="23\.1290624" lon="113\.3202944"><time>2026-12-25T01:42:50\.000Z<\/time><\/trkpt>/);
  assert.match(text, /<trkpt lat="23\.1294720" lon="113\.3211136"><time>2026-12-25T01:42:55\.000Z<\/time><\/trkpt>/);
  assert.equal(parseGpx(text).length, 0);
});
