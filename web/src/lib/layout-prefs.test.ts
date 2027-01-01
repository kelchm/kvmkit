import { it, expect, vi, afterEach, beforeEach } from 'vitest'
import { defaults, saveLayout, readLayout, resetLayout } from './layout-prefs'
beforeEach(() => {
  const values = new Map()
  vi.stubGlobal('localStorage', {
    getItem: values.get.bind(values),
    setItem: values.set.bind(values),
    removeItem: values.delete.bind(values),
  })
})
afterEach(() => {
  vi.unstubAllGlobals()
})
it('starts with full chrome, saves and resets', () => {
  const layout = readLayout()
  expect(layout).toMatchObject({ switch: 'dropdown', status: 'standard', dark: true })
  layout.visible.keys = false
  layout.status = 'minimal'
  layout.detail = false
  layout.switch = 'bar'
  saveLayout(layout)
  expect(readLayout()).toEqual(layout)
  expect(resetLayout()).toEqual(defaults())
  expect(localStorage.getItem('kvmkit.layout.v1')).toBeUndefined()
})
it('sanitizes fields independently and survives storage denial', () => {
  localStorage.setItem('kvmkit.layout.v1', '{')
  expect(readLayout()).toEqual(defaults())
  localStorage.setItem(
    'kvmkit.layout.v1',
    JSON.stringify({ switch: 42, status: 'bogus', dark: 1, visible: { media: false, focus: 'no' } }),
  )
  expect(readLayout()).toEqual({ ...defaults(), visible: { ...defaults().visible, media: false } })
  vi.stubGlobal('localStorage', undefined)
  saveLayout(defaults())
  expect(readLayout()).toEqual(defaults())
})
