// The requests sent by `fetch`, in a process or a page. A line holds the address without its values: these can be private,
// so only a hash tells whether two requests are the same.
'use strict';

// What makes the same address another request: who asks, and for what shape or part.
const HEADERS = ['authorization', 'cookie', 'apikey', 'accept', 'accept-language', 'accept-profile', 'content-profile', 'prefer', 'range'];

/** The lists a request holds, such as the ids of `?id=in.(1,2,3)` or `{ "ids": [1, 2, 3] }`: how long, and a hash. */
const listsOf = (url, body, hash) => {
  const lists = [];
  const add = (name, items) => {
    if (items.length > 1) lists.push({ name, n: items.length, hash: hash(JSON.stringify(items)) });
  };
  for (const name of new Set(url.searchParams.keys())) {
    const values = url.searchParams.getAll(name);
    add(name, values.length > 1 ? values : values[0].replace(/^[\w.]*\((.*)\)$/s, '$1').split(','));
  }
  if (typeof body === 'string' && body.length < 1e6 && /^\s*[[{]/.test(body) && body.includes('[')) {
    try {
      const data = JSON.parse(body);
      for (const [name, value] of Array.isArray(data) ? [['', data]] : Object.entries(data)) if (Array.isArray(value)) add(name, value);
    } catch {}
  }
  return lists;
};

module.exports = ({ say, now, hash, test, sent }) => {
  const answered = new WeakMap();
  const stack = () => {
    const limit = Error.stackTraceLimit;
    Error.stackTraceLimit = 50;
    const { stack } = new Error();
    Error.stackTraceLimit = limit;
    return typeof stack === 'string' ? stack.split('\n').slice(3).map((l) => l.trim()) : [];
  };
  const begin = (method, address, header, body) => {
    // A page names addresses from its own.
    const url = new URL(address, globalThis.location?.href);
    if (!/^https?:$/.test(url.protocol)) return;
    const known = body == null || typeof body === 'string' || body instanceof URLSearchParams;
    const event = {
      kind: 'request',
      method: method.toUpperCase(),
      origin: url.origin,
      path: url.pathname,
      query: [...new Set(url.searchParams.keys())],
      // The tables that PostgREST joins: `select=*,lines(*)`.
      embeds: [...(url.searchParams.get('select') ?? '').matchAll(/(?:^|[,(:.])\s*(\w+)(?:!\w+)*\(/g)].map((m) => m[1]),
      // Without a key it is never taken for the same as another.
      key: known ? hash(JSON.stringify([method, url.href, String(body ?? ''), HEADERS.map((h) => header(h) ?? '')])) : undefined,
      lists: listsOf(url, body, hash),
      graphql: typeof body === 'string' && /^\s*\{/.test(body) && /"query"\s*:\s*"\s*(query\b|\{)/.test(body) ? true : undefined,
      test: test(),
      stack: stack(),
      start: now(),
    };
    answered.set(event, sent?.());
    return event;
  };
  const end = (event, status) => {
    if (!event) return;
    answered.get(event)?.();
    say({ ...event, end: now(), status });
  };

  const real = globalThis.fetch;
  if (typeof real === 'function') {
    globalThis.fetch = new Proxy(real, {
      apply(fetch, self, args) {
        let event;
        try {
          const [input, init] = args;
          const request = input instanceof Request ? input : undefined;
          const headers = new Headers(init?.headers ?? request?.headers);
          const body = init?.body ?? (request?.body ? new Uint8Array() : undefined);
          event = begin(init?.method ?? request?.method ?? 'GET', String(request?.url ?? input), (h) => headers.get(h), body);
        } catch {}
        const answer = Reflect.apply(fetch, self, args);
        if (!event || typeof answer?.then !== 'function') return answer;
        // The caller gets the promise that follows, so an error nobody handles is still reported as one.
        return answer.then(
          (response) => (end(event, response?.status), response),
          (error) => {
            end(event);
            throw error;
          },
        );
      },
    });
  }

  return { begin, end };
};
