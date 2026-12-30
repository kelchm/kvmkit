import { it, expect, vi, afterEach } from 'vitest'
import * as api from './api'

afterEach(() => {
  vi.unstubAllGlobals()
})
it('marks every fetch mutation and keeps credentials on origin', async () => {
  const fetch = vi.fn(async (_path: string, _opts: RequestInit) => Response.json({}))
  vi.stubGlobal('fetch', fetch)
  await Promise.all([
    api.login('test'),
    api.logout(),
    api.switchPort(2),
    api.releaseAllKeys(),
    api.sendKeyCombo(['Esc']),
    api.startPaste('abc'),
    api.startBiosHold('F12', 5),
    api.cancelHidJob(),
    api.forceIdr(),
    api.configureVideo({ max_fps: 30 }),
    api.setEdid('auto'),
    api.simulateSignal(false),
    api.reconnectUsb(),
    api.attachMedia('test.iso'),
    api.detachMedia(),
    api.deleteMedia('sample image.iso'),
    api.postWebRtcOffer('offer'),
  ])
  expect(fetch).toHaveBeenCalledTimes(17)
  for (const [path, opts] of fetch.mock.calls) {
    expect(path).toMatch(/^\/api\//)
    expect(opts.credentials).toBe('same-origin')
    expect(opts.mode).toBe('same-origin')
    expect(opts.redirect).toBe('error')
    expect(opts.referrerPolicy).toBe('strict-origin')
    expect(opts.method).toMatch(/^(POST|DELETE|PATCH)$/)
    expect(new Headers(opts.headers).get('X-KVMKit-Request')).toBe('1')
  }
  expect(fetch.mock.calls[15][0]).toBe('/api/media/sample%20image.iso')
})
it.each([
  ['totp_required', 401],
  ['invalid_credentials', 401],
  ['conflict', 409],
  ['rate_limited', 429],
] as const)('returns %s', async (code, status) => {
  vi.stubGlobal('fetch', () => Response.json({ code, message: 'Rejected' }, { status }))
  await expect(api.login('test')).rejects.toMatchObject({ code, status, message: 'Rejected' })
})
it('uploads the raw file with an encoded name, progress and cancellation', async () => {
  const open = vi.fn(),
    setRequestHeader = vi.fn(),
    send = vi.fn()
  let xhr: Upload
  class Upload {
    constructor() {
      xhr = this
    }
    open = open
    setRequestHeader = setRequestHeader
    send = send
    upload = {} as { onprogress: (event: ProgressEvent) => void }
    onabort = () => {}
    abort() {
      this.onabort()
    }
  }
  vi.stubGlobal('XMLHttpRequest', Upload)
  const controller = new AbortController()
  const file = new File(['text'], 'a & b.iso')
  const progress = vi.fn()
  const promise = api.uploadMedia(file, progress, controller.signal)
  expect(open).toHaveBeenCalledWith('POST', '/api/media/upload?name=a%20%26%20b.iso')
  expect(setRequestHeader).toHaveBeenCalledWith('X-KVMKit-Request', '1')
  expect(send).toHaveBeenCalledWith(file)
  xhr!.upload.onprogress!({
    loaded: 1,
    total: 4,
    lengthComputable: true,
  } as ProgressEvent<XMLHttpRequestEventTarget>)
  expect(progress).toHaveBeenCalledWith(0.25)
  controller.abort()
  await expect(promise).rejects.toMatchObject({ name: 'AbortError' })
})
