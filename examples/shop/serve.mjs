import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';

createServer((req, res) => {
  const js = req.url === '/app.js';
  res.setHeader('content-type', js ? 'text/javascript' : 'text/html');
  res.end(readFileSync(new URL(js ? 'dist/app.js' : 'index.html', import.meta.url)));
}).listen(4173, '127.0.0.1');
