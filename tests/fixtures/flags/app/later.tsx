import { useBadge } from '../components/badges';

export default function Later() {
  const later = process.env.EXPO_PUBLIC_LATER === '1';
  const { badge } = useBadge();
  return later ? badge : null;
}
