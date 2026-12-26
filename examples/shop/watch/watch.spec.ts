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
