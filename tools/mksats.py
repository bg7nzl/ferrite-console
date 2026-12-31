#!/usr/bin/env python3
"""Build Console's satellites-1 `sats.json` from CelesTrak elements and SatNOGS transmitters.

Standard library only. The output keeps the existing `satellites-1` layout, including the
SSTV convention (receive-only FM transmitters whose description starts with "SSTV"), the
second ISS record for SSTV (`2_000_000_000 + 25544`) and a third ISS record for ARISS APRS
(`ISS_APRS`: 437.550 MHz between SSTV images / legacy UHF packet, 437.825 MHz the 2026
ARISS fault-switch APRS, and 145.825 MHz the nominal channel).

Sources:
  - Orbits: CelesTrak GP data (GROUP=amateur, plus the recent extras listed in EXTRA_NORAD
    that CelesTrak's amateur group does not carry yet).
  - Transponders: SatNOGS DB transmitters / satellites API.

Only workable transmitters are kept, matching Console's parser (`core/src/sats.rs`):
  - FM / FMN with an uplink: both sides on 2 m or 70 cm (144-148 / 430-440 MHz). If the
    downlink is in band but the uplink is not, it is kept as a receive-only FM downlink
    with a note (as the published file does for HADES-L / SO-132).
  - AFSK with an uplink: mode becomes APRS, both sides on 2 m or 70 cm.
  - SSTV: receive-only, downlink on 2 m or 70 cm; description is normalised to start with
    "SSTV" so Console marks the SSTV flag.
  - Only active transmitters by default; pass --include-inactive to also keep inactive ones.

Examples:
  python3 console/tools/mksats.py --out sats.json
  python3 console/tools/mksats.py --cache-dir /tmp/opencode/sats-raw --out sats.json
  python3 console/tools/mksats.py --include-inactive --out sats.json
"""

import argparse
import datetime
import gzip
import json
import math
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

FORMAT = "satellites-1"
LICENCE = "CC BY-SA 4.0 (SatNOGS DB transponders); CelesTrak elements are public data"
ATTRIBUTION = (
    "Satellite orbits from CelesTrak (celestrak.org). Transponder data from SatNOGS DB "
    "(db.satnogs.org), CC BY-SA 4.0; the derived satellites file is shared under the same licence."
)
CELESTRAK_GP = "https://celestrak.org/NORAD/elements/gp.php"
SATNOGS_TX = "https://db.satnogs.org/api/transmitters/?format=json"
SATNOGS_SATS = "https://db.satnogs.org/api/satellites/?format=json"
UA = "bt9000-mksats/1.0 (+https://bg7nzl.cn/)"

# Recent amateur satellites present in the published file but not (yet) in CelesTrak's
# GROUP=amateur listing; fetched individually by catalogue number.
EXTRA_NORAD = (67279, 67284, 67290, 67291, 68456, 100470, 101101, 101102)

ISS = 25544
ISS_SSTV = 2_000_025_544
# Third ISS record: ARISS APRS. 437.550 MHz is the legacy UHF packet channel and is also
# heard between SSTV images (the digipeater is sometimes left on during SSTV events);
# 437.825 MHz is the ARISS 2026 fault-switch APRS frequency; 145.825 MHz is the nominal one.
ISS_APRS = 2_000_025_545
ISS_APRS_FIXED = (
    (
        437_825_000,
        "APRS 1200 baud (437.825 MHz, ARISS current UHF APRS, switched from 145.825 MHz)",
    ),
    (
        437_550_000,
        "APRS 1200 baud (437.550 MHz, between SSTV images / legacy UHF packet)",
    ),
    (145_825_000, "APRS 1200 baud (145.825 MHz, nominal)"),
)
TPS = 5  # ferrite_core::sat::TPS: the most transmitters kept per satellite
BAND_LO_VHF = 144_000_000
BAND_HI_VHF = 148_000_000
BAND_LO_UHF = 430_000_000
BAND_HI_UHF = 440_000_000

