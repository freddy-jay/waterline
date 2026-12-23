import { create } from 'zustand';
import { fit } from '../lib/format';
export const useCart = create((set) => ({ items: [], clear: () => set({ items: [] }) }));
function apply(n: number) { return n - fit('small'); }
export function undo(n: number) { return apply(n); }
