import { useRef, useState } from 'react';

/** Reads a ref while it draws. */
export function Draws({ label }: { label: string }) {
  const times = useRef(0);
  times.current++;
  return <p>{label}: {times.current}</p>;
}

export const Loads = ({ url }: { url: string }) => {
  const [text, setText] = useState('');
  const load = async () => {
    try {
      setText(await (await fetch(url)).text());
    } finally {
      setText((t) => t.trim());
    }
  };
  return <button onClick={load}>{text}</button>;
};

export function ByHand({ n }: { n: number }) {
  'use no memo';
  return <b>{n}</b>;
}

export function Fine({ name }: { name: string }) {
  return <i>{name}</i>;
}
