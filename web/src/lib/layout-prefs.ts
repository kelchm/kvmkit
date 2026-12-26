const key = 'kvmkit.layout.v1'
export const shortcuts = {
  media: 'Virtual media',
  focus: 'Focus',
  fullscreen: 'Fullscreen',
  transport: 'Transport',
  audio: 'Audio',
  snapshot: 'Snapshot',
  scale: 'Scale',
  display: 'Display',
  mouse: 'Mouse',
  capture: 'Capture',
  keys: 'Keys',
}
export type Shortcut = keyof typeof shortcuts
export const shortcutKeys = Object.keys(shortcuts) as Shortcut[]
export interface Layout {
  switch: 'dropdown' | 'bar' | 'hidden'
  status: 'standard' | 'minimal' | 'hidden'
  dark: boolean
  visible: Record<Shortcut, boolean>
}
export function defaults(): Layout {
  return {
    switch: 'dropdown',
    status: 'standard',
    dark: true,
    visible: {
      media: true,
      focus: true,
      fullscreen: true,
      transport: true,
      audio: true,
      snapshot: true,
      scale: true,
      display: true,
      mouse: true,
      capture: true,
      keys: true,
    },
  }
}
export function readLayout(): Layout {
  const layout = defaults()
  try {
    const data = JSON.parse(localStorage.getItem(key) ?? '{}')
    if (data.switch === 'hidden' || data.switch === 'bar') layout.switch = data.switch
    if (data.status === 'hidden' || data.status === 'minimal') layout.status = data.status
    if (typeof data.dark === 'boolean') layout.dark = data.dark
    for (const name of shortcutKeys) {
      if (typeof data.visible?.[name] === 'boolean') layout.visible[name] = data.visible[name]
    }
  } catch {
    /* Storage may be unavailable or contain invalid JSON. */
  }
  return layout
}
export function saveLayout(layout: Layout) {
  try {
    localStorage.setItem(key, JSON.stringify(layout))
  } catch {
    /* Session only. */
  }
}
export function resetLayout() {
  try {
    localStorage.removeItem(key)
  } catch {
    /* Session only. */
  }
  return defaults()
}
export function visible(layout: Layout, name: Shortcut) {
  if (!layout.visible[name]) return false
  if (['media', 'fullscreen', 'focus'].includes(name)) return true
  return (
    layout.status === 'standard' || (layout.status === 'minimal' && ['capture', 'keys'].includes(name))
  )
}
