import type { ControlClientMsg } from './types'

// Linux Chromium can suppress the next button click after a fast swipe,
// even with touch-action: none. Only use on surfaces driven by pointer events.
export function preventNativeSwipe(surface: HTMLElement, signal: AbortSignal) {
  surface.addEventListener('touchmove', (e) => e.preventDefault(), { signal, passive: false })
}

const bits: Record<string, number> = {
  ControlLeft: 1,
  ShiftLeft: 2,
  AltLeft: 4,
  MetaLeft: 8,
  ControlRight: 16,
  ShiftRight: 32,
  AltRight: 64,
  MetaRight: 128,
}
export function keyMessage(event: Pick<KeyboardEvent, 'code' | 'type'>, mask: number) {
  const bit = bits[event.code] ?? 0
  const down = event.type === 'keydown'
  return { type: 'key' as const, code: event.code, down, modifiers: down ? mask | bit : mask & ~bit }
}
function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}
export type Rect = Pick<DOMRect, 'left' | 'top' | 'width' | 'height'>
export type Scale = 'Fit' | number
export function videoRect(
  stage: { width: number; height: number },
  video: { width: number; height: number },
  zoom: Scale,
  pan: { x: number; y: number },
): Rect {
  const factor =
    zoom === 'Fit' ? Math.min(stage.width / video.width, stage.height / video.height) : zoom / 100
  const width = video.width * factor,
    height = video.height * factor
  function offset(space: number, delta: number) {
    return space >= 0 ? space / 2 : clamp(space / 2 + delta, space, 0)
  }
  return {
    width,
    height,
    left: offset(stage.width - width, pan.x),
    top: offset(stage.height - height, pan.y),
  }
}
export function absolute(x: number, y: number, rect: Rect) {
  const unit = (n: number) => Math.round(clamp(n, 0, 1) * 32767)
  return { x: unit((x - rect.left) / rect.width), y: unit((y - rect.top) / rect.height) }
}
export const delta = (n: number) => clamp(Math.round(n), -127, 127)

export type PointerMessage = Extract<ControlClientMsg, { buttons: number }>

export function mouseMessage(
  event: MouseEvent,
  rect: Rect,
  relative: boolean,
  wheel = 0,
): PointerMessage {
  const buttons = event.buttons & 31
  return relative
    ? { type: 'mouse_rel', dx: delta(event.movementX), dy: delta(event.movementY), buttons, wheel }
    : { type: 'mouse_abs', ...absolute(event.clientX, event.clientY, rect), buttons, wheel }
}
