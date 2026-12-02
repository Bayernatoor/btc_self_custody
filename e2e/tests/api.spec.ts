import { expect, test } from '@playwright/test';

test.describe('Production API & static asset health', () => {
    test('GET /api/stats/live returns synced mainnet node telemetry', async ({ request }) => {
        const res = await request.get('/api/stats/live');
        expect(res.status()).toBe(200);

        const body = await res.json();
        expect(body.blockchain?.chain).toBe('main');
        expect(body.blockchain?.blocks).toBeGreaterThan(900_000);
        expect(body.mempool?.size).toBeGreaterThanOrEqual(0);
    });

    test('GET /api/stats/stats returns healthy archival SQLite block range', async ({ request }) => {
        const res = await request.get('/api/stats/stats');
        expect(res.status()).toBe(200);

        const body = await res.json();
        expect(body.min_height).toBe(0);
        expect(body.max_height).toBeGreaterThan(900_000);
        expect(body.block_count).toBeGreaterThan(900_000);
    });

    test('GET /api/stats/blocks returns recent block records', async ({ request }) => {
        const res = await request.get('/api/stats/blocks');
        expect(res.status()).toBe(200);

        const body = await res.json();
        expect(Array.isArray(body.blocks)).toBe(true);
        expect(body.blocks.length).toBeGreaterThan(0);
        expect(body.blocks[0].height).toBeGreaterThan(900_000);
    });

    test('GET /api/stats/aggregates/daily returns daily rows for a valid range', async ({ request }) => {
        const res = await request.get('/api/stats/aggregates/daily?from=1700000000&to=1701000000');
        expect(res.status()).toBe(200);

        const body = await res.json();
        expect(Array.isArray(body.days)).toBe(true);
        expect(body.days.length).toBeGreaterThan(0);
    });

    test('SEO and discovery files return 200 and non-empty bodies', async ({ request }) => {
        for (const path of ['/robots.txt', '/sitemap.xml', '/llms.txt']) {
            const res = await request.get(path);
            expect(res.status(), path).toBe(200);
            const text = await res.text();
            expect(text.trim().length, `${path} body length`).toBeGreaterThan(50);
        }
    });
});
