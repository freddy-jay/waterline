import { Panel } from '@/components/Panel';
import { useDraft } from '@/lib/useDraft';
import { GuideFocus } from '@/lib/GuideFocus';
import {
  andNow, condNow, coalesceNow, hookDrawn, hookSaved, inlineNow, mixedNow, notHookNow, orNow, propNow, renderNow,
} from '@/lib/cases';

declare const cond: boolean;

function makeThing() {
  const save = () => notHookNow();
  return { save };
}

export default function Home() {
  const d = useDraft();
  const startRoutine = () => { propNow(); };
  const logSet = () => { inlineNow(); };
  const mixed = () => mixedNow();
  mixed();
  const thing = makeThing();
  renderNow();
  void GuideFocus;
  return (
    <Panel
      startRoutine={startRoutine}
      saveLater={mixed}
      onStartOther={cond ? condNow : undefined}
      onAnd={cond && andNow}
      onOr={cond || orNow}
      onNullish={cond ?? coalesceNow}
      onDone={(close: () => void) => { logSet(); close(); }}
      onPress={() => { d.save(); thing.save(); hookDrawn(); }}
    />
  );
}
