import { expect, test, type Page } from '@playwright/test';

import { fillExtremes, layoutProblems, sectionProblems, waitUntilDrawn } from '../e2e/waterline.checks';

const draw = (page: Page, html: string) => page.setContent(`<style>body { margin: 0; font: 16px/1.4 sans-serif } * { box-sizing: border-box }</style>${html}`);
const values = (page: Page) => page.locator('input').evaluateAll((all) => all.map((el) => (el as HTMLInputElement).value));

const width = { name: 'width', numeric: true, value: '2400.5' };
const count = { name: 'count', numeric: true, value: '999' };
const note = { name: 'note', numeric: false, value: 'Wolfeschlegelsteinhausen' };

test('fields with translated labels each get their own value, in every row', async ({ page }) => {
  const row = (n: number) => `<div><input aria-label="Breite ${n}" inputmode="decimal"><input aria-label="Anz. ${n}" inputmode="numeric"><input aria-label="Hinweis ${n}"></div>`;
  await draw(page, row(1) + row(2));
  expect(await fillExtremes(page, [count, width, note])).toBe(6);
  expect(await values(page)).toEqual(['2400.5', '999', note.value, '2400.5', '999', note.value]);
});

test('fields without a label go by their column', async ({ page }) => {
  const row = '<div style="display: flex"><input inputmode="decimal"><input inputmode="decimal"></div>';
  await draw(page, row + row);
  await fillExtremes(page, [width, count]);
  expect(await values(page)).toEqual(['2400.5', '999', '2400.5', '999']);
});

test('a named field keeps its value, and the rest go to the others', async ({ page }) => {
  await draw(page, '<input aria-label="Anz." inputmode="numeric"><input name="width" inputmode="decimal">');
  await fillExtremes(page, [width, count]);
  expect(await values(page)).toEqual(['999', '2400.5']);
});

test('invisible tap padding is not an overlap, and drawn boxes are', async ({ page }) => {
  const pair = (style: string) => `<div style="display: flex"><button style="all: unset; padding: 14px; margin-right: -14px; ${style}">A</button><button style="width: 80px; height: 44px">Save</button></div>`;
  await draw(page, pair(''));
  expect(await layoutProblems(page)).toEqual([]);
  await draw(page, pair('background: #ddd'));
  expect(await layoutProblems(page)).toEqual([expect.stringContaining('button "A" overlaps button "Save" by 14 x')]);
});

test('a control scrolled under another is not an overlap', async ({ page }) => {
  await draw(page, `
    <input aria-label="Title" style="display: block; height: 40px">
    <div id="list" style="height: 100px; overflow-y: auto"><button style="height: 80px">First</button><p style="height: 400px"></p></div>`);
  await page.locator('#list').evaluate((el) => el.scrollTo(0, 40));
  expect(await layoutProblems(page)).toEqual([]);
});

test('text that runs out of its box is reported, and text that is clipped or floats is not', async ({ page }) => {
  const text = 'More than you usually order';
  await draw(page, `<p style="width: 90px; white-space: nowrap">${text}</p>`);
  expect(await layoutProblems(page)).toEqual([expect.stringMatching(/^"More than you usually order" runs \d+ px out of its box$/)]);
  await draw(page, `<div style="width: 90px; border: 1px solid; display: flex"><p style="flex: none">${text}</p></div>`);
  expect(await layoutProblems(page)).toEqual([expect.stringContaining('out of its box')]);
  await draw(page, `
    <p style="width: 90px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis">${text}</p>
    <div style="width: 90px; height: 40px; border: 1px solid; position: relative"><span style="position: absolute; left: 70px; white-space: nowrap">${text}</span></div>
    <p style="width: 90px">${text}</p>`);
  expect(await layoutProblems(page)).toEqual([]);
  // The spaces the lines wrap at hang past the edge. Only the letters count, and they are measured to the drawn box.
  const wrapped = (width: number, box: string) => `<div style="${box}"><p style="margin: 0; width: ${width}px; font: 16px/1.4 monospace; white-space: pre-wrap">aaaa bbbb cccc dddd</p></div>`;
  const word = await page.evaluate(() => { const c = document.createElement('canvas').getContext('2d')!; c.font = '16px monospace'; return c.measureText('aaaa').width; });
  await draw(page, wrapped(word + 1, ''));
  expect(await layoutProblems(page)).toEqual([]);
  await draw(page, wrapped(word + 1, `background: #ddd; width: ${word - 20}px`));
  expect(await layoutProblems(page)).toEqual(['"aaaa bbbb cccc dddd" runs 20 px out of its box']);
});

