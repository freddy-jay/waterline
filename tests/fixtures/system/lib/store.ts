import { supabase } from './supabase';

export const state = { count: 0 };
export function useStore() {
  return state;
}
export function forget() {
  return supabase.rpc('courier_unlink', { p_user: 'x' });
}
