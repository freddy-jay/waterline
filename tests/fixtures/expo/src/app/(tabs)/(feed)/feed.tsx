import { useCount } from '@/store/counter';
import { Dual } from '@/components/Dual';
import { Mirror } from '@/components/Mirror';
import { Wrapper } from '@/components/Wrapper';
import { witness } from '@/lib/witness';
export default function Feed({ id }: { id: string }) {
  const n = useCount();
  const onTap = () => witness();
  return <a href={`/post/${id}`} onClick={onTap}>{n}<Dual /><Mirror /><Wrapper /></a>;
}
