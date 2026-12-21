import { useSession } from './session';
import { readName } from './profile';

export function Role() {
  const role = useSession((s) => s.role);
  return <p onClick={() => readName()}>{role}</p>;
}
