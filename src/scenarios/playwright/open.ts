// Opens a scenario's screen. Written once by `waterline --scenarios --playwright`, then yours: sign in as `s.role`,
// seed what `s.state` and `s.needs` ask for, and go to the screen. Waterline never writes this file again.
import { test as base, type BrowserContext, type Page } from '@playwright/test';

import type { Scenario } from './waterline.checks';

export const test = base.extend<{ open: (s: Scenario) => Promise<Page> }>({
  open: async ({ browser, baseURL }, use) => {
    const contexts: BrowserContext[] = [];
    await use(async (s) => {
      if (!s.path) throw new Error(`${s.url} needs a path: add [[verify.screen]] url = "${s.url}", path = "..." to waterline.toml`);
      const context = await browser.newContext({ baseURL, viewport: s.viewport, ...(s.locale ? { locale: s.locale } : {}) });
      contexts.push(context);
      const page = await context.newPage();
      await page.goto(s.path);
      return page;
    });
    await Promise.all(contexts.map((c) => c.close()));
  },
});
