import { supabase } from './supabase';

export function readName() {
  return supabase.from('profiles').select('id, display_name');
}
