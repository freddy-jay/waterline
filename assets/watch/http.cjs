// The requests a process sends by `http`: axios and others that do not use `fetch`.
'use strict';

module.exports = ({ begin, end }) => {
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
