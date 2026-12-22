// Written by `waterline --scenarios --playwright`. Do not edit: the next run writes it again.
import type { Page } from '@playwright/test';

/** One visit, as `waterline --scenarios --json` lists it. */
export interface Scenario {
  id: string;
  url: string;
  /** What to open. Null when the URL has a parameter and `[verify]` gives no path. */
  path: string | null;
  viewport: { width: number; height: number };
  locale: string | null;
  role: string | null;
  state: string | null;
  /** What must hold for the change to draw. */
  needs: { test: string; holds: boolean; at: string }[];
  fields: { name: string | null; numeric: boolean; value: string }[];
  /** `[verify]` asks that each of these fits in the window, below the bar at its top. */
  sections: { each: string; below: string | null } | null;
  /** `[verify]` asks that the text of these is never cut short. */
  readable: string[];
  covers: string[];
  why: string;
}

/**
 * Waits until the page has drawn: an app can draw after its page has loaded, and checks on a blank page find nothing.
 * It has when something shows, no loading indicator does, each of `selectors` matches, and nothing was added for 200 ms.
 * A page that shows something but never gets there is checked as it is after 5 s. One that stays blank is an error.
 */
export async function waitUntilDrawn(page: Page, selectors: string[] = [], timeout = 15_000): Promise<void> {
  // `waitForFunction` starts over when the page goes to another one, such as after a sign-in.
  const drawn = page.waitForFunction((selectors) => {
    const shown = (el: Element | null) => {
      const r = el?.getBoundingClientRect();
      return !!el && !!r && r.width > 1 && r.height > 1 && (el.checkVisibility?.({ opacityProperty: true, visibilityProperty: true }) ?? true);
    };
    const any = () => {
      if (!document.body) return false;
      const nodes = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
      for (let n = nodes.nextNode(); n; n = nodes.nextNode()) {
        if (n instanceof Element ? (n.matches('img, svg, canvas, video, iframe, input, textarea, select, button') || n.shadowRoot) && shown(n) : n.textContent?.trim() && shown(n.parentElement)) return true;
      }
      return false;
    };
    const w = document.documentElement as { waterlineDrawn?: { first: number; changed: number; blank: boolean } };
    const blank = !any();
    const now = performance.now();
    if (!w.waterlineDrawn) {
      if (blank) return false;
      const seen = (w.waterlineDrawn = { first: now, changed: now, blank });
      new MutationObserver(() => (seen.changed = performance.now())).observe(document.documentElement, { childList: true, characterData: true, subtree: true });
      return false;
    }
    w.waterlineDrawn.blank = blank;
    const { first, changed } = w.waterlineDrawn;
    if (now - first < 5000) {
      // A progress bar with a value is content.
      const busy = () => Array.from(document.querySelectorAll('[aria-busy=true], [role=progressbar]:not([aria-valuenow]), progress:not([value])')).some(shown);
      if (now - changed < 200 || !selectors.every((s) => document.querySelector(s)) || busy()) return false;
    }
    return !blank;
  }, selectors, { timeout, polling: 50 });
  await drawn.catch(async (e: Error) => {
    if (e.name !== 'TimeoutError') throw e;
    // Drawn, but only just: checked as it is.
    if (await page.evaluate(() => (document.documentElement as { waterlineDrawn?: { blank: boolean } }).waterlineDrawn?.blank === false)) return;
    throw new Error(`${page.url()} is still blank after ${timeout / 1000} s, so there is nothing to check`);
  });
}

/** Marks the inputs a run typed in, so the checks can tell them from the rest. */
const TYPED = 'data-waterline-typed';

/**
 * Types each field's extreme value. A field goes to the visible inputs whose name, label or placeholder holds its name.
 * The other inputs, such as those with a translated label, take the fields left in order: one field for all the inputs
 * with one label, numbers in number inputs, fractions in decimal ones. Returns how many inputs it typed in.
 */
