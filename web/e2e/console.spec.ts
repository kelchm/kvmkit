import { expect, test as base, type Page } from '@playwright/test'
import { spawn, execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { existsSync } from 'node:fs'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { stripVTControlCharacters } from 'node:util'

function binary() {
  if (process.env.KVMKITD_BIN) return resolve(process.env.KVMKITD_BIN)
  if (existsSync('../target/debug/kvmkitd')) return resolve('../target/debug/kvmkitd')
  const metadata = execFileSync('cargo', ['metadata', '--no-deps', '--format-version=1'], {
    encoding: 'utf8',
  })
  return resolve(JSON.parse(metadata).target_directory, 'debug/kvmkitd')
}

const test = base.extend<{ daemon: { url: string; password: string } }>({
  daemon: async ({}, use) => {
    const dir = await mkdtemp(join(tmpdir(), 'kvmkit-web-'))
    const password = randomUUID()
    const child = spawn(
      binary(),
      [
        '--mock',
        '--insecure-http',
        '--listen',
        '127.0.0.1:0',
        '--metrics-listen',
        'none',
        '--webrtc-udp-port',
        '0',
      ],
      {
        cwd: dir,
        env: { TMPDIR: dir, KVMKIT_MOCK_PASSWORD: password, NO_COLOR: '1' },
      },
    )
    const closed = once(child, 'close')
    let logs = ''
    try {
      const url = await new Promise<string>((resolve, reject) => {
        const timeout = setTimeout(() => reject(new Error('No listener address: ' + logs)), 15000)
        child.once('error', reject)
        child.once('close', () => {
          clearTimeout(timeout)
          reject(new Error('Daemon exited: ' + logs))
        })
        const read = (data: Buffer) => {
          logs += stripVTControlCharacters(data.toString())
          const address = logs.match(/kvmkitd listening.*?listen=(127\.0\.0\.1:\d+)/)
          if (address) {
            clearTimeout(timeout)
            resolve('http://' + address[1])
          }
        }
        child.stdout.on('data', read)
        child.stderr.on('data', read)
      })
      await use({ url, password })
    } finally {
      child.kill('SIGTERM')
      await closed
      await rm(dir, { recursive: true, force: true })
    }
  },
})

async function boxes(page: Page) {
  return page.locator('header,#switcher,footer').evaluateAll((nodes) =>
    nodes
      .map((node) => {
        const { x, y, width, height } = node.getBoundingClientRect()
        return [x, y, width, height]
      })
      .flat(),
  )
}

async function watchBrowser(page: Page, expectedRejection = false) {
  const errors: string[] = []
  const checkUrl = (url: string) => {
    if (new URL(url).hostname !== '127.0.0.1') errors.push('External request ' + url)
  }
  page.on('request', (r) => checkUrl(r.url()))
  page.on('websocket', (ws) => checkUrl(ws.url()))
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('console', (m) => {
    if (m.type() !== 'error') return
    // Chromium itself reports the intentional HTTP 401 as a resource load failure.
    if (
      expectedRejection &&
      m.location().url.endsWith('/api/auth/login') &&
      /^Failed to load resource: .*401/.test(m.text())
    )
      return
    errors.push(m.text() + ' ' + m.location().url)
  })
  await page.addInitScript(() =>
    document.addEventListener('securitypolicyviolation', (e) =>
      console.error('CSP violation', e.violatedDirective),
    ),
  )
  return errors
}

test('same-origin sign-in, upload and sign-out', { tag: '@auth' }, async ({ page, daemon }) => {
  const errors = await watchBrowser(page)
  let logins = 0
  page.on('request', (request) => {
    if (request.url().endsWith('/auth/login')) logins++
  })
  const session = page.waitForResponse((r) => r.url().endsWith('/auth/session'))
  await page.goto(daemon.url + '/console?view=console')
  const read = (await session).request()
  expect(await read.headerValue('referer')).toBeNull()
  expect(await read.headerValue('x-kvmkit-request')).toBeNull()
  const password = page.getByLabel('Password')
  await password.fill(daemon.password)
  const login = page.waitForResponse((r) => r.url().endsWith('/auth/login'))
  await page.getByRole('button', { name: 'Sign in' }).click()
  const response = await login
  expect(response.status()).toBe(200)
  expect(await response.request().headerValue('origin')).toBe(daemon.url)
  expect(await response.request().headerValue('referer')).toBe(daemon.url + '/')

  // Uploads use XMLHttpRequest and inherit the document policy.
  await page.getByRole('button', { name: 'Virtual media' }).click()
  await expect(page.locator('form#login, input[type=password]')).toHaveCount(0)
  const upload = page.waitForResponse((r) => r.url().includes('/api/media/upload?'))
  await page.getByLabel('Upload image').setInputFiles({
    name: 'test.iso',
    mimeType: 'application/octet-stream',
    buffer: Buffer.alloc(4096),
  })
  const uploaded = await upload
  expect(uploaded.status()).toBe(201)
  expect(await uploaded.request().headerValue('origin')).toBe(daemon.url)
  expect(await uploaded.request().headerValue('referer')).toBeNull()
  await page.getByRole('button', { name: 'Close drawer' }).click()

  await page.locator('#systemBtn').click()
  const logout = page.waitForResponse((r) => r.url().endsWith('/auth/logout'))
  await page.getByRole('button', { name: 'Sign out' }).click()
  const signedOut = await logout
  expect(signedOut.status()).toBe(204)
  expect(await signedOut.request().headerValue('origin')).toBe(daemon.url)
  expect(await signedOut.request().headerValue('referer')).toBe(daemon.url + '/')
  await expect(password).toBeFocused()
  await expect(password).toHaveValue('')
  expect(logins).toBe(1)
  expect(errors).toEqual([])
})

test('rejected password', async ({ page, daemon }) => {
  const errors = await watchBrowser(page, true)
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill('invalid')
  const login = page.waitForResponse((r) => r.url().endsWith('/auth/login'))
  await page.getByRole('button', { name: 'Sign in' }).click()
  expect((await login).status()).toBe(401)
  await expect(page.getByRole('alert')).toHaveText('Invalid credentials')
  expect(errors).toEqual([])
})

test('a failed decoder after playback stays on Direct until the viewer retries', async ({
  page,
  daemon,
}) => {
  let rejectStream = (): void => {
    throw new Error('No video connection')
  }
  let offers = 0
  page.on('request', (r) => {
    if (r.url().endsWith('/api/webrtc/offer')) offers++
  })
  await page.routeWebSocket('**/api/ws/video', (client) => {
    const server = client.connectToServer()
    let forwarding = true
    server.onMessage((frame) => {
      if (forwarding) client.send(frame)
    })
    rejectStream = () => {
      forwarding = false
      client.send(Buffer.alloc(4))
      client.send(Buffer.alloc(4))
    }
  })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  const picture = page.locator('canvas#video')
  await expect(picture).toHaveAttribute('data-rendered', 'true')
  rejectStream()
  await expect(page.getByText('Direct video stopped.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Transport' })).toHaveText('Direct')
  await page.getByRole('button', { name: 'Retry video' }).click()
  await expect(picture).toHaveAttribute('data-rendered', 'true')
  expect(offers).toBe(0)
})

