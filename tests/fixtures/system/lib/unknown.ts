import { supabase } from './supabase';

export function callByName(name: string) {
  return supabase.rpc(name);
}
export function missing() {
  return supabase.rpc('no_such_function');
}
