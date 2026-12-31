import { forceIdr } from './api'
export interface StreamStats {
  mbps: number
  fps: number
}

function wsUrl(path: string): string {
  const url = new URL(path, window.location.href)
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
  return url.toString()
}

export function directVideo(
  canvas: HTMLCanvasElement,
  stats: (value: StreamStats) => void,
  fallback: (played: boolean) => void,
  connected: (ready: boolean) => void,
) {
  if (!canvas.transferControlToOffscreen || !window.VideoDecoder) {
    fallback(false)
    return
  }
  const surface = canvas.transferControlToOffscreen()
  const worker = new Worker(new URL('./webcodecs-worker.ts', import.meta.url), { type: 'module' })
  worker.postMessage(surface, [surface])
  let socket: WebSocket | undefined
  let retry: number | undefined
  let stopped = false
  let played = false
  let lastIdr = -Infinity
  let stalledTicks = 0
  let delay = 500
  let bytes = 0,
    frames = 0,
    last = performance.now()
  const timer = window.setInterval(() => {
    // Backpressure can be brief, but a decoder can also stop producing
    // output without raising an error. Count only visible, busy seconds.
    stalledTicks = bytes > 0 && frames === 0 && !document.hidden ? stalledTicks + 1 : 0
    if (stalledTicks === 5) worker.postMessage('retry')
    if (stalledTicks === 10) return triggerFallback()
    const now = performance.now()
    const dt = now - last
    if (dt > 0) {
      stats({ mbps: (bytes * 8) / dt / 1000, fps: (frames * 1000) / dt })
    }
    bytes = frames = 0
    last = now
  }, 1000)
  function stop() {
    if (stopped) return
    stopped = true
    clearTimeout(retry)
    clearInterval(timer)
    if (socket) {
      socket.onclose = socket.onmessage = null
      socket.close()
      socket = undefined
    }
    worker.onerror = worker.onmessage = null
    worker.terminate()
    connected(false)
  }
  function triggerFallback() {
    if (stopped) return
    stop()
    fallback(played)
  }
  worker.onerror = triggerFallback
  worker.onmessage = ({ data }) => {
    if (stopped) return
    if (data === 'fallback') return triggerFallback()
    // Limit keyframe requests from a slow viewer. The encoder also sends periodic IDRs.
    if (data === 'idr' && performance.now() - lastIdr >= 1000) {
      lastIdr = performance.now()
      void forceIdr().catch(() => {})
    }
    if (data === 'drawn') {
      played = true
      frames++
      delay = 500
      connected(true)
    }
  }
  function connect() {
    if (stopped) return
    const ws = (socket = new WebSocket(wsUrl('/api/ws/video')))
    ws.binaryType = 'arraybuffer'
    ws.onmessage = ({ data }) => {
      if (stopped || !(data instanceof ArrayBuffer)) return
      bytes += data.byteLength
      worker.postMessage(data, [data])
    }
    ws.onclose = () => {
      if (stopped) return
      stalledTicks = bytes = frames = 0
      connected(false)
      worker.postMessage('reset')
      retry = window.setTimeout(connect, delay)
      delay = Math.min(delay * 2, 10000)
    }
  }
  try {
    connect()
  } catch {
    triggerFallback()
  }
  return stop
}
