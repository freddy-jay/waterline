import { render } from '@testing-library/react';
import { it } from 'vitest';
import Later from '../app/later';

it('draws the page', () => {
  render(<Later />);
});
