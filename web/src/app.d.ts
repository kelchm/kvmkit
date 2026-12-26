// Plain tsc sees only the entry point. svelte-check compiles the component tree.
declare module '*/App.svelte' {
  import type { Component } from 'svelte'
  const App: Component
  export default App
}
