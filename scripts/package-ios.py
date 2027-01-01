#!/usr/bin/env python3
"""Build and verify iOS device and Apple Silicon simulator release packages."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def run(arguments, **kwargs):
    return subprocess.run([str(x) for x in arguments], cwd=ROOT, check=True, **kwargs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def validate(app, version, simulator, ui):
    with (app / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    expected = {
        "CFBundleIdentifier": "com.rustvnt.remote",
        "CFBundleDisplayName": "VNT Remote",
        "CFBundleShortVersionString": version,
        "MinimumOSVersion": "17.0",
        "UIDeviceFamily": [1, 2],
        "CFBundleSupportedPlatforms": ["iPhoneSimulator" if simulator else "iPhoneOS"],
    }
    for name, value in expected.items():
        if info.get(name) != value:
            raise RuntimeError(f"{app.name}: {name} is {info.get(name)!r}, expected {value!r}")
    if any(p.name in {"VNTClipboardFixture.app", "PlugIns", "embedded.mobileprovision"} for p in app.rglob("*")):
        raise RuntimeError("Release contains test fixtures, test plugins, or a provisioning profile")
    binary = app / info["CFBundleExecutable"]
    arch = run(["xcrun", "lipo", "-archs", binary], capture_output=True, text=True).stdout.strip()
    if arch != "arm64":
        raise RuntimeError(f"Unexpected architectures: {arch}")
    load = run(["xcrun", "vtool", "-show-build", binary], capture_output=True, text=True).stdout.split()
    platform = load[load.index("platform") + 1]
    if platform != ("IOSSIMULATOR" if simulator else "IOS"):
        raise RuntimeError(f"Unexpected Mach-O platform: {platform}")
    for name, sha in ui["files"].items():
        if digest(app / "mobile-ui" / name) != sha:
            raise RuntimeError(f"Shared UI digest mismatch: {name}")
    if simulator:
        run(["codesign", "--verify", "--deep", "--strict", app])
    elif (app / "_CodeSignature").exists():
        raise RuntimeError("Device package must be unsigned for external signing")
    return dict(architecture=arch, platform=platform, version=version,
                bundleIdentifier=info["CFBundleIdentifier"],
                build=info["CFBundleVersion"], sharedUiFiles=len(ui["files"]),
                signing="ad-hoc" if simulator else "unsigned")


def archive(app, path, prefix):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as bundle:
        for file in sorted(app.rglob("*")):
            if file.is_file():
                bundle.write(file, (Path(prefix) / "VNTRemote.app" / file.relative_to(app)).as_posix())
    with zipfile.ZipFile(path) as bundle:
        if bundle.testzip() is not None:
            raise RuntimeError(f"Archive CRC failed: {path}")
        binary = bundle.getinfo((Path(prefix) / "VNTRemote.app/VNTRemote").as_posix())
        if not (binary.external_attr >> 16) & 0o111:
            raise RuntimeError("Archive lost the executable permission")
    return dict(name=path.name, bytes=path.stat().st_size, sha256=digest(path))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "target/release/bundle/ios")
    parser.add_argument("--release-tag", default="")
    parser.add_argument("--source-commit", default="")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("iOS packaging requires macOS and Xcode")
    version = json.loads((ROOT / "package.json").read_text())["version"]
    if args.release_tag and args.release_tag != "v" + version:
        parser.error("Release tag must match package.json")
    commit = args.source_commit or run(["git", "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    if len(commit) != 40 or any(c not in "0123456789abcdef" for c in commit):
        parser.error("Source commit must be a full Git commit SHA")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    run([sys.executable, "scripts/build-mobile-ui.py", "--output", ROOT / "dist/mobile-ui",
         "--target-dir", os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target"))])
    ui = json.loads((ROOT / "dist/mobile-ui/bundle.json").read_text())
    report = dict(version=version, sourceCommit=commit,
                  xcode=run(["xcodebuild", "-version"], capture_output=True, text=True).stdout.strip(),
                  deviceAcceptance="pending", appStoreDistribution="requires Apple signing and provisioning",
                  packages=[])
    with tempfile.TemporaryDirectory(prefix="vnt-ios-package-") as temporary:
        for simulator in [False, True]:
            kind = "simulator" if simulator else "device"
            app = Path(temporary) / kind / "VNTRemote.app"
            env = dict(os.environ, VNT_IOS_TARGET="aarch64-apple-ios-sim" if simulator else "aarch64-apple-ios",
                       VNT_IOS_OUTPUT=str(app), VNT_MOBILE_UI_DIR=str(ROOT / "dist/mobile-ui"))
            run(["sh", "scripts/build-ios.sh"], env=env)
            package = validate(app, version, simulator, ui)
            suffix = "ios-simulator-arm64.zip" if simulator else "ios-arm64-unsigned.ipa"
            package.update(archive(app, output / f"vnt-remote-{version}-{suffix}", "" if simulator else "Payload"))
            report["packages"].append(package)
    info = output / f"vnt-remote-{version}-ios-build-info.json"
    info.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    sums = [f"{p['sha256']}  {p['name']}" for p in report["packages"]]
    sums.append(f"{digest(info)}  {info.name}")
    (output / f"vnt-remote-{version}-ios-SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
