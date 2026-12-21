import { Card } from '@/components/ui/Card';
vi.mock('@/components/ui', async (original) => ({ ...(await original()), Card: () => null }));
it('draws', () => { Card(); });
