import { afterEach, expect, it, vi } from 'vitest'
import { directVideo } from './direct-video'

function start() {
  vi.useFakeTimers()
  vi.stubGlobal('window', globalThis)
  vi.stubGlobal('VideoDecoder', class {})
  vi.stubGlobal('location', new URL('https://console.example.test/'))
  const fetch = vi.fn(async () => Response.json({}))
  vi.stubGlobal('fetch', fetch)
  const socket = { close: vi.fn() }
  const worker = {
    postMessage: vi.fn(),
    terminate: vi.fn(),
    onmessage: null as ((event: { data: string }) => void) | null,
  }
  vi.stubGlobal(
    'WebSocket',
    vi.fn(function () {
      return socket
    }),
  )
  vi.stubGlobal(
    'Worker',
    vi.fn(function () {
      return worker
    }),
  )
  const canvas = { transferControlToOffscreen: () => ({}) } as HTMLCanvasElement
  const fallback = vi.fn()
  const connected = vi.fn()
  const stop = directVideo(canvas, vi.fn(), fallback, connected)
  const notify = worker.onmessage!
  return { send: (data: string) => notify({ data }), socket, worker, fetch, stop, fallback, connected }
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('bounds requests for keyframes during bursts and stops them on teardown', () => {
  const { send, fetch, stop } = start()
  send('idr')
  send('idr')
  expect(fetch).toHaveBeenCalledOnce()
  vi.advanceTimersByTime(1000)
  send('idr')
  expect(fetch).toHaveBeenCalledTimes(2)
  stop?.()
  vi.advanceTimersByTime(1000)
  send('idr')
  expect(fetch).toHaveBeenCalledTimes(2)
})

it.each([true, false])('reports whether Direct ever played (%s) before giving up', (played) => {
  const { send, fallback, socket, worker, connected } = start()
  if (played) send('drawn')
  send('fallback')
  send('fallback')
  expect(fallback).toHaveBeenCalledExactlyOnceWith(played)
  expect(connected).toHaveBeenLastCalledWith(false)
  expect(socket.close).toHaveBeenCalledOnce()
  expect(worker.terminate).toHaveBeenCalledOnce()
  expect(vi.getTimerCount()).toBe(0)
})
