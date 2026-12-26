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

/**
 * `Start` begins a clock. The others show their result after 80 ms: `Add` draws the clock anew at another place, `Lap` where it
 * is, and `Mark` later writes an attribute again as it was. `Reset` changes nothing but the clock.
 */
const timer = `<!doctype html><title>Timer</title>
<button data-testid="start">Start</button><button data-testid="add">Add</button><button data-testid="lap">Lap</button>
<button data-testid="mark">Mark</button><button data-testid="reset">Reset</button><p id="top"><b>0:00</b></p><p id="list"></p><p id="count" class="plain"></p>
<script>
  let ticks = 0, added = 0;
  const on = (name, act) => document.querySelector('[data-testid=' + name + ']').addEventListener('click', act);
  on('start', () => setInterval(() => { document.querySelector('b').textContent = '0:' + String(++ticks).padStart(2, '0'); }, 300));
  on('add', () => setTimeout(() => {
    const clock = document.querySelector('b').textContent;
    document.querySelector('b').remove();
    document.getElementById('list').innerHTML = '<b>' + clock + '</b> ' + ++added;
  }, 80));
  const count = document.getElementById('count');
  const show = () => { count.textContent = ++added; };
  on('lap', () => setTimeout(() => {
    show();
    document.querySelector('b').textContent += '';
  }, 80));
  on('reset', () => {
    ticks = 0;
    document.querySelector('b').textContent = '0:00';
  });
  on('mark', () => {
    setTimeout(show, 80);
    setTimeout(() => { count.className = 'plain'; }, 400);
  });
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
  for (let i = 0; i < 4; i++) {
    await page.getByTestId('lap').click();
    await page.waitForTimeout(700);
  }
  await page.getByTestId('mark').click();
  await page.waitForTimeout(700);
  await page.getByTestId('reset').click();
  await page.waitForTimeout(700);
});

/** `Race` begins three clocks, the last after half a second. */
const race = `<!doctype html><title>Race</title>
<button data-testid="race">Race</button><button data-testid="look">Look</button><p>-</p><p>-</p><p>-</p><i></i>
<script>
  document.querySelector('[data-testid=race]').addEventListener('click', () => {
    document.querySelectorAll('p').forEach((lane, i) => setTimeout(() => {
      let ticks = 0;
      lane.textContent = '0';
      setInterval(() => { lane.textContent = String(++ticks); }, 600);
    }, 100 + 200 * i));
  });
  document.querySelector('[data-testid=look]').addEventListener('click', () => { document.querySelector('i').textContent = 'seen'; });
</script>`;

test('the clocks that a tap began are known when the next tap comes soon', async ({ page }) => {
  await page.route('/race', (route) => route.fulfill({ contentType: 'text/html', body: race }));
  await page.goto('/race');
  await page.getByTestId('race').click();
  await page.waitForTimeout(1600);
  await page.getByTestId('look').click();
  await page.waitForTimeout(2600);
});
