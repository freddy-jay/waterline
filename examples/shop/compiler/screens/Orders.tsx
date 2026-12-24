import { ByHand, Draws, Loads } from '../parts';

export default function Orders() {
  return <main><Draws label="Orders" /><Loads url="/api/orders" /><ByHand n={1} /></main>;
}
