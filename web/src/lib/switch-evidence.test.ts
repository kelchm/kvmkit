import { it, expect } from 'vitest'
import { evidence } from './switch-evidence'
import type { SwitchEvidence } from './types'
const cases: Record<SwitchEvidence, string> = {
  idle: 'No request yet',
  sending: 'Sending',
  watching_video: 'Watching video',
  video_returned: 'Video returned',
  video_detected: 'Video detected',
  video_changed: 'Video changed',
  no_transition_observed: 'No transition observed',
  timeout: 'Timed out',
}
for (const value of Object.keys(cases) as SwitchEvidence[]) {
  it(value, () => {
    const state = evidence(value, false)
    expect(state.label).toBe(cases[value])
    expect(state.explanation).toContain('no port readback')
    expect(state.warning).toBe(['no_transition_observed', 'timeout'].includes(value))
    expect(state.busy).toBe(['sending', 'watching_video'].includes(value))
  })
}

it('does not call a previous request idle after its observation is interrupted', () => {
  const state = evidence('idle', false, 3)
  expect(state.label).toBe('Observation interrupted')
  expect(state.warning).toBe(true)
})