ALIAS_RE = re.compile(
    r"^(?:AO|SO|PO|NO|RS|CAS|HO|IO|JO|VO|WO|XO|BO|CO|EO|GO|LO|MO|TO|UO|QO|FO|OSCAR)-?\d+[A-Z]?$",
    re.IGNORECASE,
)
CALLSIGN_RE = re.compile(r"^[A-Z]{1,2}\d[A-Z]{1,3}$")
CTCSS_RE = re.compile(r"CTCSS\s*[:=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(?:Hz\b)?", re.IGNORECASE)
ARM_RE = re.compile(
    r"\bARM(?:ING)?(?:\s+TONE)?\b\s*[:=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(?:Hz\b)?",
    re.IGNORECASE,
)

# Curated tones the published file carries that SatNOGS descriptions do not mention.
TONE_FALLBACKS = {
    (43678, 145_900_000): "141.3",  # PO-101
}
ARM_TONE_FALLBACKS = {
    (27607, 436_795_000): "74.4",  # SO-50
}


def log(msg):
    print(f"mksats: {msg}", file=sys.stderr)


def fetch(url, cache_path, refresh, timeout, retries=3):
    if cache_path is not None and cache_path.exists() and not refresh:
        return cache_path.read_bytes()
    req = urllib.request.Request(
        url,
        headers={"User-Agent": UA, "Accept-Encoding": "gzip"},
    )
    last = None
    raw = None
    for attempt in range(retries):
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                raw = r.read()
                if r.headers.get("Content-Encoding", "").lower() == "gzip":
                    raw = gzip.decompress(raw)
            break
        except (urllib.error.URLError, TimeoutError, OSError) as e:
            last = e
            if attempt + 1 < retries:
                time.sleep(1.5 * (attempt + 1))
    if raw is None:
        raise SystemExit(f"mksats: could not fetch {url}: {last}")
    if cache_path is not None:
        cache_path.parent.mkdir(parents=True, exist_ok=True)
        cache_path.write_bytes(raw)
    return raw


def parse_gp_json(raw):
    try:
        data = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return []
    if isinstance(data, dict):
        data = [data]
    return [x for x in data if isinstance(x, dict) and x.get("NORAD_CAT_ID")]


def tle_checksum(line):
    total = 0
    for c in line[:68]:
        if c.isdigit():
            total += int(c)
        elif c == "-":
            total += 1
    return str(total % 10)


def tle_exp_field(value):
    """A TLE drag-style number: 8 chars, decimal assumed before the five digits (e.g. ' 12184-3')."""
    if not value:
        return " 00000+0"
    sign = "-" if value < 0 else " "
    v = abs(value)
    exp = math.floor(math.log10(v)) + 1
    mant = round(v / (10**exp) * 1e5)
    if mant >= 100000:
        mant //= 10
        exp += 1
    if exp < -9 or exp > 9:
        return " 00000+0"  # TLE's one-digit exponent cannot represent it
    return f"{sign}{mant:05d}{'+' if exp >= 0 else '-'}{abs(exp):d}"


ALPHA5 = "ABCDEFGHJKLMNPQRSTUVWXYZ"  # Alpha-5 catalogue number prefixes: 10=A .. 33=Z (no I, O)


def satnum_field(nid):
    """TLE satellite number: 5 digits, or Alpha-5 for catalogue numbers 100000 and up."""
    if 0 <= nid < 100000:
        return f"{nid:05d}"
    prefix, rest = divmod(nid, 10000)
    idx = prefix - 10
    if 0 <= idx < len(ALPHA5):
        return f"{ALPHA5[idx]}{rest:04d}"
    return f"{nid:05d}"[:5]


def tle_intl_designator(object_id):
    m = re.match(r"^(\d{4})-(\d{3})([A-Z]{1,3})$", (object_id or "").strip())
    if not m:
        return (object_id or "")[:8].ljust(8)
    return f"{int(m.group(1)) % 100:02d}{m.group(2)}{m.group(3):<3s}"


