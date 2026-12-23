import process from 'node:process';
import { spawnSync } from 'node:child_process';

if (process.platform !== 'darwin' || process.arch !== 'arm64') {
  throw new Error('macOS DMG builds require Apple Silicon');
}

const result = spawnSync(
  process.execPath,
  [
    'node_modules/@tauri-apps/cli/tauri.js',
    'build',
    '--config',
    'src-tauri/tauri.macos.conf.json',
    '--',
    '--locked',
  ],
  {
    stdio: 'inherit',
    env: { ...process.env, MACOSX_DEPLOYMENT_TARGET: '14.0' },
  },
);

if (result.error) throw result.error;
if (result.status !== 0) process.exit(result.status ?? 1);

const packaging = spawnSync(process.execPath, ['scripts/package-macos-dmg.mjs'], {
  stdio: 'inherit',
});
if (packaging.error) throw packaging.error;
if (packaging.status !== 0) process.exit(packaging.status ?? 1);
