import { format } from './format';
import { unused } from './format';
// Top-level code: runs when the root layout loads. It does not draw anything.
console.log(format(2));
export function notCalledAtLoad() {
  return unused();
}
