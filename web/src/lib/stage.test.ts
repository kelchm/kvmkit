import { afterEach, expect, it, vi } from 'vitest'
import { ControlClient } from './control-client'
import { stageInput } from './stage'
import { touchpadInput } from './touchpad'
import type { ControlClientMsg } from './types'

function setup() {
  const sent: ControlClientMsg[] = []
  let socket: Socket
  class Socket {
    static OPEN = 1
    readyState = Socket.OPEN
    onmessage!: (event: { data: string }) => void
    constructor() {
      socket = this
    }
    send(data: string) {
      sent.push(JSON.parse(data))
    }
    close() {}
  }
  vi.stubGlobal('WebSocket', Socket)
  vi.stubGlobal(
    'window',
    Object.assign(new EventTarget(), { location: new URL('https://console.test/') }),
  )
  vi.stubGlobal('document', new EventTarget())
  const stage = Object.assign(new EventTarget(), {
    focus: vi.fn(),
    setPointerCapture: vi.fn(),
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 200, bottom: 200 }),
    querySelector: () => ({
      width: 400,
      getBoundingClientRect: () => ({
        left: 0,
        top: 50,
        width: 200,
        height: 100,
        right: 200,
        bottom: 150,
      }),
    }),
  })
  const element = stage as unknown as HTMLElement
  const pending = vi.fn(),
    error = vi.fn()
  const control: ControlClient = new ControlClient(element, {
    status: vi.fn(),
    signal: vi.fn(),
    online: vi.fn(),
    expired: vi.fn(),
    pending,
    error,
    capture: (owned) => (state.captured = owned),
  })
  const state = {
    control,
    captured: false,
    blocked: false,
    inspecting: false,
    panelOpen: false,
    playable: true,
    relative: false,
    zoom: 'Fit' as const,
    zoomTo: vi.fn(),
    pan: vi.fn(),
  }
  const stop = stageInput(element, () => state)
  const receive = (data: unknown) => socket.onmessage({ data: JSON.stringify(data) })
  function capture(owned = true, owner_generation = 1, reason: string | null = null) {
    receive({ type: 'capture_state', owned, owner_generation, reason })
  }
  function pointer(type: string, init: Partial<PointerEvent & WheelEvent> = {}) {
    const event = Object.assign(new Event(type, { cancelable: true }), {
      pointerId: 1,
      pointerType: 'mouse',
      clientX: 100,
      clientY: 100,
      button: 0,
      buttons: type === 'pointerdown' ? 1 : 0,
      ...init,
    })
    stage.dispatchEvent(event)
    return event
  }
  return { state, control, stage, pointer, capture, receive, sent, pending, error, stop }
}

afterEach(() => {
  vi.unstubAllGlobals()
})

it('consumes the first picture click and keeps focus through compatibility mouse events', () => {
  const { pointer, pending, stage, sent, capture, state } = setup()
  expect(pointer('pointerdown').defaultPrevented).toBe(true)
  expect(pointer('mousedown').defaultPrevented).toBe(true)
  pointer('pointerup')
  expect(stage.focus).toHaveBeenCalledOnce()
  expect(pending).toHaveBeenCalledWith(true)
  pointer('pointerdown')
  capture()
  pointer('pointerup')
  expect(sent).toEqual([{ type: 'acquire_capture' }])
  expect(pending).toHaveBeenLastCalledWith(false)
  pointer('pointerdown')
  pointer('pointerup')
  pointer('dblclick')
  pointer('pointerdown', { button: 2, buttons: 2 })
  pointer('pointerup', { button: 2, clientX: 230 })
  pointer('wheel', { deltaY: 20 })
  expect(sent.slice(1)).toMatchObject([
    { type: 'mouse_abs', buttons: 1 },
    { buttons: 0 },
    { buttons: 2 },
    { buttons: 0, x: 32767 },
    { buttons: 0, wheel: -1 },
  ])
  expect(state.zoomTo).not.toHaveBeenCalled()
})

it('rejects letterbox starts and exits, unowned drags and cancelled clicks', () => {
  const { pointer, sent, state } = setup()
  pointer('pointerdown', { clientY: 49 })
  pointer('pointerup', { clientY: 51 })
  pointer('pointerdown', { clientY: 51 })
  pointer('pointerup', { clientY: 49 })
  pointer('pointerdown')
  pointer('pointermove', { clientX: 110, buttons: 1 })
  pointer('pointerup')
  expect(state.pan).toHaveBeenCalledWith(10, 0)
  pointer('pointerdown')
  pointer('pointercancel')
  pointer('pointerup')
  expect(sent).toEqual([])
})

it('ignores mouse input while blocked', () => {
  const { state, pointer, control, capture, sent } = setup()
  state.blocked = true
  pointer('pointerdown')
  pointer('pointerup')
  control.acquire()
  capture()
  pointer('pointerdown')
  pointer('pointerup')
  pointer('wheel', { deltaY: 1 })
  expect(sent).toEqual([{ type: 'acquire_capture' }])
})

it('keeps physical mouse clicks available with a touch layout', () => {
  const { pointer, sent, state } = setup()
  state.inspecting = true
  pointer('pointerdown')
  pointer('pointerup')
  expect(sent).toEqual([{ type: 'acquire_capture' }])
})

