import { Button } from '@/components/ui';
vi.mock('@/components/ui', () => ({ Card: () => null }));
it('draws', () => { Button({ label: 'a' }); });
