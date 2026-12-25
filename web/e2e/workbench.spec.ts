import { type Page, expect, test } from '@playwright/test';

const touched = (page: Page) => page.getByTestId('touched');
const result = (page: Page) => page.getByTestId('result');
const source = (page: Page) => page.getByTestId('source');
const editor = (page: Page) => page.getByRole('textbox', { name: 'SQL' });
const number = (text: string) => Number(text.replace(/[^\d,−-]/g, '').replace('−', '-').replace(',', '.'));

const NAMES = ['Umsatz je Region', 'Top 10 Kunden', 'Kunden ohne Bestellung', 'Kleinster und größter Posten', 'Laufende Summe je Monat', 'View auf View'];

interface Handle {
  undertow: { openTable(name: string): Promise<void>; state: { table: { rows: { cells: string[] }[] } } };
}

async function open(page: Page) {
  const problems: string[] = [];
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('console', (m) => m.type() === 'error' && problems.push(m.text()));
  await page.goto('/');
  await touched(page).waitFor();
  await page.waitForTimeout(1200);
  return problems;
}

async function type(page: Page, sql: string) {
  await editor(page).click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText(sql);
}

/** Second column of the result, without the crossed-out old values. */
const sums = async (page: Page) => {
  const cells = await result(page).locator('tbody td:nth-child(2)').evaluateAll((all) =>
    all.map((td) => [...td.childNodes].filter((n) => n.nodeName !== 'S').map((n) => n.textContent).join('')),
  );
  return cells.reduce((sum, text) => sum + number(text), 0);
};

test('starts with data, a view and a first change', async ({ page }) => {
  const problems = await open(page);
  await expect(result(page).locator('tbody tr')).toHaveCount(5);
  expect(number(await touched(page).innerText())).toBeGreaterThan(0);
  await expect(page.getByTestId('base')).toHaveText('161.200');
  await expect(page.getByText('Beispieldaten, frei erfunden')).toBeVisible();
  expect(problems).toEqual([]);
});

test('the header is the sum of the numbers on the chart, in every scenario', async ({ page }) => {
  await open(page);
  for (const name of NAMES) {
    await page.getByRole('button', { name, exact: true }).click();
    // While the view is being built there is no comparison yet, and no table may still show the change before.
    await expect(page.getByRole('button', { name, exact: true })).toHaveAttribute('aria-current', 'true');
    await touched(page).waitFor();
    await expect(page.locator('.moves button').first()).toBeEnabled();
    const steps = await page.locator('.symbol[data-touched]').evaluateAll((all) => all.map((e) => Number((e as HTMLElement).dataset.touched)));
    expect(steps.length, name).toBeGreaterThan(3);
    expect(number(await touched(page).innerText()), name).toBe(steps.reduce((a, b) => a + b, 0));
    // The orange path has no gaps: whatever a change reaches it reaches through an orange line.
    const lines = await page.locator('.course.moving').count();
    expect(lines, name).toBeGreaterThanOrEqual(steps.length - 1);
  }
});

test('an action shows the row it changed, in the table it changed', async ({ page }) => {
  await open(page);
  await expect(source(page).locator('tbody tr').first().locator('[data-changed]')).toHaveCount(1);
  await page.getByRole('button', { name: 'Kunden umziehen lassen' }).click();
  await expect(page.getByRole('tab', { name: 'kunden', selected: true })).toBeVisible();
  await expect(source(page).locator('tbody tr').first().locator('[data-changed]')).toHaveCount(1);
  // More rows than the engine sends along: the first ones still come into view.
  await page.getByRole('button', { name: 'Top 10 Kunden' }).click();
  await expect(source(page).locator('tbody tr').first().locator('td').nth(3)).toHaveText(/.+storniert$/);
  await expect(page.getByTestId('turnover')).toHaveText(/^Neu: .+\. Raus: .+/);
  await page.getByRole('button', { name: 'Kunden ohne Bestellung' }).click();
  await expect(page.getByTestId('turnover')).toHaveText(/^Raus: .+/);
});

