import { render, screen } from '@testing-library/react';
import { expect, it } from 'vitest';
import Home from '../app/index';

it('has no badge by default', () => {
  delete process.env.EXPO_PUBLIC_BADGE;
  render(<Home />);
  expect(screen.queryByText('Badge')).toBeNull();
});
