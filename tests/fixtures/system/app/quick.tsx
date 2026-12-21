import { quickSave, saveAny } from '../lib/items';

export default function Quick() {
  return <button onClick={() => { quickSave('a', 1); saveAny({}); }}>save</button>;
}