def tle_from_gp(gp):
    """Build TLE lines 1 and 2 from a CelesTrak GP (OMM) record, matching CelesTrak's own TLE output."""
    nid = int(gp["NORAD_CAT_ID"])
    epoch = datetime.datetime.fromisoformat(gp["EPOCH"].strip().rstrip("Z").replace("Z", ""))
    if epoch.tzinfo is None:
        epoch = epoch.replace(tzinfo=datetime.timezone.utc)
    year_start = datetime.datetime(epoch.year, 1, 1, tzinfo=datetime.timezone.utc)
    doy = (epoch - year_start).total_seconds() / 86400.0 + 1.0
    ndot = float(gp.get("MEAN_MOTION_DOT") or 0.0)
    if abs(ndot) < 1.0:
        ndot_field = ("-" if ndot < 0 else " ") + f"{abs(ndot):.8f}"[1:]
    else:
        ndot_field = f"{ndot:10.7f}"
    num = satnum_field(nid)
    line1 = (
        f"1 {num}{gp.get('CLASSIFICATION_TYPE') or 'U'} "
        f"{tle_intl_designator(gp.get('OBJECT_ID'))} "
        f"{epoch.year % 100:02d}{doy:012.8f} {ndot_field} "
        f"{tle_exp_field(float(gp.get('MEAN_MOTION_DDOT') or 0.0))} "
        f"{tle_exp_field(float(gp.get('BSTAR') or 0.0))} 0 "
        f"{int(gp.get('ELEMENT_SET_NO') or 999):4d}"
    )
    ecc = int(float(gp["ECCENTRICITY"]) * 1e7)
    line2 = (
        f"2 {num} {float(gp['INCLINATION']):8.4f} {float(gp['RA_OF_ASC_NODE']):8.4f} "
        f"{ecc:07d} {float(gp['ARG_OF_PERICENTER']):8.4f} {float(gp['MEAN_ANOMALY']):8.4f} "
        f"{float(gp['MEAN_MOTION']):11.8f}{int(gp.get('REV_AT_EPOCH') or 0) % 100000:5d}"
    )
    return (line1 + tle_checksum(line1), line2 + tle_checksum(line2))


def in_band(f):
    return isinstance(f, (int, float)) and (
        BAND_LO_VHF <= f <= BAND_HI_VHF or BAND_LO_UHF <= f <= BAND_HI_UHF
    )


def pair_in_band(lo, hi):
    if lo is None and hi is None:
        return False
    if lo is None or hi is None:
        f = lo if lo is not None else hi
        return in_band(f)
    return in_band(lo) and in_band(hi)


def hz_pair(lo, hi):
    vals = [int(v) for v in (lo, hi) if v]
    if not vals:
        return None
    return [min(vals), max(vals)]


def fmt_tone(value):
    try:
        v = float(value)
    except (TypeError, ValueError):
        return None
    v = round(v, 1)
    if not (60.0 <= v <= 254.1):
        return None
    return f"{v:.1f}"


def parse_tone(desc):
    m = CTCSS_RE.search(desc or "")
    return fmt_tone(m.group(1)) if m else None


def parse_arm_tone(desc):
    m = ARM_RE.search(desc or "")
    return fmt_tone(m.group(1)) if m else None


def sstv_desc(raw):
    """Make a description start with 'SSTV', the convention Console's parser reads."""
    d = (raw or "").strip()
    d = re.sub(r"^\s*Mode\s+[A-Za-z/]+\s*[-–—]\s*", "", d, flags=re.IGNORECASE)
    d = re.sub(r"\bSSTV\b", " ", d, flags=re.IGNORECASE)
    d = re.sub(r"^[\s\-–—:;,.]+|[\s\-–—:;,]+$", "", d)
    d = re.sub(r"\s*[-–—:;]\s*[-–—:;]\s*", " ", d)
    d = re.sub(r"\s+", " ", d).strip(" -–—:;,.")
    return f"SSTV {d}" if d else "SSTV"


