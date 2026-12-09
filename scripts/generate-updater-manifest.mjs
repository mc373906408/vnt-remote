import { basename, resolve } from 'node:path';
import console from 'node:console';
import { readFileSync, writeFileSync } from 'node:fs';
import process from 'node:process';

export function createWindowsUpdaterManifest({
  version,
  tag,
  repository,
  assetName,
  signature,
  publishedAt = new Date().toISOString(),
}) {
  if (tag !== `v${version}`) throw new Error('Release tag must match the application version');
  if (!/^[\w.-]+\/[\w.-]+$/.test(repository)) throw new Error('Invalid RELEASE_REPOSITORY');
  if (!assetName || !signature.trim())
    throw new Error('Updater asset name and signature are required');

  return {
    version: tag,
    notes: `VNT Remote ${tag} Windows update`,
    pub_date: publishedAt,
    platforms: {
      'windows-x86_64': {
        signature: signature.trim(),
        url: `https://github.com/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(assetName)}`,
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
  const updaterPath = resolve(
    root,
    `target/release/bundle/inno/vnt-remote-${version}-windows-x64-update.exe`,
  );
  const signature = readFileSync(`${updaterPath}.sig`, 'utf8');
  const manifest = createWindowsUpdaterManifest({
    version,
    tag,
    repository,
    assetName: basename(updaterPath),
    signature,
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
