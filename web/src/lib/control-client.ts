import { getSession } from './api'
import { keyMessage, type PointerMessage } from './hid-input'
import type { ControlClientMsg, ControlServerMsg, SystemStatus, CaptureEvent } from './types'

type PointerSource = 'stage' | 'touchpad'
interface Events {
  status: (status: SystemStatus) => void
  capture: (owned: boolean) => void
  pending: (value: boolean) => void
  signal: (event: CaptureEvent) => void
  error: (message: string) => void
  online: (connected: boolean) => void
  expired: () => void
}
export class ControlClient {
  private socket?: WebSocket
  private generation?: number
  private requested = false
  private pendingReleases = 0
  private modifiers = 0
  private dragOwner?: PointerSource
  private delay = 500
  private retry?: number
  private heartbeat?: number
  private lastActivity = 0
  private seq = 0
  private listeners = new AbortController()

  constructor(
    private stage: HTMLElement,
    private events: Events,
  ) {
    const options = { signal: this.listeners.signal }
    window.addEventListener('blur', this.release, options)
    window.addEventListener('pagehide', this.release, options)
    document.addEventListener(
      'visibilitychange',
      () => {
        if (document.hidden) this.release()
      },
      options,
    )
    stage.addEventListener('blur', this.release, options)
    stage.addEventListener('keydown', this.key, options)
    stage.addEventListener('keyup', this.key, options)
    this.connect()
  }
  private connect = () => {
    const url = new URL('/api/ws/control', window.location.href)
    url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
    const ws = (this.socket = new WebSocket(url.toString()))
    ws.onmessage = ({ data }) => {
      this.lastActivity = Date.now()
      if (typeof data === 'string') this.receive(JSON.parse(data))
    }
    ws.onclose = async () => {
      clearInterval(this.heartbeat)
      this.clear()
      this.pendingReleases = 0
      this.events.online(false)
      const session = await getSession().catch(() => null)
      if (this.listeners.signal.aborted) return
      if (session && !session.authenticated) return this.events.expired()
      this.retry = window.setTimeout(this.connect, this.delay)
      this.delay = Math.min(this.delay * 2, 10000)
    }
  }
  private receive(msg: ControlServerMsg) {
    switch (msg.type) {
      case 'hello':
        this.delay = 500
        this.lastActivity = Date.now()
        clearInterval(this.heartbeat)
        this.heartbeat = window.setInterval(() => {
          if (Date.now() - this.lastActivity > 35000) {
            this.socket?.close()
            return
          }
          this.send({ type: 'ping', seq: ++this.seq })
        }, 15000)
        this.events.online(true)
        this.events.status(msg.status)
        break
      case 'status':
        if (this.generation !== undefined && msg.status.hid.owner_generation > this.generation)
          this.superseded()
        this.events.status(msg.status)
        break
      case 'capture_state':
        // Messages are ordered on the socket. If capture was requested again before
        // the previous release was acknowledged, only accept the later grant.
        if (this.pendingReleases) {
          if (!msg.owned && msg.reason === 'released') this.pendingReleases--
          break
        }
        if (msg.owned) {
          // A blur may already have queued release_all behind this grant.
          if (this.requested) {
            this.generation = msg.owner_generation
            this.events.pending(false)
            this.events.capture(true)
          }
        } else if (this.generation !== undefined && msg.owner_generation >= this.generation) {
          if (msg.reason === 'superseded') this.superseded()
          else this.clear()
        }
        break
      case 'capture_event':
        this.events.signal(msg.event)
        break
      case 'error':
        this.release()
        this.events.error(msg.message)
        break
      case 'pong':
        break
    }
  }
  private send(msg: ControlClientMsg) {
    if (this.socket?.readyState !== WebSocket.OPEN) return false
    this.socket.send(JSON.stringify(msg))
    return true
  }
  private clear() {
    if (this.requested && this.generation === undefined) this.events.pending(false)
    this.requested = false
    this.generation = undefined
    this.modifiers = 0
    this.dragOwner = undefined
    this.events.capture(false)
  }
  private superseded() {
    this.clear()
    this.events.error('Control ended elsewhere')
  }
  // A gesture may only continue under the grant it started with.
  get grant() {
    return this.socket?.readyState === WebSocket.OPEN ? this.generation : undefined
  }
  acquire() {
    this.stage.focus({ preventScroll: true })
    if (!this.requested && this.send({ type: 'acquire_capture' })) {
      this.requested = true
      this.events.pending(true)
    }
  }
  release = () => {
    if (this.requested && this.send({ type: 'release_all' })) this.pendingReleases++
    this.clear()
  }
  private key = (event: KeyboardEvent) => {
    if (!this.requested) return
    event.preventDefault()
    if (event.shiftKey && event.code === 'Escape') return this.release()
    if (
      (event.code === 'F11' && event.shiftKey) ||
      event.repeat ||
      !event.code ||
      this.generation === undefined
    )
      return
    const msg = keyMessage(event, this.modifiers)
    this.modifiers = msg.modifiers
    this.send(msg)
  }
  combo(keys: string[]) {
    if (!this.send({ type: 'key_combo', keys })) this.events.error('Control disconnected')
  }
  // Button masks describe the entire mouse. A second surface must neither
  // release a held button nor start a drag midway through a rejected press.
  canPoint(source: PointerSource) {
    return this.dragOwner === undefined || this.dragOwner === source
  }
  pointer(msg: PointerMessage, source: PointerSource = 'stage') {
    if (this.generation === undefined || !this.canPoint(source)) return
    if (this.send(msg)) this.dragOwner = msg.buttons ? source : undefined
  }
  close() {
    this.listeners.abort()
    this.release()
    clearInterval(this.heartbeat)
    clearTimeout(this.retry)
    if (this.socket) {
      this.socket.onmessage = this.socket.onclose = null
      this.socket.close()
    }
  }
}
