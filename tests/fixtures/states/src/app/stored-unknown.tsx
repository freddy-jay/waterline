import { useWide } from '@/hooks/useWide';

function Table() { return <div>table</div>; }
function Reassigned() { return <div>a</div>; }
function Passed() { return <div>b</div>; }
function InCallback() { return <div>c</div>; }
function show(x: unknown) { return x; }
function useSheet() { return { open: () => <InCallback /> }; }

// Where these three are drawn cannot be told: no split is reported.
export default function StoredUnknown() {
  const wide = useWide();
  let a = <Reassigned />;
  const b = show(<Passed />);
  const sheet = useSheet();
  if (wide) return <><Table />{b}{sheet.open()}</>;
  a = <div>{a}</div>;
  return <>{a}{b}{sheet.open()}</>;
}
