"""Regenerate CC0 BT.709 limited-range color-bar probes (development only).

Requires an FFmpeg CLI with libx264, libx265 and libaom-av1. The application
embeds these elementary streams and never invokes an external decoder.
"""
from pathlib import Path
import subprocess

output = Path(__file__).resolve().parent.parent / 'crates/vnt-render/fixtures'
output.mkdir(parents=True, exist_ok=True)
profiles = [
    ('h264', 'libx264', ['-preset', 'ultrafast', '-tune', 'zerolatency', '-bf', '0','-crf','10'], 'h264'),
    ('hevc', 'libx265', ['-preset', 'ultrafast', '-x265-params', 'bframes=0:log-level=error','-crf','10'], 'hevc'),
    ('av1', 'libaom-av1', ['-cpu-used', '8', '-lag-in-frames', '0','-crf','10','-b:v','0'], 'obu'),
]
# Exact BT.709 red, green, blue YUV values. Varying colors exercise crop and UV
# coordinates; a uniform image would allow incorrect crop math to pass.
for codec, encoder, extra, mux in profiles:
    # NVDEC requires at least 144 pixels in each dimension for HEVC.
    probe_height = 160 if codec == 'hevc' else 128
    for width, height, suffix in [(192, probe_height, ''), (256, 144, '-resize')]:
        colors = [(63, 102, 240), (173, 42, 26), (32, 240, 118)]
        planes = [(0, width, height), (1, width // 2, height // 2), (2, width // 2, height // 2)]
        pixels = b''.join(bytes(colors[min(2, x * 3 // w)][plane] for x in range(w)) * h
                          for plane, w, h in planes)
        subprocess.run(['ffmpeg', '-v', 'error', '-y', '-f', 'rawvideo', '-pixel_format','yuv420p',
                    '-video_size',f'{width}x{height}', '-color_range','tv','-colorspace','bt709',
                    '-color_primaries','bt709','-color_trc','bt709', '-i','pipe:0', '-frames:v', '1', '-pix_fmt', 'yuv420p',
                    '-color_range', 'tv', '-colorspace', 'bt709', '-color_primaries', 'bt709',
                    '-color_trc', 'bt709', '-c:v', encoder, *extra, '-f', mux,
                    str(output / (codec + suffix + '.bin'))], input=pixels, check=True)
