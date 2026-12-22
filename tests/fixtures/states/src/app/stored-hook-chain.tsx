import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Compact() { return <div>compact</div>; }

function useInner() { return <Compact />; }
function usePanel() {
  const inner = useInner();
  return { panel: <div>{inner}</div> };
}

export default function StoredHookChain() {
  const wide = useWide();
  const { panel } = usePanel();
  if (wide) return <Table />;
  return panel;
}
