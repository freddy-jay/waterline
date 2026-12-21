import { CARD_MIN } from '@/lib/breakpoints';

export function Card({ width }: { width: number }) {
  return <div>{width < CARD_MIN ? 'small' : 'large'}</div>;
}
