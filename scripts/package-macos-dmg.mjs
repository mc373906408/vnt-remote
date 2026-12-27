import { execFileSync } from 'node:child_process';
import console from 'node:console';
import {
  copyFileSync,
  existsSync,
  cpSync,
  writeFileSync,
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

export function buildMacosApp(debug = false) {
  const target = 'aarch64-apple-darwin';
  const explicitTarget = process.env.CARGO_BUILD_TARGET === target;
  const cross = !debug && process.arch === 'x64' && explicitTarget;
  if (process.platform !== 'darwin' || (process.arch !== 'arm64' && !cross)) {
    throw new Error('macOS bundles require an Apple Silicon target');
  }
  const { version } = JSON.parse(readFileSync(resolve('package.json'), 'utf8'));
  const profile = debug ? 'debug' : 'release';
  const app = resolve('target', profile, 'bundle/macos/vnt-remote.app');
  const env = { ...process.env, MACOSX_DEPLOYMENT_TARGET: '14.0' };
  execFileSync('python3', ['scripts/build-video-deps.py'], { stdio: 'inherit', env });
  const args = ['build', '--locked', '-p', 'vnt-remote', '-p', 'vnt-sdk'];
  if (!debug) args.push('--release');
  execFileSync('cargo', args, { stdio: 'inherit', env });
  const info = readFileSync('desktop/Info.macos.plist', 'utf8')
    .replaceAll('VNT_MARKETING_VERSION', version)
    .replaceAll('VNT_BUILD_VERSION', version.split(/[-+]/)[0]);
  rmSync(app, { force: true, recursive: true });
  mkdirSync(join(app, 'Contents/MacOS'), { recursive: true });
  mkdirSync(join(app, 'Contents/Resources'), { recursive: true });
  const binary = resolve('target', explicitTarget ? target : '', profile, 'vnt-remote');
  copyFileSync(binary, join(app, 'Contents/MacOS/vnt-remote'));
  copyFileSync('desktop/icons/icon.icns', join(app, 'Contents/Resources/icon.icns'));
  writeFileSync(join(app, 'Contents/Info.plist'), info);
  execFileSync('/usr/bin/plutil', ['-lint', join(app, 'Contents/Info.plist')], {
    stdio: 'inherit',
  });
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
  cpSync('desktop/licenses', licenses, { recursive: true });
  copyFileSync('vendor/vnt-core/LICENSE', join(licenses, 'vnt-core-LICENSE.txt'));
  copyFileSync('crates/vnt-regions/LICENSE', join(licenses, 'uulan-LICENSE.txt'));
  copyFileSync('vendor/opus/COPYING', join(licenses, 'opus-COPYING.txt'));
  copyFileSync(resolve('vendor/gpui/LICENSE-APACHE'), resolve(licenses, 'GPUI-LICENSE-APACHE.txt'));
  for (const library of libraries) {
    execFileSync('/usr/bin/codesign', ['--force', '--sign', '-', library], { stdio: 'inherit' });
  }
  execFileSync('/usr/bin/codesign', ['--force', '--sign', '-', app], { stdio: 'inherit' });
  execFileSync('/usr/bin/codesign', ['--verify', '--deep', '--strict', app], { stdio: 'inherit' });

  return { app, version };
}

function main() {
  const { app, version } = buildMacosApp();
  if (process.env.VNT_SIGNING_PRIVATE_KEY && process.env.VNT_SIGNING_PRIVATE_KEY_PASSWORD) {
    const updateDirectory = resolve('target/release/bundle/updater');
    mkdirSync(updateDirectory, { recursive: true });
    const updateArchive = resolve(updateDirectory, `vnt-remote-${version}-macos-arm64.app.tar.gz`);
    execFileSync('/usr/bin/tar', ['-czf', updateArchive, '-C', dirname(app), basename(app)], {
      stdio: 'inherit',
    });
    execFileSync(
      'cargo',
      ['run', '--locked', '--manifest-path', 'tools/update-signer/Cargo.toml', '--', updateArchive],
      {
        stdio: 'inherit',
        env: { ...process.env, RELEASE_TAG: process.env.RELEASE_TAG || 'v' + version },
      },
    );
    if (!existsSync(`${updateArchive}.sig`))
      throw new Error(`Minisign updater signature was not created for ${updateArchive}`);
    console.log(`macOS updater archive: ${updateArchive}`);
  }

  const outputDirectory = resolve('target/release/bundle/dmg');
  mkdirSync(outputDirectory, { recursive: true });
  const output = resolve(outputDirectory, `vnt-remote-${version}-macos-arm64.dmg`);
  packageMacosDmg(app, output);
  console.log(`macOS disk image: ${output}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
