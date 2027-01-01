import type { ControlClient } from './control-client'
import { mouseMessage, type Scale } from './hid-input'

interface StageState {
  control: ControlClient
  captured: boolean
  blocked: boolean
  panelOpen: boolean
  inspecting: boolean
  playable: boolean
  relative: boolean
  zoom: Scale
  zoomTo: (scale: Scale) => void
  pan: (x: number, y: number) => void
}

function inside(e: MouseEvent, r: DOMRect) {
  return e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom
}

function distance(a: PointerEvent, b: PointerEvent) {
  return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
}

export function stageInput(stage: HTMLElement, state: () => StageState) {
  const controller = new AbortController()
  const options = { signal: controller.signal }
  const local = new Map<number, PointerEvent>()
  let click: PointerEvent | undefined
  let pinchScale = 0
  let drag: { id: number; grant: number; relative: boolean } | undefined

  function picture(s: StageState, pointerType = 'mouse') {
    // Touch only moves the local picture, even while a job owns the keyboard.
    if (!s.playable || (pointerType === 'mouse' && (s.blocked || s.panelOpen))) return
    const video = stage.querySelector<HTMLCanvasElement | HTMLVideoElement>('#video')
    const rect = video?.getBoundingClientRect()
    if (video && rect?.width && rect.height) return { video, rect }
  }

  function cancelDrag() {
    if (!drag) return
    const { control } = state()
    if (drag.grant === control.grant) control.release()
    drag = undefined
  }

  // Suppress WebKit's compatibility mousedown, which otherwise blurs a focused
  // button even when the press itself was inside that button.
  stage.addEventListener('mousedown', (e) => e.preventDefault(), options)
  stage.addEventListener('contextmenu', (e) => e.preventDefault(), options)
  // Linux Chromium can suppress the next button click after a fast swipe,
  // even with touch-action: none. Pointer events already handle the pan.
  stage.addEventListener('touchmove', (e) => e.preventDefault(), { ...options, passive: false })
  stage.addEventListener(
    'pointerdown',
    (e) => {
      const s = state()
      if (s.inspecting && e.pointerType !== 'mouse') return
      e.preventDefault()
      const image = picture(s, e.pointerType)
      if (!image || !inside(e, image.rect)) return
      const mouse = e.pointerType === 'mouse'
      if (mouse && s.captured) {
        const grant = s.control.grant
        if (grant === undefined || !s.control.canPoint('stage')) return
        stage.setPointerCapture(e.pointerId)
        drag = { id: e.pointerId, grant, relative: s.relative }
        s.control.pointer(mouseMessage(e, image.rect, drag.relative))
        return
      }

      // A touch starts locally, even while captured. We cannot know whether
      // another finger is about to join it for a pinch.
      if (local.size >= 2) return
      stage.setPointerCapture(e.pointerId)
      local.set(e.pointerId, e)
      click = mouse && e.button === 0 && local.size === 1 ? e : undefined
      if (local.size === 2) {
        const [a, b] = local.values()
        const { video, rect } = image
        const width = 'videoWidth' in video ? video.videoWidth : video.width
        const zoom = s.zoom === 'Fit' ? (rect.width * 100) / (width || rect.width) : s.zoom
        pinchScale = zoom / Math.max(1, distance(a, b))
      }
    },
    options,
  )

  function moveOrLift(e: PointerEvent) {
    const s = state()
    const image = picture(s, e.pointerType)
    const up = e.type === 'pointerup'
    if (drag?.id === e.pointerId) {
      if (!image || !s.captured || drag.grant !== s.control.grant) return cancelDrag()
      // Pointer capture keeps the matching release routed here outside the picture.
      s.control.pointer(mouseMessage(e, image.rect, drag.relative))
      if (up || !e.buttons) drag = undefined
      return
    }
    const previous = local.get(e.pointerId)
    if (!previous) {
      // Never import a press that began in the margin or under an earlier grant.
      if (up || e.pointerType !== 'mouse' || e.buttons || !image || !s.captured) return
      if (inside(e, image.rect)) s.control.pointer(mouseMessage(e, image.rect, s.relative))
      return
    }
    if (!image || up) {
      local.delete(e.pointerId)
      const start = click
      click = undefined
      if (!image || !start || s.captured || e.button !== 0) return
      if (
        distance(start, e) <= 4 &&
        inside(e, image.rect) &&
        inside(e, stage.getBoundingClientRect())
      )
        s.control.acquire()
      return
    }
    if (click && distance(click, e) <= 4) return
    click = undefined
    local.set(e.pointerId, e)
    if (s.inspecting) return
    if (local.size === 2) {
      const [a, b] = local.values()
      s.zoomTo(Math.max(10, Math.min(400, Math.round(pinchScale * distance(a, b)))))
    } else if (local.size === 1) {
      s.pan(e.clientX - previous.clientX, e.clientY - previous.clientY)
    }
  }
  stage.addEventListener('pointermove', moveOrLift, options)
  stage.addEventListener('pointerup', moveOrLift, options)

  function cancel(e: PointerEvent) {
    if (drag?.id === e.pointerId) cancelDrag()
    if (local.delete(e.pointerId)) click = undefined
  }
  stage.addEventListener('pointercancel', cancel, options)
  stage.addEventListener('lostpointercapture', cancel, options)
  stage.addEventListener(
    'wheel',
    (e) => {
      const s = state()
      if (!s.captured || (e.buttons && !drag)) return
      if (drag && drag.grant !== s.control.grant) return
      const image = picture(s)
      if (!image || !inside(e, image.rect)) return
      e.preventDefault()
      s.control.pointer(
        mouseMessage(e, image.rect, drag?.relative ?? s.relative, -Math.sign(e.deltaY)),
      )
    },
    { ...options, passive: false },
  )
  function reset() {
    click = undefined
    local.clear()
    cancelDrag()
  }
  stage.addEventListener('blur', reset, options)
  window.addEventListener('blur', reset, options)
  window.addEventListener('pagehide', reset, options)
  return () => {
    controller.abort()
    reset()
  }
}
