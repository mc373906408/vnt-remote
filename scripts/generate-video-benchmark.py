"""Generate deterministic H.264 interframe clips for the Windows GPU benchmark.

Development only: requires an FFmpeg CLI with libx264. Runtime never launches it.
Each .packets file contains little-endian u32 lengths followed by access units.
"""
from pathlib import Path
import json
import re
import struct
import subprocess

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / ".cache/native-video/validation"


def main():
    OUTPUT.mkdir(parents=True, exist_ok=True)
    clips = []
    for width, height, fps in [(1920, 1080, 60), (3840, 2160, 60), (1920, 1080, 120)]:
        count = fps * 2
        stream = subprocess.check_output([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            f"testsrc2=size={width}x{height}:rate={fps}",
            "-frames:v", str(count), "-pix_fmt", "yuv420p", "-c:v", "libx264",
            "-preset", "ultrafast", "-tune", "zerolatency", "-bf", "0",
            "-x264-params", f"aud=1:keyint={count}:scenecut=0:repeat-headers=1",
            "-crf", "24", "-color_range", "tv", "-colorspace", "bt709",
            "-color_primaries", "bt709", "-color_trc", "bt709", "-f", "h264", "pipe:1",
        ])
        starts = [m.start() for m in re.finditer(b"\x00\x00(?:\x00)?\x01\x09", stream)]
        if len(starts) != count or starts[0] != 0:
            raise RuntimeError("Unexpected H.264 access-unit delimiters")
        starts.append(len(stream))
        file = f"h264-{width}x{height}-{fps}.packets"
        with (OUTPUT / file).open("wb") as output:
            for start, end in zip(starts, starts[1:]):
                packet = stream[start:end]
                output.write(struct.pack("<I", len(packet)))
                output.write(packet)
        clips.append(dict(file=file, width=width, height=height, fps=fps, frames=count))
    (OUTPUT / "clips.json").write_text(json.dumps(clips, indent=2) + "\n")
    print(f"Benchmark clips: {OUTPUT}")


if __name__ == "__main__":
    main()
