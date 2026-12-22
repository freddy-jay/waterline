import { useWide } from '@/hooks/useWide';
import { usePanel } from '@/hooks/usePanel';
import { Badge } from '@/components/Badge';

export default function StoredImport() {
  const wide = useWide();
  const { panel } = usePanel();
  if (wide) return <Badge />;
  return panel;
}
