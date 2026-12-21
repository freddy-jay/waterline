import { useSyncExternalStore } from 'react';
import { breakpoints } from './breakpoints';

const subscribe = (f: () => void) => { window.addEventListener('resize', f); return () => window.removeEventListener('resize', f); };

export function useViewport() {
  const w = useSyncExternalStore(subscribe, () => window.innerWidth, () => 0);
  return { tablet: w >= breakpoints.tablet, desktop: w > breakpoints.desktop };
}
