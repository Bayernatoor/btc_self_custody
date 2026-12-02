import { expect, test } from '@playwright/test';
import { gotoHydrated, monitorPageErrors } from './helpers';

// Pixel / iPhone class mobile viewport.
test.use({ viewport: { width: 390, height: 844 } });

const MOBILE_ROUTES = [
    '/',
    '/guides',
    '/observatory',
    '/observatory/almanac',
    '/observatory/heartbeat',
    '/observatory/charts/network',
    '/observatory/charts/post-quantum',
    '/observatory/lookout',
    '/observatory/horizon',
];

test.describe('Mobile layout & horizontal overflow guard (390x844)', () => {
    for (const path of MOBILE_ROUTES) {
        test(`no horizontal overflow on ${path}`, async ({ page, baseURL }) => {
            const monitor = monitorPageErrors(page, baseURL!);

            const status = await gotoHydrated(page, path, path.includes('heartbeat'));
            expect(status).toBe(200);

            const { scrollWidth, innerWidth } = await page.evaluate(() => ({
                scrollWidth: document.documentElement.scrollWidth,
                innerWidth: window.innerWidth,
            }));

            expect(
                scrollWidth,
                `Horizontal overflow on ${path}: scrollWidth=${scrollWidth} > innerWidth=${innerWidth}`,
            ).toBeLessThanOrEqual(innerWidth + 1);

            monitor.assertClean();
        });
    }

    test('main site mobile hamburger menu opens within viewport', async ({ page, baseURL }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/');
        const btn = page.locator('#navbar_hamburger_menu');
        await expect(btn).toBeVisible();
        await btn.click();

        const menu = page.locator('nav [role="menu"]');
        await expect(menu).toBeVisible();
        const box = await menu.boundingBox();
        expect(box?.x ?? -1).toBeGreaterThanOrEqual(0);
        expect((box?.x ?? 999) + (box?.width ?? 999)).toBeLessThanOrEqual(390);

        await btn.click();
        await expect(menu).toBeHidden();

        monitor.assertClean();
    });

    test('Observatory right-side site menu stays inside 390px viewport', async ({
        page,
        baseURL,
    }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/observatory');
        const btn = page.locator('#obs-site-switcher-btn');
        await expect(btn).toBeVisible();
        await btn.click();

        const menu = page.locator('header [role="menu"]');
        await expect(menu).toBeVisible();
        const box = await menu.boundingBox();
        expect(box?.x ?? -1).toBeGreaterThanOrEqual(0);
        expect((box?.x ?? 999) + (box?.width ?? 999)).toBeLessThanOrEqual(390);

        monitor.assertClean();
    });
});
