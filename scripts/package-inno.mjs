import { execFileSync } from 'node:child_process';
import console from 'node:console';
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import process from 'node:process';
import { stageVideoLicenses } from './stage-video-runtime.mjs';

export function stageInnoPayload({ root, version }) {
  const bundleDirectory = resolve(root, 'target/release/bundle/inno');
  const stageDirectory = join(bundleDirectory, 'stage');
  const mainBinary = resolve(root, 'target/release/vnt-remote.exe');
  const serviceBinary = resolve(root, 'target/release/vnt-service.exe');
  const runtimeDirectory = resolve(root, 'desktop/native-runtime');
  const runtimeLibraries = readdirSync(runtimeDirectory).filter((name) => name.endsWith('.dll'));

  if (runtimeLibraries.length === 0) {
    throw new Error(`No native runtime DLLs found in ${runtimeDirectory}`);
  }

  rmSync(stageDirectory, { recursive: true, force: true });
  mkdirSync(join(stageDirectory, 'licenses'), { recursive: true });
  copyFileSync(mainBinary, join(stageDirectory, 'vnt-remote.exe'));
  copyFileSync(serviceBinary, join(stageDirectory, 'vnt-service.exe'));
  copyFileSync(
    join(runtimeDirectory, 'vnt-x264-worker.exe'),
    join(stageDirectory, 'vnt-x264-worker.exe'),
  );

  for (const library of runtimeLibraries) {
    copyFileSync(join(runtimeDirectory, library), join(stageDirectory, library));
  }

  stageVideoLicenses(join(runtimeDirectory, 'licenses'), join(stageDirectory, 'licenses'));

  for (const [source, name] of [
    ['crates/vnt-regions/LICENSE', 'uulan-LICENSE.txt'],
    ['vendor/vnt-core/LICENSE', 'vnt-core-LICENSE.txt'],
    ['vendor/opus/COPYING', 'opus-COPYING.txt'],
    ['vendor/gpui/LICENSE-APACHE', 'GPUI-LICENSE-APACHE.txt'],
  ]) {
    copyFileSync(resolve(root, source), join(stageDirectory, 'licenses', name));
  }

  const versionLabel = version.replaceAll(/[\\/:*?"<>|]/g, '-');
  if (!versionLabel) throw new Error('Application version is empty');
  return {
    bundleDirectory,
    stageDirectory,
    installerPath: join(bundleDirectory, `vnt-remote-${versionLabel}-windows-x64-setup.exe`),
  };
}

function findInnoCompiler() {
  const candidates = [
    process.env.INNO_SETUP_COMPILER,
    join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Inno Setup 6', 'ISCC.exe'),
    join(process.env.ProgramFiles || 'C:\\Program Files', 'Inno Setup 6', 'ISCC.exe'),
  ].filter(Boolean);
  return candidates.find((candidate) => existsSync(candidate)) || 'ISCC.exe';
}

export function compileInnoInstallers({ root, version, compiler = findInnoCompiler() }) {
  const installerScript = resolve(root, 'desktop/installer/vnt-remote.iss');
  const installerDirectory = dirname(installerScript);
  execFileSync(compiler, [`/DAppVersion=${version}`, installerScript], {
    cwd: installerDirectory,
    stdio: 'inherit',
  });
}

function main() {
  if (process.platform !== 'win32') {
    throw new Error('Inno Setup packages can only be compiled on Windows');
  }

  const root = resolve('.');
  const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
  const target = execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host: (.+)$/m)?.[1];
  if (!target?.includes('x86_64-pc-windows-msvc')) {
    throw new Error(`Expected x64 MSVC Windows build target, received ${target || 'unknown'}`);
  }

  const binaryVersion = execFileSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      "(Get-Item -LiteralPath 'target/release/vnt-remote.exe').VersionInfo.ProductVersion",
    ],
    { encoding: 'utf8' },
  ).trim();
  if (binaryVersion !== version) throw new Error('Desktop product version must match package.json');
  const outputs = stageInnoPayload({ root, version });
  execFileSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-NonInteractive',
      '-ExecutionPolicy',
      'RemoteSigned',
      '-File',
      resolve(root, 'scripts/stage-virtual-driver.ps1'),
      '-Destination',
      join(outputs.stageDirectory, 'vdd'),
    ],
    { stdio: 'inherit' },
  );
  copyFileSync(
    resolve(root, 'crates/vnt-host/src/windows/virtual_monitor/LICENSE'),
    join(outputs.stageDirectory, 'licenses/virtual-monitor-MIT.txt'),
  );
  compileInnoInstallers({ root, version });
  if (!existsSync(outputs.installerPath))
    throw new Error(`Inno Setup did not create ${outputs.installerPath}`);
  console.log(`Inno Setup installer: ${outputs.installerPath}`);
}

if (process.argv[1] && resolve(process.argv[1]) === resolve('scripts/package-inno.mjs')) main();
