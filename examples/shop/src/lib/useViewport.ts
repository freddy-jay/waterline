import { useSyncExternalStore } from 'react';

export const breakpoints = { tablet: 640, desktop: 1100 } as const;

const subscribe = (changed: () => void) => {
  window.addEventListener('resize', changed);
  return () => window.removeEventListener('resize', changed);
};

export function useViewport() {
  const width = useSyncExternalStore(subscribe, () => window.innerWidth);
  return { tablet: width >= breakpoints.tablet, desktop: width >= breakpoints.desktop };
}
