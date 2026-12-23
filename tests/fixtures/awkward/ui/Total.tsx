import { Text } from 'react-native';
import { price } from '../lib/format';
import { useCart } from '../store/cart';
export function Total() {
  const items = useCart((s) => s.items);
  return <Text>{price(items.length)}</Text>;
}
