import { expect, it, vi } from 'vitest'
import { detailCrop, detailInput, detailZoom } from './detail'

const picture = { width: 390, height: 220 }
const pane = { width: 360, height: 346 }

it('measures magnification from the fitted picture, keeping the crop inside each edge', () => {
  expect(detailCrop(picture, pane, { x: 0.5, y: 0.5 }, 2)).toEqual({
    left: 105, top: 23.5, width: 180, height: 173,
  })
  expect(detailCrop(picture, pane, { x: -1, y: 1 }, 2)).toEqual({
    left: 0, top: 47, width: 180, height: 173,
  })
})

it('shows the full short axis when the pane is taller than the magnified picture', () => {
  expect(detailCrop(picture, pane, { x: 1, y: 1 }, 1.5)).toEqual({
    left: 150, top: 0, width: 240, height: 220,
  })
})

function gestures() {
  const surface = new EventTarget() as HTMLElement
  surface.setPointerCapture = vi.fn()
  const controller = new AbortController()
  const pan = vi.fn()
  const tap = vi.fn()
  let zoom = 2
  const actions = { pan, tap, zoom: () => zoom, magnify: (n: number) => (zoom = detailZoom(n)) }
  detailInput(surface, actions, controller.signal)
  function send(type: string, pointerId: number, clientX: number, clientY = 0) {
    surface.dispatchEvent(Object.assign(new Event(type), { pointerId, clientX, clientY, button: 0 }))
  }
  return { ...actions, send, controller }
}

it('separates a tap from a captured drag and includes the initial drag distance', () => {
  const { send, tap, pan } = gestures()
  send('pointerdown', 1, 10)
  send('pointermove', 1, 12)
  send('pointerup', 1, 12)
  send('pointerdown', 1, 12)
  send('pointermove', 1, 15)
  send('pointermove', 1, 20, 3)
  send('pointerup', 1, 20, 3)
  expect(tap.mock.calls).toEqual([[12, 0]])
  expect(pan.mock.calls).toEqual([[8, 3]])
})

it('uses the original pinch distance across both zoom limits and never taps on lift', () => {
  const { send, zoom, pan, tap } = gestures()
  send('pointerdown', 1, 20)
  send('pointerdown', 2, 120)
  send('pointermove', 2, 420)
  expect(zoom()).toBe(6)
  send('pointermove', 2, 40)
  expect(zoom()).toBe(1.5)
  send('pointermove', 2, 154)
  expect(zoom()).toBe(2.7)
  send('pointerup', 2, 154)
  send('pointermove', 1, 13)
  send('pointerup', 1, 13)
  expect(pan.mock.calls).toEqual([[-7, 0]])
  expect(tap).not.toHaveBeenCalled()
})

it('drops cancelled pointers and detaches entirely when inspection ends', () => {
  const { send, tap, pan, controller } = gestures()
  for (const event of ['lostpointercapture', 'pointercancel']) {
    send('pointerdown', 1, 50)
    send(event, 1, 50)
    send('pointermove', 1, 100)
    send('pointerup', 1, 100)
  }
  controller.abort()
  send('pointerdown', 1, 50)
  send('pointerup', 1, 50)
  expect(pan).not.toHaveBeenCalled()
  expect(tap).not.toHaveBeenCalled()
})
