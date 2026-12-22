import { it, expect } from 'vitest';
import Frame from '../ui/Frame.web.tsx';
it('desktop', () => expect(Frame()).not.toBeNull());
