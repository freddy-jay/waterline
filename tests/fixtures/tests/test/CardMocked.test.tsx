import { Card } from '@/components/ui/Card';
vi.mock('@/components/ui/Button', () => ({ Button: () => null }));
it('draws', () => { Card(); });
