// The requests a process sends, by `fetch` and by `http` (axios and others). A line holds the address without its values:
// these can be private, so only a hash tells whether two requests are the same.
'use strict';

// What makes the same address another request: who asks, and for what shape or part.
const HEADERS = ['authorization', 'cookie', 'apikey', 'accept', 'accept-language', 'accept-profile', 'content-profile', 'prefer', 'range'];

module.exports = ({ say, now, hash, test }) => {
  const stack = () => {
    const limit = Error.stackTraceLimit;
    Error.stackTraceLimit = 50;
    const { stack } = new Error();
    Error.stackTraceLimit = limit;
    return typeof stack === 'string' ? stack.split('\n').slice(3).map((l) => l.trim()) : [];
  };
  const begin = (method, address, header, body) => {
    const url = new URL(address);
    if (!/^https?:$/.test(url.protocol)) return;
    const known = body == null || typeof body === 'string' || body instanceof URLSearchParams;
    return {
      kind: 'request',
      method: method.toUpperCase(),
      origin: url.origin,
      path: url.pathname,
      query: [...new Set(url.searchParams.keys())],
      // Without a key it is never taken for the same as another.
      key: known ? hash(JSON.stringify([method, address, String(body ?? ''), HEADERS.map((h) => header(h) ?? '')])) : undefined,
      graphql: typeof body === 'string' && /^\s*\{/.test(body) && /"query"\s*:\s*"\s*(query\b|\{)/.test(body) ? true : undefined,
      test: test(),
      stack: stack(),
      start: now(),
    };
  };
  const end = (event, status) => {
    if (event) say({ ...event, end: now(), status });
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

  const channel = require('node:diagnostics_channel');
  const open = new WeakMap();
  const started = ({ request }) => {
    try {
      if (open.has(request)) return;
      const read = request.method === 'GET' || request.method === 'HEAD';
      const address = `${request.protocol}//${request.getHeader('host') ?? request.host}${request.path}`;
      // What it sends is not known here: only a read can be told from another.
      open.set(request, begin(request.method, address, (h) => request.getHeader(h), read ? undefined : {}));
    } catch {}
  };
  // The first is told while the code that asks still runs, so its stack is known. Older versions of Node have the second.
  channel.subscribe('http.client.request.created', started);
  channel.subscribe('http.client.request.start', started);
  channel.subscribe('http.client.response.finish', ({ request, response }) => {
    end(open.get(request), response?.statusCode);
    open.delete(request);
  });
};
