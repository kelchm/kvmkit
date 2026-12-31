import { expect, test, type Page } from '@playwright/test'

test.use({ screenshot: 'off', trace: 'off', video: 'off' })

const site = 'https://console-west-maintenance.example.test/'
const session = { configured: true, authenticated: false, totp_required: false }

// Serve the production bundle with scripted challenges, independent of daemon credentials.
async function open(page: Page, info = session) {
  await page.route('**/*', (route) => {
    const path = new URL(route.request().url()).pathname
    if (path === '/') return route.fulfill({ path: 'dist/index.html' })
    if (path.startsWith('/assets/')) return route.fulfill({ path: 'dist' + path })
    if (path === '/api/auth/session') return route.fulfill({ json: info })
    return route.fulfill({ status: 503 })
  })
  await page.goto(site)
}

function positions(page: Page, includeCode = false) {
  const controls = includeCode ? 'input, button' : '#username, #password, button'
  return page.locator(controls).evaluateAll((nodes) =>
    nodes.map((node) => {
      const { x, y, width, height } = node.getBoundingClientRect()
      return { x, y, width, height }
    }),
  )
}

test('setup has no login form', async ({ page }) => {
  await open(page, { ...session, configured: false })
  await expect(page.getByText('Password required')).toBeVisible()
  await expect(page.locator('form, input')).toHaveCount(0)
})

test('autofill without input events and a late code challenge @auth', async ({ page }) => {
  await open(page)
  const form = page.locator('form#login')
  const username = page.getByLabel('Username')
  const password = page.getByLabel('Password')
  const code = page.getByLabel('6-digit code')
  const submit = page.getByRole('button', { name: 'Sign in' })
  await expect(form).toHaveAttribute('method', 'post')
  await expect(form).toHaveAttribute('action', '/api/auth/login')
  await expect(submit).toHaveAttribute('type', 'submit')
  await expect(username).toHaveValue('admin')
  await expect(username).not.toBeEditable()
  await expect(password).toHaveAttribute('type', 'password')
  await expect(password).toBeFocused()
  await expect(code).toHaveCount(0)
  const initial = await positions(page)
  const attempts: unknown[] = []
  await page.route('**/api/auth/login', (route) => {
    const request = route.request()
    attempts.push([request.method(), request.postDataJSON()])
    if (attempts.length === 1)
      return route.fulfill({
        status: 401,
        json: { code: 'totp_required', message: 'TOTP code is required' },
      })
    return route.fulfill({ json: { ...session, authenticated: true } })
  })

  await password.evaluate((input: HTMLInputElement) => {
    input.value = 'synthetic'
  })
  await password.press('Enter')
  await expect(code).toBeFocused()
  await expect(code).toBeInViewport({ ratio: 1 })
  expect(await positions(page)).toEqual(initial)
  const fields = await form.locator('input').evaluateAll((inputs: HTMLInputElement[]) =>
    inputs.map(({ id, name, autocomplete }) => [id, name, autocomplete]),
  )
  expect(fields).toEqual([
    ['username', 'username', 'username'],
    ['password', 'password', 'current-password'],
    ['totp_code', 'totp_code', 'one-time-code'],
  ])
  await code.evaluate((input: HTMLInputElement) => {
    input.value = '012345'
  })
  await submit.click()
  // Even if the console bootstrap fails, retry must never resubmit credentials.
  await expect(page.getByText('Console unavailable')).toBeVisible()
  await expect(page.locator('form, input')).toHaveCount(0)
  await page.getByRole('button', { name: 'Retry' }).click()
  await expect(password).toBeFocused()
  await expect(password).toHaveValue('')
  expect(attempts).toEqual([
    ['POST', { password: 'synthetic' }],
    ['POST', { password: 'synthetic', totp_code: '012345' }],
  ])
  await expect(page).toHaveURL(site)
})

test('required code and rejected credentials keep the controls in place @auth', async ({ page }) => {
  await open(page, { ...session, totp_required: true })
  const password = page.getByLabel('Password')
  const code = page.getByLabel('6-digit code')
  await expect(password).toBeFocused()
  const initial = await positions(page, true)
  await page.route('**/api/auth/login', (route) =>
    route.fulfill({
      status: 401,
      json: { code: 'invalid_credentials', message: 'Invalid credentials' },
    }),
  )
  await password.fill('invalid')
  await code.fill('12345')
  await code.press('Enter')
  expect(await code.evaluate((input: HTMLInputElement) => input.validity.patternMismatch)).toBe(true)
  await code.fill('123456')
  await code.press('Enter')
  await expect(page.getByRole('alert')).toHaveText('Invalid credentials')
  await expect(password).toBeFocused()
  await expect(password).toHaveValue('')
  await expect(code).toHaveValue('')
  expect(await positions(page, true)).toEqual(initial)
})

test('six digits fit on a narrow phone @auth', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 568 })
  await open(page, { ...session, totp_required: true })
  const code = page.getByLabel('6-digit code')
  await code.fill('000000')
  expect(await code.evaluate((input) => input.scrollWidth <= input.clientWidth)).toBe(true)
  await expect(page.getByRole('button', { name: 'Sign in' })).toBeInViewport({ ratio: 1 })
})
