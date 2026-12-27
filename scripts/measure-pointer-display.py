"""Measure the Windows pointer probe from input enqueue to a verified DXGI flip.

Use an empty trace directory for both VNT_VIDEO_TRACE_DIR and
VNT_DIAGNOSTIC_OUTPUT_DIR. Run native_quic_region_delivery with
VNT_DIAGNOSTIC_POINTER=1 against the matching 1080p pointer scene.
Decode after the test so readback cannot stall the presentation loop.
"""

import argparse
import json
import math
import statistics
import subprocess
from pathlib import Path


def read_json(path):
    return json.loads(path.read_bytes())


def display_times(folder, result):
    presents = read_json(folder / "display.json")
    trace_path, = folder.glob("frames-*.jsonl")
    traces = [json.loads(line) for line in trace_path.read_bytes().splitlines()]
    if result["pipeline"]["traceDropped"] or len(presents) != len(traces):
        raise ValueError("incomplete presentation trace")

    ids = {}
    returned = {}
    flips = {}
    for present, frame in zip(presents, traces):
        pid = present["id"]
        key = (frame["generation"], frame["pts"], frame["captureStartUs"])
        if not pid or pid in returned or key in ids:
            raise ValueError("missing or ambiguous frame identity")
        if (present["captureUs"] != frame["captureStartUs"]
                or present["stamp"][:2] != [frame["stream"], frame["generation"]]
                or frame["submittedUs"] > present["returnUs"]):
            raise ValueError("draw trace and swap chain disagree")
        ids[key] = pid
        returned[pid] = present["returnUs"]

        # Statistics normally describe an earlier Present. A QPC sample for
        # another refresh cannot establish when this image was displayed.
        flip = present["flip"]
        if not flip or not flip["refresh"] or flip["refresh"] != flip["syncRefresh"]:
            continue
        shown = flip["id"]
        if shown in returned and returned[shown] <= flip["syncUs"] <= present["returnUs"]:
            flips.setdefault(shown, flip["syncUs"])
    return ids, flips


def marker_columns(folder, codec, prefix):
    # The remote window draws a 16 px black stripe through the text. Average
    # 200 rows so the moving glyphs cannot be mistaken for the stripe.
    stream = folder / "startup.bin"
    if stream.stat().st_size != sum(frame["bytes"] for frame in prefix):
        raise ValueError("incomplete compressed prefix")
    pixels = subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-f", codec, "-i", str(stream),
        "-vf", "crop=1920:200:0:300,scale=1920:1:flags=area,format=gray",
        "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1",
    ], timeout=60)
    if len(pixels) != 1920 * len(prefix):
        raise ValueError("decoded frame count differs from the packet index")
    for offset in range(0, len(pixels), 1920):
        xs = [x for x in range(370, 1140) if pixels[offset + x] < 52]
        if 10 <= len(xs) <= 22 and xs[-1] - xs[0] <= 21:
            yield statistics.mean(xs)
        else:
            yield None


def measure(folder):
    result = read_json(folder / "result.json")
    if (result["width"], result["height"]) != (1920, 1080) or result["scaledFrames"]:
        raise ValueError("pointer scene requires 1920x1080 throughout")
    if result["codec"] not in ("h264", "hevc"):
        raise ValueError("expected an H.264 or HEVC low-delay stream")
    moves = read_json(folder / "moves.json")
    if len(moves) != 12 or len({move["x"] for move in moves}) != 12:
        raise ValueError("expected twelve distinct moves")
    ids, flips = display_times(folder, result)
    prefix = read_json(folder / "startup.json")
    columns = list(marker_columns(folder, result["codec"], prefix))
    events = []
    for i, move in enumerate(moves):
        sent = move["sentUs"]
        until = moves[i + 1]["sentUs"] if i + 1 < len(moves) else sent + 300_000
        x = round(move["x"] * 1919)
        event = {"sentUs": sent, "x": x, "firstMarkerPts": None, "displayMs": None}
        events.append(event)
        # Each position occurs once. Reject a pre-existing stripe and never
        # attribute a later confirmed frame to the first changed picture.
        for frame, column in zip(prefix, columns):
            if column is None or abs(column - x) > 3:
                continue
            if not sent <= frame["firstReceivedUs"] < until:
                break
            if event["firstMarkerPts"] is None:
                event["firstMarkerPts"] = frame["pts"]
            pid = ids.get((frame["generation"], frame["pts"], frame["captureUs"]))
            time = flips.get(pid)
            if time is not None and frame["firstReceivedUs"] <= time < until:
                event.update(presentId=pid, observedPts=frame["pts"], markerX=column,
                             flipUs=time, displayMs=(time - sent) / 1000,
                             firstPictureMatched=frame["pts"] == event["firstMarkerPts"])
                break
    return events


def summary(values):
    if not values:
        return {"count": 0}
    return {"count": len(values), "medianMs": statistics.median(values),
            "p95Ms": sorted(values)[math.ceil(len(values) * 0.95) - 1], "maxMs": max(values)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    events = measure(parser.parse_args().directory)
    observed = [e["displayMs"] for e in events if e["displayMs"] is not None]
    first = [e["displayMs"] for e in events if e.get("firstPictureMatched")]
    print(json.dumps({"attempts": len(events), "firstPicture": summary(first),
                      "firstObserved": summary(observed), "events": events}, indent=2))
    if not first:
        raise SystemExit("no first marker picture has a confirmed display time")


if __name__ == "__main__":
    main()