test('automatic fallback does not override a manual Direct selection', { tag: '@video' }, async ({
  page,
  daemon,
}) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, 'VideoDecoder', { value: undefined })
  })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  const transport = page.getByRole('button', { name: 'Transport' })
  await expect(transport).toHaveText('WebRTC')
  await transport.click()
  await page.getByRole('button', { name: 'Direct · WebCodecs' }).click()
  await expect(page.getByText('Direct video unavailable.')).toBeVisible()
  await expect(transport).toHaveText('Direct')
  await expect(page.locator('video#video')).toHaveCount(0)
})

test('silent WebRTC can be retried over Direct', { tag: '@video' }, async ({ page, daemon }, info) => {
  const errors = await watchBrowser(page)
  await page.clock.install()
  await page.addInitScript(() => {
    // Model a peer that never delivers media and never emits a failed ICE state.
    Object.defineProperty(window, 'RTCPeerConnection', {
      value: class {
        iceConnectionState = 'checking'
        addTransceiver() {}
        createOffer() {
          return new Promise(() => {})
        }
        async getStats() {
          return new Map()
        }
        close() {}
      },
    })
  })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  const transport = page.getByRole('button', { name: 'Transport' })
  await transport.click()
  await page.getByRole('button', { name: 'WebRTC', exact: true }).click()
  await expect(page.locator('video#video')).toBeAttached()
  await expect(page.locator('#blank')).toContainText('Connecting video')
  await page.clock.fastForward(21000)
  await expect(page.locator('#blank')).toContainText('Video unavailable')
  await expect(page.getByText('WebRTC unavailable.')).toBeVisible()
  const direct = page.getByRole('button', { name: 'Try Direct' })
  await expect(direct).toBeInViewport({ ratio: 1 })
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (info.project.use.browserName === 'chromium') {
    await page.screenshot({ path: info.outputPath('transport-error.png') })
  }
  await direct.click()
  await expect(transport).toHaveText('Direct')
  await expect(page.locator('video#video')).toHaveCount(0)
  if (info.project.use.browserName === 'chromium') {
    await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
  }
  expect(errors).toEqual([])
})

