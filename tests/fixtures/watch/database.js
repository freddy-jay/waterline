// Reads and saves through database functions: only the migrations tell which is which.
import http from 'node:http';

const server = http.createServer((_, answer) => answer.end('{}'));
server.listen(0, '127.0.0.1', async () => {
  const call = async (name) => (await fetch(`http://127.0.0.1:${server.address().port}/rest/v1/rpc/${name}`, { method: 'POST', body: '{}' })).text();
  await call('order_total');
  // It saves to another table: no reason to read the total again.
  await call('visit');
  await call('order_total');
  // It changes the orders.
  await call('pay');
  await call('order_total');
  // Not in the migrations: it could change anything.
  await call('unknown');
  await call('order_total');
  server.close();
});
