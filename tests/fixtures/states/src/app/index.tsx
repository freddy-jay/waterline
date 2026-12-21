import { useWide } from '@/hooks/useWide';
import { TableField } from '@/components/TableField';
import Compact from '@/components/CompactField';
import { Header } from '@/components/Header';

export default function Home() {
  const wide = useWide();
  if (wide) {
    return (
      <>
        <Header />
        <TableField />
      </>
    );
  }
  return (
    <>
      <Header />
      <Compact />
    </>
  );
}
