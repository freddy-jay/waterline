import { expect, test } from 'vitest';
import { undo } from '../store/cart';
test('undoes', () => { expect(undo(2)).toBe(1); });
