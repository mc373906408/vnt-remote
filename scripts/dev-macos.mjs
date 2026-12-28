import process from 'node:process';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, URL } from 'node:url';

import { buildMacosApp } from './package-macos-dmg.mjs';
const root = fileURLToPath(new URL('../', import.meta.url));
buildMacosApp(true);
const signature = spawnSync('codesign', ['-d', '-r-', 'target/debug/bundle/macos/vnt-remote.app'], {
  cwd: root,
  encoding: 'utf8',
});
if (`${signature.stdout ?? ''}${signature.stderr ?? ''}`.includes('designated => cdhash')) {
  process.stderr.write(
    '\n当前应用使用 ad-hoc 签名，修改并重新构建后可能需要重新授权屏幕录制和辅助功能。\n' +
      '若系统设置显示已授权但应用检测未开启，请移除旧条目，再添加并授权当前 .app。\n' +
      '只需重新打开时，请使用 npm run start:macos，避免重复构建。\n\n',
  );
}
if (!process.argv.includes('--build-only')) {
  const opened = spawnSync('open', ['target/debug/bundle/macos/vnt-remote.app'], {
    cwd: root,
    stdio: 'inherit',
  });
  if (opened.error) throw opened.error;
  if (opened.status !== 0) process.exit(opened.status ?? 1);
}
