import { execFileSync } from 'node:child_process';
import console from 'node:console';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
} from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import process from 'node:process';
import { pathToFileURL } from 'node:url';
import { stageVideoRuntime } from './stage-video-runtime.mjs';

export function packageMacosDmg(app, output) {
  const staging = mkdtempSync(join(dirname(output), '.dmg-'));
  try {
    const contents = join(staging, 'contents');
    const image = join(staging, 'VNT Remote.dmg');
    mkdirSync(contents);
    execFileSync('/usr/bin/ditto', [app, join(contents, basename(app))], { stdio: 'inherit' });
    symlinkSync('/Applications', join(contents, 'Applications'));

    execFileSync(
      '/usr/bin/hdiutil',
      [
        'create',
        '-fs',
        'HFS+',
        '-format',
        'UDZO',
        '-volname',
        'VNT Remote',
        '-srcfolder',
        contents,
        image,
      ],
      { stdio: 'inherit' },
    );
    execFileSync('/usr/bin/hdiutil', ['verify', image], { stdio: 'inherit' });
    renameSync(image, output);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

function main() {
  if (process.platform !== 'darwin' || process.arch !== 'arm64') {
    throw new Error('macOS DMG packaging requires Apple Silicon');
  }

  const { version } = JSON.parse(readFileSync(resolve('package.json'), 'utf8'));
  const app = resolve('target/release/bundle/macos/vnt-remote.app');
  if (!existsSync(app)) throw new Error(`Missing application bundle: ${app}`);

  const architecture = execFileSync(
    '/usr/bin/lipo',
    ['-archs', resolve(app, 'Contents/MacOS/vnt-remote')],
    { encoding: 'utf8' },
  ).trim();
  if (architecture !== 'arm64') throw new Error(`Expected arm64 application, got ${architecture}`);

  const licenses = resolve(app, 'Contents/Resources/licenses');
  const libraries = stageVideoRuntime(resolve(app, 'Contents/Frameworks'), {
    licensesDestination: licenses,
  });
  copyFileSync(resolve('vendor/gpui/LICENSE-APACHE'), resolve(licenses, 'GPUI-LICENSE-APACHE.txt'));
  for (const library of libraries) {
    execFileSync('/usr/bin/codesign', ['--force', '--sign', '-', library], { stdio: 'inherit' });
  }
  execFileSync('/usr/bin/codesign', ['--force', '--sign', '-', app], { stdio: 'inherit' });
  execFileSync('/usr/bin/codesign', ['--verify', '--deep', '--strict', app], { stdio: 'inherit' });

  if (process.env.TAURI_SIGNING_PRIVATE_KEY && process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD) {
    const updateDirectory = resolve('target/release/bundle/updater');
    mkdirSync(updateDirectory, { recursive: true });
    const updateArchive = resolve(updateDirectory, `vnt-remote-${version}-macos-arm64.app.tar.gz`);
    execFileSync('/usr/bin/tar', ['-czf', updateArchive, '-C', dirname(app), basename(app)], {
      stdio: 'inherit',
    });
    execFileSync(
      process.execPath,
      [
        'node_modules/@tauri-apps/cli/tauri.js',
        'signer',
        'sign',
        '--app-version',
        version,
        updateArchive,
      ],
      { stdio: 'inherit' },
    );
    if (!existsSync(`${updateArchive}.sig`))
      throw new Error(`Tauri updater signature was not created for ${updateArchive}`);
    console.log(`macOS updater archive: ${updateArchive}`);
  }

  const outputDirectory = resolve('target/release/bundle/dmg');
  mkdirSync(outputDirectory, { recursive: true });
  const output = resolve(outputDirectory, `vnt-remote-${version}-macos-arm64.dmg`);
  packageMacosDmg(app, output);
  console.log(`macOS disk image: ${output}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
