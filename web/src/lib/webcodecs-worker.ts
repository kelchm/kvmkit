import { parseFrame, spsCodec, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME } from './video-frame'

let context: OffscreenCanvasRenderingContext2D
let decoder: VideoDecoder | undefined
let codec: string | null = null
let failures = 0
let acceleration: HardwareAcceleration = 'prefer-hardware'

function reset() {
  if (decoder && decoder.state !== 'closed') decoder.close()
  decoder = undefined
  codec = null
}
function recover() {
  // Headless browsers and software-only hosts can reject a hardware preference.
  acceleration = 'no-preference'
  reset()
  postMessage(++failures > 1 ? 'fallback' : 'idr')
}
function render(frame: VideoFrame) {
  try {
    const canvas = context.canvas
    if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
      canvas.width = frame.displayWidth
      canvas.height = frame.displayHeight
    }
    context.drawImage(frame, 0, 0)
    failures = 0
    postMessage('drawn')
  } catch {
    recover()
  } finally {
    frame.close()
  }
}

self.onmessage = ({ data }: MessageEvent<OffscreenCanvas | ArrayBuffer | 'reset'>) => {
  if (data === 'reset') return reset()
  if (!(data instanceof ArrayBuffer)) {
    const ctx = data.getContext('2d', { alpha: false })
    if (!ctx || typeof VideoDecoder === 'undefined') return postMessage('fallback')
    context = ctx
    return
  }
  try {
    const frame = parseFrame(data)
    const key = !!(frame.flags & VIDEO_FLAG_KEYFRAME)
    if (frame.flags & VIDEO_FLAG_CONFIG) reset()
    if (key) {
      const next = spsCodec(frame.payload)
      if (!next) return recover()
      if (codec !== next) {
        reset()
        codec = next
        decoder = new VideoDecoder({ output: render, error: recover })
        decoder.configure({ codec, optimizeForLatency: true, hardwareAcceleration: acceleration })
      }
    }
    if (!decoder) return
    if (decoder.decodeQueueSize > 5) return recover()
    decoder.decode(
      new EncodedVideoChunk({
        type: key ? 'key' : 'delta',
        timestamp: Number(frame.pts_us),
        data: frame.payload,
      }),
    )
  } catch {
    recover()
  }
}
