import { defineConfig } from '@playwright/test';

const baseURL = process.env.E2E_BASE_URL || 'https://www.wehodlbtc.com';

export default defineConfig({
    testDir: './tests',
    fullyParallel: true,
    forbidOnly: Boolean(process.env.CI),
    retries: process.env.CI ? 1 : 0,
    // Keep concurrency polite against the single production droplet.
    workers: process.env.CI ? 2 : 3,
    timeout: 30_000,
    expect: {
        timeout: 12_000,
    },
    reporter: process.env.CI
        ? [['github'], ['list'], ['html', { open: 'never' }]]
        : [['list'], ['html', { open: 'never' }]],
    use: {
        baseURL,
        viewport: { width: 1440, height: 900 },
        trace: 'on-first-retry',
        screenshot: 'only-on-failure',
    },
});
