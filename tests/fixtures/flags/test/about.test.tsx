import { render } from '@testing-library/react';
import { it } from 'vitest';
import About from '../app/about';

it('draws the page', () => {
  render(<About />);
});
