import { createClient } from 'npm:@supabase/supabase-js@2';

export const admin = () => createClient('', '');

export function connection(userId: string) {
  return admin().from('strava_connections').select('athlete_id').eq('user_id', userId);
}