test('editing a cell moves the matching sum by exactly that amount', async ({ page }) => {
  await open(page);
  const orders = await page.evaluate(async () => {
    const { undertow } = window as unknown as Handle;
    await undertow.openTable('bestellungen');
    const rows = undertow.state.table.rows.map((r) => r.cells);
    await undertow.openTable('positionen');
    return rows;
  });
  const lines = await source(page).locator('tbody tr').evaluateAll((rows) => rows.map((r) => [...r.children].map((c) => c.lastElementChild?.lastChild?.textContent ?? c.textContent ?? '')));
  // Lines of cancelled orders do not count in this view.
  const at = lines.findIndex((l) => orders.some((o) => o[0] === l[1] && o[3] !== 'storniert'));
  const line = lines[at] ?? [];
  const before = await sums(page);
  const cell = source(page).locator('tbody tr').nth(at).locator('td').nth(3);
  await cell.getByRole('button').click();
  await cell.getByRole('textbox').fill(String(number(line[3] ?? '') + 100));
  await page.keyboard.press('Enter');
  await expect(cell.locator('s')).toHaveText(line[3] ?? '');
  await expect(cell).toHaveText(`${line[3]}${number(line[3] ?? '') + 100}`);
  await expect(cell).toHaveAttribute('data-changed', 'true');
  await page.waitForTimeout(1000);
  expect((await sums(page)) - before).toBeCloseTo(100 * number(line[4] ?? ''), 1);
  await expect(result(page).locator('td[data-changed]')).toHaveCount(1);
});

test('a wrong cell value is refused with a reason and changes nothing', async ({ page }) => {
  await open(page);
  const cell = source(page).locator('tbody tr').first().locator('td').nth(3);
  const before = await cell.innerText();
  await cell.getByRole('button').click();
  await cell.getByRole('textbox').fill('viel');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('alert')).toHaveText('Hier passt nur eine Zahl');
  await page.keyboard.press('Escape');
  await expect(cell).toHaveText(before);
});

test('a typo is underlined, explained and repaired with one click', async ({ page }) => {
  await open(page);
  await type(page, 'SELECT regon, COUNT(*) AS n FROM kunden GROUP BY region');
  await expect(page.getByTestId('problem')).toContainText('Die Spalte „regon“ gibt es nicht');
  await expect(page.locator('.cm-wrong')).toHaveText('regon');
  await page.getByRole('button', { name: 'Zu „region“ ändern' }).click();
  await expect(page.getByTestId('problem')).toHaveCount(0);
  await page.getByRole('button', { name: /SQL ausführen/ }).click();
  await expect(page.getByRole('region', { name: 'Ergebnis' }).getByRole('heading')).toHaveText('abfrage');
  await expect(result(page).locator('th').first()).toHaveText('region');
});

test('keyboard: Ctrl+Enter runs the editor', async ({ page }) => {
  await open(page);
  await type(page, 'SELECT segment, COUNT(*) AS n FROM kunden GROUP BY segment');
  await page.keyboard.press('Control+Enter');
  await expect(result(page).locator('tbody tr')).toHaveCount(3);
  await expect(page.getByRole('heading', { level: 1 })).toContainText('Deine Abfrage');
  await expect(page.locator('[aria-current=true]')).toHaveCount(0);
});

test('clicking an operator shows its last delta and its state', async ({ page }) => {
  await open(page);
  await page.locator('.symbol[data-kind=aggregate]').click();
  const inspector = page.getByRole('complementary');
  await expect(inspector.getByRole('heading')).toHaveText('Gruppieren');
  await expect(inspector.locator('tr.plus')).toHaveCount(1);
  await expect(inspector.locator('tr.minus')).toHaveCount(1);
  // Before and after are both in sight, also on a small laptop.
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(inspector.locator('tr.plus')).toBeInViewport({ ratio: 1 });
  await expect(inspector.locator('tr.minus')).toBeInViewport({ ratio: 1 });
  await inspector.getByRole('tab', { name: 'Merkt sich' }).click();
  await expect(inspector.locator('tbody tr')).toHaveCount(5);
  await inspector.getByRole('button', { name: 'Schließen' }).click();
  await expect(inspector).toHaveCount(0);
});

test('on a phone the chart stays next to the open inspector', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page);
  const symbol = page.locator('.symbol[data-kind=aggregate]');
  await symbol.click();
  await expect(page.getByRole('complementary').getByRole('heading')).toHaveText('Gruppieren');
  const chart = await page.getByTestId('chart').boundingBox();
  expect(chart?.width).toBe(await page.evaluate(() => document.documentElement.clientWidth));
  expect(chart?.height).toBeGreaterThan(400);
  await symbol.click();
  await expect(page.getByRole('complementary')).toHaveCount(0);
});

test('Swell changes the result until it is stopped', async ({ page }) => {
  await open(page);
  const full = page.getByRole('button', { name: 'Volle Kraft' });
  const before = await result(page).innerText();
  await full.click();
  await expect(page.getByText(/Änderungen pro Sekunde in diesem Browser/)).toBeVisible();
  await expect.poll(() => result(page).innerText()).not.toBe(before);
  await full.click();
  await page.waitForTimeout(600);
  const stopped = await result(page).innerText();
  await page.waitForTimeout(800);
  expect(await result(page).innerText()).toBe(stopped);
});

