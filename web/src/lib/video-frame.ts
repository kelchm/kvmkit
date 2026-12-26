import type { BinaryVideoFrame } from './types'
export const VIDEO_FRAME_MAGIC = 'KVMV'
export const VIDEO_FLAG_KEYFRAME = 1
export const VIDEO_FLAG_CONFIG = 2
const headerLength = 24
export function parseFrame(data: ArrayBuffer): BinaryVideoFrame {
  if (data.byteLength < headerLength) throw new Error('Truncated header')
  const view = new DataView(data)
  if (String.fromCharCode(...new Uint8Array(data, 0, 4)) !== VIDEO_FRAME_MAGIC)
    throw new Error('Invalid magic')
  if (view.getUint8(4) !== 1) throw new Error('Unsupported version')
  const payload_len = view.getUint32(20)
  if (data.byteLength !== headerLength + payload_len) throw new Error('Payload length mismatch')
  return {
    magic: VIDEO_FRAME_MAGIC,
    version: 1,
    flags: view.getUint8(5),
    pts_us: view.getBigUint64(8),
    width: view.getUint16(16),
    height: view.getUint16(18),
    payload_len,
    payload: new Uint8Array(data, headerLength),
  }
}

export function spsCodec(data: Uint8Array) {
  // Both Annex-B start codes end in 00 00 01. NAL type 7 carries profile, constraints and level.
  for (let i = 3; i + 3 < data.length; i++) {
    if (data[i - 3] === 0 && data[i - 2] === 0 && data[i - 1] === 1 && (data[i] & 31) === 7) {
      return (
        'avc1.' +
        Array.from(data.subarray(i + 1, i + 4), (v) => v.toString(16).padStart(2, '0')).join('')
      )
    }
  }
  return null
}
