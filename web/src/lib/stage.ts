import type { ControlClient } from './control-client'
import { mouseMessage, type Scale } from './hid-input'

interface StageState {
  control: ControlClient
  captured: boolean
  blocked: boolean
  relative: boolean
  zoom: Scale
  zoomTo: (scale: Scale) => void
  pan: (x: number, y: number) => void
}

// Uncaptured drags pan locally. Once captured, the target gets the drag and its
// matching button-up, even if the pointer has moved beyond the image.
export function stageInput(stage: HTMLElement, state: () => StageState) {
  const controller = new AbortController()
  const options = { signal: controller.signal }
  const touches = new Map<number, PointerEvent>()
  const activeDrags = new Set<number>()
  let dragged = false,
    distance = 0,
    startedCaptured = false
  let start: PointerEvent | undefined
  const rect = () => stage.querySelector('#video')!.getBoundingClientRect()
  function pointer(e: MouseEvent, wheel = 0) {
    const s = state(),
      r = rect()
    if (!s.captured || s.blocked || !r.width || !r.height) return
    const pointerId = 'pointerId' in e ? (e as PointerEvent).pointerId : undefined
    const activeDrag = pointerId !== undefined && activeDrags.has(pointerId)
    const outside =
      e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom
    if (outside && !(activeDrag && (e.type === 'pointerup' || (e.type === 'pointermove' && e.buttons !== 0))))
      return
    if (pointerId !== undefined) {
      if (e.type === 'pointerdown' || (e.type === 'pointermove' && e.buttons !== 0))
        activeDrags.add(pointerId)
      else if (e.type === 'pointermove' && e.buttons === 0) activeDrags.delete(pointerId)
    }
    s.control.pointer(mouseMessage(e, r, s.relative, wheel))
  }
  stage.addEventListener(
    'pointerdown',
    (e) => {
      stage.setPointerCapture(e.pointerId)
      stage.focus()
      touches.set(e.pointerId, e)
      if (touches.size > 1) {
        activeDrags.clear()
        state().control.release()
        dragged = true
        distance = 0
        return
      }
      start = e
      startedCaptured = state().captured
      dragged = false
      pointer(e)
    },
    options,
  )
  stage.addEventListener(
    'pointermove',
    (e) => {
      const previous = touches.get(e.pointerId)
      if (!previous) return pointer(e)
      touches.set(e.pointerId, e)
      const s = state()
      if (touches.size === 2) {
        const [a, b] = touches.values()
        const d = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
        if (distance && s.zoom !== 'Fit')
          s.zoomTo(Math.max(10, Math.min(400, Math.round((s.zoom * d) / distance))))
        else if (s.zoom === 'Fit') {
          const video = stage.querySelector<HTMLCanvasElement | HTMLVideoElement>('#video')!
          const width = video instanceof HTMLVideoElement ? video.videoWidth : video.width
          if (width) s.zoomTo(Math.round((rect().width * 100) / width))
        }
        distance = d
      } else if (s.captured) pointer(e)
      else if (
        start &&
        (dragged || Math.hypot(start.clientX - e.clientX, start.clientY - e.clientY) > 4)
      ) {
        dragged = true
        s.pan(e.clientX - previous.clientX, e.clientY - previous.clientY)
      }
    },
    options,
  )
  stage.addEventListener(
    'pointerup',
    (e) => {
      touches.delete(e.pointerId)
      const s = state()
      if (!start || dragged) {
        if (activeDrags.has(e.pointerId) && s.captured) pointer(e)
        activeDrags.delete(e.pointerId)
        return
      }
      start = undefined
      if (s.captured) pointer(e)
      else if (!startedCaptured && !s.blocked && e.button === 0) s.control.acquire()
      activeDrags.delete(e.pointerId)
    },
    options,
  )
  stage.addEventListener(
    'pointercancel',
    () => {
      touches.clear()
      activeDrags.clear()
      start = undefined
      state().control.release()
    },
    options,
  )
  stage.addEventListener(
    'wheel',
    (e) => {
      if (state().captured) {
        e.preventDefault()
        pointer(e, -Math.sign(e.deltaY))
      }
    },
    { ...options, passive: false },
  )
  stage.addEventListener('contextmenu', (e) => e.preventDefault(), options)
  stage.addEventListener(
    'dblclick',
    () => {
      const s = state()
      s.zoomTo(s.zoom === 'Fit' ? 100 : 'Fit')
    },
    options,
  )
  return () => controller.abort()
}
