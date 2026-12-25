import { defineConfig } from '@playwright/test';
import { SESSION } from './fixtures.mjs';

// Browser tests of the console page, against an application that is already running with
// `TenancyConsoleProvider::demo()`. `sign-in.setup.mjs` signs in once for all of them. See
// docs/TESTING.md.
const port = Number(process.env.TENANCY_TEST_PORT ?? 9090);
const outputDir = process.env.TENANCY_TEST_OUTPUT ?? '../../scratchpad/playwright';

export default defineConfig({
    testDir: '.',
    outputDir,
    timeout: 60_000,
    // The tests share one server and its live results, so they run one after the other.
    workers: 1,
    reporter: 'list',
    use: {
        // The console's host in the demo. Its cookie is `Secure`, which a browser keeps on this name.
        baseURL: `http://localhost:${port}`,
        // The installed Chrome, so nothing has to be downloaded; PLAYWRIGHT_CHANNEL=chromium uses Playwright's own.
        channel: process.env.PLAYWRIGHT_CHANNEL ?? 'chrome',
        viewport: { width: 1440, height: 1000 },
        colorScheme: 'light',
        screenshot: 'only-on-failure',
    },
    projects: [
        { name: 'sign-in', testMatch: 'sign-in.setup.mjs' },
        { name: 'console', testMatch: '*.spec.mjs', dependencies: ['sign-in'], use: { storageState: SESSION } },
    ],
});