def convert_tx(t, include_inactive, norad=None):
    if not include_inactive and t.get("status") != "active":
        return None
    mode = (t.get("mode") or "").strip()
    raw_desc = (t.get("description") or "").strip()
    desc = raw_desc
    up_lo, up_hi = t.get("uplink_low"), t.get("uplink_high")
    dn_lo, dn_hi = t.get("downlink_low"), t.get("downlink_high")
    if not dn_lo and not dn_hi:
        return None
    up = hz_pair(up_lo, up_hi)
    down = hz_pair(dn_lo, dn_hi)
    if mode in ("FM", "FMN"):
        if up is not None:
            if pair_in_band(up_lo, up_hi) and pair_in_band(dn_lo, dn_hi):
                out_mode = "FM"
            elif pair_in_band(dn_lo, dn_hi) and not pair_in_band(up_lo, up_hi):
                # Receive-only downlink: the uplink is outside satellite bands (HADES-L / SO-132).
                out_mode = "FM"
                up_text = f"{up[0] / 1e6:.3f}" if up[0] == up[1] else f"{up[0] / 1e6:.3f}-{up[1] / 1e6:.3f}"
                note = f"uplink {up_text} MHz, outside the radio's satellite bands"
                desc = f"{desc} ({note})" if desc else f"FM downlink ({note})"
                up = None
            else:
                return None
        else:
            return None
    elif mode == "AFSK":
        if up is not None and pair_in_band(up_lo, up_hi) and pair_in_band(dn_lo, dn_hi):
            out_mode = "APRS"
        else:
            return None
    elif mode == "SSTV":
        if up is not None or not pair_in_band(dn_lo, dn_hi):
            return None
        out_mode = "FM"
        desc = sstv_desc(desc)
    else:
        return None
    tone = parse_tone(raw_desc)
    if tone is None and norad is not None:
        tone = TONE_FALLBACKS.get((norad, down[0]))
    arm = parse_arm_tone(raw_desc)
    if arm is None and norad is not None:
        arm = ARM_TONE_FALLBACKS.get((norad, down[0]))
    tx = {
        "desc": desc,
        "mode": out_mode,
        "up": up,
        "down": down,
        "tone": tone,
        "invert": bool(t.get("invert")),
    }
    if arm is not None:
        tx["arm_tone"] = arm
    return tx


def elements_of(gp):
    return {
        "epoch": gp["EPOCH"],
        "n": gp["MEAN_MOTION"],
        "e": gp["ECCENTRICITY"],
        "i": gp["INCLINATION"],
        "raan": gp["RA_OF_ASC_NODE"],
        "w": gp["ARG_OF_PERICENTER"],
        "m": gp["MEAN_ANOMALY"],
        "bstar": gp.get("BSTAR", 0.0),
        "ndot": gp.get("MEAN_MOTION_DOT", 0.0),
        "nddot": gp.get("MEAN_MOTION_DDOT", 0.0),
        "rev": gp.get("REV_AT_EPOCH", 0),
    }


def short_name(name, norad, sn_sat):
    if norad == ISS:
        return "ISS"
    names = [x.strip() for x in (sn_sat.get("names") or "").split(",") if x.strip()]
    for alias in names:
        if ALIAS_RE.match(alias) and len(alias) <= 16:
            return alias
    m = re.search(r"\(([^()]*)\)", name or "")
    if m:
        alias = m.group(1).strip()
        if alias and len(alias) <= 16:
            return alias
    base = (name or "").split(" (", 1)[0].strip()
    if len(base) > 16:
        for alias in names:
            if CALLSIGN_RE.match(alias) and len(alias) <= 16:
                return alias
    return (base or name or "SAT")[:16]


def build_entry(
    gp, tle, sn_sat, sat_txs, include_inactive, skip_sstv=False, skip_aprs=False, prefer_sn_name=False
):
    norad = int(gp["NORAD_CAT_ID"])
    if prefer_sn_name:
        name = (sn_sat.get("name") or gp.get("OBJECT_NAME") or "").strip()
    else:
        name = (gp.get("OBJECT_NAME") or sn_sat.get("name") or "").strip()
    if not name:
        return None
    txs = []
    seen = set()
    for t in sat_txs:
        tx = convert_tx(t, include_inactive, norad)
        if tx is None:
            continue
        if skip_sstv and tx["mode"] == "FM" and tx["up"] is None and tx["desc"].upper().startswith("SSTV"):
            continue
        if skip_aprs and tx["mode"] == "APRS":
            continue
        key = (tx["mode"], tuple(tx["up"] or ()), tuple(tx["down"] or ()))
        if key in seen:
            continue
        seen.add(key)
        txs.append(tx)
    if not txs:
        return None
    # Deterministic order; keep at most TPS transmitters (FM/APRS/SSTV by downlink).
    txs.sort(key=lambda t: (t["down"][0], t["mode"], t["desc"]))
    txs = txs[:TPS]
    return {
        "id": norad,
        "name": name,
        "short": short_name(name, norad, sn_sat),
        "status": "active",
        "tle": [tle[0], tle[1]],
        "elements": elements_of(gp),
        "transmitters": txs,
    }


