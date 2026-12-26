// A page that wastes work on purpose, for `waterline watch`: see `watch.spec.ts`.
import { useEffect, useState, type ReactNode } from 'react';
// @ts-expect-error The types leave it out: only compiled code asks for it.
import { c } from 'react/compiler-runtime';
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

/** As React Compiler writes it: the text stays the same, so React keeps the element. */
function Heading({ title }: { title: string }) {
  const $ = c(2);
  const [, setTick] = useState({ n: 0 });
  useEffect(() => setTick({ n: 0 }), []);
  if ($[0] !== title) {
    $[0] = title;
    $[1] = <h1>{title}</h1>;
  }
  return $[1] as ReactNode;
}

/** Answers at once, and has its result after two requests. */
function Save() {
  const [text, setText] = useState('Save');
  const save = async () => {
    setText('Saving');
    await fetch('/api/save?slow', { method: 'POST' });
    await fetch('/api/saved?slow');
    setText('Saved');
  };
  return <button data-testid="save" onClick={() => void save()}>{text}</button>;
}

/** The app's own button, which several places use. */
const Button = ({ label, onPress }: { label: string; onPress: () => void }) => <button onClick={onPress}>{label}</button>;

function Filters() {
  const [shown, setShown] = useState('all');
  return (
    <p>
      {shown}
      <Button label="Open" onPress={() => setShown('open')} />
      <Button label="Paid" onPress={() => setShown('paid')} />
    </p>
  );
}

const Actions = () => <p><Save /></p>;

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

createRoot(document.getElementById('root')!).render(<><Heading title="Orders" /><Orders /><Actions /><Filters /></>);
