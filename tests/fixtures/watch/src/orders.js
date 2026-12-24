import http from 'node:http';

const get = async (url) => (await fetch(url)).json();

export const loadOrder = (base, id) => get(`${base}/orders/${id}`);

/** Asks for each order by itself. */
export async function loadAll(base, ids) {
  const out = [];
  for (const id of ids) out.push(await loadOrder(base, id));
  return out;
}

/** Two parts of a page that do not know of each other. */
export const openPage = (base) => Promise.all([loadUser(base), loadUser(base)]);

export const loadUser = (base) => get(`${base}/user?token=secret`);

/** Reads again because it saved. */
export async function rename(base) {
  await get(`${base}/name`);
  await fetch(`${base}/name`, { method: 'POST', body: '{"name":"b"}' });
  await get(`${base}/name`);
}

export async function total(base) {
  for (let i = 0; i < 2; i++) await fetch(`${base}/rpc/get_total`, { method: 'POST', body: '{"month":1}' });
}

export const plain = (base) => new Promise((done) => http.get(`${base}/plain`, (r) => r.resume().on('end', done)));
