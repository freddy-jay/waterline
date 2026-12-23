import { connectCourier, courierStatus } from '../lib/courier';

export default function Settings() {
  const status = courierStatus();
  return <button onClick={() => connectCourier()}>{String(status)}</button>;
}
