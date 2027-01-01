import { expect, test, type WebSocketRoute } from '@playwright/test'

const name = 'maintenance-console-west-secondary.example.test'
const legacy = {
  build_id: '27.05.20261224.cdaea04',
  kernel_release: '6.12.123',
  active_slot: 'A',
  committed: true,
  dm_verity: 'verified',
  soc_temp_mc: 46200,
  mem_used_mib: 214,
  mem_total_mib: 987,
  tls_expiry_rfc3339: '2027-10-14T12:34:56.123456789+00:00',
}
const status = {
  appliance_name: name,
  board_id: 'gl-rm1pe',
  video: { signal: false },
  switch: { evidence: 'idle', pending_port: null },
  hid: { held_modifiers: [] },
  media: {},
  os: legacy,
  audit_log: [],
}

test('System separates release, image and host builds without shifting', async ({ page }, info) => {
  let ws: WebSocketRoute | undefined
  await page.routeWebSocket('**/api/ws/*', (socket) => {
    if (socket.url().endsWith('/control')) ws = socket
  })
  await page.route('**/*', (route) => {
    const path = new URL(route.request().url()).pathname
    if (path === '/') return route.fulfill({ path: 'dist/index.html' })
    if (path.startsWith('/assets/')) return route.fulfill({ path: 'dist' + path })
    if (path === '/api/auth/session') return route.fulfill({ json: { authenticated: true } })
    if (path === '/api/capabilities')
      return route.fulfill({
        json: { appliance_name: name, transports: ['direct'], switch_ports: [] },
      })
    if (path === '/api/status') return route.fulfill({ json: status })
    return route.fulfill({ status: 404 })
  })
  await page.goto('https://console.example.test/')
  await page.locator('#systemBtn').click()
  await page.getByRole('button', { name: 'System', exact: true }).click()
  const drawer = page.locator('#drawer')
  const value = (label: string) => drawer.getByText(label, { exact: true }).locator('+ dd')
  await expect(value('OS build')).toHaveText(legacy.build_id)
  await expect(value('kvmkit')).toHaveText('—')
  await expect(value('Image ID')).toHaveText('—')
  const boxes = () =>
    drawer.locator('h3, dt, dd, button').evaluateAll((nodes) =>
      nodes.map((node) => node.getBoundingClientRect().toJSON()),
    )
  const initial = await boxes()
  const os = {
    ...legacy,
    kvmkit_version: '0.1.0',
    image_id: 'd31c9a7f'.repeat(8),
    nixos_build_id: legacy.build_id,
    kernel_release: '6.12.123-rv1126b-maintenance+g1a2b3c4d5e6f',
  }
  await expect.poll(() => ws).toBeDefined()
  ws!.send(JSON.stringify({ type: 'status', status: { ...status, os } }))
  await expect(value('kvmkit')).toHaveText(os.kvmkit_version)
  await expect(value('Image ID')).toHaveText(os.image_id)
  await expect(value('Image ID')).toHaveAttribute('title', os.image_id)
  await expect(value('NixOS build')).toHaveText(os.nixos_build_id)
  await expect(value('Kernel')).toHaveText(os.kernel_release)
  expect(await boxes()).toEqual(initial)
  expect(
    await drawer.locator('.scroller').evaluate((el) => el.scrollWidth <= el.clientWidth),
  ).toBe(true)
  await drawer.screenshot({ path: info.outputPath('system.png') })

  const mock = {
    ...legacy,
    build_id: os.kvmkit_version,
    kvmkit_version: os.kvmkit_version,
    nixos_build_id: null,
    image_id: null,
  }
  ws!.send(JSON.stringify({ type: 'status', status: { ...status, os: mock } }))
  await expect(value('Image ID')).toHaveText('—')
  await expect(value('NixOS build')).toHaveText('—')
  expect(await boxes()).toEqual(initial)
})
