import { defineConfig } from '@playwright/test'

const sizes = [
  { name: 'desktop', use: { viewport: { width: 1440, height: 900 } } },
  { name: 'compact', use: { viewport: { width: 728, height: 560 } } },
  { name: 'phone', use: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } },
]

export default defineConfig({
  testDir: 'e2e',
  timeout: 60000,
  expect: { timeout: 10000 },
  use: { browserName: 'chromium', screenshot: 'only-on-failure' },
  projects: [
    ...sizes,
    ...sizes.map(({ name, use }) => ({
      name: `webkit-${name}`,
      testMatch: 'system.spec.ts',
      use: { ...use, browserName: 'webkit' as const },
    })),
    { name: 'webkit-video', grep: /@video/, use: { ...sizes[2].use, browserName: 'webkit' } },
    { name: 'webkit', grep: /@auth/, use: { browserName: 'webkit' } },
  ],
})
