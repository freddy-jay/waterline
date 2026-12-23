import { readName } from './profile';
import { supabase } from './supabase';

const create = <T,>(init: () => T) => <R,>(pick: (state: T) => R) => pick(init());

// One declaration holds a field and an unrelated action, as a Zustand store does.
export const useSession = create(() => ({
  role: 'member',
  load: () => readName(),
  deleteAccount: () => supabase.rpc('courier_unlink', { p_user: 'x' }),
}));
