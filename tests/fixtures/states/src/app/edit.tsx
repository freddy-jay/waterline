import { useWide } from '@/hooks/useWide';
import { Badge, Chip } from '@/components/Badge';

export default function Edit() {
  const wide = useWide();
  return (
    <>
      {wide && <Badge />}
      {!wide && <Chip />}
    </>
  );
}
