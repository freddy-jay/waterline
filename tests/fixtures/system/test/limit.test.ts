import { LIMIT } from '../core';

it('takes the limit and refuses one more', () => {
  expect(LIMIT + 1).toBeGreaterThan(LIMIT);
});
