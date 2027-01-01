import type { Rect } from './hid-input'

export const minZoom = 1.5
export const maxZoom = 6

export function detailZoom(value: number) {
  return Math.max(minZoom, Math.min(maxZoom, Math.round(value * 10) / 10))
}

type Size = Pick<Rect, 'width' | 'height'>
type Point = { x: number; y: number }

// Work in fitted CSS pixels. The same rectangle drives both the reticle and
// the source crop, regardless of decoder resolution or device pixel ratio.
export function detailCrop(picture: Size, pane: Size, center: Point, zoom: number): Rect {
  const width = Math.min(picture.width, pane.width / zoom)
  const height = Math.min(picture.height, pane.height / zoom)
  return {
    left: Math.max(0, Math.min(picture.width - width, center.x * picture.width - width / 2)),
    top: Math.max(0, Math.min(picture.height - height, center.y * picture.height - height / 2)),
    width,
    height,
  }
}

interface Actions {
  zoom: () => number
  magnify: (value: number) => void
  pan: (dx: number, dy: number) => void
  tap?: (x: number, y: number) => void
}

export function detailInput(surface: HTMLElement, actions: Actions, signal: AbortSignal) {
  const options = { signal }
  const points = new Map<number, PointerEvent>()
  let start: PointerEvent | undefined
  let pinchScale = 0

  function distance() {
    const [a, b] = points.values()
    return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
  }
  function down(e: PointerEvent) {
    e.preventDefault()
    if (e.button !== 0 || points.size >= 2) return
    surface.setPointerCapture(e.pointerId)
    points.set(e.pointerId, e)
    if (points.size === 1) start = e
    else {
      start = undefined
      pinchScale = actions.zoom() / Math.max(1, distance())
    }
  }
  function move(e: PointerEvent) {
    const previous = points.get(e.pointerId)
    if (!previous) return
    points.set(e.pointerId, e)
    if (points.size === 2) {
      actions.magnify(pinchScale * distance())
      return
    }
    const from = start ?? previous
    const dx = e.clientX - from.clientX,
      dy = e.clientY - from.clientY
    if (start && Math.hypot(dx, dy) <= 4) return
    start = undefined
    actions.pan(dx, dy)
  }
  function end(e: PointerEvent) {
    if (!points.delete(e.pointerId)) return
    if (
      start &&
      e.type === 'pointerup' &&
      Math.hypot(e.clientX - start.clientX, e.clientY - start.clientY) <= 4
    )
      actions.tap?.(e.clientX, e.clientY)
    start = undefined
  }
  surface.addEventListener('pointerdown', down, options)
  surface.addEventListener('pointermove', move, options)
  surface.addEventListener('pointerup', end, options)
  surface.addEventListener('pointercancel', end, options)
  surface.addEventListener('lostpointercapture', end, options)
}
