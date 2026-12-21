import { supabase } from './supabase';

// The names pick the three-argument overload.
export function saveForDay(id: string, v: number, day: string) {
  return supabase.rpc('save_item', { p_id: id, p_value: v, 'p_day': day });
}

// Two overloads take these names: ambiguous.
export function quickSave(p_id: string, p_value: number) {
  return supabase.rpc('save_item', { p_id, p_value });
}

// The names are known only at runtime.
export function saveAny(payload: Record<string, unknown>) {
  return supabase.rpc('save_item', payload);
}
