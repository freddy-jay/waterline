import { Badge } from '../components/Badge';

export default function Home() {
  const showBadge = process.env.EXPO_PUBLIC_BADGE === '1';
  return showBadge ? <Badge /> : null;
}
