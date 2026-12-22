// Written by `waterline --scenarios --playwright`. Do not edit: the next run writes it again.
import { expect } from '@playwright/test';

import { fillExtremes, layoutProblems, sectionProblems, waitUntilDrawn, type Scenario } from './waterline.checks';
import { test } from './waterline.open';

const scenarios: Scenario[] = [];

for (const s of scenarios) {
  test(`${s.id}: ${s.why}`, async ({ open }, info) => {
    const page = await open(s);
    await waitUntilDrawn(page, [...s.readable, ...(s.sections ? [s.sections.each] : [])]);
    const check = async (when: string) => {
      const problems = await layoutProblems(page, s.readable);
      await info.attach(when, { body: await page.screenshot(), contentType: 'image/png' });
      expect.soft(problems, when).toEqual([]);
      if (!s.sections) return;
      const sections = await sectionProblems(page, s.sections);
      for (const { problem, screenshot } of sections) await info.attach(`${when}: ${problem}`, { body: screenshot, contentType: 'image/png' });
      expect.soft(sections.map((p) => p.problem), `sections, ${when}`).toEqual([]);
    };
    await check('as opened');
    if (s.fields.length === 0) return;
    expect(await fillExtremes(page, s.fields), 'inputs to type in').toBeGreaterThan(0);
    await check('with extreme values');
  });
}
