import { expect, it, vi } from 'vitest'
import { touchpadInput } from './touchpad'

function setup() {
  function surface() {
    return Object.assign(new EventTarget(), {
      setPointerCapture: vi.fn(),
    }) as unknown as HTMLElement
  }
  const pad = surface(),
    left = surface(),
    right = surface()
  const control = { grant: 1 as number | undefined, pointer: vi.fn(), canPoint: () => true }
  const stop = touchpadInput(pad, left, right, control)
  function send(target: HTMLElement, type: string, pointerId = 1, clientX = 0, clientY = 0) {
    const event = Object.assign(new Event(type, { cancelable: true }), {
      pointerId,
      clientX,
      clientY,
      button: 0,
      detail: 1,
    })
    target.dispatchEvent(event)
    return event
  }
  function reports() {
    return control.pointer.mock.calls.map(([m]) => m)
  }
  return { pad, left, right, send, reports, control, stop }
}

it('moves without pressing and converts only stationary taps into clicks', () => {
  const { pad, send, reports } = setup()
  expect(send(pad, 'pointerdown').defaultPrevented).toBe(true)
  send(pad, 'pointermove', 1, 2)
  send(pad, 'pointermove', 1, 20, -200)
  send(pad, 'pointerup')
  send(pad, 'pointerdown')
  send(pad, 'pointerup', 1, 2)
  send(pad, 'click')
  expect(reports()).toMatchObject([
    { type: 'mouse_rel', dx: 20, dy: -127, buttons: 0, wheel: 0 },
    { buttons: 1 },
    { buttons: 0 },
  ])
})

it('scrolls by two-finger displacement without a click on lift', () => {
  const { pad, send, reports } = setup()
  send(pad, 'pointerdown')
  send(pad, 'pointerdown', 2)
  send(pad, 'pointermove', 1, 0, 25)
  send(pad, 'pointermove', 2, 0, 25)
  send(pad, 'pointerup')
  send(pad, 'pointerup', 2)
  expect(reports()).toMatchObject([{ dx: 0, dy: 0, buttons: 0, wheel: -1 }])
})

it('retains focus and pairs button presses across both drag methods', () => {
  const { pad, left, right, send, reports } = setup()
  send(left, 'pointerdown')
  expect(send(left, 'mousedown').defaultPrevented).toBe(true)
  send(pad, 'pointerdown', 2)
  send(pad, 'pointermove', 2, 10)
  send(pad, 'pointerup', 2)
  send(left, 'pointerup')
  send(left, 'click')
  send(right, 'pointerdown')
  send(right, 'pointermove', 1, 20)
  send(right, 'pointerup')
  expect(reports()).toMatchObject([
    { buttons: 1 },
    { buttons: 1, dx: 10 },
    { buttons: 0 },
    { buttons: 2 },
    { buttons: 2, dx: 20 },
    { buttons: 0 },
  ])
})

it.each(['pointercancel', 'lostpointercapture', 'unmount'])('releases once on %s', (end) => {
  const { left, send, reports, stop } = setup()
  send(left, 'pointerdown')
  if (end === 'unmount') stop()
  else send(left, end)
  send(left, 'pointerup')
  expect(reports()).toMatchObject([{ buttons: 1 }, { buttons: 0 }])
})

it('does not carry a touch across a grant or takeover', () => {
  const { pad, left, send, control, reports } = setup()
  control.grant = undefined
  send(pad, 'pointerdown')
  control.grant = 2
  send(pad, 'pointerup')
  send(left, 'pointerdown')
  control.grant = 3
  send(left, 'pointermove', 1, 50)
  send(left, 'pointerup')
  expect(reports()).toMatchObject([{ buttons: 1 }])
})
