import { Badge } from '../components/Badge';
import { Header } from '../components/Header';

export default function About({ big }: { big?: boolean }) {
  return (
    <>
      {big && <Badge />}
      <Header />
    </>
  );
}
