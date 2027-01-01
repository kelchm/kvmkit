import type { SwitchEvidence } from './types'
const labels: Record<SwitchEvidence, string> = {
  idle: 'No request yet',
  sending: 'Sending',
  watching_video: 'Watching video',
  video_returned: 'Video returned',
  video_detected: 'Video detected',
  video_changed: 'Video changed',
  no_transition_observed: 'No transition observed',
  timeout: 'Timed out',
}
export function evidence(value: SwitchEvidence, readback: boolean, last?: number | null) {
  return {
    label: value === 'idle' && last != null ? 'Observation interrupted' : labels[value],
    warning: value === 'timeout' || value === 'no_transition_observed',
    busy: value === 'sending' || value === 'watching_video',
    explanation: readback
      ? 'Last request and video activity'
      : 'Last request only. This switch has no port readback.',
  }
}
