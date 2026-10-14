// Playwright drives the native app through its automation port (see app/ox-native/src/
// automation.rs) with the `request` API: no browser is involved, and the app window stays
// hidden. One app instance is shared by all tests, so they run serially.
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './specs',
  fullyParallel: false,
  workers: 1,
  timeout: 60_000,
  reporter: [['list'], ['html', { open: 'never', outputFolder: 'report' }]],
  outputDir: 'test-results',
});
