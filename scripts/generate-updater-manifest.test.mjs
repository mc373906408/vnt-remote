import { describe, expect, it } from 'vitest';
import { createWindowsUpdaterManifest } from './generate-updater-manifest.mjs';

describe('Windows updater manifest', () => {
  it('publishes the signed Inno Setup package under the generic Windows target', () => {
    const manifest = createWindowsUpdaterManifest({
      version: '0.2.0-beta.1',
      tag: 'v0.2.0-beta.1',
      repository: 'vnt-dev/vnt-remote',
      assetName: 'vnt-remote-0.2.0-beta.1-windows-x64-update.exe',
      signature: 'signature text\n',
      publishedAt: '2026-12-09T00:00:00.000Z',
    });

    expect(Object.keys(manifest.platforms)).toEqual(['windows-x86_64']);
    expect(manifest.platforms['windows-x86_64']).toEqual({
      signature: 'signature text',
      url: 'https://github.com/vnt-dev/vnt-remote/releases/download/v0.2.0-beta.1/vnt-remote-0.2.0-beta.1-windows-x64-update.exe',
    });
  });

  it('rejects mismatched tags and invalid release repositories', () => {
    expect(() =>
      createWindowsUpdaterManifest({
        version: '0.2.0',
        tag: 'v0.2.1',
        repository: 'vnt-dev/vnt-remote',
        assetName: 'update.exe',
        signature: 'signed',
      }),
    ).toThrow('Release tag must match the application version');
    expect(() =>
      createWindowsUpdaterManifest({
        version: '0.2.0',
        tag: 'v0.2.0',
        repository: 'invalid',
        assetName: 'update.exe',
        signature: 'signed',
      }),
    ).toThrow('Invalid RELEASE_REPOSITORY');
  });
});
