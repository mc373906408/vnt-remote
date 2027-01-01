#!/usr/bin/env python3
"""Build the same offline Dioxus bundle for Android and iOS native shells."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.request
import urllib.error


def run(arguments, root):
    subprocess.run([str(x) for x in arguments], cwd=root, check=True)


def download(url):
    request = urllib.request.Request(url, headers={"User-Agent": "vnt-mobile-ui-build"})
    with urllib.request.urlopen(request, timeout=45) as response:
        return response.read()


def bindgen_tool(root, version, supplied):
    if supplied:
        return Path(supplied).resolve()
    installed = shutil.which("wasm-bindgen")
    if installed and subprocess.check_output([installed, "--version"], text=True).strip().split()[-1] == version:
        return Path(installed)
    system = platform.system()
    cpu = "aarch64" if platform.machine().lower() in ("aarch64", "arm64") else "x86_64"
    targets = {"Windows": f"{cpu}-pc-windows-msvc", "Darwin": f"{cpu}-apple-darwin", "Linux": f"{cpu}-unknown-linux-musl"}
    target = targets[system]
    tools = root / ".cache" / "mobile-tools" / f"wasm-bindgen-{version}-{target}"
    binary = tools / ("wasm-bindgen.exe" if system == "Windows" else "wasm-bindgen")
    if binary.exists():
        return binary
    asset = f"wasm-bindgen-{version}-{target}.tar.gz"
    item = {"browser_download_url": f"https://github.com/wasm-bindgen/wasm-bindgen/releases/download/{version}/{asset}"}
    try:
        metadata = json.loads(download(f"https://api.github.com/repos/wasm-bindgen/wasm-bindgen/releases/tags/{version}"))
        item = next(x for x in metadata["assets"] if x["name"] == asset)
    except urllib.error.HTTPError as error:
        if error.code != 403:
            raise
    archive = download(item["browser_download_url"])
    digest = "sha256:" + hashlib.sha256(archive).hexdigest()
    if item.get("digest") and item["digest"] != digest:
        raise RuntimeError("wasm-bindgen release archive digest mismatch")
    tools.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temporary:
        source = Path(temporary) / asset
        source.write_bytes(archive)
        with tarfile.open(source, "r:gz") as bundle:
            bundle.extractall(Path(temporary) / "expanded", filter="data")
        extracted = next((Path(temporary) / "expanded").rglob(binary.name))
        shutil.copy2(extracted, binary)
    binary.chmod(binary.stat().st_mode | 0o111)
    (tools / "release.json").write_text(json.dumps({"url": item["browser_download_url"], "digest": digest}), encoding="utf-8")
    return binary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--bindgen")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    output = args.output.resolve()
    target = (args.target_dir or root / "target").resolve()
    run(["cargo", "build", "--locked", "-p", "vnt-mobile-ui", "--release", "--target", "wasm32-unknown-unknown", "--target-dir", target], root)
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    version = next(p["version"] for p in lock["package"] if p["name"] == "wasm-bindgen")
    tool = bindgen_tool(root, version, args.bindgen)
    actual = subprocess.check_output([str(tool), "--version"], text=True).strip().split()[-1]
    if actual != version:
        raise RuntimeError(f"wasm-bindgen CLI {actual} must match Cargo.lock {version}")
    output.mkdir(parents=True, exist_ok=True)
    run([tool, "--target", "web", "--no-typescript", "--out-dir", output, target / "wasm32-unknown-unknown" / "release" / "vnt_mobile_ui.wasm"], root)
    shutil.copytree(root / "crates" / "vnt-mobile-ui" / "assets", output, dirs_exist_ok=True)
    hashes = {p.relative_to(output).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(output.rglob("*")) if p.is_file() and p.name != "bundle.json"}
    (output / "bundle.json").write_text(json.dumps({"framework": "Dioxus 0.7.10", "wasmBindgen": version, "files": hashes}, indent=2) + "\n", encoding="utf-8")
    print(f"Built shared mobile UI: {len(hashes)} files in {output}")


if __name__ == "__main__":
    main()
