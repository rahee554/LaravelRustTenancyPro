import { test, expect, openConsole, idle } from './fixtures.mjs';

const open = async (page, tenant) => {
    await openConsole(page, 'operations');
    await page.locator(`[data-open="${tenant}"]`).click();
    await expect(page.locator('#operations-one h2')).toHaveText(tenant);
};
const said = (page) => page.locator('#operations-said');
const done = (page, text) => expect(said(page)).toContainText(text, { timeout: 30_000 });

test.describe('operations', () => {
    test('maintenance of one tenant starts and ends, and says so in the table', async ({ page }) => {
        await open(page, 'tenant4');
        const row = page.locator('#operations-table tr', { has: page.locator('[data-open="tenant4"]') });
        await page.locator('#operations-maintenance input[name="message"]').fill('Back at 10:30 & later');
        await page.getByRole('button', { name: 'Start maintenance' }).first().click();
        await done(page, 'Maintenance started for tenant4');
        await expect(row).toContainText('In maintenance');
        await expect(page.locator('#operations-one .facts')).toContainText('Back at 10:30 & later');
        await page.locator('#operations-one').getByRole('button', { name: 'End maintenance' }).click();
        await done(page, 'Maintenance ended for tenant4');
        await expect(row).toContainText('Active');
    });

    test('a backup is made, and restored only with the tenant id typed', async ({ page }) => {
        await open(page, 'tenant5');
        await page.getByRole('button', { name: 'Back up now' }).click();
        await done(page, /Saved tenant5-\d+\.sqlite/);
        await page.locator('.pick').first().click();
        const form = page.locator('#operations-restore');
        await form.getByLabel('Type tenant5 to confirm').fill('tenant4');
        await form.getByRole('button', { name: 'Restore' }).click();
        await expect(said(page)).toContainText('Failed', { timeout: 30_000 });
        await page.locator('.pick').first().click();
        await form.getByLabel('Type tenant5 to confirm').fill('tenant5');
        await form.getByRole('button', { name: 'Restore' }).click();
        await done(page, /Restored tenant5-\d+\.sqlite/);
    });

    test('a suspended tenant can be scheduled for deletion and taken back', async ({ page }) => {
        await open(page, 'tenant6');
        await expect(page.locator('#operations-delete button')).toBeDisabled();
        await page.getByRole('button', { name: 'Suspend' }).click();
        await done(page, 'tenant6 is suspended');
        const form = page.locator('#operations-delete');
        await form.getByLabel('Type tenant6 to confirm').fill('tenant6');
        await form.getByRole('button', { name: 'Schedule deletion' }).click();
        await done(page, 'may be deleted after 30 days');
        await page.getByRole('button', { name: 'Cancel deletion' }).click();
        await done(page, 'no longer scheduled');
        await page.getByRole('button', { name: 'Activate' }).click();
        await done(page, 'tenant6 is active');
    });

    test('pending migrations run once', async ({ page }) => {
        await open(page, 'tenant7');
        const button = page.getByRole('button', { name: 'Run pending migrations' });
        if (await button.count()) {
            await button.click();
            await done(page, /Ran \d+ migration/);
        }
        await expect(button).toHaveCount(0);
        await expect(page.locator('#operations-one .facts')).toContainText('Pending migrationsNone');
    });
});

test('the work on one table adds up for every operation, and the table is removed', async ({ page }) => {
    await openConsole(page, 'load');
    await page.locator('#rows-seconds').selectOption('2');
    await page.locator('#rows-run').click();
    await idle(page);
    await expect(page.locator('#rows-result tbody tr')).toHaveCount(7);
    await expect(page.locator('#rows-result .state.fail')).toHaveCount(0);
    await expect(page.locator('#rows-result')).toContainText('The tables are removed.');
});
