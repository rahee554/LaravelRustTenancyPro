import { test, expect, api, openConsole, PAGE, expectNoSideways } from './fixtures.mjs';

const pageOf = (tenant) => `${PAGE}/tenant?tenant=${tenant}`;

for (const engine of ['sqlite', 'mysql', 'pgsql']) {
    test(`a ${engine} tenant's page proves whose it is and passes its tests`, async ({ page }) => {
        await openConsole(page);
        const { tenants } = await api(page, 'tenants');
        const tenant = tenants.find((t) => t.engine === engine);
        test.skip(!tenant, `the server has no ${engine} tenants`);
        await page.goto(pageOf(tenant.id));
        await expect(page.getByRole('heading', { level: 1 })).toHaveText(tenant.id);
        await expect(page.locator('#lead')).toContainText(`that database agrees it belongs to ${tenant.id}`);
        await expect(page.locator('#connection')).toHaveText(`tenant:${tenant.id}`);

        await page.getByRole('button', { name: 'Run isolation checks' }).click();
        await expect(page.locator('#isolation-verdict')).toHaveText(/ is isolated\. All \d+ checks passed\.$/);
        await expect(page.locator('#isolation-rows li.fail')).toHaveCount(0);

        await page.getByLabel('Operations').fill('40');
        await page.getByRole('button', { name: 'Run the load' }).click();
        await expect(page.locator('#stress-verdict')).toHaveText(new RegExp(`^All 40 operations stayed in ${tenant.id},`), { timeout: 35_000 });

        await page.getByLabel('Requests', { exact: true }).fill('40');
        await page.getByRole('button', { name: 'Send the requests' }).click();
        await expect(page.locator('#burst-verdict')).toHaveText(`All 40 answers came from ${tenant.id}.`, { timeout: 35_000 });
    });
}

test('two tenants open side by side stay apart', async ({ context }) => {
    const [first, second] = [await context.newPage(), await context.newPage()];
    await Promise.all([first.goto(pageOf('tenant1')), second.goto(pageOf('tenant2'))]);
    await Promise.all([first, second].map((p) => p.getByRole('button', { name: 'Send the requests' }).click()));
    await expect(first.locator('#burst-verdict')).toHaveText('All 200 answers came from tenant1.');
    await expect(second.locator('#burst-verdict')).toHaveText('All 200 answers came from tenant2.');
});

test("a tenant's own host has no test page, whoever asks", async ({ request, baseURL }) => {
    for (const host of ['tenant1.local', 'nobody.local']) {
        const headers = { Host: `${host}:${new URL(baseURL).port}` };
        for (const address of [PAGE, `${PAGE}/api/identity?tenant=tenant1`, '/api/_tenancy-pro/probe/identity']) {
            const reply = await request.get(address, { headers });
            expect(reply.status(), `${host} ${address}`).toBe(404);
            expect(await reply.text()).not.toContain('database_says');
        }
    }
});

test('the page fits a phone and links back to the console', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(pageOf('tenant1'));
    await expect(page.getByRole('heading', { level: 1 })).toHaveText('tenant1');
    await expectNoSideways(page);
    await page.getByRole('link', { name: 'All tenants' }).click();
    await expect(page).toHaveTitle('TenancyPro test console');
});
