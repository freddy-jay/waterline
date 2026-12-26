// How long a page takes from a tap to its visible result: the last change on the page that follows, once nothing more is
// asked for. A line is written each time that moves, since a test can close the page at once: the last one counts.
'use strict';

/** Nothing changed for this long and no request is open: that was the result. */
const QUIET = 500;
/** What still goes on after this is not the result of the tap: a video, a list that follows a server. */
const LONG = 10_000;

/** Changes closer together than this are one. */
const TOGETHER = 30;

/** So many alike gaps make a beat. */
const ALIKE = 2;

/** The changes of one element, to tell a clock or a poll, which changes it by itself in a steady beat. */
class Beat {
  /** Its first two changes since it has been even. */
  even = [0, 0];
  last = 0;
  gap = 0;
  /** How many gaps in a row were alike. */
  steady = 0;
  /** How many changes in a row came too early for a known beat. */
  early = 0;
  /** The number it shows, a time in seconds, and how far the last tick moved it. */
  shows;
  step = 0;

  /** `tap` is when the last one was: a button that is tapped in a steady beat is no clock. */
  add(at, tap) {
    if (!this.last) this.last = at;
    const gap = at - this.last;
    if (gap < TOGETHER) return;
    // A tap that draws a clock again does not end its beat: the next tick comes when it was due.
    if (this.steady >= ALIKE && gap < 0.75 * this.gap && ++this.early < 3) return;
    this.early = 0;
    const alike = this.gap && Math.max(gap, this.gap) < 2 * Math.min(gap, this.gap);
    if (!alike || Math.max(gap, this.gap) > 1.25 * Math.min(gap, this.gap) + TOGETHER) this.even = [this.last, at];
    if (!alike) this.steady = 0;
    else if (tap < this.last) this.steady++;
    if (!alike || tap < this.last) this.gap = gap;
    this.last = at;
  }
  /** Whether the number goes on otherwise than a clock does, such as back to zero. */
  jumps(shows) {
    const step = shows - this.shows;
    this.shows = shows;
    if (!step || Number.isNaN(step)) return false;
    const jumps = this.step !== 0 && (step * this.step < 0 || Math.abs(step) > 2 * Math.abs(this.step) + 1);
    if (!jumps) this.step = step;
    return jumps;
  }
  goesOn(at, gaps) {
    return this.steady >= ALIKE && at - this.last < gaps * this.gap;
  }
}

