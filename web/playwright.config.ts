import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: 'e2e',
  timeout: 60_000,
  workers: 1,
  reporter: 'line',
  use: { baseURL: 'http://127.0.0.1:5310', viewport: { width: 1440, height: 900 }, locale: 'de-DE' },
  webServer: { command: 'pnpm preview', url: 'http://127.0.0.1:5310', reuseExistingServer: true },
});
