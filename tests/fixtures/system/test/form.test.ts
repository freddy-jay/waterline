import { vi } from 'vitest';
import { Form } from '../lib/form';

// The row is replaced, the field is not: the form still runs the field.
vi.mock('../lib/row', () => ({ Row: () => null }));

it('renders a form', () => {
  Form();
});
