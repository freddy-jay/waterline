import { LaterChild } from '@/components/LaterChild';
import { PropsChild } from '@/components';
import { RenderChild, PassChild } from '@/components/RenderChild';
import { Ghost } from '@/components/Ghost';
import { childLater, childLaterProps, childRender, childPassedOn, childMissing } from '@/lib/cases';

export default function Child() {
  const a = () => { childLater(); };
  const b = () => { childLaterProps(); };
  const c = () => { childRender(); };
  const d = () => { childPassedOn(); };
  const e = () => { childMissing(); };
  return (
    <>
      <LaterChild go={a} />
      <PropsChild go={b} />
      <RenderChild go={c} />
      <PassChild go={d} />
      <Ghost go={e} />
    </>
  );
}
