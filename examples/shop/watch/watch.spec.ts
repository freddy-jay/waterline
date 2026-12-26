import { expect, test } from '@playwright/test';
import { prepare } from './prepare';

test('the orders load, count and clear', async ({ page }) => {
  await prepare();
  await page.goto('/orders');
  await expect(page.getByRole('listitem')).toHaveCount(30);
  // The clock ticks, which is not the result of a tap.
  await page.waitForTimeout(500);
  await page.getByRole('button', { name: 'Count 0' }).click();
  await expect(page.getByRole('button', { name: 'Count 1' })).toBeVisible();
  await page.getByRole('button', { name: 'Clear' }).click();
  await page.getByRole('button', { name: 'Save' }).click();
  await expect(page.getByRole('button', { name: 'Saved' })).toBeVisible();
  await page.getByRole('button', { name: 'Open' }).click();
  await page.getByRole('button', { name: 'Paid' }).click();
  // As someone who looks at the result. A page that closes at once can miss the end of it.
  await page.waitForTimeout(400);
});

/** `Start` begins a clock, and `Add` shows its result after 80 ms and draws the clock anew at another place. */
const timer = `<!doctype html><title>Timer</title>
<button data-testid="start">Start</button><button data-testid="add">Add</button><p id="top"><b>0:00</b></p><p id="list"></p>
<script>
  let ticks = 0, added = 0;
  const on = (name, act) => document.querySelector('[data-testid=' + name + ']').addEventListener('click', act);
  on('start', () => setInterval(() => { document.querySelector('b').textContent = '0:' + String(++ticks).padStart(2, '0'); }, 300));
  on('add', () => setTimeout(() => {
    const clock = document.querySelector('b').textContent;
    document.querySelector('b').remove();
    document.getElementById('list').innerHTML = '<b>' + clock + '</b> ' + ++added;
  }, 80));
</script>`;

test('a clock that a tap began is no part of the results after it', async ({ page }) => {
  await page.route('/timer', (route) => route.fulfill({ contentType: 'text/html', body: timer }));
  await page.goto('/timer');
  await page.getByTestId('start').click();
  await page.waitForTimeout(1800);
  for (let i = 0; i < 2; i++) {
    await page.getByTestId('add').click();
    await page.waitForTimeout(1800);
  }
});
