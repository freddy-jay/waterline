import { useWide } from '@/hooks/useWide';

function Shared() { return <span>value</span>; }
function Extra() { return <span>hint</span>; }
function Table() { return <div>table</div>; }
function Wide() { return <><Table /><Shared /></>; }
// Draws both Shared and Extra: one state shows them.
function Compact() { return <><Shared /><Extra /></>; }

export default function SharedScreen() {
  const wide = useWide();
  if (wide) return <Wide />;
  return <Compact />;
}
