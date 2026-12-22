import { test, expect } from 'vitest'
test('labels', async () => {
  const ui = await import('../index')
  expect(ui.captions[0]).toBe('Yes')
})
