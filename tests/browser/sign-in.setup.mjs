import { test, expect } from '@playwright/test';
import { SESSION } from './fixtures.mjs';

// Signs the demo's owner in, once. The link is good for one sign-in within 10 minutes.
test('sign in to the admin console', async ({ page }) => {
    const { TENANCY_TEST_LINK: link, TENANCY_PRO_ADMIN_TOKEN: token } = process.env;
    expect(link, 'TENANCY_TEST_LINK: the link that `tenancy:demo-link` prints').toBeTruthy();
    expect(Boolean(token), 'TENANCY_PRO_ADMIN_TOKEN: the value the server runs with').toBe(true);
    await page.goto(link);
    // Set in the page, so that no report or trace of a failed step shows it.
    await page.locator('[name="token"]').evaluate((field, value) => { field.value = value; }, token);
    await page.locator('form button[type="submit"]').click();
    await expect(page).toHaveURL(/\/tenancy-pro\/tenants/);
    await page.context().storageState({ path: SESSION });
});
