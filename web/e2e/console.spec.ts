import { expect, test as base, type Locator, type Page } from '@playwright/test'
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

async function openApplianceMedia(page: Page) {
  await page.locator('#systemBtn').click()
  await page
    .locator('#drawer')
    .getByRole('button', { name: /^Virtual media/ })
    .click()
}
const transport = (page: Page) =>
  page.getByRole('group', { name: 'Transport' }).getByRole('button', { pressed: true })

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
  await openApplianceMedia(page)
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
  await page.getByRole('button', { name: 'Close panel' }).click()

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
  await page.locator('#more').click()
  await expect(transport(page)).toHaveText('Direct')
  await page.locator('#more').click()
  await page.getByRole('button', { name: 'Retry video' }).click()
  await expect(picture).toHaveAttribute('data-rendered', 'true')
  expect(offers).toBe(0)
})

test(
  'automatic fallback does not override a manual Direct selection',
  { tag: '@video' },
  async ({ page, daemon }) => {
    await page.addInitScript(() => {
      Object.defineProperty(window, 'VideoDecoder', { value: undefined })
    })
    await page.goto(daemon.url)
    await page.getByLabel('Password').fill(daemon.password)
    await page.getByRole('button', { name: 'Sign in' }).click()
    await page.locator('#more').click()
    await expect(transport(page)).toHaveText('WebRTC')

    await page.getByRole('button', { name: 'Direct' }).click()
    await expect(page.getByText('Direct video unavailable.')).toBeVisible()
    await expect(transport(page)).toHaveText('Direct')
    await expect(page.locator('video#video')).toHaveCount(0)
  },
)

test(
  'silent WebRTC can be retried over Direct',
  { tag: '@video' },
  async ({ page, daemon }, info) => {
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
    await page.locator('#more').click()

    await page.getByRole('button', { name: 'WebRTC', exact: true }).click()
    await page.locator('#more').click()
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
    await page.locator('#more').click()
    await expect(transport(page)).toHaveText('Direct')
    await expect(page.locator('video#video')).toHaveCount(0)
    if (info.project.use.browserName === 'chromium') {
      await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
    }
    expect(errors).toEqual([])
  },
)

