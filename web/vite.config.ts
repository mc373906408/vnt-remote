import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';
export default defineConfig({
  plugins: [vue()],
  server: { proxy: { '/ws': { target: 'ws://127.0.0.1:8787', ws: true } } },
});
