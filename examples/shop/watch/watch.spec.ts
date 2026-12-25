import { expect, test } from '@playwright/test';
import { prepare } from './prepare';

test('the orders load, count and clear', async ({ page }) => {
  await prepare();
  await page.goto('/orders');
  await expect(page.getByRole('listitem')).toHaveCount(30);
  await page.getByRole('button', { name: 'Count 0' }).click();
  await expect(page.getByRole('button', { name: 'Count 1' })).toBeVisible();
  await page.getByRole('button', { name: 'Clear' }).click();
});
