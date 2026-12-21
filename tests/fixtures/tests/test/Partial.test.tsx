import { Button } from '@/components/ui';
vi.mock('@/components/ui', async (original) => ({ ...(await original()), Card: () => null }));
it('draws', () => { Button({ label: 'a' }); });
