import { supabase } from './supabase';

export const state = { count: 0 };
export function useStore() {
  return state;
}
export function forget() {
  return supabase.rpc('strava_forget', { p_user: 'x' });
}