export async function fillExtremes(page: Page, fields: Scenario['fields']): Promise<number> {
  const inputs = page.locator('input:visible, textarea:visible');
  const seen: { i: number; words: string; numeric: boolean; whole: boolean; left: number }[] = [];
  for (let i = 0; i < (await inputs.count()); i++) {
    const { skip, ...it } = await inputs.nth(i).evaluate((el: HTMLInputElement) => ({
      skip: el.disabled || el.readOnly || ['checkbox', 'radio', 'file', 'submit', 'button', 'range', 'color', 'image', 'reset', 'password', 'date', 'time', 'datetime-local', 'month', 'week'].includes(el.type),
      words: [el.name, el.id, el.getAttribute('aria-label'), el.placeholder, ...Array.from(el.labels ?? [], (l) => l.textContent)].filter(Boolean).join(' ').toLowerCase(),
      numeric: el.type === 'number' || ['numeric', 'decimal'].includes(el.inputMode),
      whole: el.inputMode === 'numeric' || (el.type === 'number' && el.inputMode !== 'decimal' && (el.step === '' || Number.isInteger(Number(el.step)))),
      left: Math.round(el.getBoundingClientRect().left),
    }));
    if (!skip) seen.push({ i, ...it });
  }
  const named = (words: string) => fields.find((f) => f.name && words.includes(f.name.toLowerCase()));
  const used = new Set(seen.map((s) => named(s.words)).filter(Boolean));
  const left = fields.filter((f) => !used.has(f));
  // The same input in every row has one label, but for the row's number. Without a label it has one left edge.
  const label = (s: (typeof seen)[number]) => s.words.replace(/\d+/g, '#').replace(/[#\s]+/g, ' ').trim() || `at ${s.left}`;
  const taken = new Map<string, Scenario['fields'][number] | undefined>();
  for (const s of seen) {
    if (named(s.words) || taken.has(label(s))) continue;
    const fit = left.filter((f) => f.numeric === s.numeric);
    const free = fit.filter((f) => ![...taken.values()].includes(f));
    const from = free.length > 0 ? free : fit;
    taken.set(label(s), from.find((f) => !s.numeric || Number.isInteger(Number(f.value)) === s.whole) ?? from[0]);
  }
  let typed = 0;
  for (const s of seen) {
    const field = named(s.words) ?? taken.get(label(s));
    if (!field) continue;
    const input = inputs.nth(s.i);
    await input.fill(field.value);
    await input.evaluate((el, mark) => el.setAttribute(mark, ''), TYPED);
    typed++;
  }
  // The last field stays as it looks when it is left.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  return typed;
}

/**
 * What is wrong with the layout as drawn now, one line each. Empty when nothing is. The text of the elements that match
 * a selector in `readable` must also show in full: an ellipsis or a line clamp there is a problem.
 */
export async function layoutProblems(page: Page, readable: string[] = []): Promise<string[]> {
  await page.evaluate(() => document.fonts?.ready.then(() => undefined));
  // Two frames: a layout that measures itself has settled.
  await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  return page.evaluate(({ mark, readable }) => {
    const out: string[] = [];
    const shown = (el: Element) => {
      const r = el.getBoundingClientRect();
      return r.width > 1 && r.height > 1 && (el.checkVisibility?.({ opacityProperty: true, visibilityProperty: true }) ?? true);
    };
    const name = (el: Element) => {
      const text = el.getAttribute('aria-label') || (el as HTMLInputElement).name || (el as HTMLInputElement).placeholder || el.textContent?.trim() || '';
      return `${el.tagName.toLowerCase()} "${text.replace(/\s+/g, ' ').slice(0, 40)}"`;
    };
    /** How to find an element that has no label: `div#cart`, `div.preview`. */
    const place = (el: Element) => el.tagName.toLowerCase() + (el.id ? `#${el.id}` : el.classList[0] ? `.${el.classList[0]}` : '');
    /** Drawn on its own layer (a bar, a sheet): what it covers is not a mistake. */
    const layer = (el: Element | null): Element | null => {
      for (let e = el; e; e = e.parentElement) if (['fixed', 'sticky'].includes(getComputedStyle(e).position)) return e;
      return null;
    };
    const scrolls = (el: Element) => {
      for (let e = el.parentElement; e && e !== document.body; e = e.parentElement) {
        if (['auto', 'scroll', 'hidden', 'clip'].includes(getComputedStyle(e).overflowX) && e.scrollWidth > e.clientWidth + 1) return true;
      }
      return false;
    };
    /** Has ink of its own: a background, a border, a shadow, or a picture or form control. */
    const inked = (el: Element) => {
      if (el.matches('input, textarea, select, img, svg, canvas, video')) return true;
      const s = getComputedStyle(el);
      const clear = (c: string) => c === 'transparent' || /^rgba\(.*, 0\)$/.test(c);
      const border = (['Top', 'Right', 'Bottom', 'Left'] as const).some((d) => parseFloat(s[`border${d}Width`]) > 0 && !clear(s[`border${d}Color`]));
      return !clear(s.backgroundColor) || s.backgroundImage !== 'none' || s.boxShadow !== 'none' || border;
    };
    interface Box { left: number; top: number; right: number; bottom: number }
    const around = (boxes: Box[]): Box | null =>
      boxes.length === 0 ? null : { left: Math.min(...boxes.map((b) => b.left)), top: Math.min(...boxes.map((b) => b.top)), right: Math.max(...boxes.map((b) => b.right)), bottom: Math.max(...boxes.map((b) => b.bottom)) };
    /** The box around the letters. The space a line wraps at can hang past the edge, unseen. */
    const letters = (text: Node): Box | null =>
      around(Array.from((text.textContent ?? '').matchAll(/\S+/g), (word) => {
        const range = document.createRange();
        range.setStart(text, word.index);
        range.setEnd(text, word.index + word[0].length);
        return range.getBoundingClientRect();
      }));
    /** What is seen of an element. Padding that only makes it easier to tap is left out. */
    const drawn = (el: Element): Box | null => {
      if (!shown(el)) return null;
      if (inked(el)) return el.getBoundingClientRect();
      const boxes: Box[] = [];
      for (const n of el.childNodes) {
        const box = n instanceof Element ? drawn(n) : n.nodeType === Node.TEXT_NODE ? letters(n) : null;
        if (box) boxes.push(box);
      }
      return around(boxes);
    };
    /** The part of a box that the scrolling and clipping boxes around its element let through. */
    const unclipped = (el: Element, box: Box | null): Box | null => {
      let b = box;
      for (let e = el.parentElement; b && e && e !== document.body; e = e.parentElement) {
        const s = getComputedStyle(e);
        if (s.overflowX !== 'visible' || s.overflowY !== 'visible') {
          const r = e.getBoundingClientRect();
          b = { left: Math.max(b.left, r.left), top: Math.max(b.top, r.top), right: Math.min(b.right, r.right), bottom: Math.min(b.bottom, r.bottom) };
          if (b.left >= b.right || b.top >= b.bottom) b = null;
        }
        if (s.position === 'fixed') break;
      }
      return b;
    };
    /** How far text runs out of its own block, or of the drawn box around it. A box that clips, or floats over others, ends the search. */
    const spill = (el: Element, text: Box): number => {
      let own = false;
      let most = 0;
      for (let e: Element | null = el; e && e !== document.body; e = e.parentElement) {
        const s = getComputedStyle(e);
        if (s.display === 'contents' || s.display === 'inline') continue;
        if (s.overflowX !== 'visible') return most;
        if (!own || inked(e)) {
          const r = e.getBoundingClientRect();
          const by = Math.max(text.right - r.right, r.left - text.left);
          if (by > 2) most = Math.max(most, by);
          if (inked(e)) return most;
          own = true;
        }
        if (['absolute', 'fixed'].includes(s.position)) return most;
      }
      return most;
    };
    const controlsAre = 'input, textarea, select, button, [role=button], a[href]';
    /** The text in an element, one box per block of it: a hidden label beside the visible one is a block of its own. */
    const labels = (root: Element, mine: (parent: Element) => boolean = () => true): Map<Element, Box> => {
      const boxes = new Map<Element, Box[]>();
      const texts = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let n = texts.nextNode(); n; n = texts.nextNode()) {
        let e = n.parentElement!;
        if (!mine(e) || !shown(e)) continue;
        const box = letters(n);
        while (e !== root && ['inline', 'contents'].includes(getComputedStyle(e).display)) e = e.parentElement!;
        if (box) boxes.set(e, [...(boxes.get(e) ?? []), box]);
      }
      return new Map(Array.from(boxes, ([e, all]) => [e, around(all)!]));
    };
    /**
     * Where a box that cannot scroll cuts through a label: the side that loses most. Null when all of the label is seen,
     * none of it is, or it ends in an ellipsis. Text loses a third of its size in height before its letters are cut.
     * With `whole`, the element that must be readable, its own ellipsis counts, and so does a block of it that is gone.
     */
    const cut = (el: Element, text: Box, whole?: Element): { by: number; side: string; at: Element } | null => {
      let left: Box = text;
      let most: { by: number; side: string; at: Element } | null = null;
      const slack = Math.max(2, parseFloat(getComputedStyle(el).fontSize) / 3);
      // Past a box that scrolls one way, the label can be brought into view that way.
      const free = { x: false, y: false };
      // A positioned element is not cut by the boxes between it and the one it is placed in.
      let placed = 'static';
      for (let e: Element | null = el; e && e !== document.body && e !== document.documentElement; e = e.parentElement) {
        const s = getComputedStyle(e);
        const holds = s.transform !== 'none' || s.perspective !== 'none' || s.filter !== 'none' || /paint|layout|strict|content/.test(s.contain);
        if (placed === 'fixed' ? !holds : placed === 'absolute' && s.position === 'static' && !holds) continue;
        placed = s.position;
        if (s.display === 'inline' || s.display === 'contents') continue;
        const scroll = (o: string) => o === 'auto' || o === 'scroll';
        free.x ||= scroll(s.overflowX);
        free.y ||= scroll(s.overflowY);
        const x = !free.x && s.overflowX !== 'visible';
        const y = !free.y && s.overflowY !== 'visible';
        if (!x && !y) continue;
        if (!whole && ((x && s.textOverflow !== 'clip') || (y && !['none', ''].includes(s.webkitLineClamp)))) return null;
        const r = e.getBoundingClientRect();
        // `overflow: clip` can let its content show a little past its edge.
        const past = (o: string) => (o === 'clip' ? parseFloat(/([\d.]+)px/.exec(s.overflowClipMargin)?.[1] ?? '0') : 0);
        const [mx, my] = [past(s.overflowX), past(s.overflowY)];
        const edge = { left: r.left + parseFloat(s.borderLeftWidth) - mx, right: r.right - parseFloat(s.borderRightWidth) + mx, top: r.top + parseFloat(s.borderTopWidth) - my, bottom: r.bottom - parseFloat(s.borderBottomWidth) + my };
        const sides = [
          ...(x ? [{ by: edge.left - text.left, side: 'left', at: e }, { by: text.right - edge.right, side: 'right', at: e }] : []),
          ...(y ? [{ by: edge.top - text.top, side: 'top', at: e }, { by: text.bottom - edge.bottom, side: 'bottom', at: e }] : []),
        ].filter((c) => c.by > (c.side === 'top' || c.side === 'bottom' ? slack : whole && s.textOverflow !== 'clip' ? 0.5 : 2));
        for (const c of sides) if (!most || c.by > most.by) most = c;
        left = {
          left: x ? Math.max(left.left, edge.left) : left.left,
          right: x ? Math.min(left.right, edge.right) : left.right,
          top: y ? Math.max(left.top, edge.top) : left.top,
          bottom: y ? Math.min(left.bottom, edge.bottom) : left.bottom,
        };
        // None of it is seen: a slide out of view, a closed panel, text for screen readers in a box of one pixel.
        if (left.right - left.left <= 2 || left.bottom - left.top <= 2) {
          if (!whole?.contains(e) || edge.right - edge.left <= 2 || edge.bottom - edge.top <= 2) return null;
          left = edge;
        }
      }
      return most;
    };
    const width = document.documentElement.clientWidth;

    if (document.documentElement.scrollWidth > width + 1) out.push(`the page is ${document.documentElement.scrollWidth} px wide in a ${width} px window`);

    // Text squeezed to a character or two a line.
    const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let n = texts.nextNode(); n; n = texts.nextNode()) {
      const text = n.textContent?.trim() ?? '';
      const el = n.parentElement;
      if (text.length < 4 || !el || !shown(el) || ['SCRIPT', 'STYLE', 'NOSCRIPT'].includes(el.tagName)) continue;
      const range = document.createRange();
      range.selectNodeContents(n);
      const lines = new Set(Array.from(range.getClientRects(), (r) => Math.round(r.top))).size;
      const hard = text.split('\n').length;
      if (lines >= 3 && lines > hard && text.length / lines < 3) out.push(`"${text.slice(0, 40)}" wraps to ${lines} lines of ${Math.max(1, Math.round(text.length / lines))} characters`);
      const ink = letters(n);
      const by = ink ? spill(el, ink) : 0;
      if (by > 0) out.push(`"${text.slice(0, 40)}" runs ${Math.round(by)} px out of its box`);
    }

    const controls = Array.from(document.querySelectorAll(controlsAre)).filter(shown);
    const seen = new Map(controls.map((el) => [el, drawn(el)]));
    for (const el of controls) {
      const r = seen.get(el);
      if (r && (r.right > width + 1 || r.left < -1) && !scrolls(el)) out.push(`${name(el)} runs off the window (${Math.round(r.left)} to ${Math.round(r.right)} of ${width} px)`);
    }

    const chosen = new Set<Element>();
    const seenIn = `${document.documentElement.lang || navigator.language}, ${innerWidth} x ${innerHeight}`;
    for (const selector of readable) {
      const all = Array.from(document.querySelectorAll(selector));
      if (all.length === 0) out.push(`nothing matches ${selector}, which must be readable in full`);
      for (const [i, el] of all.entries()) {
        if (chosen.has(el)) continue;
        chosen.add(el);
        for (const [block, text] of labels(el)) {
          const c = cut(block, text, el);
          if (c) out.push(`${selector} ${i + 1} of ${all.length}, "${(block.textContent ?? '').trim().replace(/\s+/g, ' ').slice(0, 40)}", has ${Math.max(1, Math.round(c.by))} px of its ${['left', 'right'].includes(c.side) ? 'width' : 'height'} cut off (${seenIn})`);
        }
      }
    }
    for (const el of controls) {
      if (chosen.has(el)) continue;
      for (const [block, text] of labels(el, (parent) => parent.closest(controlsAre) === el)) {
        const c = cut(block, text);
        if (c) out.push(`${name(el)} has ${Math.round(c.by)} px of its label cut off on the ${c.side} by ${place(c.at)}, which does not scroll`);
      }
    }

    const inputs = controls.filter((el): el is HTMLInputElement => el.matches('input:not([type=checkbox]):not([type=radio]):not([type=range]):not([type=hidden])'));
    // A value that does not fit: only for what was typed, a long value already there may be meant to scroll.
    for (const el of inputs) if (el.hasAttribute(mark) && el.scrollWidth > el.clientWidth + 1) out.push(`${name(el)} cuts off "${el.value.slice(0, 24)}" (${el.scrollWidth} px in ${el.clientWidth})`);

    const visible = new Map(controls.map((el) => [el, unclipped(el, seen.get(el) ?? null)]));
    for (let i = 0; i < controls.length; i++) {
      for (let j = i + 1; j < controls.length; j++) {
        const [a, b] = [controls[i]!, controls[j]!];
        if (a.contains(b) || b.contains(a) || layer(a) !== layer(b)) continue;
        const [p, q] = [visible.get(a), visible.get(b)];
        if (!p || !q) continue;
        const x = Math.min(p.right, q.right) - Math.max(p.left, q.left);
        const y = Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top);
        if (x > 4 && y > 4) out.push(`${name(a)} overlaps ${name(b)} by ${Math.round(x)} x ${Math.round(y)} px`);
      }
    }

    // Fields side by side share a middle; the same field in rows above each other shares its edges.
    const middle = (r: DOMRect) => (r.top + r.bottom) / 2;
    const kind = (el: HTMLInputElement) => (el.getAttribute('aria-label') || el.name || el.placeholder).replace(/\d+/g, '#').trim();
    for (let i = 0; i < inputs.length; i++) {
      for (let j = i + 1; j < inputs.length; j++) {
        const [a, b] = [inputs[i]!, inputs[j]!];
        if (layer(a) !== layer(b)) continue;
        const [p, q] = [a.getBoundingClientRect(), b.getBoundingClientRect()];
        const y = Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top);
        const near = Math.max(p.left, q.left) - Math.min(p.right, q.right) < width / 2;
        if (y > Math.min(p.height, q.height) / 2 && near && Math.abs(middle(p) - middle(q)) > 2) out.push(`${name(a)} and ${name(b)} are side by side but ${Math.round(Math.abs(middle(p) - middle(q)))} px apart in height`);
        const x = Math.min(p.right, q.right) - Math.max(p.left, q.left);
        const same = kind(a) !== '' && kind(a) === kind(b) && Math.abs(p.height - q.height) <= 2;
        if (y <= 0 && x > 0 && same && (Math.abs(p.left - q.left) > 2 || Math.abs(p.right - q.right) > 2)) out.push(`${name(a)} and ${name(b)} are in one column but their edges differ (${Math.round(p.left)}-${Math.round(p.right)}, ${Math.round(q.left)}-${Math.round(q.right)})`);
      }
    }
    return [...new Set(out)];
  }, { mark: TYPED, readable });
}

