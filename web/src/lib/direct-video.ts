import { forceIdr } from './api'
export interface StreamStats {
  mbps: number
  fps: number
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
  let socket: WebSocket
  let retry: number | undefined
  let delay = 500
  let bytes = 0,
    frames = 0,
    last = performance.now()
  const timer = window.setInterval(() => {
    const now = performance.now()
    stats({ mbps: (bytes * 8) / (now - last) / 1000, fps: (frames * 1000) / (now - last) })
    bytes = frames = 0
    last = now
  }, 1000)
  worker.onerror = fallback
  worker.onmessage = ({ data }) => {
    if (data === 'fallback') fallback()
    if (data === 'idr') void forceIdr().catch(() => {})
    if (data === 'drawn') {
      frames++
      delay = 500
      connected(true)
    }
  }
  function connect() {
    socket = new WebSocket('/api/ws/video')
    socket.binaryType = 'arraybuffer'
    socket.onmessage = ({ data }) => {
      bytes += data.byteLength
      worker.postMessage(data, [data])
    }
    socket.onclose = () => {
      connected(false)
      worker.postMessage('reset')
      retry = window.setTimeout(connect, delay)
      delay = Math.min(delay * 2, 10000)
    }
  }
  connect()
  return () => {
    clearTimeout(retry)
    clearInterval(timer)
    socket.onclose = socket.onmessage = null
    socket.close()
    worker.terminate()
  }
}
