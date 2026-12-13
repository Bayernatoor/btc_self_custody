import { expect, test } from '@playwright/test';
import { assertNoBrokenImages, gotoHydrated, monitorPageErrors } from './helpers';

const ROUTES: { path: string; hasSse?: boolean }[] = [
    // Main site
    { path: '/' },
    { path: '/guides' },
    { path: '/faq' },
    { path: '/about' },
    // Observatory primary views
    { path: '/observatory' },
    { path: '/observatory/heartbeat', hasSse: true },
    { path: '/observatory/charts/network' },
    { path: '/observatory/charts/fees' },
    { path: '/observatory/charts/mining' },
    { path: '/observatory/charts/embedded' },
    { path: '/observatory/charts/post-quantum' },
    { path: '/observatory/logbook' },
    { path: '/observatory/almanac' },
    { path: '/observatory/archives' },
    { path: '/observatory/lookout' },
    { path: '/observatory/horizon' },
    // Learn / Methodology
    { path: '/observatory/learn' },
    { path: '/observatory/learn/post-quantum' },
    { path: '/observatory/learn/methodology' },
    { path: '/observatory/learn/protocols' },
];

test.describe('All routes render cleanly with zero runtime errors', () => {
    for (const { path, hasSse } of ROUTES) {
        test(`GET ${path}`, async ({ page, baseURL }) => {
            const monitor = monitorPageErrors(page, baseURL!);

            const status = await gotoHydrated(page, path, Boolean(hasSse));
            expect(status, `HTTP status for ${path}`).toBe(200);

            // Every route should render a visible primary heading.
            const h1 = page.locator('h1').first();
            await expect(h1).toBeVisible();
            await expect(h1).not.toBeEmpty();

            await assertNoBrokenImages(page);
            monitor.assertClean();
        });
    }
});
