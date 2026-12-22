import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Compact() { return <div>compact</div>; }
function Shared() { return <span>shared</span>; }

// Making an element does not draw it: `panel` shows only when narrow, `shared` in both states.
export default function Stored() {
  const wide = useWide();
  const panel = <Compact />;
  const shared = <Shared />;
  if (wide) return <><Table />{shared}</>;
  return <>{panel}{shared}</>;
}
