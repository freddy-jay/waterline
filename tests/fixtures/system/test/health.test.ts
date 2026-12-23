import { vi } from 'vitest';
import { courierStatus } from '../lib/courier';

// The factory loads the whole core barrel, and uses only its date helper.
vi.mock('../lib/courier', async () => {
  const core = await import('../core');
  return { courierStatus: () => core.formatDay(new Date()) };
});

it('reports the day', () => {
  courierStatus();
});