/** Marks a box the section check scrolled, with where it was. */
const SCROLLED = 'data-waterline-scrolled';
/** Sections checked on one page. A feed that grows as it scrolls has no end. */
const SECTIONS = 50;

/**
 * Scrolls to each element that `[verify]` says must fit in the window, and reports those that do not show whole, with a
 * screenshot of each. A list that scrolls inside one counts with the height it has, not that of its content.
 */
export async function sectionProblems(page: Page, sections: NonNullable<Scenario['sections']>): Promise<{ problem: string; screenshot: Buffer }[]> {
  const out: { problem: string; screenshot: Buffer }[] = [];
  const report = async (problem: string) => void out.push({ problem, screenshot: await page.screenshot() });
  const all = page.locator(`css=${sections.each}`);
  let shown = 0;
  let barSeen = false;
  let i = 0;
  // Counted again each time: a page can draw more as it scrolls.
  for (; i < SECTIONS && i < (await all.count()); i++) {
    const at = await all.evaluateAll(async (matches, { each, below, i, mark }) => {
      const el = matches[i];
      if (!el || !(el.checkVisibility?.({ visibilityProperty: true }) ?? true) || el.getBoundingClientRect().height === 0) return null;
      const root = document.scrollingElement ?? document.documentElement;
      const boxes: Element[] = [];
      for (let e = el.parentElement; e && e !== root && e !== document.body; e = e.parentElement) {
        if (['auto', 'scroll'].includes(getComputedStyle(e).overflowY) && e.scrollHeight > e.clientHeight + 1) boxes.push(e);
      }
      boxes.push(root);
      /** The part of the window left below the bar, and inside the boxes that scroll. */
      const room = () => {
        const bar = below === null ? undefined : Array.from(document.querySelectorAll(below)).find((b) => b.getBoundingClientRect().height > 0);
        let top = Math.max(0, bar?.getBoundingClientRect().bottom ?? 0);
        let bottom = root.clientHeight;
        for (const b of boxes.slice(0, -1)) {
          const r = b.getBoundingClientRect();
          top = Math.max(top, r.top);
          bottom = Math.min(bottom, r.bottom);
        }
        return { top, bottom, bar: bar !== undefined };
      };
      const frame = () => new Promise<void>((done) => requestAnimationFrame(() => done()));
      // Scrolls until nothing has moved for 150 ms: a bar can shrink, and a picture load, on the way.
      const start = performance.now();
      let still = start;
      let last = '';
      while (performance.now() - still < 150 && performance.now() - start < 3000) {
        for (const b of boxes) {
          const by = el.getBoundingClientRect().top - room().top;
          if (Math.abs(by) < 1) break;
          if (!b.hasAttribute(mark)) b.setAttribute(mark, String(b.scrollTop));
          b.scrollBy({ top: by, behavior: 'instant' });
        }
        await frame();
        const [r, v] = [el.getBoundingClientRect(), room()];
        const now = [r.top, r.height, r.left, r.width, v.top, v.bottom].map(Math.round).join();
        if (now !== last) still = performance.now();
        last = now;
      }
      // The nearest id, unless it also holds other matches: that one tells nothing.
      const id = el.closest('[id]');
      const own = id && !matches.some((m) => m !== el && id.contains(m)) ? ` (#${id.id})` : '';
      const r = el.getBoundingClientRect();
      return { name: `${each} ${i + 1} of ${matches.length}${own}`, top: r.top, bottom: r.bottom, left: r.left, right: r.right, width: document.documentElement.clientWidth, room: room() };
    }, { each: sections.each, below: sections.below, i, mark: SCROLLED });
    if (!at) continue;
    shown++;
    barSeen ||= at.room.bar;
    const px = Math.round;
    const [height, free] = [at.bottom - at.top, at.room.bottom - at.room.top];
    const where = sections.below === null ? 'in the window' : `below ${sections.below}`;
    const wrong: string[] = [];
    if (height > free + 1) wrong.push(`is ${px(height)} px tall, and ${px(free)} px show ${where}`);
    else if (at.top < at.room.top - 1 || at.bottom > at.room.bottom + 1) wrong.push(`cannot be scrolled into view: it is at ${px(at.top)} to ${px(at.bottom)}, and ${px(at.room.top)} to ${px(at.room.bottom)} shows ${where}`);
    if (at.left < -1 || at.right > at.width + 1) wrong.push(`runs off the window (${px(at.left)} to ${px(at.right)} of ${at.width} px)`);
    if (wrong.length > 0) await report(`${at.name} ${wrong.join(', and ')}`);
  }
  const left = (await all.count()) - i;
  if (left > 0) await report(`${left} more ${sections.each} not checked, past the first ${SECTIONS}`);
  if (shown === 0) await report(i === 0 ? `nothing matches ${sections.each}` : `every ${sections.each} is hidden`);
  if (shown > 0 && sections.below !== null && !barSeen) await report(`nothing matches ${sections.below}, the bar the sections go below`);
  await page.evaluate((mark) => {
    for (const el of document.querySelectorAll(`[${mark}]`)) {
      el.scrollTo({ top: Number(el.getAttribute(mark)), behavior: 'instant' });
      el.removeAttribute(mark);
    }
  }, SCROLLED);
  return out;
}
