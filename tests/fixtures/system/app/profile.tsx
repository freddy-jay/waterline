import { readName } from '../lib/profile';

export default function Profile() {
  return <p>{String(readName())}</p>;
}
