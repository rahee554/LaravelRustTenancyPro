import { test, expect, api, PAGE, openConsole, square, idle, smallRuns, expectNoSideways, fakeSquare, fakeResults } from './fixtures.mjs';

test.describe('central console', () => {
    test('lists every registered tenant with a square for each test', async ({ page }) => {
        await openConsole(page);
        const { tenants } = await api(page, 'tenants');
        const columns = await page.evaluate(() => TP.columns.length);
        await expect(page.locator('#board tbody th[scope="row"]')).toHaveText(tenants.map((t) => t.id));
        await expect(page.locator('#board button.win')).toHaveCount(tenants.length * columns);
        await expect(page.locator('#inspector')).toContainText('Queries are refused');
    });

    test('runs every test on every tenant, and none fails', async ({ page }) => {
        test.setTimeout(900_000);
        await openConsole(page);
        await page.getByRole('button', { name: 'Clear results' }).click();
        await expect(page.getByRole('heading', { level: 1 })).toHaveText('Nothing has been tested yet');
        await smallRuns(page);
        await page.getByRole('button', { name: 'Run every test' }).click();
        await expect(page.locator('#progress')).toBeVisible();
        await expect(page.locator('body[data-busy]')).toHaveCount(0, { timeout: 880_000 });
        const counts = await page.evaluate(() => TP.counts());
        expect(counts.failed).toEqual([]);
        expect(counts.idle).toBe(0);
        expect(counts.pass).toBeGreaterThan(0);
        // "All" only when every tenant was tested; a suspended or inactive one cannot be.
        const tenants = await page.evaluate(() => TP.tenants.length);
        await expect(page.getByRole('heading', { level: 1 })).toHaveText(counts.leftOut
            ? `${tenants - counts.leftOut} of ${tenants} tenants passed` : `All ${tenants} tenants passed`);
    });

    const verdict = (page) => page.getByRole('heading', { level: 1 });
    const noRedis = (key) => (key === 'cache:redis' ? 'not_tested' : 'pass');

    test('says that all tenants passed when each was tested', async ({ page }) => {
        await fakeResults(page, (n, key) => noRedis(key));
        await openConsole(page);
        const tenants = await page.evaluate(() => TP.tenants.length);
        await expect(verdict(page)).toHaveText(`All ${tenants} tenants passed`);
        await expect(page.locator('#verdict')).toHaveAttribute('data-state', 'pass');
        await expect(page.locator('#verdict-detail')).not.toContainText('not tested.');
    });

    test('a tenant that was not tested is never counted as passed', async ({ page }) => {
        await fakeResults(page, (n, key) => (n < 2 ? 'not_tested' : noRedis(key)));
        await openConsole(page);
        const tenants = await page.evaluate(() => TP.tenants.length);
        await expect(verdict(page)).toHaveText(`${tenants - 2} of ${tenants} tenants passed`);
        await expect(page.locator('#verdict')).toHaveAttribute('data-state', 'part');
        await expect(page.locator('#verdict-detail')).toContainText('2 tenants were not tested.');
    });

    test('one failure is said first, also when tenants were left out', async ({ page }) => {
        await fakeResults(page, (n, key, all) => (n === 0 ? 'not_tested' : n === all - 1 && key === 'mail' ? 'fail' : 'pass'));
        await openConsole(page);
        await expect(verdict(page)).toHaveText('1 test failed');
        await expect(page.locator('#verdict')).toHaveAttribute('data-state', 'fail');
    });

    test('without one tested tenant nothing is said to have passed', async ({ page }) => {
        await fakeResults(page, () => 'not_tested');
        await openConsole(page);
        await expect(verdict(page)).toHaveText('No tenant could be tested');
        await page.evaluate(() => { TP.tenants = TP.tenants.slice(0, 1); TP.renderVerdict(); });
        await expect(verdict(page)).toHaveText('The tenant could not be tested');
    });

    test('every test is visible beside the details without scrolling the board', async ({ page }) => {
        // With results, so that the number of passed tests stands at the end of each row.
        await fakeResults(page, (n, key) => noRedis(key));
        await openConsole(page);
        await expect(page.locator('#board .count').first()).toContainText(' of ');
        for (const width of [1280, 1360, 1440, 1920]) {
            await page.setViewportSize({ width, height: 900 });
            // The room a scroll bar takes, which this browser does not draw.
            const board = await page.evaluate(() => {
                document.documentElement.style.paddingRight = '17px';
                const box = document.querySelector('.board-scroll'), win = document.querySelector('#board .win').getBoundingClientRect();
                return { over: box.scrollWidth - box.clientWidth, width: win.width, height: win.height };
            });
            expect(board.over, `${width}`).toBeLessThanOrEqual(0);
            expect(Math.min(board.width, board.height), `${width}`).toBeGreaterThanOrEqual(24);
            const [left, right] = [await page.locator('.board-scroll').boundingBox(), await page.locator('#inspector').boundingBox()];
            expect(right.x, 'the details are beside the board').toBeGreaterThan(left.x + left.width);
        }
    });

    test('a square opens its checks and can be run alone', async ({ page }) => {
        await openConsole(page);
        await square(page, 'tenant2', 'isolation').click();
        const panel = page.locator('#inspector');
        await expect(panel.getByRole('heading', { name: 'Isolation' })).toBeVisible();
        await panel.getByLabel('Runs per tenant').fill('1');
        await panel.getByRole('button', { name: 'Run for tenant2' }).click();
        await idle(page);
        await expect(panel.getByText('Passed', { exact: true })).toBeVisible();
        await expect(panel.locator('.checks li.pass')).not.toHaveCount(0);
        await expect(panel.locator('.checks li.fail')).toHaveCount(0);
    });

    test('a failure is named at the top and leads to its reason', async ({ page }) => {
        await fakeSquare(page, 'tenant3', 'mail', { status: 'fail', n: 1, c: 1, failed_ops: 1, failures: ['peer_sender_refused: `<img src=x onerror=alert(1)>` was accepted'] });
        await openConsole(page);
        await expect(page.getByRole('heading', { level: 1 })).toHaveText(/tests? failed$/);
        await page.locator('#failures').getByRole('button', { name: 'tenant3, Mail' }).click();
        const problem = page.locator('#inspector .problem');
        // Text from the server is shown as text, never run as markup.
        await expect(problem).toContainText('<img src=x onerror=alert(1)>');
        await expect(problem.locator('img')).toHaveCount(0);
        await expect(square(page, 'tenant3', 'mail')).toHaveAccessibleName('tenant3, Mail: Failed');
    });

    test('Stop ends the run without marking anything as failed', async ({ page }) => {
        await openConsole(page);
        await page.getByRole('button', { name: 'Clear results' }).click();
        await smallRuns(page, 200, 1);
        await page.getByRole('button', { name: 'Run every test' }).click();
        await expect(page.locator('button.win.running').first()).toBeVisible();
        await page.getByRole('button', { name: 'Stop', exact: true }).click();
        await idle(page);
        await expect(page.locator('button.win.running, button.win.fail')).toHaveCount(0);
        await expect(page.getByRole('button', { name: 'Run every test' })).toBeEnabled();
    });

    test('works from the keyboard', async ({ page }) => {
        await openConsole(page);
        await square(page, 'tenant1', 'isolation').focus();
        await page.keyboard.press('ArrowDown');
        await page.keyboard.press('ArrowRight');
        await expect(square(page, 'tenant2', 'identity')).toBeFocused();
        await page.keyboard.press('Enter');
        await expect(page.locator('#inspector h2')).toHaveText('Identity');
        await page.keyboard.press('Escape');
        await expect(page.locator('#inspector h2')).toHaveText('This server');
    });

    test('traffic shows the requests of a run', async ({ page }) => {
        await openConsole(page, 'traffic');
        await expect.poll(() => page.evaluate(() => TP.flowStats.primed)).toBe(true);
        await page.evaluate(() => TP.run([TP.column('identity')]));
        await expect.poll(() => page.evaluate(() => TP.flowStats.records)).toBeGreaterThan(50);
        const total = page.locator('#flow-table tbody tr', { hasText: 'tenant1' }).first().locator('td').nth(7);
        await expect.poll(async () => Number((await total.textContent()).replace(/\D/g, ''))).toBeGreaterThan(0);
        await page.getByRole('button', { name: 'Pause' }).click();
        await expect(page.getByRole('button', { name: 'Play' })).toBeVisible();
    });

    test('the load steps fill both charts and the comparison', async ({ page }) => {
        await openConsole(page, 'load');
        await page.getByLabel('Runs per tenant').fill('4');
        await page.locator('.ramp-step[value="16"]').uncheck();
        await page.getByRole('button', { name: 'Run the steps' }).click();
        await idle(page);
        await expect(page.locator('#ramp-status')).toHaveText('Finished 2 steps.');
        await expect(page.locator('#ramp-rps .columns i')).toHaveCount(2);
        await expect(page.locator('#ramp-p95 .columns i')).toHaveCount(2);
        await expect(page.locator('#ramp-table .state.fail')).toHaveCount(0);
        await expect(page.locator('#matrix-table')).toContainText('Identity');
    });

    test('the HTML and JSON pages show only their own rows', async ({ page }) => {
        await openConsole(page, 'load');
        await page.getByLabel('Runs per tenant').fill('2');
        for (const step of ['4', '16']) await page.locator(`.ramp-step[value="${step}"]`).uncheck();
        await page.getByRole('button', { name: 'Compare them' }).click();
        await idle(page);
        await expect(page.locator('#render-table tbody tr')).toHaveCount(2);
        await expect(page.locator('#render-browser tbody tr')).not.toHaveCount(0);
        await expect(page.locator('#view-load .state.fail').and(page.locator('#render-table *, #render-browser *'))).toHaveCount(0);
    });

    test('events can be narrowed to failures', async ({ page }) => {
        await openConsole(page);
        await page.evaluate(() => TP.run([TP.column('identity')], TP.tenants.slice(0, 1)));
        await page.getByRole('link', { name: 'Events' }).click();
        await expect(page.locator('#events tbody tr').first()).toContainText('tenant');
        await page.getByLabel('Only failures').check();
        await expect(page.locator('#events tbody .state.pass')).toHaveCount(0);
    });

    test('remembers the chosen theme', async ({ page }) => {
        await openConsole(page);
        await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
        await page.getByRole('button', { name: 'Switch between light and dark' }).click();
        await page.reload();
        await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    });

    test('says so when the server stops answering', async ({ page }) => {
        await openConsole(page);
        await page.route(`**${PAGE}/api/live`, (route) => route.fulfill({ status: 200, body: 'not json' }));
        await expect(page.getByRole('heading', { level: 1 })).toHaveText('The test server is not answering');
        await page.unroute(`**${PAGE}/api/live`);
        await expect(page.getByRole('heading', { level: 1 })).not.toHaveText('The test server is not answering');
    });
});

