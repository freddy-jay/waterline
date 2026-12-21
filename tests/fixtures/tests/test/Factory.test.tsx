vi.mock('@/components/ui', async () => ({ ...(await import('@/components/ui/Button')), Card: () => null }));
it('runs', () => {});
