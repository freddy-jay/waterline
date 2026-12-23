import { Row, Total } from '../../ui';
import { undo } from '../../store/cart';
export default function Cart() { return <><Row onPress={() => undo(2)} /><Total /></>; }
