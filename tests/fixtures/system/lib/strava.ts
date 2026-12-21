import { supabase } from './supabase';

export function stravaStatus() {
  return supabase.rpc('strava_status');
}

export function connectStrava() {
  return supabase.functions.invoke('strava', { body: { action: 'connect' } });
}
