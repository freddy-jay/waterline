import { supabase } from './supabase';

export function courierStatus() {
  return supabase.rpc('courier_status');
}

export function connectCourier() {
  return supabase.functions.invoke('courier', { body: { action: 'connect' } });
}