test('a label cut off by a box that does not scroll is reported', async ({ page }) => {
  const preview = (overflow: string, width = 160, button = '') => `<div class="preview" style="width: ${width}px; ${overflow}"><button style="margin-left: 118px; width: 120px; white-space: nowrap; ${button}">Add Customer</button></div>`;
  const cut = [expect.stringMatching(/^button "Add Customer" has \d+ px of its label cut off on the right by div\.preview, which does not scroll$/)];
  for (const overflow of ['overflow: clip', 'overflow: hidden', 'overflow-x: clip']) {
    await draw(page, preview(overflow));
    expect(await layoutProblems(page), overflow).toEqual(cut);
  }
  // Two texts on one line are one label, also when the cut falls between them.
  const word = '<button style="all: unset; white-space: nowrap"><span>Add</span> <b>Customer</b></button>';
  await draw(page, word);
  const add = await page.locator('span').evaluate((el) => el.getBoundingClientRect().width);
  await draw(page, `<div class="preview" style="width: ${add + 1}px; overflow: hidden">${word}</div>`);
  expect(await layoutProblems(page)).toEqual(cut);
  await draw(page, '<div class="preview" style="height: 30px; overflow: hidden"><button style="display: block; height: 44px; margin-top: 8px">Save</button></div>');
  expect(await layoutProblems(page)).toEqual([expect.stringContaining('of its label cut off on the bottom by div.preview')]);
  // An outer box cuts what an inner one, wide enough, lets through.
  await draw(page, `<div class="outer" style="width: 160px; overflow: hidden">${preview('overflow: hidden', 300)}</div>`);
  expect(await layoutProblems(page)).toEqual([expect.stringContaining('by div.outer')]);
});

test('a label that is whole, hidden, in an ellipsis or in reach by scrolling is not cut off', async ({ page }) => {
  const box = (style: string, inner: string) => `<div style="width: 160px; ${style}">${inner}</div>`;
  const button = (style: string, label = 'Add Customer') => `<button style="width: 120px; white-space: nowrap; ${style}">${label}</button>`;
  const quiet: Record<string, string> = {
    'wide enough': box('overflow: hidden; width: 300px', button('margin-left: 118px')),
    'scrolls': box('overflow: auto', button('margin-left: 118px')),
    'scrolls inside a box that clips': box('overflow: hidden', box('overflow-x: auto; width: 200px', button('margin-left: 118px'))),
    'a slide out of view': box('overflow: hidden; white-space: nowrap', button('width: 160px') + button('width: 160px')),
    'an ellipsis': box('overflow: hidden', '<button style="width: 100px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">Add Customer to the order</button>'),
    'clipped padding': box('overflow: hidden', button('all: unset; padding: 14px; margin: -14px')),
    'text for screen readers': '<button style="width: 44px; height: 44px"><span style="position: absolute; width: 1px; height: 1px; overflow: hidden; white-space: nowrap">Close the window</span></button>',
    'a closed panel': box('overflow: hidden; height: 0', button('')),
    'a tight line height': box('overflow: hidden; height: 16px', '<button style="all: unset; display: block; line-height: 1">Agpy</button>'),
    'placed outside the box that clips': `<div style="position: relative">${box('overflow: hidden; height: 40px', button('position: absolute; left: 118px'))}</div>`,
    'a clip margin': box('overflow: clip; overflow-clip-margin: 90px', button('margin-left: 118px')),
  };
  for (const [what, html] of Object.entries(quiet)) {
    await draw(page, html);
    expect(await layoutProblems(page), what).toEqual([]);
  }
});

const long = (page: Page, bar = 'position: sticky; top: 0') => draw(page, `
  <header style="height: 64px; background: #ddd; ${bar}">Shop</header>
  <main id="app">
    <section id="plain" style="height: 900px; padding-top: 100px"><div class="preview" style="height: 660px">One</div></section>
    <section id="long" style="height: 1200px"><div class="preview" style="height: 1040px">Two</div></section>
    <div style="height: 900px"><div class="preview" style="height: 660px; overflow-y: auto"><p style="height: 2000px">Three</p></div></div>
    <div class="preview" style="display: none">Four</div>
  </main>`);

test('each section is scrolled to, and one too tall for the window below the bar is reported', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await long(page);
  await page.evaluate(() => scrollTo(0, 30));
  const found = await sectionProblems(page, { each: '.preview', below: 'header' });
  expect(found.map((f) => f.problem)).toEqual(['.preview 2 of 4 (#long) is 1040 px tall, and 780 px show below header']);
  expect(found[0]!.screenshot.length).toBeGreaterThan(0);
  // The page is left where it was.
  expect(await page.evaluate(() => [scrollY, document.querySelectorAll('[data-waterline-scrolled]').length])).toEqual([30, 0]);
});

test('sections are measured in a page whose own box scrolls, and without a bar', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const card = (height: number, width = 300) => `<div class="card" style="height: ${height}px; width: ${width}px; margin-bottom: 500px">Card</div>`;
  await draw(page, `<div style="height: 100vh; overflow-y: auto">${card(800)}${card(860)}${card(200, 500)}</div>`);
  expect((await sectionProblems(page, { each: '.card', below: null })).map((f) => f.problem)).toEqual([
    '.card 2 of 3 is 860 px tall, and 844 px show in the window',
    '.card 3 of 3 runs off the window (0 to 500 of 390 px)',
  ]);
});

test('a section that a bar always covers is reported', async ({ page }) => {
  await draw(page, '<header style="position: fixed; top: 0; width: 100%; height: 64px; background: #ddd">Shop</header><div class="card" style="height: 200px">Card</div>');
  expect((await sectionProblems(page, { each: '.card', below: 'header' })).map((f) => f.problem)).toEqual([expect.stringContaining('.card 1 of 1 cannot be scrolled into view: it is at 0 to 200')]);
});