test('the case that incremental loses is named as such', async ({ page }) => {
  await open(page);
  await page.getByRole('button', { name: 'Alle Preise +1 %' }).click();
  await expect(page.getByTestId('verdict')).toContainText('Hier verliert undertow', { timeout: 30_000 });
});

test('the log keeps the statement, the jump finds a row and names a missing one', async ({ page }) => {
  await open(page);
  const jump = page.getByRole('textbox', { name: /Zeile mit dieser id/ });
  await jump.fill('4711');
  await jump.press('Enter');
  await expect(source(page).locator('tbody tr').first().locator('td').first()).toHaveText('4711');
  await jump.fill('99999999');
  await jump.press('Enter');
  await expect(page.getByText('Gibt es nicht')).toBeVisible();
  await page.getByRole('tab', { name: 'Logbuch' }).click();
  await page.locator('.log summary').first().click();
  await expect(page.locator('.log pre').first()).toContainText('UPDATE positionen');
});

test('a result without rows says so', async ({ page }) => {
  await open(page);
  await type(page, "SELECT id FROM kunden WHERE region = 'Mond'");
  await page.keyboard.press('Control+Enter');
  await expect(page.getByText('Das Ergebnis ist leer.')).toBeVisible();
});

test('without motion the last change is still marked, and nothing animates', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await open(page);
  // A straight line has no height, so Playwright calls it hidden; ask for the drawn route instead.
  expect(await page.locator('.course.moving').evaluateAll((all) => all.map((p) => getComputedStyle(p).strokeDashoffset))).toEqual(expect.arrayContaining(['0px']));
  await expect(result(page).locator('td[data-changed]')).toHaveCount(1);
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0);
});

test('a missing engine is reported instead of an endless wait', async ({ page }) => {
  await page.route('**/undertow.wasm', (route) => route.abort());
  await page.goto('/');
  await expect(page.getByRole('alert')).toContainText('Die Engine ist abgestürzt');
  await page.unroute('**/undertow.wasm');
  await page.getByRole('button', { name: 'Neu starten' }).click();
  await expect(result(page).locator('tbody tr')).toHaveCount(5, { timeout: 30_000 });
  await expect(page.getByRole('alert')).toHaveCount(0);
});


test('every action of every scenario changes its result', async ({ page }) => {
  test.setTimeout(180_000);
  await open(page);
  for (const name of NAMES) {
    await page.getByRole('button', { name, exact: true }).click();
    await page.waitForTimeout(1500);
    for (const action of await page.locator('.moves button').all()) {
      const label = await action.innerText();
      const before = await result(page).innerText();
      await action.click();
      await expect.poll(() => result(page).innerText(), { message: `${name}: ${label}`, timeout: 30_000 }).not.toBe(before);
    }
  }
});

