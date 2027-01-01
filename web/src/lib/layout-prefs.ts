const key = 'kvmkit.layout.v1'
export const shortcuts = {
  media: 'Virtual media',
  fullscreen: 'Fullscreen',
  snapshot: 'Snapshot',
  scale: 'Scale',
  keys: 'Keys',
}
export type Shortcut = keyof typeof shortcuts
export const shortcutKeys = Object.keys(shortcuts) as Shortcut[]
export interface Layout {
  switch: 'dropdown' | 'bar' | 'hidden'
  status: 'standard' | 'minimal' | 'hidden'
  dark: boolean
  detail: boolean
  visible: Record<Shortcut, boolean>
}
export function defaults(): Layout {
  return {
    switch: 'dropdown',
    status: 'standard',
    dark: true,
    detail: true,
    visible: {
      media: true,
      fullscreen: true,
      snapshot: true,
      scale: true,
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
    if (typeof data.detail === 'boolean') layout.detail = data.detail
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
