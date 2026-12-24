import { defineConfig } from '@playwright/test';

export default defineConfig({
  // Named, because without it Playwright skips folders git ignores, and e2e is written, not committed.
  testDir: '.',
  testMatch: ['**/e2e/*.spec.ts', '**/checks/*.spec.ts', '**/watch/*.spec.ts'],
  reporter: 'list',
  use: {
    baseURL: 'http://127.0.0.1:4173',
    // A Chromium already on the machine, in place of the one Playwright downloads.
    launchOptions: process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {},
  },
  webServer: { command: 'node serve.mjs', url: 'http://127.0.0.1:4173' },
});
