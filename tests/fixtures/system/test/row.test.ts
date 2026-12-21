import { vi } from 'vitest';
import { Row } from '../lib/row';

// The field is replaced: this test never runs it.
vi.mock('../lib/field', () => ({ Field: () => null }));

it('renders a row', () => {
  Row();
});
