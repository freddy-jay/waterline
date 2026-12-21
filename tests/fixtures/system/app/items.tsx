import { saveForDay } from '../lib/items';

export default function Items() {
  return <button onClick={() => saveForDay('a', 1, '2026-01-01')}>save</button>;
}
