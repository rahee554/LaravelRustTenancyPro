// Runs before the first paint, so the page never flashes the other theme.
'use strict';
try {
    document.documentElement.dataset.theme = localStorage.getItem('tp-theme')
        || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
} catch {
    document.documentElement.dataset.theme = 'light';
}
