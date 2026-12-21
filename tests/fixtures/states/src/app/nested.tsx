import { useWide } from '@/hooks/useWide';

function Left() { return <span>left</span>; }
function Right() { return <span>right</span>; }
function Wide() { return <Left />; }
// Draws Left or Right, never both.
function Narrow({ first }: { first: boolean }) { return first ? <Left /> : <Right />; }

export default function Nested() {
  const wide = useWide();
  if (wide) return <Wide />;
  return <Narrow first />;
}
