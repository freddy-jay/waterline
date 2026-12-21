import { connectStrava, stravaStatus } from '../lib/strava';

export default function Settings() {
  const status = stravaStatus();
  return <button onClick={() => connectStrava()}>{String(status)}</button>;
}
