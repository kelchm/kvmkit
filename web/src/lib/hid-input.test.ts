import { it, expect } from 'vitest'
import { keyMessage, absolute, videoRect, delta, mouseMessage } from './hid-input'
it('tracks both sides of all modifiers independently', () => {
  const codes = [
    'ControlLeft',
    'ShiftLeft',
    'AltLeft',
    'MetaLeft',
    'ControlRight',
    'ShiftRight',
    'AltRight',
    'MetaRight',
  ]
  codes.forEach((code, i) => {
    expect(keyMessage({ type: 'keydown', code }, 0).modifiers).toBe(1 << i)
    expect(keyMessage({ type: 'keyup', code }, 255).modifiers).toBe(255 ^ (1 << i))
  })
  expect(keyMessage({ type: 'keydown', code: 'KeyQ' }, 18)).toEqual({
    type: 'key',
    code: 'KeyQ',
    down: true,
    modifiers: 18,
  })
})
it('maps the fitted picture, excluding bars, and clamps off-image releases', () => {
  const rect = videoRect({ width: 800, height: 800 }, { width: 640, height: 360 }, 'Fit', { x: 0, y: 0 })
  expect(rect).toEqual({ left: 0, top: 175, width: 800, height: 450 })
  expect(absolute(-15, 175, rect)).toEqual({ x: 0, y: 0 })
  expect(absolute(400, 400, rect)).toEqual({ x: 16384, y: 16384 })
  expect(absolute(850, 625, rect)).toEqual({ x: 32767, y: 32767 })
  expect(
    videoRect({ width: 800, height: 800 }, { width: 640, height: 360 }, 200, { x: -999, y: 99 }),
  ).toMatchObject({ left: -480, top: 40 })
})
it('limits deltas and buttons', () => {
  expect([-511, 1, 542].map(delta)).toEqual([-127, 1, 127])
  expect(
    mouseMessage(
      { buttons: 35, movementX: 999, movementY: -333 } as MouseEvent,
      { left: 0, top: 0, width: 100, height: 100 },
      true,
      -1,
    ),
  ).toEqual({ type: 'mouse_rel', buttons: 3, dx: 127, dy: -127, wheel: -1 })
})
