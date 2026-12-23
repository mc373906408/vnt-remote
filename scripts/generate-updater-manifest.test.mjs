import { describe, expect, it } from 'vitest';
import { createUpdaterManifest } from './generate-updater-manifest.mjs';

describe('desktop updater manifest', () => {
  it('publishes signed Windows setup and macOS app archive payloads', () => {
    const manifest = createUpdaterManifest({
      version: '0.2.0-beta.1',
      tag: 'v0.2.0-beta.1',
      repository: 'vnt-dev/vnt-remote',
      windowsAssetName: 'vnt-remote-0.2.0-beta.1-windows-x64-setup.exe',
      windowsSignature: 'windows signature\n',
      macosAssetName: 'vnt-remote-0.2.0-beta.1-macos-arm64.app.tar.gz',
      macosSignature: 'macOS signature\n',
      publishedAt: '2026-12-22T00:00:00.000Z',
    });

    expect(Object.keys(manifest.platforms)).toEqual(['windows-x86_64', 'darwin-aarch64']);
    expect(manifest.platforms['windows-x86_64']).toEqual({
      signature: 'windows signature',
      url: 'https://github.com/vnt-dev/vnt-remote/releases/download/v0.2.0-beta.1/vnt-remote-0.2.0-beta.1-windows-x64-setup.exe',
    });
    expect(manifest.platforms['darwin-aarch64']).toEqual({
      signature: 'macOS signature',
      url: 'https://github.com/vnt-dev/vnt-remote/releases/download/v0.2.0-beta.1/vnt-remote-0.2.0-beta.1-macos-arm64.app.tar.gz',
    });
  });

  it('rejects mismatched tags and invalid release repositories', () => {
    const common = {
      version: '0.2.0',
      repository: 'vnt-dev/vnt-remote',
      windowsAssetName: 'setup.exe',
      windowsSignature: 'signed',
      macosAssetName: 'app.tar.gz',
      macosSignature: 'signed',
    };
    expect(() => createUpdaterManifest({ ...common, tag: 'v0.2.1' })).toThrow(
      'Release tag must match the application version',
    );
    expect(() =>
      createUpdaterManifest({ ...common, tag: 'v0.2.0', repository: 'invalid' }),
    ).toThrow('Invalid RELEASE_REPOSITORY');
  });

  it('requires signatures and assets for both platforms', () => {
    const common = {
      version: '0.2.0',
      tag: 'v0.2.0',
      repository: 'vnt-dev/vnt-remote',
      windowsAssetName: 'setup.exe',
      windowsSignature: 'signed',
      macosAssetName: 'app.tar.gz',
      macosSignature: 'signed',
    };
    expect(() => createUpdaterManifest({ ...common, windowsSignature: '' })).toThrow(
      'Windows updater asset name and signature are required',
    );
    expect(() => createUpdaterManifest({ ...common, macosSignature: '' })).toThrow(
      'macOS updater asset name and signature are required',
    );
  });
});
