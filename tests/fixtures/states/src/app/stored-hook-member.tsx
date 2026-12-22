import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Compact() { return <div>compact</div>; }

const usePanel = () => ({ open: true, panel: <Compact /> });

export default function StoredHookMember() {
  const wide = useWide();
  const sheet = usePanel();
  if (wide) return <div hidden={sheet.open}><Table /></div>;
  return <div>{sheet.panel}</div>;
}