test('embedded console', async ({ page, daemon }, info) => {
  const errors = await watchBrowser(page)
  const messages: string[] = []
  page.on('websocket', (socket) => {
    if (socket.url().endsWith('/api/ws/control'))
      socket.on('framesent', (frame) => messages.push(JSON.parse(frame.payload.toString()).type))
  })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const click = (name: string) => button(name).click()
  const close = () => click('Close panel')
  await page.goto(daemon.url)
  const password = page.getByLabel('Password')
  await password.fill(daemon.password)
  const capabilities = page.waitForResponse((r) => r.url().endsWith('/api/capabilities'))
  await click('Sign in')
  const caps = await (await capabilities).json()
  await expect(page.locator('#systemBtn')).toHaveAttribute('title', caps.appliance_name)
  await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
  await expect
    .poll(() =>
      page.locator('canvas#video').evaluate((node: HTMLCanvasElement) => node.width * node.height),
    )
    .toBeGreaterThan(0)
  await page.screenshot({ path: info.outputPath('stage.png') })
  const phone = info.project.name === 'phone'
  const compact = info.project.name === 'compact'
  await expect(page.locator('.closeup')).toBeVisible({ visible: phone })
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  for (const id of [
    'systemBtn',
    'picker',
    'more',
    'capture',
    'keysBtn',
    ...(phone ? [] : ['snap']),
    ...(compact || phone ? [] : ['mediaBtn']),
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
    const repeat = (await page.locator('#portNum').allTextContents())[0] === String(port)
    await page.locator('#picker').click()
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
      .locator('#drawer .port')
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
  if (!phone) {
    await page.locator('#keysBtn').press('Enter')
    await expect(page.locator('#drawer')).toBeFocused()
    await page.keyboard.press('Escape')
    await expect(page.locator('#keysBtn')).toBeFocused()
    await click('View')
    await page.locator('.shield').click({ position: { x: 10, y: 100 } })
    await expect(page.locator('#drawer')).toHaveCount(0)
    expect(messages).not.toContain('acquire_capture')
  }
  await (phone ? page.locator('#capture') : stage).click()
  await expect(button('Release')).toBeVisible()
  if (!phone) {
    await stage.dblclick()
    await expect(page.locator('#zoom')).toHaveText('Fit')
    await expect(button('Release')).toBeVisible()
  }
  await page.keyboard.press('a')
  await expect.poll(() => messages.filter((m) => m === 'key').length).toBe(2)
  await page.keyboard.press('Shift+Escape')
  await expect(button('Take control')).toBeVisible()
  await (phone ? page.locator('#capture') : stage).click()
  await expect(button('Release')).toBeVisible()
  await page.evaluate(() => window.dispatchEvent(new Event('blur')))
  await expect(button('Take control')).toBeVisible()
  await expect.poll(() => messages.filter((m) => m === 'release_all').length).toBe(2)
  await click('Take control')
  await click('Release')
  await expect(button('Take control')).toBeVisible()
  await (phone ? page.locator('#capture') : stage).click()
  await expect(button('Release')).toBeVisible()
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
  await expect(button('Take control')).toBeVisible()
  await expect(page.getByText('Control ended elsewhere')).toBeVisible()
  await click('Take control')
  await expect(button('Release')).toBeVisible()
  await expect(page.getByText('Control ended elsewhere')).toBeHidden()
  await click('Release')
  await expect(button('Take control')).toBeVisible()
  await click('Send keys')
  await page.screenshot({ path: info.outputPath('keys.png') })
  if (compact) await click('More')
  await click('Text')
  await page.getByLabel('ASCII text').fill('a'.repeat(512))
  await click('Send text')
  for (const job of ['Paste', 'BIOS hold']) {
    if (job === 'BIOS hold') {
      await click('Hold')
      await click('Start hold')
    }
    await expect(page.locator('#jobPill')).toContainText(job)
    await expect(page.locator('#picker')).toBeDisabled()
    await click('Cancel')
    await expect(page.locator('#jobPill')).toBeHidden()
    await expect(page.locator('#picker')).toBeEnabled()
  }
  await page.locator('#keysBtn').click()
  if (compact || phone) await openApplianceMedia(page)
  else await click('Virtual media')
  const drawer = page.locator('#drawer')
  await expect(drawer.getByText('Read-only')).toBeVisible()
  await expect(drawer.locator('input:not([type=file])')).toHaveCount(0)
  await page.getByLabel('Upload image').setInputFiles({
    name: 'test.iso',
    mimeType: 'application/octet-stream',
    buffer: Buffer.alloc(4096),
  })
  await expect(drawer.getByText(/briefly disconnects/)).toBeVisible()
  await click('Attach')
  await expect(button('Detach')).toBeVisible()
  await expect(button('Delete')).toBeDisabled()
  await click('Detach')
  await expect(button('Attach')).toBeEnabled()
  page.once('dialog', (dialog) => dialog.accept())
  await click('Delete')
  await expect(drawer.locator('select')).toBeDisabled()
  await close()
  await page.locator('#systemBtn').click()
  await page.getByRole('button', { name: /^Video source/ }).click()
  const idr = page.waitForResponse((r) => r.url().endsWith('/video/idr'))
  await click('Request keyframe')
  expect((await idr).status()).toBe(204)
  const edid = page.waitForResponse((r) => r.url().endsWith('/display/edid'))
  await page.getByLabel('EDID mode').selectOption('720p60')
  expect((await (await edid).json()).edid_mode).toBe('720p60')
  await click('Simulate signal loss')
  await expect(page.locator('#blank')).toContainText('Waiting for HDMI')
  await expect(button('Retry')).toHaveCount(0)
  await expect(button('Take control')).toBeDisabled()
  await click('Restore signal')
  await expect(page.locator('#blank')).toBeHidden()
  await close()
  await click('View')
  if (!phone) {
    await click('Customize layout')
    await click('bar')
    await page.screenshot({ path: info.outputPath('layout.png') })
    await expect(page.locator('#ports')).toBeVisible({ visible: !compact })
    await drawer.getByRole('button', { name: 'hidden', exact: true }).first().click()
    await expect(page.locator('#switcher')).toBeHidden()
    await click('dropdown')
    await expect(page.locator('#switcher')).toBeVisible()
    await click('Done')
  }
  await click('Light theme')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await click('Dark theme')
  const download = page.waitForEvent('download')
  await click('Save snapshot')
  const bytes = await readFile(await (await download).path())
  expect(bytes.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a')
  await click('View')
  await click('WebRTC')
  await expect
    .poll(() => page.locator('video#video').evaluate((video: HTMLVideoElement) => video.videoWidth))
    .toBeGreaterThan(0)
  await click('Direct')
  await expect(page.locator('canvas#video')).toHaveAttribute('data-rendered', 'true')
  await click('200%')
  await expect(button('200%')).toHaveAttribute('aria-pressed', 'true')
  await click('Fit')
  if (!phone) {
    await click('Focus')
    await expect(button('Exit focus')).toBeVisible()
    await page.keyboard.press('Shift+F11')
    await click('View')
    await click('Customize layout')
    await drawer.getByRole('button', { name: 'hidden', exact: true }).last().click()
    await page.getByLabel('Keys', { exact: true }).uncheck()
    await close()
    await expect(page.locator('footer')).toBeHidden()
    await click('View')
    await expect(drawer.getByRole('button', { name: 'Send keys' })).toBeVisible()
  }
  await close()
  await page.locator('#systemBtn').click()
  await click('Sign out')
  await expect(password).toBeVisible()
  expect(
    (await (await page.request.get(daemon.url + '/api/auth/session')).json()).authenticated,
  ).toBe(false)
  expect(errors).toEqual([])
})

test('picture inspection, touchpad and keyboard stay separate on rotation', async ({
  page,
  daemon,
}, info) => {
  test.skip(info.project.name !== 'phone', 'Touch profile')
  const errors = await watchBrowser(page)
  const sent: { type: string; buttons?: number; keys?: string[] }[] = []
  let streams = 0
  page.on('websocket', (ws) => {
    if (ws.url().endsWith('/api/ws/video')) streams++
    if (ws.url().endsWith('/api/ws/control'))
      ws.on('framesent', (f) => sent.push(JSON.parse(f.payload.toString())))
  })
  await page.addInitScript(() =>
    localStorage.setItem('kvmkit.layout.v1', JSON.stringify({ switch: 'bar', status: 'hidden' })),
  )
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).tap()
  const btn = (name: string) => page.getByRole('button', { name, exact: true })
  const stage = page.locator('#stage')
  const pad = page.locator('.touchpad')
  const detail = page.getByLabel('Magnified view')
  // The mock has an opaque blue field. A mounted but never painted canvas is transparent.
  async function painted() {
    await expect
      .poll(() =>
        detail.evaluate((c: HTMLCanvasElement) => {
          const [, , blue, alpha] = c
            .getContext('2d')!
            .getImageData(c.width / 2, c.height / 2, 1, 1).data
          return blue > 0 && alpha === 255
        }),
      )
      .toBe(true)
  }
  await painted()
  // A crop that meets the edge must still remember the selected point.
  await stage.tap({ position: { x: 370, y: 200 } })
  const spot = page.locator('.spot')
  await expect.poll(async () => (await spot.boundingBox())!.x).toBeGreaterThan(180)
  await btn('Magnify more').tap()
  await btn('Magnify more').tap()
  await expect.poll(async () => (await spot.boundingBox())!.width).toBeLessThan(130)
  const selection = (await spot.boundingBox())!
  const picture = (await stage.boundingBox())!
  expect(selection.x + selection.width).toBeGreaterThan(picture.x + 370)
  expect(selection.y + selection.height).toBeGreaterThan(picture.y + 200)
  await stage.tap({ position: { x: 65, y: 80 } })
  await btn('Magnify less').tap()
  await expect(page.locator('output')).toHaveText('2.5×')
  await detail.tap()
  await expect.poll(async () => (await spot.boundingBox())!.width).toBeGreaterThan(130)
  const crop = await spot.boundingBox()
  await expect(stage).toHaveAttribute('aria-pressed', 'false')
  expect(sent.filter((m) => m.type !== 'ping')).toEqual([])
  const initial = await stage.boundingBox()
  await btn('Send keys').tap()
  expect(await stage.boundingBox()).toEqual(initial)
  await btn('Shift').tap()
  await btn('Hide keys').tap()
  await expect(page.locator('output')).toHaveText('2.5×')
  await expect.poll(() => page.locator('.spot').boundingBox()).toEqual(crop)
  await btn('Send keys').tap()
  await btn('Enter').tap()
  await expect
    .poll(() => sent.filter((m) => m.type === 'key_combo'))
    .toEqual([{ type: 'key_combo', keys: ['Enter'] }])
  for (const [width, height] of [
    [844, 390],
    [568, 320],
    [390, 320],
    [320, 568],
    [390, 844],
  ]) {
    await page.setViewportSize({ width, height })
    await expect(page.locator('#ports')).toHaveCount(0)
    await expect.poll(() => stage.evaluate((n) => n.clientHeight)).toBeGreaterThanOrEqual(175)
    for (const name of ['Esc', 'Enter', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight']) {
      await expect(btn(name)).toBeInViewport({ ratio: 0.99 })
    }
  }
  expect(streams).toBe(1)
  await btn('Take control').tap()
  await expect(pad).toBeVisible()
  await page.locator('.pad-top').tap()
  await page.locator('footer').tap()
  await stage.tap()
  await expect(btn('Release')).toBeVisible()
  expect(sent.filter((m) => m.type.startsWith('mouse'))).toEqual([])
  await pad.tap()
  await btn('Right click').tap()
  await expect
    .poll(() => sent.filter((m) => m.type === 'mouse_rel').map((m) => m.buttons))
    .toEqual([1, 0, 2, 0])
  await page.setViewportSize({ width: 844, height: 390 })
  await expect(btn('Take control')).toBeVisible()
  await expect.poll(() => sent.filter((m) => m.type === 'release_all').length).toBe(1)
  await btn('View').tap()
  await btn('WebRTC').tap()
  await btn('Close panel').tap()
  await painted()
  const video = page.locator('video#video')
  await btn('Take control').tap()
  await expect(pad).toBeVisible()
  await video.evaluate((node: HTMLVideoElement) => node.pause())
  await expect(pad).toBeHidden()
  await expect(page.locator('footer .live')).toHaveText('Waiting')
  await btn('Resume video').tap()
  await expect(pad).toBeVisible()
  await btn('Release').tap()
  await painted()
  await expect(btn('Take control')).toBeEnabled()
  expect(errors).toEqual([])
})

async function swipeRight(surface: Locator) {
  const page = surface.page()
  const bounds = (await surface.boundingBox())!
  const x = bounds.x + bounds.width / 2 - 30
  const y = bounds.y + bounds.height / 2
  const session = await page.context().newCDPSession(page)
  const swipe = (type: 'touchStart' | 'touchMove' | 'touchEnd', dx: number) =>
    session.send('Input.dispatchTouchEvent', {
      type,
      touchPoints: type === 'touchEnd' ? [] : [{ x: x + dx, y }],
    })
  await swipe('touchStart', 0)
  await swipe('touchMove', 60)
  await swipe('touchEnd', 60)
  await session.detach()
}

test('the first tap after dragging detail or the touchpad opens View or releases control', async ({
  page,
  daemon,
}, info) => {
  test.skip(info.project.name !== 'phone', 'Touch profile')
  const errors = await watchBrowser(page)
  const btn = (name: string) => page.getByRole('button', { name, exact: true })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await btn('Sign in').tap()
  const detail = page.getByLabel('Magnified view')
  await expect(detail).toBeVisible()
  await swipeRight(detail)
  await btn('View').tap()
  await expect(btn('View')).toHaveAttribute('aria-expanded', 'true')
  await btn('Close panel').tap()
  for (const surface of [page.locator('.touchpad'), btn('Left click'), btn('Right click')]) {
    await btn('Take control').tap()
    await expect(surface).toBeVisible()
    await swipeRight(surface)
    await btn('Release').tap()
    await expect(btn('Take control')).toBeEnabled()
  }
  expect(errors).toEqual([])
})

test('landscape keeps the full frame controls reachable and pans with the keypad open', async ({
  page,
  daemon,
}, info) => {
  test.skip(info.project.name !== 'phone', 'Touch profile')
  const errors = await watchBrowser(page)
  const sent: string[] = []
  page.on('websocket', (ws) => {
    if (ws.url().endsWith('/api/ws/control'))
      ws.on('framesent', (f) => sent.push(JSON.parse(f.payload.toString()).type))
  })
  await page.setViewportSize({ width: 844, height: 390 })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  const btn = (name: string) => page.getByRole('button', { name, exact: true })
  await btn('Sign in').tap()
  await expect(btn('Take control')).toBeEnabled()
  const stage = page.locator('#stage')
  await btn('View').tap()
  await btn('Full frame').tap()
  await btn('Close panel').tap()
  for (const [width, height] of [
    [568, 320],
    [844, 390],
  ]) {
    await page.setViewportSize({ width, height })
    for (const name of ['Send keys', 'Take control', 'View'])
      await expect(btn(name)).toBeInViewport({ ratio: 0.99 })
  }
  await btn('View').tap()
  await btn('Detail').tap()
  await btn('200%').tap()
  await btn('Close panel').tap()
  await expect(btn('View')).toBeInViewport({ ratio: 0.99 })
  await btn('View').tap()
  await expect(btn('200%')).toHaveAttribute('aria-pressed', 'true')
  await btn('Send keys').tap()
  await expect(btn('Enter')).toBeInViewport({ ratio: 0.99 })
  const screen = page.locator('#video')
  const before = await screen.boundingBox()
  await swipeRight(stage)
  await expect.poll(async () => (await screen.boundingBox())!.x).toBeGreaterThan(before!.x)
  await expect(btn('Hide keys')).toBeVisible()
  await btn('View').tap()
  await expect(btn('View')).toHaveAttribute('aria-expanded', 'true')
  await btn('Fit').tap()
  await btn('Close panel').tap()
  await expect(page.getByLabel('Magnified view')).toBeVisible()
  expect(sent.filter((type) => type !== 'ping')).toEqual([])
  expect(errors).toEqual([])
})

test('video loss pauses pointing but preserves boot keys until explicit release', async ({
  page,
  daemon,
}) => {
  const errors = await watchBrowser(page)
  let silent = false
  let disconnect: () => void = () => {
    throw new Error('No video socket')
  }
  const keys: string[] = []
  const mouse: number[] = []
  page.on('websocket', (ws) => {
    if (ws.url().endsWith('/api/ws/control'))
      ws.on('framesent', (frame) => {
        const m = JSON.parse(frame.payload.toString())
        if (m.type === 'key' && m.down) keys.push(m.code)
        if (m.type === 'mouse_abs') mouse.push(m.buttons)
      })
  })
  await page.routeWebSocket('**/api/ws/video', (socket) => {
    const source = socket.connectToServer()
    disconnect = () => {
      socket.close()
    }
    source.onMessage((data) => {
      if (!silent) socket.send(data)
    })
  })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  const stage = page.locator('#stage')
  const capture = page.locator('#capture')
  const live = page.locator('footer .live')
  await expect(live).toHaveText('Live')
  await capture.click()
  await expect(capture).toHaveText('Release')
  const signal = async (present: boolean) => {
    const response = await page.request.post(daemon.url + '/api/display/simulate-signal', {
      headers: { Origin: daemon.url, 'X-KVMKit-Request': '1' },
      data: { present },
    })
    expect(response.ok()).toBe(true)
  }
  await signal(false)
  await expect(live).toHaveText('No signal')
  if (await page.locator('.dock').count()) {
    await page.getByText('Keyboard active · Pointer paused').tap()
    await expect(stage).toBeFocused()
  }
  await page.keyboard.press('F2')
  await signal(true)
  await expect(live).toHaveText('Live')
  silent = true
  disconnect()
  await expect(page.locator('#blank')).toBeVisible()
  await page.keyboard.press('Delete')
  await expect.poll(() => keys).toEqual(['F2', 'Delete'])
  await expect(capture).toHaveText('Release')
  silent = false
  await expect(live).toHaveText('Live')
  silent = true
  await expect(live).toHaveText('Waiting')
  await expect(page.locator('#blank')).toBeVisible()
  await stage.click()
  await page.keyboard.press('F2')
  await expect.poll(() => keys).toEqual(['F2', 'Delete', 'F2'])
  expect(mouse.filter(Boolean)).toEqual([])
  await page.keyboard.press('Shift+Escape')
  await expect(capture).toBeDisabled()
  silent = false
  await expect(capture).toBeEnabled()
  expect(errors).toEqual([])
})

test('mouse control follows the input device and switch warnings survive hidden bars', async ({
  page,
  daemon,
}) => {
  await page.addInitScript(() =>
    localStorage.setItem(
      'kvmkit.layout.v1',
      JSON.stringify({ switch: 'hidden', status: 'hidden' }),
    ),
  )
  let disconnect: () => void
  await page.routeWebSocket('**/api/ws/control', (socket) => {
    socket.connectToServer()
    disconnect = () => {
      void socket.close()
    }
  })
  const mouse: number[] = []
  page.on('websocket', (ws) => {
    if (ws.url().endsWith('/api/ws/control'))
      ws.on('framesent', (f) => {
        const m = JSON.parse(f.payload.toString())
        if (m.type === 'mouse_abs') mouse.push(m.buttons)
      })
  })
  await page.goto(daemon.url)
  await page.getByLabel('Password').fill(daemon.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  const capture = page.locator('#capture')
  const picture = page.locator('#video')
  await expect(capture).toBeEnabled()
  const original = await picture.boundingBox()
  await capture.click()
  await expect(capture).toHaveText('Release')
  expect(await picture.boundingBox()).toEqual(original)
  await capture.click()
  if (!(await page.locator('#picker').count())) {
    await page.locator('#more').click()
    await page.getByRole('button', { name: 'Choose port' }).click()
    await page.locator('#drawer .port').first().click()
    await expect(page.locator('.alerts')).toContainText('Requested port 1 · No transition observed')
    await page.getByRole('button', { name: 'Dismiss switch warning' }).click()
    await expect(page.locator('.alerts')).toBeEmpty()
    // An identical request could have been made while disconnected.
    disconnect!()
    await expect(page.locator('.alerts')).toContainText('Requested port 1 · No transition observed')
  }
  await page.setViewportSize({ width: 680, height: 800 })
  await expect(page.getByLabel('Magnified view')).toBeVisible()
  await page.locator('#stage').click()
  await expect(capture).toHaveText('Release')
  await page.locator('#stage').click()
  await expect.poll(() => mouse.slice(-2)).toEqual([1, 0])
})
