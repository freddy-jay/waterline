import { CartLine } from '@/components/CartLine';
import { useCart } from '@/lib/useCart';

export default function Checkout() {
  const { cart, user } = useCart();
  if (!cart) return <p>Empty</p>;
  if (user.role === 'staff') return <p>Staff cannot buy</p>;
  return <CartLine stock={cart.stock} />;
}
