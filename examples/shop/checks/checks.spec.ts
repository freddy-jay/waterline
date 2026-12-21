import { expect, test, type Page } from '@playwright/test';

import { fillExtremes, layoutProblems } from '../e2e/waterline.checks';

const draw = (page: Page, html: string) => page.setContent(`<style>body { margin: 0; font: 16px/1.4 sans-serif } * { box-sizing: border-box }</style>${html}`);
const values = (page: Page) => page.locator('input').evaluateAll((all) => all.map((el) => (el as HTMLInputElement).value));

const width = { name: 'width', numeric: true, value: '1002.5' };
const count = { name: 'count', numeric: true, value: '999' };
const note = { name: 'note', numeric: false, value: 'Wolfeschlegelsteinhausen' };

test('fields with translated labels each get their own value, in every row', async ({ page }) => {
  const row = (n: number) => `<div><input aria-label="Breite ${n}" inputmode="decimal"><input aria-label="Anz. ${n}" inputmode="numeric"><input aria-label="Hinweis ${n}"></div>`;
  await draw(page, row(1) + row(2));
  expect(await fillExtremes(page, [count, width, note])).toBe(6);
  expect(await values(page)).toEqual(['1002.5', '999', note.value, '1002.5', '999', note.value]);
});

test('fields without a label go by their column', async ({ page }) => {
  const row = '<div style="display: flex"><input inputmode="decimal"><input inputmode="decimal"></div>';
  await draw(page, row + row);
  await fillExtremes(page, [width, count]);
  expect(await values(page)).toEqual(['1002.5', '999', '1002.5', '999']);
});

test('a named field keeps its value, and the rest go to the others', async ({ page }) => {
  await draw(page, '<input aria-label="Anz." inputmode="numeric"><input name="width" inputmode="decimal">');
  await fillExtremes(page, [width, count]);
  expect(await values(page)).toEqual(['999', '1002.5']);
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
