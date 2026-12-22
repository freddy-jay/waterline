import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Compact() { return <div>compact</div>; }
function Shared() { return <span>shared</span>; }

function usePanel() {
  const panel = <Compact />;
  return { panel, shared: <Shared /> };
}

export default function StoredHook() {
  const wide = useWide();
  const { panel, shared } = usePanel();
  if (wide) return <><Table />{shared}</>;
  return <>{panel}{shared}</>;
}
