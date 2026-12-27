import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { stageInnoPayload } from './package-inno.mjs';

const temporaryDirectories = [];

function makeRepositoryFixture() {
  const root = mkdtempSync(join(tmpdir(), 'vnt-remote-inno-'));
  temporaryDirectories.push(root);
  const write = (path, contents) => {
    const fullPath = resolve(root, path);
    mkdirSync(join(fullPath, '..'), { recursive: true });
    writeFileSync(fullPath, contents);
  };
  write('target/release/vnt-remote.exe', 'native app');
  write('target/release/vnt-service.exe', 'service');
  write('desktop/native-runtime/avcodec-61.dll', 'codec');
  write('desktop/native-runtime/avutil-59.dll', 'util');
  write('desktop/native-runtime/vnt-x264-worker.exe', 'x264 worker');
  write('desktop/native-runtime/licenses/x264-worker/COPYING', 'x264 worker license');
  write('desktop/native-runtime/licenses/VPL.txt', 'VPL license');
  write('desktop/native-runtime/licenses/x265-COPYING.txt', 'x265 license');
  write('desktop/licenses/openh264-LICENSE.txt', 'OpenH264 license');
  write('vendor/vnt-core/LICENSE', 'vnt license');
  write('crates/vnt-regions/LICENSE', 'uulan license');
  write('vendor/opus/COPYING', 'opus license');
  write('vendor/gpui/LICENSE-APACHE', 'GPUI license');
  return root;
}

afterEach(() => {
  for (const directory of temporaryDirectories.splice(0)) {
    rmSync(directory, { recursive: true, force: true });
  }
});

describe('Inno Setup packaging', () => {
  it('skips the Inno wizard and system reboot only for updater launches', () => {
    const updater = readFileSync(resolve('desktop/src/updates.rs'), 'utf8');
    expect(updater).toContain('/UPDATE /R /SP- /SILENT /SUPPRESSMSGBOXES /NORESTART');
    const script = readFileSync(resolve('desktop/installer/vnt-remote.iss'), 'utf8');
    expect(script).toContain("HasCommandLineParam('/R')");
    expect(script).toContain('Check: ShouldRestartAfterUpdate');
  });

  it('lets Inno Setup request elevation without relaunching the same installer', () => {
    const script = readFileSync(resolve('desktop/installer/vnt-remote.iss'), 'utf8');

    expect(script).toMatch(/^PrivilegesRequired=admin$/m);
    expect(script).not.toContain("ExpandConstant('{srcexe}')");
  });

  it('stages the app, service, runtime DLLs, and all license groups', () => {
    const root = makeRepositoryFixture();
    const result = stageInnoPayload({
      root,
      version: '0.2.0-beta.1',
    });

    expect(readFileSync(join(result.stageDirectory, 'vnt-remote.exe'), 'utf8')).toContain(
      'native app',
    );
    expect(readFileSync(join(result.stageDirectory, 'vnt-service.exe'), 'utf8')).toBe('service');
    expect(readFileSync(join(result.stageDirectory, 'avcodec-61.dll'), 'utf8')).toBe('codec');
    expect(existsSync(join(result.stageDirectory, 'licenses/x265-COPYING.txt'))).toBe(false);
    expect(readFileSync(join(result.stageDirectory, 'vnt-x264-worker.exe'), 'utf8')).toBe(
      'x264 worker',
    );
    expect(readFileSync(join(result.stageDirectory, 'licenses/x264-worker/COPYING'), 'utf8')).toBe(
      'x264 worker license',
    );
    expect(readFileSync(join(result.stageDirectory, 'licenses/VPL.txt'), 'utf8')).toBe(
      'VPL license',
    );
    expect(readFileSync(join(result.stageDirectory, 'licenses/openh264-LICENSE.txt'), 'utf8')).toBe(
      'OpenH264 license',
    );
    expect(readFileSync(join(result.stageDirectory, 'licenses/vnt-core-LICENSE.txt'), 'utf8')).toBe(
      'vnt license',
    );
    expect(readFileSync(join(result.stageDirectory, 'licenses/uulan-LICENSE.txt'), 'utf8')).toBe(
      'uulan license',
    );
    expect(result.installerPath).toContain('vnt-remote-0.2.0-beta.1-windows-x64-setup.exe');
    expect(result).not.toHaveProperty('updaterPath');
  });
});
