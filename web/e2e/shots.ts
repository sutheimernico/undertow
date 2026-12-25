/** Takes the screenshots for design reviews: `node e2e/shots.ts <folder> [url]`. Needs a running server. */
import { mkdirSync } from 'node:fs';
import { chromium } from '@playwright/test';

const folder = process.argv[2] ?? 'shots';
const url = process.argv[3] ?? 'http://127.0.0.1:5310';
const only = process.argv[4]?.split(',');
mkdirSync(folder, { recursive: true });
const browser = await chromium.launch({ ignoreDefaultArgs: ['--hide-scrollbars'] });
for (const [width, height] of [[1440, 900], [1280, 800], [820, 1180], [390, 844]] as const) {
  if (only && !only.includes(String(width))) continue;
  const page = await browser.newPage({ viewport: { width, height }, locale: 'de-DE' });
  page.on('console', (m) => ['error', 'warning'].includes(m.type()) && console.log(width, m.type(), m.text()));
  page.on('pageerror', (e) => console.log(width, 'pageerror', e.message));
  const shot = (name: string, fullPage = false) => page.screenshot({ path: `${folder}/${width}-${name}.png`, fullPage });
  await page.goto(url);
  // A full-page picture is taken without the scrollbar of the page, so the layout has to do without it as well.
  if (width < 1100) await page.addStyleTag({ content: 'html { scrollbar-width: none; }' });
  await shot('00-loading');
  await page.getByTestId('touched').waitFor({ timeout: 60_000 });
  await page.waitForTimeout(2600);
  await shot('01-start');
  if (width < 1100) await shot('01-start-full', true);
  const scenarios = page.getByRole('navigation', { name: 'Beispiele' }).getByRole('button');
  for (let i = 1; i < 6; i++) {
    await scenarios.nth(i).click();
    await page.waitForFunction(() => document.querySelector('[data-testid=touched]') && !document.querySelector('.busy'));
    await page.waitForTimeout(1500);
    await shot(`02-scenario-${i}`, width < 1100);
  }
  await browser.contexts()[0]?.pages();
  await page.close();
}
await browser.close();