def iss_aprs_entry(iss_entry, sat_txs, include_inactive):
    """ARISS APRS as its own ISS record: 437.825 (current) first, then 437.550, then 145.825."""
    fixed = {freq: desc for freq, desc in ISS_APRS_FIXED}
    by_freq = {}
    for t in sat_txs:
        tx = convert_tx(t, include_inactive, ISS)
        if tx is None or tx["mode"] != "APRS" or not tx["down"]:
            continue
        freq = tx["down"][0]
        if freq in by_freq:
            continue
        if freq in fixed:
            tx["desc"] = fixed[freq]
        by_freq[freq] = tx
    for freq, desc in ISS_APRS_FIXED:
        if freq not in by_freq:
            by_freq[freq] = {
                "desc": desc,
                "mode": "APRS",
                "up": [freq, freq],
                "down": [freq, freq],
                "tone": None,
                "invert": False,
            }
    order = {freq: i for i, (freq, _) in enumerate(ISS_APRS_FIXED)}
    txs = sorted(by_freq.values(), key=lambda t: (order.get(t["down"][0], len(order)), t["down"][0]))
    e = dict(iss_entry)
    e["id"] = ISS_APRS
    e["name"] = f'{iss_entry["name"]} APRS'
    e["short"] = "ISS APRS"
    e["tle"] = list(iss_entry["tle"])
    e["elements"] = dict(iss_entry["elements"])
    e["transmitters"] = txs[:TPS]
    return e


