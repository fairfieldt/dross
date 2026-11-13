#!/usr/bin/env python3
"""Watch one stock-Android GPS session and record what a fix took.

The reference for every later Dross run has to come from somewhere, and the only
honest source is the same phone under Android at the same spot. This runs the
provider, watches `dumpsys location` until it reports a position, and writes what
it took: time to first fix, reported accuracy, satellites used and their signal
strengths, and the framework's own counters.

Coordinates go only to the reference file, which lives outside Git at mode 0600;
the timeline holds accuracy, elapsed time and counts. A first fix is recorded only
when the framework's elapsed-time token for the `gps` provider is larger than the
value held before the run, so an older position cannot be read as a new one - an
Android session that never fixes looks healthy in `dumpsys` otherwise, because the
last position from the previous session is still there.

Run it under a gpuq lease: it holds the phone for as long as it runs.
"""
import argparse, json, re, subprocess, sys, time
from datetime import datetime, timezone
from pathlib import Path

# The enchilada this project tests; --serial overrides it.
SERIAL = "3563e30d"
FIX = re.compile(r"last location=Location\[gps (\S+) hAcc=([\d.]+) et=(\S+)([^\]]*)\]")
ET = re.compile(r"^\+(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?(?:(\d+)ms)?(?:us(\d+)ns)?")


def elapsed_seconds(token):
    """Android prints a fix time as elapsed boottime (+1m2s345ms); newer fixes are larger."""
    m = ET.match(token)
    if not m:
        return None
    h, mi, s, ms, us = (int(x) if x else 0 for x in m.groups())
    return h * 3600 + mi * 60 + s + ms / 1000 + us / 1e6


def adb(*args, binary=False):
    cmd = ["adb", "-s", SERIAL, *args]
    r = subprocess.run(cmd, capture_output=True, text=not binary, timeout=30)
    return r.stdout


def adb_bytes(*args):
    return subprocess.run(["adb", "-s", SERIAL, *args], capture_output=True, timeout=30).stdout


def gps_block(dump):
    m = re.search(r"^    gps provider:\n((?:      .*\n)+)", dump, re.M)
    return m.group(1) if m else ""


def counter(block, label):
    m = re.search(re.escape(label) + r": (\d+)", block)
    return int(m.group(1)) if m else None


def aiding(block_or_dump):
    """Ephemeris/almanac state of the aiding data the modem holds."""
    good = re.findall(r"ephType: (\d), ephSource: (\d), ephHealth: (\d)", block_or_dump)
    out = {}
    names = {0: "ephemeris", 1: "almanac", 2: "none"}
    for eph, source, health in good:
        key = names.get(int(eph), eph)
        out[key] = out.get(key, 0) + 1
    return out


