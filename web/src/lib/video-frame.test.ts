import { expect, it } from 'vitest'
import { parseFrame, spsCodec } from './video-frame'
const sps = [
  0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1e, 0xda, 0x02, 0x80, 0xb7, 0xfe, 0x5c, 0x05, 0x05, 0x05, 0x02,
]
const wire = () =>
  new Uint8Array([
    75,
    86,
    77,
    86,
    1,
    3,
    0,
    0,
    0,
    0,
    0,
    1,
    0,
    0,
    0,
    1,
    7,
    128,
    4,
    56,
    0,
    0,
    0,
    sps.length,
    ...sps,
  ])
it('reads big-endian header and shares the Annex-B bytes', () => {
  const data = wire()
  const frame = parseFrame(data.buffer)
  expect(frame).toMatchObject({
    flags: 3,
    pts_us: 4294967297n,
    width: 1920,
    height: 1080,
    payload_len: sps.length,
  })
  expect(frame.payload.buffer).toBe(data.buffer)
  expect([...frame.payload]).toEqual(sps)
})
it('rejects invalid framing', () => {
  for (const offset of [0, 4, 23]) {
    const data = wire()
    data[offset]++
    expect(() => parseFrame(data.buffer)).toThrow()
  }
  for (const length of [23, wire().length - 1])
    expect(() => parseFrame(wire().slice(0, length).buffer)).toThrow()
})
it('extracts SPS with either start code after other NALs', () => {
  for (const offset of [0, 1])
    expect(spsCodec(new Uint8Array([0, 0, 1, 9, 16, ...sps.slice(offset)]))).toBe('avc1.42c01e')
  expect(spsCodec(new Uint8Array(sps.slice(0, 7)))).toBeNull()
})
