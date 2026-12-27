#!/usr/bin/env python3
"""Stage and test the release SDK against its public CMake project."""
import json
import os
import platform
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
RELEASE = ROOT / 'target/release'
OUTPUT = RELEASE / 'bundle/sdk'
VERSION = json.loads((ROOT / 'package.json').read_text(encoding='utf-8'))['version']
SYSTEM = {
    ('win32', 'amd64'): ('windows-x64', 'vnt_remote.dll'),
    ('linux', 'x86_64'): ('linux-x64', 'libvnt_remote.so'),
    ('darwin', 'arm64'): ('macos-arm64', 'libvnt_remote.dylib'),
}


def run(*args, **kwargs):
    subprocess.run(args, check=True, cwd=ROOT, **kwargs)


def package():
    windows = sys.platform == 'win32'
    mac = sys.platform == 'darwin'
    apple_target = mac and os.getenv('CARGO_BUILD_TARGET') == 'aarch64-apple-darwin'
    machine = platform.machine().lower()
    target, library = SYSTEM[sys.platform, 'arm64' if apple_target else machine]
    binaries = ROOT / 'target/aarch64-apple-darwin/release' if apple_target else RELEASE
    name = f'vnt-remote-{VERSION}-{target}-sdk'
    OUTPUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUTPUT) as tmp:
        base = Path(tmp)
        sdk = base / name
        build = base / 'build'
        shutil.copytree(ROOT / 'sdk', sdk, ignore=shutil.ignore_patterns('lib', 'build', 'bin'))
        lib = sdk / 'lib'
        lib.mkdir()
        shutil.copy2(binaries / library, lib)
        if windows or mac:
            run('node', 'scripts/stage-video-runtime.mjs', lib)
        if windows:
            shutil.copy2(RELEASE / 'vnt_remote.dll.lib', lib / 'vnt_remote.lib')
        elif mac:
            run('install_name_tool', '-id', '@rpath/' + library, '-add_rpath', '@loader_path', lib / library)
            for item in lib.glob('*.dylib'):
                run('codesign', '-f', '-s', '-', item)
        else:
            # Ship the distro package names for the dynamically linked ABI.
            deps = subprocess.check_output(['bash', 'scripts/linux-depends.sh', lib / library], cwd=ROOT, text=True)
            (sdk / 'Depends').write_text(deps, encoding='utf-8')
        licenses = lib / 'licenses'
        licenses.mkdir(exist_ok=True)
        for source, dest in [
            ('LICENSE', 'VNT-Remote.txt'), ('crates/vnt-regions/LICENSE', 'uulan.txt'),
            ('vendor/vnt-core/LICENSE', 'vnt-core.txt'), ('vendor/opus/COPYING', 'opus.txt'),
            ('desktop/licenses/openh264-LICENSE.txt', 'openh264.txt'),
        ]:
            shutil.copy2(ROOT / source, licenses / dest)
        cmake_target = ['-DCMAKE_OSX_ARCHITECTURES=arm64', '-DCMAKE_OSX_DEPLOYMENT_TARGET=14.0'] if mac else []
        run('cmake', '-S', sdk, '-B', build, '-DCMAKE_BUILD_TYPE=Release', *cmake_target)
        run('cmake', '--build', build, '--config', 'Release')
        run('cmake', '--install', build, '--config', 'Release', '--prefix', sdk)
        exe = sdk / 'bin' / ('vnt_example.exe' if windows else 'vnt_example')
        if windows:
            # The loader searches next to the executable first. Keep a single DLL set.
            exe = Path(shutil.move(exe, lib))
            (sdk / 'bin').rmdir()
        elif mac:
            run('codesign', '-f', '-s', '-', exe)
            for binary in [exe, *lib.glob('*.dylib')]:
                if subprocess.check_output(['lipo', '-archs', binary], text=True).strip() != 'arm64':
                    raise RuntimeError(f'Expected Apple Silicon binary: {binary}')
                run('codesign', '--verify', '--strict', binary)
        if apple_target and machine == 'x86_64':
            print('Cross-compiled arm64 SDK. Runtime version check requires Apple Silicon.')
        else:
            version = subprocess.check_output([exe, '--version'], text=True, cwd=base).strip()
            if version != VERSION:
                raise RuntimeError(f'Expected SDK {VERSION}, loaded {version}')
        archive = shutil.make_archive(str(base / name), 'zip' if windows else 'gztar', base, name)
        path = OUTPUT / Path(archive).name
        Path(archive).replace(path)
        print(path)


if __name__ == '__main__':
    package()
