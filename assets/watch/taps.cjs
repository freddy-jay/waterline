// How long a page takes from a tap to its visible result: the last change on the page that follows, once nothing more is
// asked for. A line is written each time that moves, since a test can close the page at once: the last one counts.
'use strict';

/** Nothing changed for this long and no request is open: that was the result. */
const QUIET = 500;
/** What still goes on after this is not the result of the tap: a video, a list that follows a server. */
const LONG = 10_000;

/** Changes closer together than this are one. */
const TOGETHER = 30;

/** The changes of one element, to tell a clock or a poll, which changes it by itself in a steady beat. */
class Beat {
  first = 0;
  last = 0;
  gap = 0;
  /** How many gaps in a row were alike. */
  steady = 0;

  add(at) {
    if (!this.first) this.first = this.last = at;
    const gap = at - this.last;
    if (gap < TOGETHER) return;
    this.steady = this.gap && Math.max(gap, this.gap) < 2 * Math.min(gap, this.gap) ? this.steady + 1 : 0;
    this.gap = gap;
    this.last = at;
  }
  goesOn(at, alike) {
    return this.steady >= alike && at - this.last < 2.5 * this.gap;
  }
}

module.exports = ({ say, now, test, who }) => {
  // A test can put a clock of its own in the page.
  const later = setTimeout.bind(globalThis), cancel = clearTimeout.bind(globalThis), frame = requestAnimationFrame.bind(globalThis);
  const zero = performance.timeOrigin;
  let tap, count = 0;
  /** What changes while no tap waits for its result. */
  const beats = new WeakMap();
  const beatOf = (map, element) => map.get(element) ?? map.set(element, new Beat()).get(element);
  const elementOf = (m) => (m.type === 'characterData' ? m.target.parentNode : undefined) ?? m.target;

  const stop = () => {
    cancel(tap?.timer);
    tap = undefined;
  };
  /** Waits for quiet, again after each change and answer. */
  const wait = (t) => {
    cancel(t.timer);
    if (now() - t.at > LONG) {
      settle(t);
      stop();
    } else t.timer = later(() => (t.open ? wait(t) : stop()), QUIET);
  };
  const write = ({ id, at, name, first, done, sent, open, waited }) => say({ kind: 'tap', id, test: test(), ...name, first: first - at, done: done - at, sent, open, waited });

  /** It never came to rest: what then kept a steady beat was a clock that began too late to be known before the tap. */
  const settle = (t) => {
    t.settled = true;
    if (!t.first) return;
    let done = t.first;
    for (const [element, beat] of t.beats) {
      const clock = beat.goesOn(now(), 3);
      if (clock) beats.set(element, beat);
      done = Math.max(done, clock ? beat.first : beat.last);
    }
    if (done < t.done) {
      t.done = done;
      write(t);
    }
  };
  /** Leaves out what already changed by itself before the tap. */
  const ofTap = (t, list) => {
    const at = now();
    return list.filter((m) => {
      const element = elementOf(m);
      const before = beats.get(element);
      if (before?.goesOn(at, 2)) {
        before.add(at);
        return false;
      }
      if (counts(m)) beatOf(t.beats, element).add(at);
      return true;
    });
  };

  /** An animation sets styles for a long time: that is how the result comes in, not when. */
  const counts = (m) => m.type !== 'attributes' || m.attributeName !== 'style';
  const changed = (t, list) => {
    const more = list.some(counts);
    if (!more && t.first) return;
    if (more) wait(t);
    if (t.settled) return;
    if (t.drawing) {
      t.more ||= more;
      return;
    }
    t.drawing = true;
    t.more = more;
    // After the frame that shows it.
    frame(() => later(() => {
      t.drawing = false;
      if (t.settled) return;
      // The clock of an event can be a little ahead.
      const seen = Math.max(now(), t.at);
      t.first ??= seen;
      if (t.more || !t.done) t.done = seen;
      t.waited = t.waiting + (t.open ? seen - t.since : 0);
      write(t);
    }));
  };

  const begin = (event) => {
    stop();
    const element = event.composedPath()[0];
    // Never its text: that can be private.
    const marked = element.closest?.('[data-testid]');
    const control = element.closest?.('a,button,input,[role]') ?? element;
    const name = { tag: control.localName, mark: marked?.getAttribute('data-testid') ?? undefined, at: [], owners: [], ...who?.(control) };
    const t = { id: `${test()} ${++count}`, at: zero + event.timeStamp, name, sent: 0, open: 0, waiting: 0, waited: 0, since: 0, beats: new Map() };
    wait(t);
    tap = t;
  };
  new MutationObserver((all) => {
    try {
      const t = tap;
      if (!t) {
        const at = now();
        for (const m of all) if (counts(m)) beatOf(beats, elementOf(m)).add(at);
        return;
      }
      const list = ofTap(t, all);
      if (!list.length) return;
      // A drag ends without a click.
      if (t.clicked) changed(t, list);
      else (t.early ??= []).push(...list);
    } catch {}
  }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });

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
      return () => {
        if (!--t.open) t.waiting += now() - t.since;
        if (t === tap) wait(t);
      };
    },
  };
};
