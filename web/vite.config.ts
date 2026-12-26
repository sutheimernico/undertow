import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  base: process.env.BASE_PATH ?? '/', // GitHub Pages serves the site below /undertow/
  plugins: [react()],
  server: { host: '127.0.0.1', port: 5310, strictPort: true },
  preview: { host: '127.0.0.1', port: 5310, strictPort: true },
  worker: { format: 'es' },
  build: { target: 'es2023' },
  test: { include: ['src/**/*.test.ts'], testTimeout: 30_000 },
});
