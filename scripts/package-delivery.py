#!/usr/bin/env python3
"""Pack a staged VNT Remote delivery using its root SHA256SUMS as the file list."""
import argparse
import hashlib
from pathlib import Path, PurePosixPath
import stat
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def package(stage: Path) -> Path:
    stage = stage.resolve(strict=True)
    manifest = (stage / 'SHA256SUMS').read_bytes()
    entries = {}
    for line in manifest.decode('utf-8').splitlines():
        digest, _, name = line.partition('  ')
        path = PurePosixPath(name)
        if (not path.parts or path.is_absolute() or '..' in path.parts or '\\' in name
                or path.as_posix() != name or name == 'SHA256SUMS' or name in entries):
            raise ValueError(f'Invalid delivery entry: {name!r}')
        entries[name] = digest
    if 'vnt-signal' not in entries:
        raise ValueError('Missing vnt-signal in SHA256SUMS')

    output = stage.with_name(f'{stage.name}-delivery.zip')
    with tempfile.TemporaryDirectory(dir=stage.parent) as tmp:
        pending = Path(tmp) / output.name
        with ZipFile(pending, 'w') as archive:
            for name, expected in entries.items():
                source = stage / name
                if not source.resolve().is_relative_to(stage) or not source.is_file():
                    raise ValueError(f'Invalid delivery file: {name}')
                info = ZipInfo.from_file(source, f'{stage.name}/{name}')
                # Windows staging and zipfile.extractall can both lose Linux execute bits.
                info.create_system = 3
                mode = 0o755 if name == 'vnt-signal' else 0o644
                info.external_attr = (stat.S_IFREG | mode) << 16
                if source.suffix not in ('.apk', '.gz', '.dmg', '.zip', '.deb'):
                    info.compress_type = ZIP_DEFLATED
                digest = hashlib.sha256()
                with source.open('rb') as src, archive.open(info, 'w') as dst:
                    while block := src.read(1024 * 1024):
                        digest.update(block)
                        dst.write(block)
                if digest.hexdigest() != expected:
                    raise ValueError(f'Checksum mismatch: {name}')
            checksums = ZipInfo(f'{stage.name}/SHA256SUMS')
            checksums.create_system = 3
            checksums.external_attr = (stat.S_IFREG | 0o644) << 16
            archive.writestr(checksums, manifest, ZIP_DEFLATED)
        pending.replace(output)
    return output


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('stage', type=Path, help='Staged release directory containing SHA256SUMS')
    print(package(parser.parse_args().stage))
