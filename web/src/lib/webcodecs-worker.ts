import { parseFrame, spsCodec, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME } from './video-frame'

let context: OffscreenCanvasRenderingContext2D
let decoder: VideoDecoder | undefined
let codec: string | null = null
let failures = 0
let awaitingKeyframe = false
let acceleration: HardwareAcceleration = 'prefer-hardware'

function reset() {
  const previous = decoder
  decoder = undefined
  codec = null
  awaitingKeyframe = false
  if (previous && previous.state !== 'closed') previous.close()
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

self.onmessage = ({ data }: MessageEvent<OffscreenCanvas | ArrayBuffer | 'reset' | 'retry'>) => {
  if (data === 'reset') return reset()
  if (data === 'retry') return recover()
  if (!(data instanceof ArrayBuffer)) {
    const ctx = data.getContext('2d', { alpha: false })
    if (!ctx || typeof VideoDecoder === 'undefined') return postMessage('fallback')
    context = ctx
    return
  }
  try {
    const frame = parseFrame(data)
    const key = !!(frame.flags & VIDEO_FLAG_KEYFRAME)
    if (awaitingKeyframe && !key) return
    if (frame.flags & VIDEO_FLAG_CONFIG || awaitingKeyframe) reset()
    if (key) {
      const next = spsCodec(frame.payload)
      if (!next) return recover()
      if (codec !== next) {
        reset()
        codec = next
        const nextDecoder = new VideoDecoder({
          output(frame) {
            if (decoder === nextDecoder) render(frame)
            else frame.close()
          },
          error() {
            if (decoder === nextDecoder) recover()
          },
        })
        decoder = nextDecoder
        decoder.configure({ codec, optimizeForLatency: true, hardwareAcceleration: acceleration })
      }
    }
    if (!decoder) return
    // Queued frames can still draw until the next keyframe. Deltas may
    // depend on the dropped frame, so skip them without counting a failure.
    if (decoder.decodeQueueSize > 5) {
      awaitingKeyframe = true
      return postMessage('idr')
    }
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