test('a selector that finds nothing is reported', async ({ page }) => {
  await long(page);
  const problems = async (each: string, below: string | null) => (await sectionProblems(page, { each, below })).map((f) => f.problem);
  expect(await problems('.previw', 'header')).toEqual(['nothing matches .previw']);
  expect(await problems('main > .preview', null)).toEqual(['every main > .preview is hidden']);
  expect(await problems('#plain', '.bar')).toContain('nothing matches .bar, the bar the sections go below');
});

test('a chosen label must be readable in full, and the others may be cut short', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 844 });
  const choice = 'overflow: hidden; white-space: nowrap; text-overflow: ellipsis';
  const status = 'display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden';
  const card = (a: string, b: string) => `<div style="width: 140px; font: 16px/20px sans-serif">
    <div class="choice" style="${a}">Suggested exercise for next week</div>
    <div class="status" style="${b}">Weekly report available, two unanswered messages</div>
    <div class="other" style="${choice}">Suggested exercise for next week</div></div>`;
  const problems = (...readable: string[]) => layoutProblems(page, readable);
  await draw(page, card(choice, status));
  await page.evaluate(() => { document.documentElement.lang = 'de'; });
  expect(await problems()).toEqual([]);
  expect(await problems('.choice', '.status')).toEqual([
    expect.stringMatching(/^\.choice 1 of 1, "Suggested exercise for next week", has \d+ px of its width cut off \(de, 320 x 844\)$/),
    expect.stringMatching(/^\.status 1 of 1, "Weekly report available, two unanswered ", has (3\d|4\d) px of its height cut off \(de, 320 x 844\)$/),
  ]);
  // On a parent it is the same, and so is a paragraph that is gone altogether.
  await draw(page, `<div class="card" style="width: 200px"><p style="${choice}; width: 90px">Suggested exercise</p></div><div class="card" style="height: 24px; overflow: hidden"><p style="margin: 0">One</p><p style="margin: 0">Two</p></div>`);
  expect(await problems('.card')).toEqual([expect.stringContaining('.card 1 of 2, "Suggested exercise", has'), expect.stringContaining('.card 2 of 2, "Two", has')]);
  // A button is reported once.
  await draw(page, `<div style="width: 60px; overflow: hidden"><button style="all: unset; white-space: nowrap">Add Customer</button></div>`);
  expect(await problems('button')).toEqual([expect.stringContaining('button 1 of 1, "Add Customer", has')]);

  await draw(page, card('', ''));
  expect(await problems('.choice', '.status')).toEqual([]);
  await draw(page, `
    <div class="choice" style="${choice}; width: 90px; display: none">Suggested exercise</div>
    <div class="choice" style="width: 90px; white-space: nowrap; overflow: auto">Suggested exercise</div>
    <div style="height: 0; overflow: hidden"><div class="choice" style="${choice}; width: 90px">Suggested exercise</div></div>`);
  expect(await problems('.choice')).toEqual([]);
  expect(await problems('.chioce')).toEqual(['nothing matches .chioce, which must be readable in full']);
});

test('the checks wait for a page that draws late', async ({ page }) => {
  const late = (steps: [number, string][], first = '') => draw(page, `<div id="root">${first}</div><script>${steps.map(([ms, html]) => `setTimeout(() => { document.getElementById('root').innerHTML = ${JSON.stringify(html)}; }, ${ms});`).join('')}</script>`);
  const shows = () => page.locator('#root').innerText();
  await late([[700, '<p>Cart</p>']]);
  await waitUntilDrawn(page);
  expect(await shows()).toBe('Cart');
  // A loading indicator is not the page, nor is a frame around a part that is still to come.
  await late([[700, '<p>Cart</p>']], '<div role="progressbar" style="width: 20px; height: 20px"><svg width="20" height="20"></svg></div>');
  await waitUntilDrawn(page);
  expect(await shows()).toBe('Cart');
  await late([[700, '<h1>Shop</h1><p class="price">9</p>']], '<h1>Shop</h1>');
  await waitUntilDrawn(page, ['.price']);
  expect(await shows()).toContain('9');
});

test('a page that stays blank is an error, and one that never settles is checked as it is', async ({ page }) => {
  await draw(page, '<div id="root"><p style="opacity: 0">Cart</p></div>');
  await expect(waitUntilDrawn(page, [], 500)).rejects.toThrow('is still blank after 0.5 s');
  // One that draws just before the time is up is not blank.
  await draw(page, '<div id="root"></div><script>setTimeout(() => { document.getElementById("root").innerHTML = "<p aria-busy=true>Cart</p>"; }, 300)</script>');
  await waitUntilDrawn(page, [], 700);
  await draw(page, '<p id="clock">0</p><script>setInterval(() => { document.getElementById("clock").textContent = String(Date.now()); }, 50)</script>');
  await waitUntilDrawn(page);
  expect(await layoutProblems(page)).toEqual([]);
});
