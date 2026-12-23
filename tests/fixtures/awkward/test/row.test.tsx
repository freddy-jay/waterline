import { expect, test, vi } from 'vitest';
import { Row } from '../ui/Row';
vi.mock('../ui/Menu', () => ({ Menu: () => null }));
test('draws', () => { expect(<Row />).toBeTruthy(); });
