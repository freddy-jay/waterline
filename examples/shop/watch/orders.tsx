// A page that wastes work on purpose, for `waterline watch`: see `watch.spec.ts`.
import { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';

const ids = Array.from({ length: 30 }, (_, i) => i + 1);

const load = async (id: number): Promise<{ name: string }> => (await fetch(`/api/orders/${id}`)).json();

/** As a library does that does not use `fetch`. */
const loadShop = () => new Promise((done) => {
  const request = new XMLHttpRequest();
  request.open('GET', '/api/shop');
  request.onload = done;
  request.send();
});

function OrderRow({ id, name }: { id: number; name: string }) {
  return <li>{id}: {name}</li>;
}

function Orders() {
  const [names, setNames] = useState<string[]>([]);
  const [count, setCount] = useState(0);
  const [filter, setFilter] = useState({ text: '' });
  useEffect(() => {
    void Promise.all([loadShop(), loadShop()]);
    void (async () => {
      const all: string[] = [];
      for (const id of ids) all.push((await load(id)).name);
      setNames(all);
    })();
  }, []);
  return (
    <main>
      <button onClick={() => setCount(count + 1)}>Count {count}</button>
      <button onClick={() => setFilter({ text: '' })}>Clear {filter.text}</button>
      <ul>{names.map((name, i) => <OrderRow key={i} id={ids[i]!} name={name} />)}</ul>
    </main>
  );
}

createRoot(document.getElementById('root')!).render(<Orders />);
