import { expect, test } from '@playwright/test';
import { gotoHydrated, monitorPageErrors } from './helpers';

test.describe('Core interactive Observatory & site flows', () => {
    test('homepage links cleanly into Observatory and unified navbar toggles site menu', async ({
        page,
        baseURL,
    }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/');
        await page.locator('nav a[href="/observatory"]').first().click();
        await expect(page).toHaveURL(/\/observatory$/);

        // Unified left breadcrumb: We Hodl BTC (home) / The Observatory.
        await expect(page.locator('header a[href="/"]').first()).toContainText('We Hodl BTC');
        await expect(page.locator('header a[href="/observatory"]').first()).toContainText('The Observatory');

        // Right-side site menu button opens and closes the site popover cleanly.
        const menuBtn = page.locator('#obs-site-switcher-btn');
        await expect(menuBtn).toBeVisible();
        await expect(menuBtn).toHaveAttribute('aria-expanded', 'false');

        await menuBtn.click();
        await expect(menuBtn).toHaveAttribute('aria-expanded', 'true');
        const menu = page.locator('header [role="menu"]');
        await expect(menu).toBeVisible();
        await expect(menu.locator('a[href="/guides"]')).toBeVisible();

        // Click button again to close.
        await menuBtn.click();
        await expect(menuBtn).toHaveAttribute('aria-expanded', 'false');
        await expect(menu).toBeHidden();

        monitor.assertClean();
    });

    test('Readings populates live node ticker height', async ({ page, baseURL }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/observatory');

        // Live node ticker pill in the top bar updates with a formatted mainnet height (#9xx,xxx).
        const ticker = page.locator('header a[title*="Block Heartbeat"]');
        await expect(ticker).toBeVisible();
        await expect(ticker).toContainText(/#\d{3},\d{3}/, { timeout: 15_000 });

        monitor.assertClean();
    });

    test('Network charts render ECharts canvases and handle range switching', async ({
        page,
        baseURL,
    }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/observatory/charts/network');

        const firstCanvas = page.locator('[id^="card-chart-"] canvas').first();
        await expect(firstCanvas).toBeVisible({ timeout: 15_000 });
        const box = await firstCanvas.boundingBox();
        expect(box?.width ?? 0).toBeGreaterThan(200);
        expect(box?.height ?? 0).toBeGreaterThan(150);

        // Switch range from default to 1M and confirm canvas stays healthy.
        const oneMonthBtn = page.getByRole('button', { name: '1M', exact: true });
        await expect(oneMonthBtn).toBeVisible();
        await oneMonthBtn.click();
        await page.waitForTimeout(800);
        await expect(firstCanvas).toBeVisible();

        monitor.assertClean();
    });

    test('Post-Quantum tabs switch cleanly and show snapshot badge', async ({ page, baseURL }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/observatory/charts/post-quantum');

        await expect(page.getByText(/Snapshot ·/).first()).toBeVisible();

        const holdingsTab = page.locator('#pq-tab-holdings');
        const flowsTab = page.locator('#pq-tab-flows');
        await expect(holdingsTab).toHaveAttribute('aria-selected', 'true');

        await flowsTab.click();
        await expect(flowsTab).toHaveAttribute('aria-selected', 'true');
        await expect(holdingsTab).toHaveAttribute('aria-selected', 'false');

        monitor.assertClean();
    });

    test('Heartbeat mounts EKG canvas with non-zero dimensions', async ({ page, baseURL }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/observatory/heartbeat', true);

        const canvas = page.locator('#heartbeat-card canvas').first();
        await expect(canvas).toBeVisible({ timeout: 15_000 });

        const box = await canvas.boundingBox();
        expect(box?.width ?? 0).toBeGreaterThan(200);
        expect(box?.height ?? 0).toBeGreaterThan(150);

        monitor.assertClean();
    });

    test('Guides selector opens Basic platform choices', async ({ page, baseURL }) => {
        const monitor = monitorPageErrors(page, baseURL!);

        await gotoHydrated(page, '/guides');
        const basicBtn = page.getByRole('button', { name: /basic/i }).first();
        await expect(basicBtn).toBeVisible();
        await basicBtn.click();

        await expect(page.getByRole('button', { name: /android/i }).first()).toBeVisible();

        monitor.assertClean();
    });
});
