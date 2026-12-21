import { useStore } from '../lib/store';

export default function Report() {
  const s = useStore();
  return <p>{String(s.count)}</p>;
}
