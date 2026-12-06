import { defineConfig } from 'vitest/config';
import vite from './vite.config.ts';

export default defineConfig({
  ...vite,
  test: { include: ['src/**/*.test.ts', 'scripts/**/*.test.mjs'] },
});