def main():
    global SERIAL
    p = argparse.ArgumentParser()
    p.add_argument("--serial", default=SERIAL, help="adb serial of the phone under test")
    p.add_argument("--label", required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--reference", type=Path, required=True, help="where to write the reference fix")
    p.add_argument("--max-minutes", type=float, default=16.0)
    p.add_argument("--hold-after-fix", type=float, default=1.5, help="minutes of GPS after the first fix")
    p.add_argument("--interval", type=float, default=10.0)
    p.add_argument("--shot-every", type=float, default=45.0)
    p.add_argument("--restart-app", default="", help="force-stop this package, settle, then start it at T0")
    p.add_argument("--settle", type=float, default=15.0)
    p.add_argument("--note", default="")
    p.add_argument(
        "--reference-from",
        choices=("first", "last"),
        default="first",
        help="which position becomes the reference. A first fix can sit tens of metres from "
        "where the receiver settles, so `last` is the better yardstick for a later run; "
        "`first` is kept as the default because it survives a run that is stopped early.",
    )
    a = p.parse_args()
    SERIAL = a.serial
    for d in (a.out, a.out / "screens", a.out / "raw"):
        d.mkdir(parents=True, exist_ok=True)
    if a.restart_app:
        adb("shell", "am", "force-stop", a.restart_app)
        time.sleep(a.settle)
    baseline = None
    # The newest position the framework reported as new, held for --reference-from last.
    settled = None
    m = FIX.search(gps_block(adb("shell", "dumpsys", "location")))
    if m:
        baseline = elapsed_seconds(m.group(3))
    adb("logcat", "-c")
    start = time.monotonic()
    t0 = datetime.now(timezone.utc)
    if a.restart_app:
        adb("shell", "am", "start", "-n", a.restart_app + "/com.android.gpstest.ui.MainActivity")
    timeline, first_fix, best = [], None, {}
    last_shot = -1e9
    while True:
        now = time.monotonic() - start
        if now / 60 > a.max_minutes:
            break
        dump = adb("shell", "dumpsys", "location")
        (a.out / "raw" / f"location-{int(now):05d}.txt").write_text(dump)
        b = gps_block(dump)
        loc = FIX.search(b)
        entry = {"t": round(now, 1), "mStarted": "mStarted=true" in b,
                 "location_reports": counter(b, "Number of location reports"),
                 "ttff_reports": counter(b, "Number of TTFF reports"),
                 "sv_status_msgs": counter(b, "Total number of sv status messages processed"),
                 "sv_msgs_used_in_fix": counter(
                     b, "Total number of sv status messages processed, where sv is used in fix"),
                 "aiding": aiding(dump), "fix": bool(loc), "baseline_et_s": baseline}
        if loc:
            entry["hacc_m"] = float(loc.group(2))
            entry["framework_et"] = loc.group(3)
            fresh = baseline is None or (elapsed_seconds(loc.group(3)) or 0) > baseline
            for key, pat in (("alt_m", r"alt=([\d.\-]+)"), ("speed_mps", r"vel=([\d.]+)"),
                             ("bearing_deg", r"bear=([\d.]+)"), ("satellites_in_fix", r"satellites=(\d+)"),
                             ("max_cn0_dbhz", r"maxCn0=(\d+)"), ("mean_cn0_dbhz", r"meanCn0=(\d+)")
                             # The framework's own count of reports is the session's fix count.
                             ): 
                m = re.search(pat, loc.group(4))
                if m:
                    entry[key] = float(m.group(1))
            entry["fresh"] = fresh

            def write_reference(latlon, accuracy, at):
                a.reference.parent.mkdir(parents=True, exist_ok=True)
                a.reference.write_text(json.dumps({
                    "label": a.label, "session_start_utc": t0.isoformat(),
                    "ttff_s": first_fix["t_s"] if first_fix else at,
                    "accuracy_m": accuracy, "position_wgs84": latlon,
                    "at_s": at,
                    "source": "stock Android 11 GnssLocationProvider last location",
                    "note": a.note}, indent=2) + "\n")
                a.reference.chmod(0o600)

            if fresh:
                settled = (loc.group(1), float(loc.group(2)), round(now, 1))
            if first_fix is None and fresh:
                first_fix = {"t_s": round(now, 1), "hacc_m": float(loc.group(2))}
                if a.reference_from == "first":
                    write_reference(loc.group(1), float(loc.group(2)), round(now, 1))
                entry["first_fix"] = True
            best = entry
        if now - last_shot >= a.shot_every:
            last_shot = now
            (a.out / "screens" / f"screen-{int(now):05d}.png").write_bytes(
                adb_bytes("exec-out", "screencap", "-p"))
        timeline.append(entry)
        (a.out / "timeline.json").write_text(json.dumps(
            {"label": a.label, "t0_utc": t0.isoformat(), "note": a.note,
             "first_fix": first_fix, "samples": timeline}, indent=2) + "\n")
        if first_fix and now - first_fix["t_s"] > a.hold_after_fix * 60:
            break
        time.sleep(a.interval)
    end = time.monotonic() - start
    if a.reference_from == "last" and settled is not None:
        # The last position the framework reported as new, not its last report:
        # an Android session that has stopped fixing keeps repeating one.
        write_reference(*settled)
    (a.out / "raw" / "final-location.txt").write_text(adb("shell", "dumpsys", "location"))
    (a.out / "raw" / "logcat-kpi.txt").write_text(
        adb("logcat", "-d", "-s", "GnssKpiReporter:*", "GnssLocationProvider:*"))
    summary = {"label": a.label, "t0_utc": t0.isoformat(), "ran_s": round(end, 1),
               "baseline_et_s": baseline, "first_fix": first_fix, "final": best, "note": a.note}
    (a.out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if first_fix else 1


if __name__ == "__main__":
    sys.exit(main())
