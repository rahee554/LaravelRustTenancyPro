import os from 'node:os';
import path from 'node:path';
import { test as base, expect } from '@playwright/test';

/** `page`, but the test fails when the page logs an error or throws. */
export const test = base.extend({
    page: async ({ page }, use) => {
        const problems = [];
        page.on('pageerror', (error) => problems.push(String(error.stack ?? error)));
        page.on('console', (message) => message.type() === 'error' && problems.push(message.text()));
        await use(page);
        expect(problems, 'errors in the browser console').toEqual([]);
    },
});
export { expect };

/** Where the signed-in session is kept between the tests. Not a file of the repository. */
export const SESSION = path.join(os.tmpdir(), `tenancy-pro-browser-${process.env.TENANCY_TEST_PORT ?? 9090}.json`);
/** The test page inside the admin console. */
export const PAGE = '/tenancy-pro/tests';

/** A read of the page's API, asked by the signed-in page itself. */
export const api = (page, name) => page.evaluate((url) => fetch(url).then((reply) => reply.json()), `${PAGE}/api/${name}`);

export async function openConsole(page, view = 'results') {
    await page.goto(`${PAGE}#${view}`);
    await expect(page.locator('#start')).toBeEnabled();
}

export const square = (page, tenant, key) => page.locator(`button.win[data-tenant="${tenant}"][data-key="${key}"]`);
export const idle = (page) => expect(page.locator('body[data-busy]')).toHaveCount(0, { timeout: 55_000 });

/** Keeps the runs small: the tests check the page and the verdicts, not the speed. */
export const smallRuns = (page, n = 2, c = 1) => page.evaluate(([n, c]) => TP.columns.forEach((column) => Object.assign(column, { n, c })), [n, c]);

/** No part of the page may be wider than the window. */
export async function expectNoSideways(page) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
}

/** Gives every square a made-up result: `status` gets the tenant's place in the list and the test's key. */
export async function fakeResults(page, status) {
    await page.route(`**${PAGE}/api/live`, async (route) => {
        const response = await route.fetch();
        const live = await response.json();
        const [tenants, keys] = await page.evaluate(() => [TP.tenants.map((t) => t.id), TP.columns.map((c) => c.key)]);
        live.grid = Object.fromEntries(tenants.map((id, n) => [id, Object.fromEntries(keys.map((key) => [key, { pass: null, summary: { status: status(n, key, tenants.length), n: 1, c: 1 } }]))]));
        await route.fulfill({ response, json: live });
    });
}

/** Rewrites one square in the server's live answer, to see how the page shows it. */
export async function fakeSquare(page, tenant, key, summary) {
    await page.route(`**${PAGE}/api/live`, async (route) => {
        const response = await route.fetch();
        const live = await response.json();
        (live.grid[tenant] ??= {})[key] = { pass: summary.status === 'pass', summary };
        await route.fulfill({ response, json: live });
    });
}
