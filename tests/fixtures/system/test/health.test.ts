import { vi } from 'vitest';
import { stravaStatus } from '../lib/strava';

// The factory loads the whole core barrel, and uses only its date helper.
vi.mock('../lib/strava', async () => {
  const core = await import('../core');
  return { stravaStatus: () => core.formatDay(new Date()) };
});

it('reports the day', () => {
  stravaStatus();
});