test.describe('without a session', () => {
    test.use({ storageState: { cookies: [], origins: [] } });

    test('the page and its API are unknown addresses', async ({ request }) => {
        for (const address of [PAGE, `${PAGE}/tenant`, `${PAGE}/api/live`, `${PAGE}/assets/core.js`]) {
            expect((await request.get(address)).status(), address).toBe(404);
        }
        expect((await request.post(`${PAGE}/api/run?feature=isolation&tenant=tenant1`)).status()).toBe(404);
    });
});

test('the page is a section of the admin console', async ({ page }) => {
    await page.goto('/tenancy-pro/tenants');
    await page.getByRole('link', { name: 'Tests', exact: true }).click();
    await expect(page.locator('#start')).toBeEnabled();
    await expect(page.getByRole('link', { name: 'Tests', exact: true })).toHaveAttribute('aria-current', 'page');
    await expect(page.getByRole('button', { name: 'Sign out' })).toBeVisible();
});

test.describe('on a phone', () => {
    test.use({ viewport: { width: 390, height: 844 } });

    test('no view is wider than the screen, and details open over the board', async ({ page }) => {
        for (const view of ['traffic', 'load', 'compare', 'operations', 'events', 'results']) {
            await openConsole(page, view);
            await expect(page.locator(`#view-${view}`)).toBeVisible();
            await expectNoSideways(page);
        }
        await square(page, 'tenant1', 'identity').click();
        await expect(page.locator('#inspector')).toBeInViewport();
        await page.getByRole('button', { name: 'Close' }).click();
        await expect(page.locator('#inspector')).not.toHaveClass(/open/);
    });
});
