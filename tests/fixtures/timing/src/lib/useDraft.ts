import { hookDrawn, hookSaved } from '@/lib/cases';

export function useDraft() {
  hookDrawn();
  const save = () => { hookSaved(); };
  return { save };
}
