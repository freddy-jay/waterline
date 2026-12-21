import { useWide } from '@/hooks/useWide';
import { WidePane, NarrowPane } from '@/components/Panes';

// WidePane is also drawn outside the branch: one state shows both.
export default function Both() {
  const wide = useWide();
  return <>{wide ? <WidePane /> : <NarrowPane />}<WidePane /></>;
}
