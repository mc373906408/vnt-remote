import console from 'node:console';
import { basename, resolve } from 'node:path';
import { readFileSync, writeFileSync } from 'node:fs';
import process from 'node:process';

export function createUpdaterManifest({
  version,
  tag,
  repository,
  windowsAssetName,
  windowsSignature,
  macosAssetName,
  macosSignature,
  publishedAt = new Date().toISOString(),
}) {
  if (tag !== `v${version}`) throw new Error('Release tag must match the application version');
  if (!/^[\w.-]+\/[\w.-]+$/.test(repository)) throw new Error('Invalid RELEASE_REPOSITORY');
  if (!windowsAssetName || !windowsSignature.trim())
    throw new Error('Windows updater asset name and signature are required');
  if (!macosAssetName || !macosSignature.trim())
    throw new Error('macOS updater asset name and signature are required');

  return {
    version: tag,
    notes: `VNT Remote ${tag}`,
    pub_date: publishedAt,
    platforms: {
      'windows-x86_64': {
        signature: windowsSignature.trim(),
        url: `https://github.com/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(windowsAssetName)}`,
      },
      'darwin-aarch64': {
        signature: macosSignature.trim(),
        url: `https://github.com/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(macosAssetName)}`,
      },
    },
  };
}

function main() {
  const repository = process.env.RELEASE_REPOSITORY || 'vnt-dev/vnt-remote';
  const tag = process.env.RELEASE_TAG;
  if (!tag) throw new Error('RELEASE_TAG is required');

  const root = resolve('.');
  const { version } = JSON.parse(readFileSync(resolve(root, 'package.json'), 'utf8'));
  const windowsPath = resolve(
    root,
    `target/release/bundle/inno/vnt-remote-${version}-windows-x64-setup.exe.sig`,
  );
  const macosPath = resolve(
    root,
    `target/release/bundle/updater/vnt-remote-${version}-macos-arm64.app.tar.gz.sig`,
  );
  const manifest = createUpdaterManifest({
    version,
    tag,
    repository,
    windowsAssetName: basename(windowsPath, '.sig'),
    windowsSignature: readFileSync(windowsPath, 'utf8'),
    macosAssetName: basename(macosPath, '.sig'),
    macosSignature: readFileSync(macosPath, 'utf8'),
  });
  const output = resolve(root, 'target/release/bundle/inno/latest.json');
  writeFileSync(output, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`Updater manifest: ${output}`);
}

if (
  process.argv[1] &&
  resolve(process.argv[1]) === resolve('scripts/generate-updater-manifest.mjs')
)
  main();
