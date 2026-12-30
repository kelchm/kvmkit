import type {
  Capabilities,
  MediaImageInfo,
  MediaStatus,
  SessionInfo,
  SwitchState,
  SystemStatus,
  VideoStatus,
} from './types'

const marker = 'X-KVMKit-Request'
export type ApiErrorCode =
  | 'auth_not_configured'
  | 'totp_required'
  | 'rate_limited'
  | 'forbidden'
  | 'auth_config_invalid'
  | 'invalid_credentials'
  | 'internal_error'
  | 'no_hdmi_signal'
  | 'conflict'
  | 'invalid_argument'
  | 'unsupported'
  | 'pending_neutral'
  | 'hid_timeout'
  | 'hid_disconnected'
  | 'io_error'
  | 'csrf_rejected'
  | 'origin_mismatch'
  | 'origin_required'
  | 'invalid_sdp'
  | 'sdp_too_large'
  | 'webrtc_capacity_exceeded'
  | 'webrtc_negotiation_failed'
  | 'http_error'

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: ApiErrorCode,
    message: string,
  ) {
    super(message)
  }
}
function failure(status: number, body?: { code?: ApiErrorCode; message?: string }) {
  return new ApiError(
    status,
    body?.code ?? 'http_error',
    body?.message ?? 'Request failed (' + status + ')',
  )
}
async function request<T>(
  path: string,
  method = 'GET',
  body?: object,
  signal?: AbortSignal,
): Promise<T> {
  const headers = new Headers()
  if (method !== 'GET') headers.set(marker, '1')
  if (body) headers.set('Content-Type', 'application/json')
  const response = await fetch('/api/' + path, {
    method,
    headers,
    credentials: 'same-origin',
    mode: 'same-origin',
    redirect: 'error',
    // WebKit sends Origin: null on same-origin mutations under no-referrer.
    // Send only the origin, never the console path or query string.
    referrerPolicy: method === 'GET' ? 'no-referrer' : 'strict-origin',
    body: JSON.stringify(body),
    signal,
  })
  if (!response.ok) throw failure(response.status, await response.json().catch(() => undefined))
  if (response.status === 204 || response.status === 202) return undefined as T
  return path === 'snapshot' ? ((await response.blob()) as T) : response.json()
}
export const getSession = () => request<SessionInfo>('auth/session')
export const login = (password: string, totp_code?: string) =>
  request<SessionInfo>('auth/login', 'POST', { password, totp_code })
export const logout = () => request<void>('auth/logout', 'POST')
export const getCapabilities = () => request<Capabilities>('capabilities')
export const getStatus = () => request<SystemStatus>('status')
export const fetchSnapshotBlob = () => request<Blob>('snapshot')
export const switchPort = (port: number) => request<SwitchState>('switch/' + port, 'POST')
export const releaseAllKeys = () => request<void>('hid/release', 'POST')
export const sendKeyCombo = (keys: string[]) => request<void>('hid/key', 'POST', { keys })
export const startPaste = (text: string, delay_ms = 35) =>
  request<void>('hid/paste', 'POST', { text, delay_ms })
export const startBiosHold = (key: string, duration_secs: number) =>
  request<void>('hid/hold', 'POST', { key, duration_secs })
export const cancelHidJob = () => request<void>('hid/job', 'DELETE')
export const forceIdr = () => request<void>('video/idr', 'POST')
export const configureVideo = (config: Partial<Pick<VideoStatus, 'bitrate_cap_kbps' | 'max_fps'>>) =>
  request<VideoStatus>('video/config', 'PATCH', config)
export const setEdid = (mode: string) => request<VideoStatus>('display/edid', 'POST', { mode })
export const simulateSignal = (present: boolean) =>
  request<VideoStatus>('display/simulate-signal', 'POST', { present })
export const reconnectUsb = () => request<void>('usb/reconnect', 'POST')
export const listMedia = () => request<MediaStatus>('media')
export const attachMedia = (name: string) => request<MediaStatus>('media/attach', 'POST', { name })
export const detachMedia = () => request<MediaStatus>('media/detach', 'POST')
export const deleteMedia = (name: string) =>
  request<MediaStatus>('media/' + encodeURIComponent(name), 'DELETE')
export const postWebRtcOffer = (sdp: string, signal?: AbortSignal) =>
  request<{ sdp: string }>('webrtc/offer', 'POST', { sdp }, signal)

export function uploadMedia(file: File, progress: (fraction: number) => void, signal: AbortSignal) {
  return new Promise<MediaImageInfo>((resolve, reject) => {
    signal.throwIfAborted()
    const xhr = new XMLHttpRequest()
    const abort = () => xhr.abort()
    // XHR includes same-origin cookies by default. Never enable cross-origin credentials.
    xhr.open('POST', '/api/media/upload?name=' + encodeURIComponent(file.name))
    xhr.setRequestHeader(marker, '1')
    xhr.responseType = 'json'
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) progress(e.loaded / e.total)
    }
    xhr.onload = () =>
      xhr.status === 201 ? resolve(xhr.response) : reject(failure(xhr.status, xhr.response))
    xhr.onerror = () => reject(new Error('Upload failed'))
    xhr.onabort = () => reject(signal.reason)
    xhr.onloadend = () => signal.removeEventListener('abort', abort)
    signal.addEventListener('abort', abort, { once: true })
    xhr.send(file)
  })
}
