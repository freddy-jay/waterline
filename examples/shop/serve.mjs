import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';

const read = (file) => readFileSync(new URL(file, import.meta.url));

createServer((req, res) => {
  const { pathname, searchParams } = new URL(req.url, 'http://shop');
  if (pathname.startsWith('/api/')) {
    res.setHeader('content-type', 'application/json');
    setTimeout(() => res.end('{"name":"Tile"}'), searchParams.has('slow') ? 200 : 0);
    return;
  }
  const script = /^\/\w+\.js(\.map)?$/.test(pathname);
  res.setHeader('content-type', script ? 'text/javascript' : 'text/html');
  res.end(script ? read(`dist${pathname}`) : read(pathname === '/orders' ? 'watch/index.html' : 'index.html'));
}).listen(4173, '127.0.0.1');
