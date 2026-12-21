import { CartLine } from '../components/CartLine';
import { cart } from '../lib/cart';

export function CheckoutScreen() {
  return <ul style={{ margin: 0, padding: 0, listStyle: 'none' }}>{cart.map((line) => <CartLine key={line.id} line={line} />)}</ul>;
}
