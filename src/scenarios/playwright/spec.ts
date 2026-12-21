// Written by `waterline --scenarios --playwright`. Do not edit: the next run writes it again.
import { expect } from '@playwright/test';

import { fillExtremes, layoutProblems, type Scenario } from './waterline.checks';
import { test } from './waterline.open';

const scenarios: Scenario[] = [];

for (const s of scenarios) {
  test(`${s.id}: ${s.why}`, async ({ open }, info) => {
    const page = await open(s);
    const before = await layoutProblems(page);
    await info.attach('as opened', { body: await page.screenshot(), contentType: 'image/png' });
    expect.soft(before, 'as opened').toEqual([]);
    if (s.fields.length === 0) return;
    expect(await fillExtremes(page, s.fields), 'inputs to type in').toBeGreaterThan(0);
    const after = await layoutProblems(page);
    await info.attach('with extreme values', { body: await page.screenshot(), contentType: 'image/png' });
    expect.soft(after, 'with extreme values').toEqual([]);
  });
}
