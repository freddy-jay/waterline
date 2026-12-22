import { render } from '@testing-library/react';
import { it } from 'vitest';
import { Badge } from '../components/Badge';

it('draws', () => {
  render(<Badge />);
});
