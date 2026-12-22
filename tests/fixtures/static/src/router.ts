import { home } from './pages/home';
import { setup } from './pages/docs/setup';

export const pages: Record<string, () => string> = {
  '/': home,
  '/docs/setup': setup,
  '/pricing': () => { void import('./pages/pricing'); return ''; },
};
