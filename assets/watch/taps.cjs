// How long a page takes from a tap to its visible result: the last change on the page that follows, once nothing more is
// asked for. A line is written each time that moves, since a test can close the page at once: the last one counts.
'use strict';

/** Nothing changed for this long and no request is open: that was the result. */
const QUIET = 500;
/** What still goes on after this is not the result of the tap: a video, a list that follows a server. */
const LONG = 10_000;

module.exports = ({ say, now, test, who }) => {
  // A test can put a clock of its own in the page.
  const later = setTimeout.bind(globalThis), cancel = clearTimeout.bind(globalThis), frame = requestAnimationFrame.bind(globalThis);
  const zero = performance.timeOrigin;
  let tap, count = 0;

  const stop = () => {
    cancel(tap?.timer);
    tap?.observer.disconnect();
    tap = undefined;
  };
  /** Waits for quiet, again after each change and answer. */
  const wait = (t) => {
    cancel(t.timer);
    if (now() - t.at > LONG) stop();
    else t.timer = later(() => (t.open ? wait(t) : stop()), QUIET);
  };
  const write = ({ id, at, name, first, done, sent, open, waited }) => say({ kind: 'tap', id, test: test(), ...name, first: first - at, done: done - at, sent, open, waited });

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
    const name = { tag: element.closest?.('a,button,input,[role]')?.localName ?? element.localName, mark: marked?.getAttribute('data-testid') ?? undefined, owners: who?.(element) ?? [] };
    const t = { id: `${test()} ${++count}`, at: zero + event.timeStamp, name, sent: 0, open: 0, waiting: 0, waited: 0, since: 0 };
    t.observer = new MutationObserver((list) => {
      try {
        // A drag ends without a click.
        if (t.clicked) changed(t, list);
        else (t.early ??= []).push(...list);
      } catch {}
    });
    t.observer.observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
    wait(t);
    tap = t;
  };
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