test('embedded console', async ({ page, daemon }, info) => {
  const errors = await watchBrowser(page)
  const messages: string[] = []
  page.on('websocket', (socket) => {
    if (socket.url().endsWith('/api/ws/control'))
      socket.on('framesent', (frame) => messages.push(JSON.parse(frame.payload.toString()).type))
  })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const click = (name: string) => button(name).click()
  const close = () => click('Close drawer')
  await page.goto(daemon.url)
  const password = page.getByLabel('Password')
  await password.fill(daemon.password)
  const capabilities = page.waitForResponse((r) => r.url().endsWith('/api/capabilities'))
  await click('Sign in')
  const caps = await (await capabilities).json()
  await expect(page.locator('#systemBtn')).toContainText(caps.appliance_name)
  await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
  await expect
    .poll(() =>
      page.locator('canvas#video').evaluate((node: HTMLCanvasElement) => node.width * node.height),
    )
    .toBeGreaterThan(0)
  await page.screenshot({ path: info.outputPath('stage.png') })
  const phone = info.project.name === 'phone'
  await expect(page.locator('#thumb')).toBeVisible({ visible: phone })
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  for (const id of [
    'systemBtn',
    'mediaBtn',
    'picker',
    'more',
    'displayBtn',
    'capture',
    'keysBtn',
    'snap',
  ]) {
    await expect(page.locator('#' + id)).toBeInViewport({ ratio: 1 })
  }
  const original = await boxes(page)
  expect(original).toHaveLength(12)
  function stable(current: number[]) {
    expect(current).toHaveLength(original.length)
    current.forEach((n, i) => expect(Math.abs(n - original[i])).toBeLessThanOrEqual(1))
  }
  for (const port of [1, 3, 3]) {
    const repeat = (await page.locator('#portNum').textContent()) === String(port)
    await click('Choose port')
    // Sample the transient phase in the browser, even on a busy runner.
    const sample = await page.evaluateHandle(() => ({
      boxes: new Promise<number[]>((resolve) => {
        const result = document.querySelector('#result')!
        const observer = new MutationObserver(() => {
          if (!/Sending|Watching video/.test(result.textContent ?? '')) return
          observer.disconnect()
          resolve(
            Array.from(document.querySelectorAll('header,#switcher,footer'), (node) => {
              const { x, y, width, height } = node.getBoundingClientRect()
              return [x, y, width, height]
            }).flat(),
          )
        })
        observer.observe(result, { childList: true, characterData: true, subtree: true })
      }),
    }))
    await page
      .locator('#popup .port')
      .nth(port - 1)
      .click()
    stable(await sample.evaluate((s) => s.boxes))
    await sample.dispose()
    await expect(page.locator('#result')).toHaveText(
      port === 1 || repeat ? 'No transition observed' : /Video returned|Video changed/,
    )
    await expect(page.locator('#portNum')).toHaveText(String(port))
    stable(await boxes(page))
  }
  const stage = page.locator('#stage')
  await stage.click()
  await expect(button('Captured')).toBeVisible()
  await page.keyboard.press('a')
  await expect.poll(() => messages.filter((m) => m === 'key').length).toBe(2)
  await page.keyboard.press('Shift+Escape')
  await expect(button('Capture off')).toBeVisible()
  await stage.click()
  await expect(button('Captured')).toBeVisible()
  await page.evaluate(() => window.dispatchEvent(new Event('blur')))
  await expect(button('Capture off')).toBeVisible()
  await expect.poll(() => messages.filter((m) => m === 'release_all').length).toBe(2)
  await click('Capture off')
  await click('Captured')
  await expect(button('Capture off')).toBeVisible()
  await stage.click()
  await expect(button('Captured')).toBeVisible()
  // A second connection taking the lease must revoke capture even without blur.
  await page.evaluate(
    () =>
      new Promise<void>((resolve, reject) => {
        const peer = new WebSocket('/api/ws/control')
        peer.onerror = () => reject(new Error('Second control socket failed'))
        peer.onmessage = (e) => {
          const msg = JSON.parse(e.data)
          if (msg.type === 'hello') peer.send(JSON.stringify({ type: 'acquire_capture' }))
          if (msg.type === 'capture_state' && msg.owned) {
            peer.close()
            resolve()
          }
        }
      }),
  )
  await expect(button('Capture off')).toBeVisible()
  await click('Keys')
  await page.screenshot({ path: info.outputPath('keys.png') })
  await click('Paste')
  await page.getByLabel('ASCII text').fill('a'.repeat(512))
  await click('Send')
  for (const job of ['Paste', 'BIOS hold']) {
    if (job === 'BIOS hold') {
      await click('BIOS hold')
      await click('Start hold')
    }
    await expect(page.locator('#jobPill')).toContainText(job)
    await expect(button('Choose port')).toBeDisabled()
    await click('Cancel')
    await expect(page.locator('#jobPill')).toBeHidden()
    await expect(button('Choose port')).toBeEnabled()
  }
  await close()
  await click('Virtual media')
  const drawer = page.locator('#drawer')
  await expect(drawer.getByText('Read-only')).toBeVisible()
  await expect(drawer.locator('input:not([type=file])')).toHaveCount(0)
  await page
    .getByLabel('Upload image')
    .setInputFiles({
      name: 'test.iso',
      mimeType: 'application/octet-stream',
      buffer: Buffer.alloc(4096),
    })
  await expect(drawer.getByText(/re-enumerate USB/)).toBeVisible()
  await click('Attach')
  await expect(button('Detach')).toBeVisible()
  await expect(button('Delete')).toBeDisabled()
  await click('Detach')
  await expect(button('Attach')).toBeEnabled()
  page.once('dialog', (dialog) => dialog.accept())
  await click('Delete')
  await expect(drawer.locator('select')).toBeDisabled()
  await close()
  await click('Display')
  const idr = page.waitForResponse((r) => r.url().endsWith('/video/idr'))
  await click('Force IDR')
  expect((await idr).status()).toBe(204)
  const edid = page.waitForResponse((r) => r.url().endsWith('/display/edid'))
  await page.getByLabel('EDID mode').selectOption('720p60')
  expect((await (await edid).json()).edid_mode).toBe('720p60')
  await click('Simulate signal loss')
  await expect(page.locator('#blank')).toHaveText('No HDMI signal')
  await click('Restore signal')
  await expect(page.locator('#blank')).toBeHidden()
  await click('Layout')
  await click('bar')
  await page.screenshot({ path: info.outputPath('layout.png') })
  await expect(page.locator('#ports')).toBeVisible()
  await drawer.getByRole('button', { name: 'hidden', exact: true }).first().click()
  await expect(page.locator('#switcher')).toBeHidden()
  await click('dropdown')
  await expect(page.locator('#switcher')).toBeVisible()
  await click('Light theme')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await click('Dark theme')
  await close()
  const download = page.waitForEvent('download')
  await click('Snapshot')
  const bytes = await readFile(await (await download).path())
  expect(bytes.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a')
  await click('Transport')
  await click('WebRTC')
  await expect
    .poll(() => page.locator('video#video').evaluate((video: HTMLVideoElement) => video.videoWidth))
    .toBeGreaterThan(0)
  await click('Transport')
  await click('Direct · WebCodecs')
  await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
  await click('Scale')
  await click('200%')
  await expect(page.locator('#zoom')).toHaveText('200%')
  await click('Scale')
  await click('Fit')
  await click('Focus')
  await expect(page.locator('header')).toBeHidden()
  await page.keyboard.press('Shift+F11')
  await click('View')
  await click('Customize layout')
  await drawer.getByRole('button', { name: 'hidden', exact: true }).last().click()
  await expect(page.locator('footer')).toBeHidden()
  await close()
  await click('View')
  await expect(page.locator('#popup #keysBtn')).toBeVisible()
  await click('Sign out')
  await expect(password).toBeVisible()
  expect((await (await page.request.get(daemon.url + '/api/auth/session')).json()).authenticated).toBe(
    false,
  )
  expect(errors).toEqual([])
})