for (const width of [1440, 1280, 820, 390]) {
  test(`no sideways scrolling and no overlapping names at ${width} px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1280 ? 800 : 900 });
    await open(page);
    await expect(page.getByText('Beispieldaten, frei erfunden')).toBeVisible();
    for (const name of NAMES) {
      await page.getByRole('button', { name, exact: true }).click();
      await page.waitForTimeout(1300);
      const found = await page.evaluate(() => {
        const boxes = [...document.querySelectorAll('.symbol .land, .symbol .caption > *, .symbol .rows, .chart-name')]
          .map((e) => ({ text: e.textContent ?? '', symbol: e.closest('.symbol'), box: e.getBoundingClientRect() }))
          .filter((b) => b.box.width > 0);
        const out: string[] = [];
        const chart = document.querySelector('.chart')?.getBoundingClientRect() as DOMRect;
        boxes.forEach((a, i) => {
          if (a.box.left < chart.left || a.box.right > chart.right || a.box.top < chart.top || a.box.bottom > chart.bottom) out.push(`outside: ${a.text}`);
          for (const b of boxes.slice(i + 1)) {
            const x = Math.min(a.box.right, b.box.right) - Math.max(a.box.left, b.box.left);
            const y = Math.min(a.box.bottom, b.box.bottom) - Math.max(a.box.top, b.box.top);
            if (a.symbol !== b.symbol && x > 2 && y > 2) out.push(`${a.text} / ${b.text}`);
          }
        });
        if (document.documentElement.scrollWidth > innerWidth) out.push(`page is ${document.documentElement.scrollWidth} px wide`);
        return out;
      });
      expect.soft(found, name).toEqual([]);
    }
  });
}

for (const width of [1440, 1280, 820, 390]) {
  test(`the inspector shows every step without sideways scrolling at ${width} px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 900 : 800 });
    await open(page);
    for (const name of NAMES) {
      await page.getByRole('button', { name, exact: true }).click();
      await touched(page).waitFor();
      await expect(page.locator('.moves button').first()).toBeEnabled();
      const chart = await page.getByTestId('chart').boundingBox();
      const symbols = page.locator('.symbol:not(.minor)');
      for (let i = 0; i < (await symbols.count()); i++) {
        await symbols.nth(i).click();
        const inspector = page.getByRole('complementary');
        await expect(inspector).toBeVisible();
        const step = `${name}: ${await symbols.nth(i).getAttribute('aria-label')}`;
        const wide = () =>
          page.evaluate(() =>
            [...document.querySelectorAll('.inspector, .shores .inspector .grid-scroll, .result .grid-scroll, .scroller')].filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => `${e.className} ${e.scrollWidth} > ${e.clientWidth}`),
          );
        expect.soft(await wide(), step).toEqual([]);
        // Chart, headline and facts of the inspector must tell the same numbers.
        const rows = symbols.nth(i).locator('.rows');
        if ((await inspector.locator('.facts').count()) && (await rows.count())) {
          const facts = (await inspector.locator('.facts dd').allInnerTexts()).map((n) => Number(n.replaceAll('.', '')));
          const total = Number((await inspector.locator('.total b').innerText()).replace(/\D/g, ''));
          expect.soft((facts[0] ?? 0) + (facts[1] ?? 0), step).toBe(total);
          if (await symbols.nth(i).evaluate((e) => e.classList.contains('index'))) expect.soft(facts[2], step).toBe(facts[0]);
        }
        const kept = inspector.getByRole('tab', { name: 'Merkt sich' });
        if (await kept.count()) {
          await kept.click();
          await inspector.locator('tbody tr').first().waitFor();
          expect.soft(await wide(), `${step}, kept`).toEqual([]);
          await inspector.getByRole('tab', { name: 'Letzte Änderung' }).click();
        }
      }
      expect((await page.getByTestId('chart').boundingBox())?.width).toBe(chart?.width);
      await page.getByRole('button', { name: 'Schließen' }).click();
    }
  });

  test(`no line runs through a caption at ${width} px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await open(page);
    for (const name of NAMES) {
      await page.getByRole('button', { name, exact: true }).click();
      await touched(page).waitFor();
      const crossed = await page.evaluate(() => {
        const texts = [...document.querySelectorAll('.symbol .caption > *')].map((e) => {
          const range = document.createRange();
          range.selectNodeContents(e);
          return { text: e.textContent ?? '', box: range.getBoundingClientRect() };
        });
        const out = new Set<string>();
        for (const line of document.querySelectorAll<SVGPathElement>('.course:not(.moving)')) {
          const origin = line.ownerSVGElement?.getBoundingClientRect() as DOMRect;
          for (let at = 0; at < line.getTotalLength(); at += 2) {
            const p = line.getPointAtLength(at);
            const [x, y] = [p.x + origin.left, p.y + origin.top];
            for (const { text, box } of texts) if (x > box.left && x < box.right && y > box.top && y < box.bottom) out.add(text);
          }
        }
        return [...out];
      });
      expect.soft(crossed, name).toEqual([]);
    }
  });
}

test('the chart fits its frame at every width, also right after a change of direction', async ({ page }) => {
  await open(page);
  for (const name of ['Umsatz je Region', 'Laufende Summe je Monat']) {
    await page.getByRole('button', { name, exact: true }).click();
    await touched(page).waitFor();
    for (const width of [1440, 1260, 1200, 1101, 1090, 900, 840, 830, 820, 810, 800, 720, 390, 830, 1440]) {
      await page.setViewportSize({ width, height: 800 });
      await expect
        .poll(
          () =>
            page.evaluate(() => {
              const frame = document.querySelector('.chart')?.getBoundingClientRect() as DOMRect;
              const water = document.querySelector('.water')?.getBoundingClientRect() as DOMRect;
              const paper = document.querySelector('.paper')?.getBoundingClientRect() as DOMRect;
              return paper.height <= frame.height + 1 && frame.height <= water.height + 1;
            }),
          { message: `${name} at ${width} px`, timeout: 2000 },
        )
        .toBe(true);
    }
  }
});
