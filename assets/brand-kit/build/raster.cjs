// Draws PNG files from SVG text: node raster.cjs jobs.json OUT_DIR (called by build.py).
const { chromium } = require('playwright-core');
const fs = require('fs');
const path = require('path');

const [, , jobs, out] = process.argv;
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
  const page = await browser.newPage();
  for (const [svg, width, height, name] of JSON.parse(fs.readFileSync(jobs, 'utf8'))) {
    const file = path.join(out, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    await page.setViewportSize({ width, height });
    const sized = svg.replace(/width="\d+" height="\d+"/, `width="${width}" height="${height}"`);
    await page.setContent(`<style>body{margin:0}body>svg{display:block}</style>${sized}`);
    await page.screenshot({ path: file, omitBackground: true });
  }
  await browser.close();
})();
