/** Screenshots of the less common states and a film strip of one change: `node e2e/states.ts <folder> [url] [names]`. */
import { mkdirSync } from 'node:fs';
import { type Page, chromium } from '@playwright/test';

const folder = process.argv[2] ?? 'states';
const url = process.argv[3] ?? 'http://127.0.0.1:5310';
mkdirSync(folder, { recursive: true });
const browser = await chromium.launch({ ignoreDefaultArgs: ['--hide-scrollbars'] });

const states: [string, (page: Page) => Promise<unknown>][] = [
  ['inspector', async (p) => p.locator('.symbol[data-kind=aggregate]').click()],
  [
    'inspector-top',
    async (p) => {
      await p.getByRole('button', { name: 'Top 10 Kunden' }).click();
      await p.getByTestId('touched').waitFor();
      await p.locator('.symbol[data-kind=aggregate]').click();
    },
  ],
  [
    'inspector-state',
    async (p) => {
      await p.locator('.symbol[data-kind=index]').first().click();
      await p.getByRole('tab', { name: 'Merkt sich' }).click();
    },
  ],
  ['typo', async (p) => write(p, 'SELECT regon, COUNT(*) AS n\nFROM kunden\nGROUP BY region')],
  ['type-error', async (p) => write(p, "SELECT name FROM kunden WHERE id > 'viele'")],
  ['no-operators', async (p) => run(p, 'SELECT * FROM kunden')],
  ['empty', async (p) => run(p, "SELECT id FROM kunden WHERE region = 'Mond'")],
  [
    'long',
    async (p) =>
      run(
        p,
        `SELECT k.region AS vertriebsregion_des_kunden, a.warengruppe, k.segment, COUNT(DISTINCT b.id) AS anzahl_unterschiedlicher_bestellungen,
 SUM(p.menge * p.preis) AS umsatz, RANK() OVER (PARTITION BY k.region ORDER BY SUM(p.menge * p.preis) DESC) AS rang
FROM positionen p JOIN bestellungen b ON b.id = p.bestellung_id JOIN kunden k ON k.id = b.kunde_id JOIN produkte a ON a.id = p.produkt_id
WHERE b.status <> 'storniert' GROUP BY k.region, a.warengruppe, k.segment HAVING SUM(p.menge * p.preis) > 1000 ORDER BY umsatz DESC LIMIT 50`,
      ),
  ],
  ['loses', async (p) => (await p.getByRole('button', { name: 'Alle Preise +1 %' }).click(), p.getByText('Hier verliert').waitFor())],
  ['running', async (p) => p.getByRole('button', { name: 'Volle Kraft' }).click()],
  ['log', async (p) => (await p.getByRole('tab', { name: 'Logbuch' }).click(), p.locator('.log summary').first().click())],
  ['editing', async (p) => p.getByTestId('source').locator('tbody tr').first().locator('td').nth(3).getByRole('button').click()],
  ['info', async (p) => p.locator('.info button').first().click()],
];

async function write(page: Page, sql: string) {
  await page.getByRole('textbox', { name: 'SQL' }).click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText(sql);
}
async function run(page: Page, sql: string) {
  await write(page, sql);
  await page.waitForTimeout(400);
  await page.keyboard.press('Control+Enter');
}

const only = process.argv[4]?.split(',');
for (const [width, height] of [[1440, 900], [1280, 800], [820, 1180], [390, 844]] as const) {
  for (const [name, act] of states) {
    if (only && !only.includes(name)) continue;
    if ((width === 1280 || width === 820) && !name.startsWith('inspector')) continue;
    const page = await browser.newPage({ viewport: { width, height }, locale: 'de-DE' });
    page.on('pageerror', (e) => console.log(width, name, e.message));
    await page.goto(url);
    // A full-page picture is taken without the scrollbar of the page, so the layout has to do without it as well.
    if (width < 1100) await page.addStyleTag({ content: 'html { scrollbar-width: none; }' });
    await page.getByTestId('touched').waitFor({ timeout: 60_000 });
    await page.waitForTimeout(1500);
    try {
      await act(page);
    } catch (e) {
      console.log(width, name, String(e).split('\n')[0]);
    }
    await page.waitForTimeout(1500);
    await page.screenshot({ path: `${folder}/${width}-${name}.png`, fullPage: width < 1100 });
    await page.close();
  }
}

// Stepping both clocks by hand gives exact frames, however slow this machine is: CSS animations through the browser,
// the canvas through the faked requestAnimationFrame.
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, locale: 'de-DE' });
await page.goto(url);
await page.getByTestId('touched').waitFor({ timeout: 60_000 });
await page.waitForTimeout(2500);
await page.clock.install();
await page.clock.pauseAt(Date.now() + 5000);
const count = await page.locator('.log summary').count();
await page.getByRole('button', { name: 'Eine Menge erhöhen' }).click();
await page.waitForFunction((n) => document.querySelectorAll('.log summary').length >= n && document.getAnimations().length > 3, count);
for (let ms = 0; ms <= 1500; ms += 125) {
  await page.evaluate((at) => {
    for (const a of document.getAnimations()) {
      a.pause();
      a.currentTime = at;
    }
  }, ms);
  await page.locator('.water').screenshot({ path: `${folder}/film-${String(ms).padStart(4, '0')}.png` });
  await page.clock.runFor(125);
}
await browser.close();
