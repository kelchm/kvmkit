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
  fallback: () => void,
  connected: (ready: boolean) => void,
) {
  if (!canvas.transferControlToOffscreen || !window.VideoDecoder) {
    fallback()
    return
  }
  const surface = canvas.transferControlToOffscreen()
  const worker = new Worker(new URL('./webcodecs-worker.ts', import.meta.url), { type: 'module' })
  worker.postMessage(surface, [surface])
  let socket: WebSocket | undefined
  let retry: number | undefined
  let stopped = false
  let delay = 500
  let bytes = 0,
    frames = 0,
    last = performance.now()
  const timer = window.setInterval(() => {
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
    fallback()
  }
  worker.onerror = triggerFallback
  worker.onmessage = ({ data }) => {
    if (stopped) return
    if (data === 'fallback') return triggerFallback()
    if (data === 'idr') void forceIdr().catch(() => {})
    if (data === 'drawn') {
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
