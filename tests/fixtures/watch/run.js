import http from 'node:http';
import { loadAll, openPage, plain, rename, total } from './src/orders.js';
import { twice } from './tests/twice.js';

const server = http.createServer((_, answer) => answer.end('{}'));
server.listen(0, '127.0.0.1', async () => {
  const base = `http://127.0.0.1:${server.address().port}`;
  await loadAll(base, [1, 2, 3, 4, 5, 6]);
  await openPage(base);
  await rename(base);
  await total(base);
  await plain(base);
  await plain(base);
  await twice(base);
  console.log('the command prints this');
  server.close();
  process.exitCode = 3;
});
