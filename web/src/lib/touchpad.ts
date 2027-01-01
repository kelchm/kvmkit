import type { ControlClient } from './control-client'
import { delta, preventNativeSwipe } from './hid-input'

const slop = 5
const scrollStep = 24

// Hold a button while swiping the pad to drag. Sliding directly from the
// button also works with one finger. A swipe on its own never presses.
export function touchpadInput(
  pad: HTMLElement,
  left: HTMLElement,
  right: HTMLElement,
  control: Pick<ControlClient, 'grant' | 'pointer' | 'canPoint'>,
) {
  const controller = new AbortController()
  const options = { signal: controller.signal }
  const fingers = new Map<number, PointerEvent>()
  let grant: number | undefined
  let held: PointerEvent | undefined
  let buttons = 0
  let tapping = false
  let scroll = 0

  function report(dx = 0, dy = 0, wheel = 0) {
    if (grant !== undefined && grant === control.grant)
      control.pointer(
        {
          type: 'mouse_rel',
          dx: delta(dx),
          dy: delta(dy),
          buttons,
          wheel: delta(wheel),
        },
        'touchpad',
      )
  }

  function click(mask: number) {
    buttons = mask
    report()
    buttons = 0
    report()
  }

  function reset() {
    fingers.clear()
    held = undefined
    tapping = false
    scroll = 0
    if (buttons) {
      buttons = 0
      report()
    }
    grant = undefined
  }

  function down(e: PointerEvent) {
    e.preventDefault()
    if (grant !== control.grant) reset()
    grant = control.grant
    if (grant === undefined || e.button !== 0 || !control.canPoint('touchpad')) return
    const target = e.currentTarget as HTMLElement
    if (target !== pad && held) return
    target.setPointerCapture(e.pointerId)
    scroll = 0
    if (target === pad) {
      fingers.set(e.pointerId, e)
      tapping = fingers.size === 1 && !held
    } else {
      held = e
      tapping = false
      buttons = target === left ? 1 : 2
      report()
    }
  }

  function move(e: PointerEvent) {
    const button = held?.pointerId === e.pointerId
    const previous = button ? held : fingers.get(e.pointerId)
    if (!previous) return
    const dx = Math.round(e.clientX) - Math.round(previous.clientX)
    const dy = Math.round(e.clientY) - Math.round(previous.clientY)
    if ((tapping || (button && previous.type === 'pointerdown')) && Math.hypot(dx, dy) <= slop)
      return
    tapping = false
    if (button) held = e
    else fingers.set(e.pointerId, e)
    if (button || fingers.size === 1) {
      if (dx || dy) report(dx, dy)
    } else if (fingers.size === 2 && !held) {
      scroll -= dy / 2
      const steps = Math.trunc(scroll / scrollStep)
      if (steps) {
        scroll -= steps * scrollStep
        report(0, 0, steps)
      }
    }
  }

  function up(e: PointerEvent) {
    if (held?.pointerId === e.pointerId) {
      held = undefined
      buttons = 0
      report()
    } else {
      const start = fingers.get(e.pointerId)
      if (!start) return
      fingers.delete(e.pointerId)
      if (tapping && Math.hypot(e.clientX - start.clientX, e.clientY - start.clientY) <= slop)
        click(1)
      tapping = false
    }
  }

  function cancel(e: PointerEvent) {
    if (held?.pointerId === e.pointerId || fingers.has(e.pointerId)) reset()
  }

  for (const target of [pad, left, right]) {
    preventNativeSwipe(target, controller.signal)
    target.addEventListener('mousedown', (e) => e.preventDefault(), options)
    target.addEventListener('contextmenu', (e) => e.preventDefault(), options)
    target.addEventListener('pointerdown', down, options)
    target.addEventListener('pointermove', move, options)
    target.addEventListener('pointerup', up, options)
    target.addEventListener('pointercancel', cancel, options)
    target.addEventListener('lostpointercapture', cancel, options)
    target.addEventListener(
      'click',
      (e) => {
        // Keyboard or assistive activation has no pointer sequence.
        if (e.detail || held || fingers.size) return
        grant = control.grant
        click(target === right ? 2 : 1)
      },
      options,
    )
  }
  return () => {
    controller.abort()
    reset()
  }
}
