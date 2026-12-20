import { create } from 'zustand';
import { format } from '@/lib/format';
export const useCount = create(() => format(0));