def iss_sstv_entry(iss_entry):
    e = dict(iss_entry)
    e["id"] = ISS_SSTV
    e["name"] = f'{iss_entry["name"]} SSTV'
    e["short"] = "ISS SSTV"
    e["tle"] = list(iss_entry["tle"])
    e["elements"] = dict(iss_entry["elements"])
    e["transmitters"] = [
        {
            "desc": "SSTV downlink, during ARISS SSTV events",
            "mode": "FM",
            "up": None,
            "down": [f, f],
            "tone": None,
            "invert": False,
        }
        for f in (145_800_000, 437_550_000)
    ]
    return e


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Build satellites-1 sats.json from CelesTrak and SatNOGS (stdlib only).",
    )
    ap.add_argument("--out", default="-", metavar="PATH", help="output file, or - for stdout (default: -)")
    ap.add_argument(
        "--cache-dir",
        metavar="DIR",
        help="read/write raw responses here; existing files are reused unless --refresh",
    )
    ap.add_argument("--refresh", action="store_true", help="ignore cached raw responses and fetch again")
    ap.add_argument("--include-inactive", action="store_true", help="also keep inactive SatNOGS transmitters")
    ap.add_argument("--no-iss-sstv", action="store_true", help="do not add the second ISS SSTV record")
    ap.add_argument("--no-iss-aprs", action="store_true", help="do not add the separate ISS APRS record")
    ap.add_argument("--built", metavar="YYYY-MM-DD", help="value of `built` (default: today UTC)")
    ap.add_argument(
        "--extra-norad",
        default="",
        metavar="ID[,ID...]",
        help="additional NORAD catalogue numbers fetched individually",
    )
    ap.add_argument("--timeout", type=float, default=45.0, help="HTTP timeout in seconds (default: 45)")
    args = ap.parse_args(argv)

    cache = Path(args.cache_dir) if args.cache_dir else None

    def raw(name, url):
        return fetch(url, cache / name if cache else None, args.refresh, args.timeout)

    # Orbit data: CelesTrak amateur group (GP JSON), then extras by CATNR. TLE lines are
    # generated from the GP/OMM fields (CelesTrak's TLE format is unavailable for some very
    # recent objects, but matches this conversion for the rest).
    gp_am = parse_gp_json(
        raw("celestrak-amateur.json", f"{CELESTRAK_GP}?GROUP=amateur&FORMAT=JSON")
    )
    if not gp_am:
        raise SystemExit("mksats: CelesTrak returned no amateur GP data")

    gps = {int(g["NORAD_CAT_ID"]): g for g in gp_am}

    extras = list(EXTRA_NORAD)
    if args.extra_norad:
        for part in args.extra_norad.replace(" ", ",").split(","):
            if part:
                try:
                    nid = int(part)
                except ValueError:
                    raise SystemExit(f"mksats: bad --extra-norad value: {part!r}")
                if nid not in extras:
                    extras.append(nid)
    extra_ids = set()
    for nid in extras:
        if nid in gps:
            continue
        try:
            gp_raw = raw(f"celestrak-{nid}.json", f"{CELESTRAK_GP}?CATNR={nid}&FORMAT=JSON")
        except SystemExit as e:
            log(f"skipping extra {nid}: {e}")
            continue
        gp_list = parse_gp_json(gp_raw)
        if not gp_list:
            log(f"skipping extra {nid}: no GP data")
            continue
        gp = next((g for g in gp_list if int(g["NORAD_CAT_ID"]) == nid), gp_list[0])
        gps[int(gp["NORAD_CAT_ID"])] = gp
        extra_ids.add(int(gp["NORAD_CAT_ID"]))

    tles = {nid: tle_from_gp(gp) for nid, gp in gps.items()}

    # Transponder data: SatNOGS DB.
    sat_tx = json.loads(raw("satnogs-transmitters.json", SATNOGS_TX).decode("utf-8"))
    sn_sats_raw = json.loads(raw("satnogs-satellites.json", SATNOGS_SATS).decode("utf-8"))
    by_norad = {}
    for t in sat_tx:
        nid = t.get("norad_cat_id")
        if nid:
            by_norad.setdefault(int(nid), []).append(t)
    sn_sat_by_norad = {}
    for s in sn_sats_raw:
        nid = s.get("norad_cat_id")
        if nid is not None:
            sn_sat_by_norad[int(nid)] = s

    out_sats = []
    for nid in sorted(gps):
        sn_sat = sn_sat_by_norad.get(nid, {})
        st = sn_sat.get("status")
        if st and st != "in orbit":
            continue
        entry = build_entry(
            gps[nid],
            tles[nid],
            sn_sat,
            by_norad.get(nid, []),
            args.include_inactive,
            skip_sstv=(not args.no_iss_sstv and nid == ISS),
            skip_aprs=(not args.no_iss_aprs and nid == ISS),
            prefer_sn_name=(nid in extra_ids),
        )
        if entry is not None:
            out_sats.append(entry)

    iss = next((s for s in out_sats if s["id"] == ISS), None)
    if iss is not None:
        if not args.no_iss_sstv:
            out_sats.append(iss_sstv_entry(iss))
        if not args.no_iss_aprs:
            out_sats.append(iss_aprs_entry(iss, by_norad.get(ISS, []), args.include_inactive))
        out_sats.sort(key=lambda s: s["id"])

    if not out_sats:
        raise SystemExit("mksats: no satellites to write")

    epochs = [s["elements"]["epoch"] for s in out_sats]
    built = args.built or datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    doc = {
        "format": FORMAT,
        "built": built,
        "licence": LICENCE,
        "attribution": ATTRIBUTION,
        "newest_epoch": max(epochs),
        "oldest_epoch": min(epochs),
        "satellites": out_sats,
    }
    text = json.dumps(doc, ensure_ascii=False, separators=(",", ":")) + "\n"
    if args.out == "-":
        sys.stdout.write(text)
    else:
        Path(args.out).write_text(text, encoding="utf-8")
        log(f"wrote {len(out_sats)} satellites, {len(text)} bytes -> {args.out}")


if __name__ == "__main__":
    main()
