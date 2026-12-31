// Wire types from kvmkit-core::protocol and kvmkitd::api.
export interface Capabilities {
  appliance_name: string
  board_id: string
  transports: string[]
  has_audio: boolean
  has_virtual_media: boolean
  media_read_only: boolean
  has_edid: boolean
  has_atx: boolean
  has_usb_reconnect: boolean
  switch_ports: { port: number; name: string }[]
  switch_has_readback: boolean
  mock_mode: boolean
}
export interface VideoStatus {
  signal: boolean
  width: number
  height: number
  fps: number
  bitrate_kbps: number
  bitrate_cap_kbps: number
  max_fps: number
  edid_mode: string
}
export type CaptureEvent =
  | { type: 'signal_lost' }
  | ({ type: 'signal_locked' } & Mode)
  | ({ type: 'mode_changed'; prev_width: number; prev_height: number } & Mode)
type Mode = Pick<VideoStatus, 'width' | 'height' | 'fps'>
export type SwitchEvidence =
  | 'idle'
  | 'sending'
  | 'watching_video'
  | 'video_returned'
  | 'video_detected'
  | 'video_changed'
  | 'no_transition_observed'
  | 'timeout'
export interface SwitchState {
  configured: boolean
  has_readback: boolean
  last_requested_port: number | null
  last_requested_name: string | null
  pending_port: number | null
  evidence: SwitchEvidence
  detail: string
}
export interface ActiveJobStatus {
  kind: 'paste' | 'bios_hold' | 'switch' | 'usb_reconnect'
  label: string
  progress: number
  total: number
  remaining_ms: number | null
}
export interface HidStatus {
  udc_state: string
  pending_neutral: boolean
  held_modifiers: string[]
  active_job: ActiveJobStatus | null
  owner_generation: number
  write_stalls_total: number
}
export interface MediaImageInfo {
  name: string
  size_bytes: number
  attached: boolean
  read_only: boolean
}
export interface MediaStatus {
  enabled: boolean
  attached_image: string | null
  read_only: boolean
  usb_class: string
  free_bytes: number
  min_free_bytes: number
  upload_in_progress: boolean
  images: MediaImageInfo[]
}
export interface OsStatus {
  kvmkit_version?: string | null
  image_id?: string | null
  nixos_build_id?: string | null
  build_id: string
  kernel_release: string
  active_slot: string
  committed: boolean
  dm_verity: string
  soc_temp_mc: number | null
  mem_used_mib: number
  mem_total_mib: number
  tls_expiry_rfc3339: string | null
}
export interface AuditEntry {
  timestamp_rfc3339: string
  event: string
}
export interface SystemStatus {
  appliance_name: string
  board_id: string
  video: VideoStatus
  switch: SwitchState
  hid: HidStatus
  media: MediaStatus
  os: OsStatus
  viewers_direct: number
  viewers_webrtc: number
  audit_log: AuditEntry[]
}
export type ControlClientMsg =
  | { type: 'acquire_capture' | 'release_all' }
  | { type: 'key'; code: string; down: boolean; modifiers: number }
  | { type: 'key_combo'; keys: string[] }
  | { type: 'mouse_abs'; x: number; y: number; buttons: number; wheel: number }
  | { type: 'mouse_rel'; dx: number; dy: number; buttons: number; wheel: number }
  | { type: 'ping'; seq: number }
export type ControlServerMsg =
  | { type: 'hello'; conn_id: number; owner_generation: number; status: SystemStatus }
  | { type: 'status'; status: SystemStatus }
  | { type: 'capture_state'; owned: boolean; owner_generation: number; reason: string | null }
  | { type: 'capture_event'; event: CaptureEvent }
  | { type: 'error'; code: string; message: string }
  | { type: 'pong'; seq: number }
export interface SessionInfo {
  authenticated: boolean
  configured: boolean
  totp_required: boolean
  scope?: 'readonly' | 'console' | 'admin'
  principal?: string
}
export interface BinaryVideoHeader {
  magic: 'KVMV'
  version: 1
  flags: number
  pts_us: bigint
  width: number
  height: number
  payload_len: number
}
export interface BinaryVideoFrame extends BinaryVideoHeader {
  payload: Uint8Array<ArrayBuffer>
}
