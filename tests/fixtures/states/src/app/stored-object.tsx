import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Compact() { return <div>compact</div>; }

export default function StoredObject() {
  const wide = useWide();
  const parts = { full: <Table />, small: <Compact /> };
  const { small: panel } = parts;
  if (wide) return parts.full;
  return panel;
}
