import { expect, type Page } from '@playwright/test';

export interface PageErrors {
    pageErrors: string[];
    consoleErrors: string[];
    serverErrors: string[];
    failedRequests: string[];
    assertClean: () => void;
}

/**
 * Attach listeners for uncaught exceptions, console errors, same-origin
 * failed requests, and same-origin 5xx responses so every E2E test catches
 * silent hydration or API failures without tripping on blocked third-party
 * analytics scripts.
 */
export function monitorPageErrors(page: Page, baseURL: string): PageErrors {
    const origin = new URL(baseURL).origin;
    const pageErrors: string[] = [];
    const consoleErrors: string[] = [];
    const serverErrors: string[] = [];
    const failedRequests: string[] = [];

    page.on('pageerror', (err) => {
        pageErrors.push(err.message || String(err));
    });

    page.on('console', (msg) => {
        if (msg.type() === 'error') {
            const text = msg.text();
            // Browser-level "Failed to load resource" messages lack URLs and fire
            // for third-party scripts blocked by DNS/adblockers (e.g. analytics).
            // Same-origin resource failures are tracked explicitly via requestfailed
            // and 5xx response listeners below.
            if (text.startsWith('Failed to load resource:')) return;
            consoleErrors.push(text);
        }
    });

    page.on('requestfailed', (req) => {
        const url = req.url();
        const reason = req.failure()?.errorText || 'unknown';
        if (!url.startsWith(origin)) return;
        if (reason === 'net::ERR_ABORTED') return;
        failedRequests.push(`${reason} ${url}`);
    });

    page.on('response', (res) => {
        if (res.status() >= 500 && res.url().startsWith(origin)) {
            serverErrors.push(`${res.status()} ${res.url()}`);
        }
    });

    return {
        pageErrors,
        consoleErrors,
        serverErrors,
        failedRequests,
        assertClean() {
            expect(pageErrors, 'Uncaught page errors').toEqual([]);
            expect(consoleErrors, 'Console errors').toEqual([]);
            expect(failedRequests, 'Same-origin failed requests').toEqual([]);
            expect(serverErrors, 'Same-origin 5xx responses').toEqual([]);
        },
    };
}

/**
 * Navigate and wait for Leptos WASM hydration to finish so click handlers
 * are attached before interacting with SSR-rendered controls.
 */
export async function gotoHydrated(page: Page, path: string, hasSse = false): Promise<number | undefined> {
    // Prevent E2E runs from inflating third-party analytics or stalling on blocked trackers.
    await page.route('https://www.poeticmetric.com/**', (route) => route.abort());

    const response = await page.goto(path, { waitUntil: hasSse ? 'domcontentloaded' : 'load' });

    // Wait for the Leptos WASM bundle to finish downloading, then allow a brief
    // tick for `hydrate()` to attach event listeners.
    await page
        .waitForFunction(
            () =>
                performance
                    .getEntriesByType('resource')
                    .some((r) => r.name.includes('we_hodl_btc') && r.name.endsWith('.wasm') && (r as PerformanceResourceTiming).responseEnd > 0),
            null,
            { timeout: 15_000 },
        )
        .catch(() => {});

    await page.waitForTimeout(hasSse ? 1200 : 350);
    return response?.status();
}

/**
 * Verify every visible <img> on the page finished loading with non-zero
 * intrinsic dimensions (catches broken asset paths or missing files).
 */
export async function assertNoBrokenImages(page: Page): Promise<void> {
    const broken = await page.evaluate(async () => {
        const imgs = Array.from(document.querySelectorAll('img')).filter((img) => {
            const style = window.getComputedStyle(img);
            const rect = img.getBoundingClientRect();
            return (
                style.display !== 'none' &&
                style.visibility !== 'hidden' &&
                rect.width > 0 &&
                rect.height > 0
            );
        });

        // Give lazy/in-flight visible images a brief window to finish decoding.
        await Promise.all(
            imgs.map((img) => {
                if (img.complete) return Promise.resolve();
                return new Promise<void>((resolve) => {
                    const timer = setTimeout(resolve, 4000);
                    img.addEventListener('load', () => { clearTimeout(timer); resolve(); }, { once: true });
                    img.addEventListener('error', () => { clearTimeout(timer); resolve(); }, { once: true });
                });
            }),
        );

        return imgs
            .filter((img) => !img.complete || img.naturalWidth === 0)
            .map((img) => img.getAttribute('src') || img.alt || '<img without src>');
    });

    expect(broken, 'Broken visible images').toEqual([]);
}
