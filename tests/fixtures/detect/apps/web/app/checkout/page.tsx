import { startCheckout } from "../../lib/books";

export default function Checkout() {
  return <button onClick={() => startCheckout("1")}>Pay</button>;
}
