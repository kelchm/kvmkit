import { afterEach, expect, it, vi } from 'vitest'
import { webRtcVideo } from './webrtc-video'

function waitingPeer() {
  vi.useFakeTimers()
  vi.stubGlobal('window', globalThis)
  const peer = {
    close: vi.fn(),
    addTransceiver: vi.fn(),
    createOffer: () => new Promise(() => {}),
    getStats: async () => new Map(),
    iceConnectionState: 'checking',
    oniceconnectionstatechange: null as (() => void) | null,
  }
  vi.stubGlobal(
    'RTCPeerConnection',
    class {
      constructor() {
        return peer
      }
    },
  )
  vi.stubGlobal(
    'MediaStream',
    class {
      getTracks() {
        return []
      }
    },
  )
  const video = new EventTarget() as HTMLVideoElement
  const failed = vi.fn()
  const signal = vi.fn(() => true)
  const stop = webRtcVideo(video, false, vi.fn(), failed, signal)
  return { video, peer, failed, signal, stop }
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('closes a silent WebRTC connection with an actionable error', async () => {
  const { peer, failed, video } = waitingPeer()
  await vi.advanceTimersByTimeAsync(19000)
  expect(failed).not.toHaveBeenCalled()
  await vi.advanceTimersByTimeAsync(1000)
  expect(failed.mock.calls[0][0].message).toContain('UDP')
  expect(peer.close).toHaveBeenCalledOnce()
  expect(video.srcObject).toBeNull()
  expect(vi.getTimerCount()).toBe(0)
})

it('keeps the first-frame deadline separate from time spent without HDMI', async () => {
  const { failed, signal, video, stop } = waitingPeer()
  signal.mockReturnValue(false)
  await vi.advanceTimersByTimeAsync(30000)
  signal.mockReturnValue(true)
  await vi.advanceTimersByTimeAsync(15000)
  video.dispatchEvent(new Event('playing'))
  await vi.advanceTimersByTimeAsync(30000)
  expect(failed).not.toHaveBeenCalled()
  stop()
  expect(vi.getTimerCount()).toBe(0)
})

it('does not blame UDP when ICE connected but playback never started', async () => {
  const { peer, failed } = waitingPeer()
  peer.iceConnectionState = 'connected'
  await vi.advanceTimersByTimeAsync(20000)
  expect(failed.mock.calls[0][0].message).toBe('WebRTC video did not start.')
})

it('reports an ICE failure immediately and ignores events after teardown', () => {
  const { peer, failed, stop } = waitingPeer()
  const notify = peer.oniceconnectionstatechange!
  peer.iceConnectionState = 'failed'
  notify()
  stop()
  notify()
  expect(failed).toHaveBeenCalledOnce()
  expect(peer.close).toHaveBeenCalledOnce()
})

it('cancels the timeout when switching back to Direct', async () => {
  const { failed, stop } = waitingPeer()
  stop()
  await vi.advanceTimersByTimeAsync(30000)
  expect(failed).not.toHaveBeenCalled()
})
