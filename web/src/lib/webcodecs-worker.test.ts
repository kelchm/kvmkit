import { afterEach, expect, it, vi } from 'vitest'
import { VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME } from './video-frame'

const key = VIDEO_FLAG_CONFIG | VIDEO_FLAG_KEYFRAME

// The hardware sends a new SPS on each IDR. WebSocket delivery can batch a whole GOP.
function accessUnit(flags = 0) {
  const payload =
    flags & VIDEO_FLAG_KEYFRAME ? [0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1e] : [0, 0, 0, 1, 0x41]
  const bytes = new Uint8Array(24 + payload.length)
  bytes.set([75, 86, 77, 86, 1, flags])
  new DataView(bytes.buffer).setUint32(20, payload.length)
  bytes.set(payload, 24)
  return bytes.buffer
}

async function worker() {
  const notices: string[] = []
  const port = { onmessage: (_event: { data: unknown }) => {} }
  class Decoder {
    static latest: Decoder
    decodeQueueSize = 0
    state = 'configured'
    configure = vi.fn()
    decode = vi.fn(() => this.decodeQueueSize++)
    close = vi.fn(() => (this.state = 'closed'))
    constructor(readonly callbacks: VideoDecoderInit) {
      Decoder.latest = this
    }
    draw() {
      const close = vi.fn()
      this.decodeQueueSize = 0
      this.callbacks.output({ displayWidth: 1280, displayHeight: 720, close } as unknown as VideoFrame)
      expect(close).toHaveBeenCalledOnce()
    }
    fail() {
      this.state = 'closed'
      this.callbacks.error(new DOMException('Decoder unavailable'))
    }
  }
  vi.stubGlobal('self', port)
  vi.stubGlobal('postMessage', (message: string) => notices.push(message))
  vi.stubGlobal('VideoDecoder', Decoder)
  vi.stubGlobal('EncodedVideoChunk', class {})
  await import('./webcodecs-worker')
  const send = (data: unknown) => port.onmessage({ data })
  send({ getContext: () => ({ canvas: {}, drawImage: vi.fn() }) })
  return { send, notices, decoder: () => Decoder.latest }
}

afterEach(() => {
  vi.unstubAllGlobals()
  vi.resetModules()
})

it('resynchronizes on the next keyframe across consecutive bursts without abandoning Direct', async () => {
  const { send, decoder, notices } = await worker()
  send(accessUnit(key))
  decoder().draw()
  for (let burst = 0; burst < 2; burst++) {
    for (let i = 0; i < 24; i++) send(accessUnit())
    send(accessUnit(key))
  }
  decoder().draw()
  expect(notices).toEqual(['drawn', 'idr', 'idr', 'drawn'])
})

it('still requests an IDR then falls back on repeated decoder startup errors', async () => {
  const { send, decoder, notices } = await worker()
  send(accessUnit(key))
  decoder().fail()
  send(accessUnit(key))
  expect(decoder().configure).toHaveBeenCalledWith(
    expect.objectContaining({ hardwareAcceleration: 'no-preference' }),
  )
  decoder().fail()
  expect(notices).toEqual(['idr', 'fallback'])
})

it('keeps pending output and skips dependent deltas until a clean IDR', async () => {
  const { send, decoder, notices } = await worker()
  send(accessUnit(key))
  const original = decoder()
  for (let i = 0; i < 30; i++) send(accessUnit())
  expect(original.decode).toHaveBeenCalledTimes(6)
  expect(original.close).not.toHaveBeenCalled()
  original.draw()
  send(accessUnit())
  expect(original.decode).toHaveBeenCalledTimes(6)
  expect(notices).toEqual(['idr', 'drawn'])
  send(accessUnit(VIDEO_FLAG_KEYFRAME))
  expect(decoder()).not.toBe(original)
  expect(original.close).toHaveBeenCalledOnce()
  // A retired decoder can finish an outstanding callback after resynchronization.
  original.draw()
  original.fail()
  expect(notices).toEqual(['idr', 'drawn'])
  expect(decoder().configure).toHaveBeenCalledWith(
    expect.objectContaining({ hardwareAcceleration: 'prefer-hardware' }),
  )
  decoder().draw()
  expect(notices.at(-1)).toBe('drawn')
})

it('forgets the old stream on reconnect and waits for a fresh keyframe', async () => {
  const { send, decoder, notices } = await worker()
  send(accessUnit(key))
  const old = decoder()
  send('reset')
  send(accessUnit())
  expect(old.close).toHaveBeenCalledOnce()
  expect(old.decode).toHaveBeenCalledOnce()
  send(accessUnit(key))
  decoder().draw()
  expect(notices).toEqual(['drawn'])
})

it('retries a stalled decoder without a hardware preference', async () => {
  const { send, decoder, notices } = await worker()
  send(accessUnit(key))
  const first = decoder()
  send('retry')
  expect(first.close).toHaveBeenCalledOnce()
  expect(notices).toEqual(['idr'])
  send(accessUnit(key))
  expect(decoder().configure).toHaveBeenCalledWith(
    expect.objectContaining({ hardwareAcceleration: 'no-preference' }),
  )
  decoder().draw()
  expect(notices).toEqual(['idr', 'drawn'])
})