module.exports = ({ say, now, test, who }) => {
  // A test can put a clock of its own in the page.
  const later = setTimeout.bind(globalThis), cancel = clearTimeout.bind(globalThis), frame = requestAnimationFrame.bind(globalThis);
  const zero = performance.timeOrigin;
  let tap, count = 0, tapped = 0;
  const beats = new WeakMap();
  /** The elements that kept a beat, with the form of their text: a page can draw its clock anew somewhere else. */
  const clocks = new Map();
  const elementOf = (m) => (m.type === 'characterData' ? m.target.parentNode : undefined) ?? m.target;
  /** The taps that are over. A clock that they began can be known only later, and then their end is written again. */
  let over = [];
  /** Nothing for what holds more than a number. */
  const textOf = (element) => {
    if (element.childElementCount) return;
    const text = element.textContent;
    return text.length < 20 && /\d/.test(text) ? text : undefined;
  };
  /** `0:00` for `1:59`. */
  const formOf = (element) => textOf(element)?.replace(/\d+/g, '0');
  /** 119 for `1:59`. */
  const numberOf = (element) => textOf(element)?.match(/\d+/g).reduce((all, part) => 60 * all + Number(part), 0);
  const beatOf = (element, at) => {
    const known = beats.get(element);
    if (known) return known;
    let beat;
    const form = clocks.size ? formOf(element) : undefined;
    for (const [old, was] of clocks) {
      if (old.isConnected) continue;
      const its = beats.get(old);
      const gone = !its.goesOn(at, 2.5);
      if (!gone && form && form === was) beat = its;
      if (gone || beat) clocks.delete(old);
      if (beat) {
        clocks.set(element, form);
        break;
      }
    }
    beat ??= new Beat();
    beats.set(element, beat);
    return beat;
  };
  const ticked = (element, beat, at) => {
    const before = beat.steady;
    beat.add(at, tapped);
    if (beat.steady !== ALIKE) return;
    if (!clocks.has(element)) clocks.set(element, formOf(element));
    if (before === ALIKE) return;
    over = over.filter((t) => at - t.at < 2 * LONG);
    for (const t of over) {
      if (!t.beats.has(beat) || t.clocks.has(beat)) continue;
      t.clocks.set(beat, beat.even);
      write(t);
    }
  };

  const stop = () => {
    cancel(tap?.timer);
    tap = undefined;
  };
  /** The tap is over: what still keeps a beat now is a clock, what stopped was part of the result. */
  const finish = () => {
    const t = tap;
    stop();
    if (!t) return;
    t.clocks = clocksOf(t);
    over.push(t);
    if (t.done && resultOf(t).at !== t.done) write(t);
  };
  /** Waits for quiet, again after each change and answer. */
  const wait = (t) => {
    cancel(t.timer);
    if (now() - t.at > LONG) finish();
    else t.timer = later(() => (t.open ? wait(t) : finish()), QUIET);
  };
  /** The clocks among what changed, each with the first two changes of its beat. */
  const clocksOf = (t) => {
    const at = now();
    return new Map([...t.beats.keys()].filter((beat) => beat.goesOn(at, 1.5)).map((beat) => [beat, beat.even]));
  };
  /**
   * The last change before the page came to rest. A clock keeps the page from resting, so only the first change of one that
   * the tap began counts, and what comes after a rest without it does not.
   */
  const resultOf = (t) => {
    const clock = t.clocks ?? clocksOf(t);
    const counts = ([beat, at]) => {
      const even = clock.get(beat);
      return !even || at < even[0] || t.jumps.has(at) || (even[1] >= t.at && t.beats.get(beat) === at);
    };
    // The first change of all can be of style alone, which is not in the log.
    const logged = t.log.some((e) => e.at === t.first);
    let first, result = { at: t.first, waited: t.firstWaited }, rest = t.at, open = 0;
    for (const e of t.log) {
      if (e.open) {
        if (!open && e.from - rest > QUIET) break;
        open += e.open;
        rest = e.from;
      } else if (!e.beats.length || e.beats.some(counts)) {
        if (!first && logged) first = e.at;
        else if (!open && e.from - rest > QUIET) break;
        rest = e.at;
        result = e;
      }
    }
    return { first: first ?? t.first, at: result.at, waited: result.waited };
  };
  const write = (t) => {
    const { first, at: done, waited } = resultOf(t);
    t.done = done;
    const { id, at, name, sent, open } = t;
    say({ kind: 'tap', id, test: t.test, ...name, first: first - at, done: done - at, sent, open, waited });
  };

  /** An attribute or a text can be written again as it was, which changes nothing on the page. */
  const differs = (m) =>
    m.type === 'childList' || m.oldValue !== (m.type === 'characterData' ? m.target.data : m.target.getAttributeNS(m.attributeNamespace, m.attributeName));

  /** Leaves out what already changed by itself before the tap. */
  const ofTap = (t, list) => {
    const at = now();
    const own = new Map();
    return list.filter((m) => {
      const element = elementOf(m);
      if (!counts(m)) return own.get(element) ?? !beats.get(element)?.goesOn(at, 2.5);
      if (!own.has(element)) {
        const beat = beatOf(element, at);
        const jumps = beat.jumps(numberOf(element));
        if (jumps) t.jumps.add(at);
        own.set(element, jumps || t.beats.has(beat) || !beat.goesOn(at, 2.5));
        if (own.get(element)) {
          if (!t.beats.has(beat)) t.beats.set(beat, at);
          if (jumps || !t.fresh.has(beat)) t.fresh.set(beat, at);
        }
        ticked(element, beat, at);
      }
      return own.get(element);
    });
  };

  /** An animation sets styles for a long time: that is how the result comes in, not when. */
  const counts = (m) => m.type !== 'attributes' || m.attributeName !== 'style';
  const changed = (t, list) => {
    const more = list.some(counts);
    if (!more && t.first) return;
    if (more) wait(t);
    if (t.drawing) {
      t.more ||= more;
      return;
    }
    t.drawing = true;
    t.more = more;
    // After the frame that shows it.
    frame(() => later(() => {
      t.drawing = false;
      // The clock of an event can be a little ahead.
      const at = Math.max(now(), t.at);
      const waited = t.waiting + (t.open ? at - t.since : 0);
      if (!t.first) [t.first, t.firstWaited] = [at, waited];
      if (t.more) t.log.push({ from: Math.min(at, ...t.fresh.values()), at, beats: [...t.fresh], waited });
      t.fresh.clear();
      write(t);
    }));
  };

  const begin = (event) => {
    finish();
    tapped = now();
    const element = event.composedPath()[0];
    // Never its text: that can be private.
    const marked = element.closest?.('[data-testid]');
    const control = element.closest?.('a,button,input,[role]') ?? element;
    const name = { tag: control.localName, mark: marked?.getAttribute('data-testid') ?? undefined, at: [], owners: [], ...who?.(control) };
    const t = {
      test: test(), id: `${test()} ${++count}`, at: zero + event.timeStamp, name,
      sent: 0, open: 0, waiting: 0, since: 0,
      log: [], beats: new Map(), fresh: new Map(), jumps: new Set(),
    };
    wait(t);
    tap = t;
  };
  new MutationObserver((written) => {
    try {
      const all = written.filter(differs);
      const t = tap;
      if (!t) {
        const at = now();
        for (const element of new Set(all.filter(counts).map(elementOf))) {
          const beat = beatOf(element, at);
          beat.jumps(numberOf(element));
          ticked(element, beat, at);
        }
        return;
      }
      const list = ofTap(t, all);
      if (!list.length) return;
      // A drag ends without a click.
      if (t.clicked) changed(t, list);
      else (t.early ??= []).push(...list);
    } catch {}
  }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true, attributeOldValue: true, characterDataOldValue: true });

  // Some act when the finger lifts, before the click that follows it.
  addEventListener('pointerup', (event) => { try { begin(event); } catch {} }, true);
  addEventListener('click', (event) => {
    try {
      // From the keyboard or a script there is only a click. A label clicks its input too: one tap.
      if (!tap || zero + event.timeStamp - tap.at > 100) begin(event);
      const t = tap;
      if (t.clicked) return;
      t.clicked = true;
      if (t.early) changed(t, t.early);
    } catch {}
  }, true);

  /** A request began or had its answer. Only those sent after the tap are waited for. */
  return {
    sent: () => {
      const t = tap;
      if (!t) return;
      if (!t.open++) t.since = now();
      t.sent++;
      t.log.push({ from: now(), open: 1 });
      return () => {
        t.log.push({ from: now(), open: -1 });
        if (!--t.open) t.waiting += now() - t.since;
        if (t === tap) wait(t);
      };
    },
  };
};
