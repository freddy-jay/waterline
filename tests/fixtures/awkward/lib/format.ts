import type { Size } from '../ui/size';
export function price(n: number) { return '$' + n.toFixed(2); }
export function fit(s: Size) { return s === 'small' ? 1 : 2; }