it.each([false, true])('keeps touch gestures local behind the keypad (blocked: %s)', (blocked) => {
  const { pointer, sent, state } = setup()
  state.panelOpen = true
  state.blocked = blocked
  pointer('pointerdown')
  pointer('pointerup')
  pointer('pointerdown', { pointerType: 'touch' })
  pointer('pointermove', { pointerType: 'touch', clientX: 140 })
  pointer('pointerup', { pointerType: 'touch', clientX: 140 })
  expect(state.pan).toHaveBeenCalledWith(40, 0)
  expect(sent).toEqual([])
})

it('keeps taps, pan, pinch and touch cancellation local even with a live grant', () => {
  const { pointer, sent, control, state, capture } = setup()
  const touch = { pointerType: 'touch' }
  pointer('pointerdown', touch)
  pointer('pointerup', touch)
  control.acquire()
  capture()
  pointer('pointerdown', touch)
  pointer('pointermove', { ...touch, clientX: 90 })
  expect(state.pan).toHaveBeenCalledWith(-10, 0)
  pointer('pointerdown', { ...touch, pointerId: 2, clientX: 140 })
  pointer('pointermove', { ...touch, pointerId: 2, clientX: 190 })
  expect(state.zoomTo).toHaveBeenCalledWith(100)
  pointer('pointerup', { ...touch, pointerId: 2 })
  pointer('pointercancel', touch)
  expect(sent).toEqual([{ type: 'acquire_capture' }])
  expect(state.captured).toBe(true)
})

it.each(['pointercancel', 'lostpointercapture', 'signal', 'unmount'])(
  'ends a held press on %s',
  (end) => {
    const { pointer, sent, control, capture, state, stop } = setup()
    state.playable = false
    pointer('pointerdown')
    pointer('pointerup')
    state.playable = true
    control.acquire()
    capture()
    pointer('pointerdown', { clientY: 10 })
    pointer('pointermove', { buttons: 1 })
    pointer('pointerup')
    pointer('pointerdown')
    if (end === 'signal') state.playable = false
    else if (end === 'unmount') stop()
    else pointer(end)
    pointer('pointerup')
    expect(sent).toMatchObject([
      { type: 'acquire_capture' },
      { buttons: 1 },
      { type: 'release_all' },
    ])
  },
)

it.each(['blur', 'pagehide', 'stage blur'])(
  'discards stale grants after %s while pending',
  (end) => {
    const { stage, control, capture, pending, sent, state, error } = setup()
    control.acquire()
    if (end === 'stage blur') stage.dispatchEvent(new Event('blur'))
    else window.dispatchEvent(new Event(end))
    expect(pending.mock.calls).toEqual([[true], [false]])
    control.acquire()
    capture()
    capture(false, 2, 'released')
    expect(state.captured).toBe(false)
    capture(true, 3)
    expect(state.captured).toBe(true)
    expect(error).not.toHaveBeenCalled()
    expect(sent.map((m) => m.type)).toEqual(['acquire_capture', 'release_all', 'acquire_capture'])
  },
)

it('releases held input on genuine blur and ignores later pointer events', () => {
  const { stage, control, capture, pointer, sent } = setup()
  control.acquire()
  capture()
  pointer('pointerdown')
  stage.dispatchEvent(new Event('blur'))
  window.dispatchEvent(new Event('blur'))
  pointer('pointerup')
  expect(sent.map((m) => m.type)).toEqual(['acquire_capture', 'mouse_abs', 'release_all'])
  expect(control.grant).toBeUndefined()
})

it('ends a pending request on server error', () => {
  const { control, receive, pending, error } = setup()
  control.acquire()
  receive({ type: 'error', code: 'busy', message: 'Busy' })
  expect(pending.mock.calls).toEqual([[true], [false]])
  expect(error).toHaveBeenCalledWith('Busy')
  expect(control.grant).toBeUndefined()
})

it.each([true, false])(
  'reports takeover once and never resumes an old drag (status first %s)',
  (first) => {
    const { control, capture, receive, pointer, sent, error } = setup()
    control.acquire()
    capture()
    pointer('pointerdown')
    if (first) receive({ type: 'status', status: { hid: { owner_generation: 2 } } })
    capture(false, 2, 'superseded')
    expect(control.grant).toBeUndefined()
    expect(error).toHaveBeenCalledOnce()
    control.acquire()
    capture(true, 3)
    pointer('pointermove', { buttons: 1 })
    pointer('pointerup')
    expect(sent.map((m) => m.type)).toEqual(['acquire_capture', 'mouse_abs', 'acquire_capture'])
    expect(control.grant).toBe(3)
  },
)

it('keeps a held button with the surface that started the drag', () => {
  const { state, pointer, capture, control, sent } = setup()
  state.relative = true
  control.acquire()
  capture()
  const surface = () =>
    Object.assign(new EventTarget(), { setPointerCapture: vi.fn() }) as unknown as HTMLElement
  const left = surface()
  const stop = touchpadInput(surface(), left, surface(), control)
  function touch(type: string, clientX = 0) {
    left.dispatchEvent(
      Object.assign(new Event(type), { pointerId: 2, button: 0, clientX, clientY: 0 }),
    )
  }
  touch('pointerdown')
  pointer('pointermove')
  pointer('wheel', { deltaY: -1 })
  pointer('pointerdown')
  touch('pointerup')
  pointer('pointermove', { buttons: 1 })
  pointer('pointerup')
  expect(sent.slice(1)).toMatchObject([{ buttons: 1 }, { buttons: 0 }])

  pointer('pointerdown')
  touch('pointerdown')
  pointer('pointerup')
  touch('pointermove', 12)
  touch('pointerup')
  expect(sent.slice(3)).toMatchObject([{ buttons: 1 }, { buttons: 0 }])
  stop()
})
