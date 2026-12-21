import { useState } from 'react';

export function QuantityField({ name, label, initial }: { name: string; label: string; initial: number }) {
  const [text, setText] = useState(String(initial));
  return <input name={name} aria-label={label} inputMode="numeric" value={text} onChange={(e) => setText(e.target.value)} style={{ flex: '0 0 auto', width: 88, height: 40 }} />;
}
