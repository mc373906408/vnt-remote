#!/usr/bin/env python3
"""Build the pinned native FFmpeg SDK used by the desktop video pipeline.

Windows: run with MSVC x64 tools and MSYS2 (make, nasm, pkgconf) installed.
macOS: Xcode command-line tools. Products stay in .cache/native-video.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
CACHE = ROOT / ".cache/native-video"
WINDOWS = sys.platform == "win32"
PLATFORM = "windows-x64" if WINDOWS else "macos-arm64"
PREFIX = CACHE / PLATFORM
SOURCES = {
    "ffmpeg-9.0.3": ("https://ffmpeg.org/releases/ffmpeg-9.0.3.tar.xz",
                     "ca9648b3add91f598ae8fecdddc18d8e58adc210efff22fd14a3ed39664aa7da"),
    "dav1d-1.5.5": ("https://code.videolan.org/videolan/dav1d/-/archive/1.5.5/dav1d-1.5.5.tar.gz",
                    "76ad07ab121d68407b64a6f50f540c90ca0b066d178bdc9adbea14acf4ce25a9"),
}


def run(args, **kwargs):
    print("+", " ".join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), check=True, **kwargs)


def find_ninja(tools):
    """Resolve an explicit/PATH Ninja or discover the executable installed by pip."""
    configured = os.environ.get("NINJA")
    if configured:
        executable = shutil.which(configured)
        if not executable:
            raise RuntimeError(f"NINJA is not executable: {configured}")
        return executable
    executable = shutil.which("ninja")
    if executable:
        return executable
    name = "ninja.exe" if WINDOWS else "ninja"
    candidates = sorted({path.resolve() for path in tools.rglob(name)
                         if path.is_file() and os.access(path, os.X_OK)})
    if len(candidates) != 1:
        raise RuntimeError(f"Expected one Ninja executable in {tools}, found {len(candidates)}; set NINJA explicitly")
    return str(candidates[0])


def source(name):
    url, digest = SOURCES[name]
    archive = CACHE / Path(url).name
    if not archive.exists():
        temporary = archive.with_suffix(archive.suffix + ".part")
        with urllib.request.urlopen(url, timeout=120) as response, temporary.open("wb") as out:
            shutil.copyfileobj(response, out)
        temporary.replace(archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise RuntimeError(f"Source checksum mismatch: {archive}")
    destination = CACHE / "sources" / name
    if not destination.exists():
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive) as tar:
            tar.extractall(destination.parent, filter="data")
    return destination


def msvc_environment():
    if shutil.which("cl") and os.environ.get("VCToolsRedistDir"):
        return
    vswhere = Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Microsoft Visual Studio/Installer/vswhere.exe"
    install = subprocess.check_output([str(vswhere), "-latest", "-products", "*", "-requires",
                                      "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"], text=True).strip()
    batch = Path(install) / "VC/Auxiliary/Build/vcvars64.bat"
    result = subprocess.check_output(f'call "{batch}" >nul && set', shell=True, text=True)
    for line in result.splitlines():
        key, sep, value = line.partition("=")
        if sep and key:
            os.environ[key] = value


def prefer_windows_build_tools(msys):
    """Keep MSVC link.exe first without mixing Git Bash and MSYS2 tools."""
    compiler = shutil.which("cl")
    if not compiler:
        raise RuntimeError("MSVC cl.exe is not executable after environment initialization")
    os.environ["PATH"] = os.pathsep.join([
        str(Path(compiler).parent), str(msys / "usr/bin"), os.environ.get("PATH", "")])


def patch_hevc444(ffmpeg):
    """Base REXT patch; the HDR extension below upgrades its format whitelist."""
    if "ff_DXVA2_ModeHEVC_VLD_Main10_444" in (ffmpeg / "libavcodec/dxva2.c").read_text():
        return
    def replace(path, before, after):
        text = path.read_text()
        if after in text:
            return
        if text.count(before) != 1:
            raise RuntimeError(f"FFmpeg HEVC444 patch no longer applies: {path.name}")
        path.write_text(text.replace(before, after))

    dxva = ffmpeg / "libavcodec/dxva2.c"
    anchor = "DEFINE_GUID(ff_DXVA2_ModeHEVC_VLD_Main10,"
    replace(dxva, anchor, "DEFINE_GUID(ff_DXVA2_ModeHEVC_VLD_Main444,0x4008018f,0xf537,0x4b36,0x98,0xcf,0x61,0xaf,0x8a,0x2c,0x1a,0x33);\n" + anchor)
    anchor = "static const int prof_hevc_main10[]"
    replace(dxva, anchor, "static const int prof_hevc_main444[] = {AV_PROFILE_HEVC_REXT, AV_PROFILE_UNKNOWN};\n" + anchor)
    anchor = "    /* HEVC/H.265 */"
    replace(dxva, anchor, anchor + "\n    { &ff_DXVA2_ModeHEVC_VLD_Main444, AV_CODEC_ID_HEVC, prof_hevc_main444 },")
    anchor = "    case AV_PIX_FMT_NV12:       return DXGI_FORMAT_NV12;"
    replace(dxva, anchor, "    case AV_PIX_FMT_VUYX:       return DXGI_FORMAT_AYUV;\n" + anchor)
    before = """    frames_ctx->sw_format = avctx->sw_pix_fmt == AV_PIX_FMT_YUV420P10 ?
                            AV_PIX_FMT_P010 : AV_PIX_FMT_NV12;"""
    after = """    // vnt: other REXT bit depths/chroma are deliberately not advertised.
    if (avctx->codec_id == AV_CODEC_ID_HEVC && avctx->profile == AV_PROFILE_HEVC_REXT &&
        (avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P || frames_ctx->format != AV_PIX_FMT_D3D11))
        return AVERROR(ENOSYS);
    frames_ctx->sw_format = avctx->sw_pix_fmt == AV_PIX_FMT_YUV444P ? AV_PIX_FMT_VUYX :
                           avctx->sw_pix_fmt == AV_PIX_FMT_YUV420P10 ? AV_PIX_FMT_P010 : AV_PIX_FMT_NV12;"""
    replace(dxva, before, after)
    hevc = ffmpeg / "libavcodec/hevc/hevcdec.c"
    before = "    case AV_PIX_FMT_YUV444P:\n#if CONFIG_HEVC_VAAPI_HWACCEL"
    after = "    case AV_PIX_FMT_YUV444P:\n#if CONFIG_HEVC_D3D11VA2_HWACCEL\n        *fmt++ = AV_PIX_FMT_D3D11; // vnt: hardware AYUV for 8-bit 4:4:4 only\n#endif\n#if CONFIG_HEVC_VAAPI_HWACCEL"
    replace(hevc, before, after)

    picture = ffmpeg / "libavcodec/dxva2_hevc.c"
    before = """    ret = ff_dxva2_common_end_frame(avctx, h->cur_frame->f,
                                    &ctx_pic->pp, sizeof(ctx_pic->pp),"""
    after = """    // vnt: Main444 requires the range-extension picture parameter payload.
    DXVA_PicParams_HEVC_RangeExt ext = { 0 };
    const void *picture = &ctx_pic->pp;
    unsigned picture_size = sizeof(ctx_pic->pp);
    if (avctx->profile == AV_PROFILE_HEVC_REXT) {
        const HEVCPPS *pps = h->pps;
        const HEVCSPS *sps = pps->sps;
        ext.params = ctx_pic->pp;
        ext.transform_skip_rotation_enabled_flag = sps->transform_skip_rotation_enabled;
        ext.transform_skip_context_enabled_flag = sps->transform_skip_context_enabled;
        ext.implicit_rdpcm_enabled_flag = sps->implicit_rdpcm_enabled;
        ext.explicit_rdpcm_enabled_flag = sps->explicit_rdpcm_enabled;
        ext.extended_precision_processing_flag = sps->extended_precision_processing;
        ext.intra_smoothing_disabled_flag = sps->intra_smoothing_disabled;
        ext.persistent_rice_adaptation_enabled_flag = sps->persistent_rice_adaptation_enabled;
        ext.high_precision_offsets_enabled_flag = sps->high_precision_offsets_enabled;
        ext.cabac_bypass_alignment_enabled_flag = sps->cabac_bypass_alignment_enabled;
        ext.cross_component_prediction_enabled_flag = pps->cross_component_prediction_enabled_flag;
        ext.chroma_qp_offset_list_enabled_flag = pps->chroma_qp_offset_list_enabled_flag;
        ext.diff_cu_chroma_qp_offset_depth = pps->diff_cu_chroma_qp_offset_depth;
        ext.log2_sao_offset_scale_luma = pps->log2_sao_offset_scale_luma;
        ext.log2_sao_offset_scale_chroma = pps->log2_sao_offset_scale_chroma;
        ext.log2_max_transform_skip_block_size_minus2 = pps->log2_max_transform_skip_block_size - 2;
        memcpy(ext.cb_qp_offset_list, pps->cb_qp_offset_list, sizeof(ext.cb_qp_offset_list));
        memcpy(ext.cr_qp_offset_list, pps->cr_qp_offset_list, sizeof(ext.cr_qp_offset_list));
        ext.chroma_qp_offset_list_len_minus1 = pps->chroma_qp_offset_list_len_minus1;
        picture = &ext;
        picture_size = sizeof(ext);
    }
    ret = ff_dxva2_common_end_frame(avctx, h->cur_frame->f,
                                    picture, picture_size,"""
    replace(picture, before, after)


def patch_hevc_hdr444(ffmpeg):
    """Extend the checked 8-bit REXT patch with Main10 4:4:4 D3D11VA/Y410."""
    def replace(path, before, after):
        text = path.read_text()
        if after in text:
            return
        if text.count(before) != 1:
            raise RuntimeError(f"FFmpeg HDR444 patch no longer applies: {path.name}")
        path.write_text(text.replace(before, after))
    dxva = ffmpeg / "libavcodec/dxva2.c"
    replace(dxva, "DEFINE_GUID(ff_DXVA2_ModeHEVC_VLD_Main444,",
            "DEFINE_GUID(ff_DXVA2_ModeHEVC_VLD_Main10_444,0x0dabeffa,0x4458,0x4602,0xbc,0x03,0x07,0x95,0x65,0x9d,0x61,0x7c);\nDEFINE_GUID(ff_DXVA2_ModeHEVC_VLD_Main444,")
    before = "    { &ff_DXVA2_ModeHEVC_VLD_Main444, AV_CODEC_ID_HEVC, prof_hevc_main444 },"
    replace(dxva, before, before + "\n    { &ff_DXVA2_ModeHEVC_VLD_Main10_444, AV_CODEC_ID_HEVC, prof_hevc_main444 },")
    replace(dxva, "    case AV_PIX_FMT_VUYX:       return DXGI_FORMAT_AYUV;",
            "    case AV_PIX_FMT_XV30:       return DXGI_FORMAT_Y410;\n    case AV_PIX_FMT_VUYX:       return DXGI_FORMAT_AYUV;")
    replace(dxva, "(avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P || frames_ctx->format != AV_PIX_FMT_D3D11)",
            "((avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P && avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P10) || frames_ctx->format != AV_PIX_FMT_D3D11)")
    replace(dxva, "frames_ctx->sw_format = avctx->sw_pix_fmt == AV_PIX_FMT_YUV444P ? AV_PIX_FMT_VUYX :",
            "frames_ctx->sw_format = avctx->sw_pix_fmt == AV_PIX_FMT_YUV444P10 ? AV_PIX_FMT_XV30 :\n                           avctx->sw_pix_fmt == AV_PIX_FMT_YUV444P ? AV_PIX_FMT_VUYX :")
    before = "    if (mode->codec != avctx->codec_id)"
    after = """    // vnt: REXT uses one profile id for multiple bit depths.
    if (IsEqualGUID(mode->guid, &ff_DXVA2_ModeHEVC_VLD_Main444) && avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P)
        return 0;
    if (IsEqualGUID(mode->guid, &ff_DXVA2_ModeHEVC_VLD_Main10_444) && avctx->sw_pix_fmt != AV_PIX_FMT_YUV444P10)
        return 0;
    if (mode->codec != avctx->codec_id)"""
    replace(dxva, before, after)
    hevc = ffmpeg / "libavcodec/hevc/hevcdec.c"
    before = "    case AV_PIX_FMT_YUV444P10:\n#if CONFIG_HEVC_VIDEOTOOLBOX_HWACCEL"
    replace(hevc, before, "    case AV_PIX_FMT_YUV444P10:\n#if CONFIG_HEVC_D3D11VA2_HWACCEL\n        *fmt++ = AV_PIX_FMT_D3D11; // vnt: Main10 4:4:4 Y410\n#endif\n#if CONFIG_HEVC_VIDEOTOOLBOX_HWACCEL")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--force", action="store_true")
    args = parser.parse_args()
    cross = sys.platform == "darwin" and platform.machine() == "x86_64" and os.getenv("CARGO_BUILD_TARGET") == "aarch64-apple-darwin"
    if not WINDOWS and not cross and (sys.platform != "darwin" or platform.machine() != "arm64"):
        raise RuntimeError("Supported SDK targets: Windows x64, macOS arm64")
    CACHE.mkdir(parents=True, exist_ok=True)
    stamp = PREFIX / "manifest.json"
    manifest = {"target": PLATFORM, "sources": SOURCES, "recipe": 9,
                "meson": "1.9.1", "ninja": "1.13.0"}
    if WINDOWS:
        # Codec headers/dispatcher share this SDK prefix. Check them even when
        # the FFmpeg build is cached, including on CI cache restores.
        run([sys.executable, ROOT / "scripts/build-codec-deps.py"])
    if not args.force and stamp.exists() and json.loads(stamp.read_text()) == json.loads(json.dumps(manifest)):
        print(f"Native video SDK ready: {PREFIX}")
        return
    if WINDOWS:
        msvc_environment()
        msys = Path(os.environ.get("VNT_MSYS2", "C:/msys64"))
        # MSYS2 also ships GNU link.exe: keep the MSVC compiler directory first,
        # then prefer MSYS2 awk/sed/make over Git Bash's incompatible MSYS runtime.
        prefer_windows_build_tools(msys)
        bash = msys / "usr/bin/bash.exe"
    else:
        bash = Path("/bin/bash")
        os.environ["MACOSX_DEPLOYMENT_TARGET"] = "14.0"
    tools = CACHE / "build-tools"
    if not (tools / "mesonbuild").exists():
        run([sys.executable, "-m", "pip", "install", "--disable-pip-version-check", "--target", tools,
             "meson==1.9.1", "ninja==1.13.0"])
    os.environ["PYTHONPATH"] = str(tools) + os.pathsep + os.environ.get("PYTHONPATH", "")
    # Wheel layouts differ between platforms and releases; let Meson use the
    # discovered executable without assuming any package installation directory.
    os.environ["NINJA"] = find_ninja(tools)
    run([os.environ["NINJA"], "--version"])
    meson = [sys.executable, "-m", "mesonbuild.mesonmain"]
    dav1d = source("dav1d-1.5.5")
    davbuild = CACHE / (PLATFORM + "-dav1d-build")
    if not (davbuild / "build.ninja").exists():
        machine = []
        if cross:
            cross_file = CACHE / "macos-arm64.ini"
            cross_file.write_text("""[binaries]
c = ['clang', '-arch', 'arm64']
ar = 'ar'
strip = 'strip'
[host_machine]
system = 'darwin'
cpu_family = 'aarch64'
cpu = 'arm64'
endian = 'little'
[properties]
needs_exe_wrapper = true
""")
            machine = ["--cross-file", cross_file]
        run(meson + ["setup", davbuild, dav1d, *machine, "--prefix", PREFIX, "--libdir", "lib",
                     "--buildtype", "release", "--default-library", "static", "-Denable_tools=false", "-Denable_tests=false"])
    run(meson + ["compile", "-C", davbuild])
    run(meson + ["install", "-C", davbuild])
    if WINDOWS:
        # MSVC's linker expects dav1d.lib, while Meson names the static archive libdav1d.a.
        shutil.copy2(PREFIX / "lib/libdav1d.a", PREFIX / "lib/dav1d.lib")
    ffmpeg = source("ffmpeg-9.0.3")
    if WINDOWS:
        patch_hevc444(ffmpeg)
        patch_hevc_hdr444(ffmpeg)
    else:
        # A narrowly scoped, checked source patch: FFmpeg permits HEVC software
        # inside VideoToolbox by default. Our software fallback must be explicit.
        vt = ffmpeg / "libavcodec/videotoolbox.c"
        original = vt.read_text()
        before = '''avctx->codec_id == AV_CODEC_ID_HEVC
                        || avctx->codec_id == AV_CODEC_ID_PRORES
                        || avctx->codec_id == AV_CODEC_ID_PRORES_RAW
                            ?
                            kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder :
                            kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder'''
        after = 'kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder /* vnt: explicit software fallback */'
        if before not in original and after not in original:
            raise RuntimeError("FFmpeg VideoToolbox hardware-only patch no longer applies")
        patched = original.replace(before, after)
        metal = 'CFDictionarySetValue(buffer_attributes, kCVPixelBufferMetalCompatibilityKey, kCFBooleanTrue);'
        anchor = 'CFDictionarySetValue(buffer_attributes, kCVPixelBufferWidthKey, w);'
        if metal not in patched:
            if anchor not in patched:
                raise RuntimeError("FFmpeg Metal-compatible buffer patch no longer applies")
            patched = patched.replace(anchor, metal + '\n    ' + anchor)
        vt.write_text(patched)
    build = CACHE / (PLATFORM + "-ffmpeg-build")
    build.mkdir(exist_ok=True)
    # MSYS understands drive-letter paths when they use forward slashes.
    pkg_path = (PREFIX / "lib/pkgconfig").as_posix()
    os.environ["PKG_CONFIG_PATH"] = "/" + pkg_path[0].lower() + pkg_path[2:] if WINDOWS else pkg_path
    configure = [str(ffmpeg / "configure").replace("\\", "/"), "--prefix=" + PREFIX.as_posix(),
                 "--disable-everything", "--disable-autodetect", "--disable-programs", "--disable-doc",
                 "--disable-debug", "--enable-shared", "--disable-static", "--disable-avformat",
                 "--disable-avdevice", "--disable-avfilter", "--disable-swresample", "--disable-swscale",
                 "--enable-avcodec", "--enable-avutil", "--enable-libdav1d",
                 "--enable-decoder=h264,hevc,av1,libdav1d", "--enable-parser=h264,hevc,av1",
                 "--pkg-config-flags=--static"]
    if WINDOWS:
        configure += ["--toolchain=msvc", "--arch=x86_64", "--target-os=win64",
                      "--extra-cflags=-MD",
                      # FFmpeg shares dxva2_*.o between the legacy and HW-device
                      # APIs; its Makefile gates these objects on the legacy flag.
                      "--enable-d3d11va", "--enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2,av1_d3d11va,av1_d3d11va2"]
    else:
        configure += ["--arch=arm64", "--enable-videotoolbox",
                      "--enable-hwaccel=h264_videotoolbox,hevc_videotoolbox,av1_videotoolbox",
                      "--install-name-dir=@rpath"]
        if cross:
            configure += ["--enable-cross-compile", "--target-os=darwin", "--pkg-config=pkg-config",
                          "--cc=clang -arch arm64", "--as=clang -arch arm64", "--host-cc=clang"]
    if not (build / "config.h").exists() or args.force or not stamp.exists() or json.loads(stamp.read_text()) != json.loads(json.dumps(manifest)):
        # FFmpeg's MSVC dependency files do not reliably invalidate every object
        # when the hardware backend changes. Never link objects from an old recipe.
        if (build / "config.h").exists():
            run([bash, "-c", "make clean"], cwd=build)
        run([bash] + configure, cwd=build)
    run([bash, "-c", f"make -j{min(os.cpu_count() or 4, 16)} && make install"], cwd=build)
    licenses = PREFIX / "licenses"
    licenses.mkdir(exist_ok=True)
    shutil.copy2(ffmpeg / "COPYING.LGPLv2.1", licenses / "FFmpeg-LGPL-2.1.txt")
    shutil.copy2(dav1d / "COPYING", licenses / "dav1d-BSD.txt")
    if WINDOWS:
        runtime = PREFIX / "runtime"
        runtime.mkdir(exist_ok=True)
        redist = Path(os.environ["VCToolsRedistDir"]) / "x64"
        candidates = list(redist.glob("Microsoft.VC*.CRT"))
        if len(candidates) != 1:
            raise RuntimeError(f"Cannot locate the app-local MSVC CRT in {redist}")
        for library in candidates[0].glob("*.dll"):
            shutil.copy2(library, runtime / library.name)
        (licenses / "MSVC-runtime.txt").write_text(
            "Microsoft Visual C++ Runtime. Copyright Microsoft Corporation.\n"
            "Distributed under the Visual Studio redistributable code license.\n"
            "https://visualstudio.microsoft.com/license-terms/\n")
    (licenses / "native-video-build-recipe.py").write_bytes(Path(__file__).read_bytes())
    (licenses / "native-video-sources.json").write_text(json.dumps(manifest, indent=2) + "\n")
    stamp.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"Native video SDK built: {PREFIX}")


if __name__ == "__main__":
    main()
