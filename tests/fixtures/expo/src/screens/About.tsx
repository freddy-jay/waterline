import { Sheet } from '@/components/Sheet';
import { Twin } from '@/components/Twin';
import { Button } from '@/components/ui';
import { useEffect } from 'react';
import { ActionOptions } from '@/lib/actions';
import { label, track } from '@/lib/track';
import { GuideContext } from '@/lib/GuideContext';
import { DuoFold } from '@/lib/duo';
import { space } from '@/theme/tokens';
import { dragDraw, dragOutcome } from '@/lib/gesture';
import { bothNow, declNow, pingNow, saveNow } from '@/lib/later';

declare const Gesture: { Pan(): { onEnd(f: () => void): unknown; enabled(f: () => void): unknown } };

const options: ActionOptions = { quiet: true };

export default function About() {
  useEffect(() => {
    track('seen');
  }, []);
  const pan = Gesture.Pan().onEnd(() => { dragOutcome(); });
  Gesture.Pan().enabled(() => { dragDraw(); });
  void pan;
  const ping = () => pingNow();
  const both = () => bothNow();
  function decl() {
    declNow();
  }
  useEffect(() => {
    ping();
    both();
    decl();
  }, []);
  const onShare = () => void import('@/lib/actions').then((m) => m.share());
  const onReport = () => void import('@/lib/actions').then(({ report }) => report());
  const onArchive = async () => {
    const { archive } = await import('@/lib/actions');
    archive();
  };
  return <><Twin /><Sheet /><Button onPressIn={saveNow} data={both()} onPress={onShare} onLongPress={onReport} onPressOut={onArchive} options={options} onLayout={() => track(label() + DuoFold() + space + String(GuideContext))} title={label()} /></>;
}
