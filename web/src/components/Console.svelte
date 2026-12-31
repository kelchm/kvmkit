<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import type { SystemStatus, Capabilities } from '../lib/types'
  import * as api from '../lib/api'
  import { ControlClient } from '../lib/control-client'
  import { evidence } from '../lib/switch-evidence'
  import { visible, type Layout, type Shortcut } from '../lib/layout-prefs'
  import { videoRect, type Scale } from '../lib/hid-input'
  import { stageInput } from '../lib/stage'
  import Icon from './Icon.svelte'
  import Keys from './Keys.svelte'
  import Media from './Media.svelte'
  import Display from './Display.svelte'
  import System from './System.svelte'
  import Video from './Video.svelte'

  let {
    initial,
    caps,
    layout = $bindable(),
    signedOut,
  }: {
    initial: SystemStatus
    caps: Capabilities
    layout: Layout
    signedOut: () => void
  } = $props()
  const titles = { system: 'System', media: 'Virtual media', display: 'Display & layout', keys: 'Keys' }
  type Drawer = keyof typeof titles
  type Menu = 'view' | 'ports' | 'evidence' | 'transport' | 'scale' | 'mouse'
  let status = $state(untrack(() => initial))
  let drawer = $state<Drawer>(),
    menu = $state<Menu>()
  let customize = $state(false),
    paste = $state(false),
    focused = $state(false)
  let error = $state(''),
    online = $state(false),
    captured = $state(false),
    relative = $state(false)
  let sticky = $state<string[]>([])
  let stage: HTMLButtonElement
  let control: ControlClient
  let width = $state(0),
    height = $state(0)
  let zoom = $state<Scale>('Fit'),
    pan = $state({ x: 0, y: 0 })
  let transport = $state(untrack(() => (caps.transports.includes('direct') ? 'direct' : 'webrtc')))
  let allowInitialFallback = true
  let videoError = $state('')
  let muted = $state(true),
    ready = $state(false),
    restart = $state(0)
  let stats = $state({ mbps: 0, fps: 0 })
  let uploadController: AbortController | undefined
  let progress = $state<number | null>(null)
  let requesting = $state(false)
  let dismissed = $state(false)

  let sw = $derived(status.switch)
  let result = $derived(evidence(sw.evidence, caps.switch_has_readback))
  let port = $derived(sw.pending_port ?? sw.last_requested_port)
  let portName = $derived(
    caps.switch_ports.find((p) => p.port === port)?.name ?? sw.last_requested_name ?? 'Select port',
  )
  let job = $derived(status.hid.active_job)
  let blocked = $derived(!online || !!job || requesting || result.busy)
  let signal = $derived(status.video.signal)
  let fault = $derived(!result.busy && (!signal || (result.warning && !dismissed)))
  let rect = $derived(
    videoRect({ width, height }, signal ? status.video : { width: 1, height: 1 }, zoom, pan),
  )
  let attached = $derived(!!status.media.attached_image)
  const isSticky = (key: string) => key === 'Alt' || key === 'Ctrl'
  const show = (name: Shortcut) => visible(layout, name)

  function report(e: unknown) {
    if (e instanceof api.ApiError && e.status === 401) return signedOut()
    error = e instanceof Error ? e.message : 'Request failed'
  }
  async function run(action: () => Promise<unknown>) {
    error = ''
    try {
      await action()
    } catch (e) {
      report(e)
    }
  }
  function open(panel: Drawer, extra = false) {
    control.release()
    menu = undefined
    drawer = drawer === panel && !extra ? undefined : panel
    customize = panel === 'display' && extra
    paste = panel === 'keys' && extra
  }
  function focus() {
    control.release()
    menu = drawer = undefined
    focused = !focused
  }
  function fullscreen() {
    menu = undefined
    void run(() =>
      document.fullscreenElement
        ? document.exitFullscreen()
        : document.documentElement.requestFullscreen(),
    )
  }
  function signOut() {
    menu = undefined
    control.release()
    void run(async () => {
      await api.logout()
      signedOut()
    })
  }
  function hotkey(event: KeyboardEvent) {
    if (event.shiftKey && event.code === 'F11') {
      event.preventDefault()
      if (!event.repeat) focus()
    } else if (event.code === 'Escape' && !event.defaultPrevented) {
      if (menu) menu = undefined
      else if (drawer) drawer = undefined
      else if (focused) focus()
    }
  }
  function release() {
    sticky = []
    control.release()
    void run(api.releaseAllKeys)
  }
  function toggle(key: string) {
    sticky = sticky.includes(key) ? sticky.filter((k) => k !== key) : [...sticky, key]
  }
  function combo(keys: string[]) {
    if (blocked) return
    control.combo([...new Set([...sticky, ...keys])])
    sticky = []
  }
  function scale(value: Scale) {
    zoom = value
    pan = { x: 0, y: 0 }
    menu = undefined
  }
  async function request(port: number) {
    if (blocked) return
    menu = undefined
    dismissed = false
    control.release()
    sticky = []
    requesting = true
    await run(() => api.switchPort(port))
    requesting = false
  }
  async function upload(file: File) {
    const controller = (uploadController = new AbortController())
    progress = 0
    try {
      return (await api.uploadMedia(file, (p) => (progress = p), controller.signal)).name
    } catch (e) {
      if (!controller.signal.aborted) report(e)
    } finally {
      progress = null
      uploadController = undefined
    }
  }
  function snapshot() {
    menu = undefined
    void run(async () => {
      const url = URL.createObjectURL(await api.fetchSnapshotBlob())
      const link = document.createElement('a')
      link.href = url
      link.download = 'snapshot.png'
      link.click()
      setTimeout(() => URL.revokeObjectURL(url), 1000)
    })
  }
  function selectTransport(value: string) {
    menu = undefined
    muted = true
    allowInitialFallback = false
    transport = value
    videoError = ''
    error = ''
    restart++
  }
  function fallback(played: boolean) {
    if (allowInitialFallback && !played && caps.transports.includes('webrtc')) selectTransport('webrtc')
    else videoError = played ? 'Direct video stopped.' : 'Direct video unavailable.'
  }
  function videoFailed(e: unknown) {
    if (e instanceof api.ApiError && e.status === 401) return signedOut()
    videoError = e instanceof Error ? e.message : 'Video unavailable'
  }
  function audio() {
    menu = undefined
    if (transport !== 'webrtc') selectTransport('webrtc')
    muted = !muted
  }
  function retry() {
    if (result.warning && sw.last_requested_port && (signal || sw.evidence === 'timeout'))
      void request(sw.last_requested_port)
    else {
      allowInitialFallback = false
      videoError = ''
      restart++
      void run(api.forceIdr)
    }
  }

  onMount(() => {
    control = new ControlClient(stage, {
      status: (next) => {
        if (next.switch.pending_port !== null) dismissed = false
        status = next
      },
      signal: (event) => {
        status.video.signal = event.type !== 'signal_lost'
        if (event.type !== 'signal_lost')
          Object.assign(status.video, { width: event.width, height: event.height, fps: event.fps })
      },
      capture: (value) => (captured = value),
      online: (value) => (online = value),
      error: (message) => (error = message),
      expired: signedOut,
    })
    const stop = stageInput(stage, () => ({
      control,
      captured,
      blocked,
      relative,
      zoom,
      zoomTo: (value) => {
        zoom = value
        if (value === 'Fit') scale(value)
      },
      pan: (x, y) => {
        pan = {
          x: rect.left + (rect.width - width) / 2 + x,
          y: rect.top + (rect.height - height) / 2 + y,
        }
      },
    }))
    return () => {
      stop()
      control.close()
      uploadController?.abort()
    }
  })
  let anchor = $state<DOMRect>()
  function popup(event: MouseEvent, name: Menu) {
    if (!(event.currentTarget as Element).closest('#popup'))
      anchor = (event.currentTarget as Element).getBoundingClientRect()
    menu = menu === name ? undefined : name
  }
  function place(node: HTMLElement) {
    if (!anchor) return
    const below = anchor.y < window.innerHeight / 2
    node.style.maxHeight = (below ? window.innerHeight - anchor.bottom - 14 : anchor.top - 14) + 'px'
    node.style.left =
      Math.max(
        8,
        Math.min(
          window.innerWidth - node.offsetWidth - 8,
          anchor.x + (anchor.width - node.offsetWidth) / 2,
        ),
      ) + 'px'
    node.style[below ? 'top' : 'bottom'] =
      (below ? anchor.bottom + 6 : window.innerHeight - anchor.top + 6) + 'px'
    node.focus({ preventScroll: true })
  }
  function outside(e: Event) {
    if (menu && e.target instanceof Element && !e.target.closest('#popup,[aria-expanded]'))
      menu = undefined
  }
</script>

<svelte:window onkeydown={hotkey} onpointerdown={outside} onresize={() => (menu = undefined)} />
{#snippet chevron()}<Icon name="down" size={12} />{/snippet}
{#snippet ports()}
  {#each caps.switch_ports as p}
    <button
      class="port"
      title={p.name}
      aria-label={'Port ' + p.port + ' ' + p.name}
      aria-current={port === p.port}
      disabled={blocked}
      onclick={() => request(p.port)}
    >
      <b>{p.port}</b><span class="truncate">{p.name}</span>
    </button>
  {/each}
{/snippet}
{#snippet captureButton()}
  <button
    id="capture"
    onmousedown={(e) => {
      if (captured) e.preventDefault()
    }}
    disabled={blocked && !captured}
    aria-pressed={captured}
    title="Release with Shift+Escape"
    onclick={() => {
      menu = undefined
      if (captured) control.release()
      else control.acquire()
    }}
  >
    <Icon name="capture" />{captured ? 'Captured' : 'Capture off'}
  </button>
{/snippet}
{#snippet streamButtons(hidden: boolean)}
  {#if show('transport') !== hidden}
    <button
      id="transport"
      aria-label="Transport"
      aria-expanded={menu === 'transport'}
      onclick={(e) => popup(e, 'transport')}
    >
      {transport === 'direct' ? 'Direct' : 'WebRTC'}{@render chevron()}
    </button>
  {/if}
  {#if caps.has_audio && show('audio') !== hidden}
    <button id="audio" aria-label="Audio" title="Audio via WebRTC" aria-pressed={!muted} onclick={audio}>
      <Icon name={muted ? 'muted' : 'audio'} /><span>Audio</span>
    </button>
  {/if}
  {#if show('snapshot') !== hidden}
    <button id="snap" aria-label="Snapshot" title="Download PNG" disabled={!signal} onclick={snapshot}>
      <Icon name="snapshot" /><span>Snapshot</span>
    </button>
  {/if}
  {#if show('scale') !== hidden}
    <button
      id="zoom"
      aria-label="Scale"
      aria-expanded={menu === 'scale'}
      onclick={(e) => popup(e, 'scale')}
    >
      <Icon name="zoom" />{zoom === 'Fit' ? zoom : zoom + '%'}{@render chevron()}
    </button>
  {/if}
  {#if show('display') !== hidden}<button
      id="displayBtn"
      aria-expanded={drawer === 'display'}
      onclick={() => open('display')}
    >
      <Icon name="display" />Display
    </button>{/if}
{/snippet}
{#snippet inputButtons(hidden: boolean)}
  {#if show('mouse') !== hidden}
    <button
      id="mouse"
      aria-label="Mouse mode"
      aria-expanded={menu === 'mouse'}
      onclick={(e) => popup(e, 'mouse')}
    >
      <Icon name="mouse" />{relative ? 'Relative' : 'Absolute'}{@render chevron()}
    </button>
  {/if}
  {#if show('capture') !== hidden}{@render captureButton()}{/if}
  {#if show('keys') !== hidden}<button
      id="keysBtn"
      aria-expanded={drawer === 'keys'}
      onclick={() => open('keys')}
    >
      <Icon name="keys" />Keys
    </button>{/if}
{/snippet}

{#if !focused}
  <header>
    <div id="appliance" class="group">
      <button
        id="systemBtn"
        aria-label={'System · ' + caps.appliance_name}
        title={caps.appliance_name}
        aria-expanded={drawer === 'system'}
        onclick={() => open('system')}
      >
        <Icon name="system" size={20} /><span class="truncate">{caps.appliance_name}</span><span
          class="compact"
        >
          System
        </span>
      </button>
      {#if caps.has_virtual_media && show('media')}
        <i></i><button
          id="mediaBtn"
          aria-label="Virtual media"
          class={{ selected: attached }}
          aria-expanded={drawer === 'media'}
          onclick={() => open('media')}
        >
          <Icon name="media" /><span>Virtual media</span><span class="compact">Media</span>
        </button>
      {/if}
    </div>
    {#if caps.switch_ports.length && layout.switch !== 'hidden'}
      <div id="switcher">
        <button
          id="picker"
          title={'Last request · ' + portName}
          aria-label="Choose port"
          disabled={blocked}
          aria-expanded={menu === 'ports'}
          onclick={(e) => popup(e, 'ports')}
        >
          <b id="portNum">{port ?? '–'}</b><span id="portName" class="truncate">
            {portName}
          </span>{@render chevron()}
        </button>
        <i></i>
        <button
          id="evidence"
          class={{ warn: result.warning }}
          title={result.explanation}
          aria-expanded={menu === 'evidence'}
          onclick={(e) => popup(e, 'evidence')}
        >
          <span id="result" class="truncate">{result.label}</span><Icon name="info" size={14} />
        </button>
      </div>
    {/if}
    <div id="viewport" class="group">
      {#if show('focus')}<button id="focus" onclick={focus} title="Shift+F11">
          <Icon name="focus" />Focus
        </button>{/if}
      <button id="more" aria-expanded={menu === 'view'} onclick={(e) => popup(e, 'view')}>
        <Icon name="view" />View{@render chevron()}
      </button>
      {#if show('fullscreen')}<i></i><button aria-label="Fullscreen" class="icon" onclick={fullscreen}>
          <Icon name="full" />
        </button>{/if}
    </div>
  </header>
  {#if caps.switch_ports.length && layout.switch === 'bar'}<nav id="ports" aria-label="Ports">
      {@render ports()}
    </nav>{/if}
{/if}

<main>
  <div class="surface">
    <button
      id="stage"
      class={{ captured }}
      aria-label="Remote console"
      aria-pressed={captured}
      bind:this={stage}
      bind:clientWidth={width}
      bind:clientHeight={height}
      onclick={(e) => {
        if (e.detail === 0 && !blocked) control.acquire()
      }}
    >
      {#key restart}
        <Video
          direct={transport === 'direct'}
          {signal}
          hasAudio={caps.has_audio}
          {muted}
          {rect}
          stats={(value) => (stats = value)}
          failed={videoFailed}
          {fallback}
          bind:ready
        />
      {/key}
      {#if !signal || !ready}
        <span id="blank">
          <Icon name="blank" size={34} />{!signal ? 'No HDMI signal' : videoError ? 'Video unavailable' : 'Connecting video…'}
        </span>
      {/if}
    </button>
    <div class="overlay">
      {#if videoError || error || !online || fault || job || status.hid.held_modifiers.length || status.hid.pending_neutral}
        <div id="alerts" role="status">
          {#if !online}<span>Control disconnected</span>{/if}
          {#if videoError}
            <div>
              {videoError}
              {#if transport === 'webrtc' && caps.transports.includes('direct')}
                <button onclick={() => selectTransport('direct')}>Try Direct</button>
              {:else}
                <button onclick={() => selectTransport(transport)}>Retry video</button>
              {/if}
            </div>
          {/if}
          {#if error}<div>
              {error}<button aria-label="Dismiss" onclick={() => (error = '')}>
                <Icon name="close" />
              </button>
            </div>{/if}
          {#if fault}
            <div>
              {signal ? result.label : 'No HDMI signal'}<button disabled={blocked} onclick={retry}>
                Retry
              </button>
              {#if signal}<button aria-label="Dismiss switch warning" onclick={() => (dismissed = true)}>
                  <Icon name="close" />
                </button>{/if}
            </div>
          {/if}
          {#if job}
            <div id="jobPill">
              {#if job.kind === 'paste'}Paste {job.progress} / {job.total}
              {:else if job.kind === 'bios_hold'}BIOS hold · {Math.ceil((job.remaining_ms ?? 0) / 1000)} s
              {:else}{job.label}{/if}
              {#if job.kind === 'paste' || job.kind === 'bios_hold'}
                <progress value={job.progress} max={job.total}></progress>
                <button onclick={() => run(api.cancelHidJob)}>Cancel</button>
              {/if}
            </div>
          {/if}
          {#if status.hid.held_modifiers.length || status.hid.pending_neutral}
            <div>
              {status.hid.pending_neutral
                ? 'Release pending'
                : status.hid.held_modifiers.join(' + ')}<button onclick={release}>Release all</button>
            </div>
          {/if}
        </div>
      {/if}
      {#if focused}<button id="exitFocus" onclick={focus}>Exit focus <kbd>Shift+F11</kbd></button>{/if}
    </div>
  </div>
  {#if drawer}
    <aside id="drawer" class={{ left: drawer !== 'keys' }} aria-label={titles[drawer]}>
      <div class="bar row">
        <h2>{titles[drawer]}</h2>
        <button class="icon" aria-label="Close drawer" onclick={() => (drawer = undefined)}>
          <Icon name="close" />
        </button>
      </div>
      {#if drawer === 'keys'}
        <Keys {paste} {sticky} {toggle} {combo} {blocked} {release} {run} />
      {:else if drawer === 'display'}
        <Display {caps} {status} bind:layout bind:customize {focus} {run} {blocked} />
      {:else if drawer === 'media'}
        <Media
          media={status.media}
          {run}
          {blocked}
          {upload}
          {progress}
          cancel={() => uploadController?.abort()}
        />
      {:else}
        <System {status} {signOut} />
      {/if}
    </aside>
  {/if}
</main>

{#if !focused}
  {#if layout.status !== 'hidden'}
    <footer class={{ minimal: layout.status === 'minimal' }}>
      <div class="group" id="stream">
        <div class="statline" title={stats.fps.toFixed(1) + ' fps'}>
          <span class={{ dot: true, off: !signal || !ready }}></span>
          <span id="mode">
            {signal
              ? status.video.width + '×' + status.video.height + ' · ' + status.video.fps + ' Hz'
              : 'No signal'}
          </span>
          <span id="rate">{signal ? stats.mbps.toFixed(1) : '–'} Mbps</span>
        </div>
        {@render streamButtons(false)}
      </div>
      <div class="group" id="input">{@render inputButtons(false)}</div>
    </footer>
  {/if}
  <nav id="thumb" aria-label="Thumb keyboard">
    {#each [['Esc', 'Esc'], ['Tab', 'Tab'], ['Ctrl', 'Ctrl'], ['Alt', 'Alt'], ['Backspace', '⌫'], ['Paste', 'Paste'], ['ArrowLeft', '←'], ['ArrowUp', '↑'], ['ArrowDown', '↓'], ['ArrowRight', '→'], ['Enter', 'Enter'], ['Space', 'Space']] as [key, label]}
      <button
        aria-label={key}
        disabled={blocked}
        aria-pressed={isSticky(key) ? sticky.includes(key) : undefined}
        class={{ wide: ['Enter', 'Backspace', 'Space', 'Paste'].includes(key) }}
        onclick={() =>
          key === 'Paste' ? open('keys', true) : isSticky(key) ? toggle(key) : combo([key])}
      >
        {label}
      </button>
    {/each}
  </nav>
{/if}
{#if menu}
  {#key menu}
    <div id="popup" tabindex="-1" data-menu={menu} {@attach place}>
      {#if menu === 'view'}
        <button onclick={() => open('display', true)}>Customize layout</button>
        <button onclick={focus}>Focus <kbd>Shift+F11</kbd></button>
        <button onclick={fullscreen}>Fullscreen</button>
        <button
          onclick={() => {
            layout.dark = !layout.dark
            menu = undefined
          }}
        >
          {layout.dark ? 'Light' : 'Dark'} theme
        </button>
        {#if caps.has_virtual_media && !show('media')}<button onclick={() => open('media')}>
            Virtual media
          </button>{/if}
        {#if caps.switch_ports.length && layout.switch === 'hidden'}<button
            onclick={(e) => popup(e, 'ports')}
          >
            Choose port
          </button>{/if}
        {@render streamButtons(true)}
        {@render inputButtons(true)}
        <hr />
        <button onclick={signOut}><Icon name="logout" />Sign out</button>
      {:else if menu === 'ports'}
        <div class="row">
          <h3>Request port</h3>
          <button
            onclick={() => {
              layout.switch = layout.switch === 'bar' ? 'dropdown' : 'bar'
              menu = undefined
            }}
          >
            {layout.switch === 'bar' ? 'Unpin' : 'Pin bar'}
          </button>
        </div>
        {@render ports()}
        <p>{result.explanation}</p>
      {:else if menu === 'evidence'}
        <h3>{result.label}</h3>
        <p>{sw.detail}</p>
        <p>{result.explanation}</p>
      {:else if menu === 'transport'}
        {#each caps.transports as value}<button
            aria-pressed={transport === value}
            onclick={() => selectTransport(value)}
          >
            {value === 'direct' ? 'Direct · WebCodecs' : 'WebRTC'}
          </button>{/each}
      {:else if menu === 'scale'}
        {#each ['Fit', 50, 100, 200] as const as value}<button
            aria-pressed={zoom === value}
            onclick={() => scale(value)}
          >
            {value === 'Fit' ? value : value + '%'}
          </button>{/each}
        <p>Release capture to drag the image.</p>
      {:else}
        {#each ['Absolute', 'Relative'] as value, i}<button
            aria-pressed={relative === !!i}
            onclick={() => {
              control.release()
              relative = !!i
              menu = undefined
            }}
          >
            {value}
          </button>{/each}
      {/if}
    </div>
  {/key}
{/if}

<style>
  header,
  #ports,
  footer {
    background: var(--surface);
    flex: none;
  }
  header {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
    align-items: center;
    padding: 0 12px;
    height: 50px;
    border-bottom: 1px solid var(--line);
  }
  #appliance {
    justify-self: start;
    max-width: 100%;
  }
  #viewport {
    grid-column: 3;
    justify-self: end;
  }
  i {
    height: 17px;
    width: 1px;
    background: var(--line);
    margin: 0 6px;
    flex: none;
  }
  #systemBtn {
    font-size: 13px;
    font-weight: 600;
    color: var(--fg);
  }
  #mediaBtn {
    flex: none;
  }
  .compact {
    display: none;
  }
  #switcher {
    display: grid;
    grid-template-columns: 150px 1px 1fr;
    align-items: center;
    padding: 0 2px;
    gap: 2px;
    border: 1px solid var(--hard);
    border-radius: 8px;
    background: var(--bar);
    height: 35px;
    width: 352px;
  }
  #switcher i {
    margin: 0;
  }
  #portName {
    letter-spacing: -0.25px;
  }
  #switcher button {
    height: 29px;
    padding-inline: 8px;
    border-radius: 5px;
    justify-content: space-between;
    gap: 6px;
    overflow: hidden;
  }
  #picker {
    font: 600 12.5px var(--mono);
    color: var(--fg);
  }
  #switcher span {
    flex: 1;
    text-align: left;
  }
  b {
    display: grid;
    place-items: center;
    font: 600 11px var(--mono);
    color: var(--second);
    background: var(--key);
    width: 20px;
    height: 20px;
    border-radius: 4px;
    flex: none;
  }
  #portNum,
  .port[aria-current='true'] b {
    background: var(--active);
    color: var(--accent);
  }
  #evidence {
    font-size: 12px;
    font-weight: 400;
  }
  #ports {
    display: grid;
    grid-template-columns: repeat(8, minmax(0, 1fr));
    gap: 5px;
    padding: 7px 14px;
    border-bottom: 1px solid var(--line);
  }
  .port {
    height: 33px;
    justify-content: start;
    background: var(--bar);
    border-color: var(--line);
    font: 500 12px var(--mono);
  }
  .port[aria-current='true'] {
    color: var(--accent);
    border-color: var(--border);
    background: var(--active);
  }
  main {
    display: flex;
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  .surface {
    position: relative;
    flex: 1;
    min-height: 0;
    min-width: 0;
  }
  #stage {
    display: block;
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: #050608;
    overflow: hidden;
    user-select: none;
    touch-action: none;
    cursor: default;
  }
  #stage.captured {
    box-shadow: inset 0 0 0 2px var(--accent);
  }
  #stage.captured::after,
  #stage:focus-visible::after {
    content: '';
    position: absolute;
    inset: 0;
    border: 2px solid var(--accent);
    pointer-events: none;
  }
  #blank {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    color: #abb6c4;
    gap: 9px;
    background: #090b0e;
    font-size: 14px;
  }
  .overlay {
    position: absolute;
    inset: 10px 8px auto;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 7px;
    pointer-events: none;
  }
  #alerts,
  #alerts > div {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    flex-wrap: wrap;
    overflow-wrap: anywhere;
  }
  #alerts {
    max-width: 100%;
    background: var(--panel);
    border: 1px solid var(--hard);
    border-radius: 9px;
    box-shadow: 0 6px 20px var(--shadow);
    color: var(--amber);
    font-size: 12px;
    padding: 4px 10px;
    gap: 4px 16px;
    font-variant-numeric: tabular-nums;
    pointer-events: auto;
  }
  #alerts button {
    height: 28px;
    border-color: var(--hard);
    color: var(--fg);
    font-size: 12px;
  }
  progress {
    width: 80px;
    height: 5px;
    accent-color: var(--amber);
  }
  #exitFocus {
    background: #14191fe8;
    border-color: #ffffff38;
    color: white;
    pointer-events: auto;
    border-radius: 20px;
    font-size: 12px;
  }
  aside {
    width: 360px;
    display: flex;
    flex-direction: column;
    background: var(--panel);
    border-left: 1px solid var(--line);
    min-height: 0;
  }
  aside.left {
    order: -1;
    border-left: 0;
    border-right: 1px solid var(--line);
  }
  .bar {
    padding: 11px 14px 11px 18px;
    border-bottom: 1px solid var(--line);
  }
  footer {
    display: flex;
    align-items: center;
    border-top: 1px solid var(--line);
    padding: 0 14px 0 20px;
    height: 44px;
    gap: 6px;
  }
  footer.minimal {
    height: 38px;
  }
  .statline {
    display: flex;
    align-items: center;
    gap: 8px;
    white-space: nowrap;
    font: 11.5px var(--mono);
    font-variant-numeric: tabular-nums;
    color: var(--second);
    margin-right: 10px;
    width: 225px;
    flex: none;
    overflow: hidden;
  }
  .dot {
    background: var(--good);
    width: 7px;
    height: 7px;
    border-radius: 50%;
    flex: none;
  }
  .dot.off {
    background: var(--amber);
  }
  #rate {
    color: var(--quiet);
    margin-left: auto;
  }
  #input {
    margin-left: auto;
    flex: none;
  }
  #capture {
    min-width: 108px;
  }
  footer #transport {
    min-width: 88px;
  }
  footer #zoom {
    min-width: 80px;
  }
  #mouse {
    min-width: 110px;
  }
  #keysBtn {
    border-color: var(--hard);
    padding-inline: 12px;
    color: var(--fg);
    margin-left: 4px;
  }
  #thumb {
    display: none;
  }
  #popup {
    position: fixed;
    z-index: 5;
    background: var(--panel);
    border: 1px solid var(--hard);
    box-shadow: 0 9px 28px var(--shadow);
    border-radius: 10px;
    width: 242px;
    max-width: calc(100vw - 16px);
    padding: 5px;
    overflow: auto;
    outline: none;
  }
  #popup button {
    justify-content: start;
    width: 100%;
    min-height: 36px;
    height: auto;
    padding: 7px 10px;
  }
  #popup kbd {
    color: var(--quiet);
    margin-left: auto;
    font-size: 11px;
  }
  #popup p,
  #popup h3 {
    padding: 6px 10px;
  }
  hr {
    border: 0;
    border-top: 1px solid var(--line);
  }
  #popup[data-menu='ports'] {
    width: 352px;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 4px;
    padding: 8px;
  }
  #popup .row,
  #popup p {
    grid-column: 1/-1;
  }
  #popup .row button {
    width: auto;
    color: var(--accent);
  }
  @media (max-width: 1130px) {
    #switcher {
      width: 328px;
      grid-template-columns: 142px 1px 1fr;
    }
    #ports {
      gap: 4px;
      padding-inline: 8px;
    }
    .port {
      font-size: 11px;
      padding-inline: 5px;
      gap: 5px;
    }
    footer {
      padding-inline: 10px;
    }
    footer button {
      gap: 5px;
      padding-inline: 6px;
    }
    #rate,
    footer #snap span,
    footer #audio span {
      display: none;
    }
    .statline {
      width: 144px;
    }
  }
  @media (max-width: 925px) {
    header {
      padding-inline: 6px;
      gap: 3px;
    }
    header button,
    footer button {
      padding-inline: 5px;
      gap: 4px;
      font-size: 12px;
    }
    .group {
      gap: 1px;
    }
    #systemBtn span:first-of-type,
    #mediaBtn span:first-of-type,
    #mode {
      display: none;
    }
    .compact,
    #rate {
      display: inline;
    }
    #systemBtn {
      font-size: 12.5px;
      font-weight: 500;
      color: var(--second);
    }
    i {
      margin-inline: 3px;
    }
    #switcher {
      width: 320px;
      grid-template-columns: 140px 1px 1fr;
    }
    .statline {
      gap: 5px;
      margin-right: 3px;
      width: 80px;
    }
    #capture,
    #mouse {
      min-width: 96px;
    }
    footer {
      padding-inline: 7px;
    }
    #keysBtn {
      padding-inline: 8px;
      margin-left: 2px;
    }
    #ports {
      gap: 3px;
      padding: 5px;
    }
    #ports .port {
      justify-content: center;
      padding-inline: 2px;
      gap: 4px;
    }
    aside {
      width: 324px;
    }
  }
  @media (max-width: 760px) {
    #switcher {
      width: 324px;
      grid-template-columns: 146px 1px 1fr;
    }
    #switcher button {
      padding-inline: 5px;
      gap: 4px;
    }
    #appliance i,
    #more :global(svg:first-child),
    footer #zoom :global(svg:first-child),
    footer #displayBtn :global(svg) {
      display: none;
    }
    footer button {
      padding-inline: 4px;
    }
    footer #transport,
    footer #zoom {
      min-width: 0;
    }
  }
  @media (min-width: 600px) and (max-width: 699px) {
    #switcher {
      width: 292px;
      grid-template-columns: 132px 1px 1fr;
    }
    #evidence :global(svg),
    #focus :global(svg),
    #mediaBtn :global(svg),
    footer #capture :global(svg),
    footer #keysBtn :global(svg),
    .statline {
      display: none;
    }
  }
  @media (max-width: 679px) and (orientation: portrait), (max-width: 599px) {
    header {
      height: auto;
      grid-template-columns: 1fr auto;
      gap: 0;
      padding: 3px 8px;
    }
    #viewport {
      grid-column: 2;
      grid-row: 1;
    }
    #switcher {
      grid-row: 2;
      grid-column: 1/-1;
      width: 100%;
      grid-template-columns: minmax(0, 1fr) 1px minmax(0, 1.15fr);
      margin: 3px auto 5px;
      height: 41px;
      max-width: 440px;
    }
    #switcher button {
      height: 35px;
    }
    #evidence {
      font-size: 11.5px;
    }
    header button,
    header .icon {
      height: 40px;
    }
    header .icon {
      width: 38px;
    }
    #ports {
      grid-template-columns: repeat(4, minmax(0, 1fr));
      gap: 4px;
      padding: 6px 8px;
    }
    #ports .port {
      height: 37px;
    }
    #popup button {
      min-height: 42px;
    }
    footer,
    footer.minimal {
      height: auto;
      flex-direction: column;
      padding: 3px 8px;
      gap: 0;
    }
    footer .group {
      width: 100%;
      justify-content: space-around;
    }
    footer button {
      height: 40px;
      flex: none;
    }
    #input {
      padding-block: 3px;
      border-top: 1px solid var(--line);
    }
    #keysBtn {
      height: 35px;
      padding-inline: 13px;
    }
    #thumb {
      display: grid;
      grid-template-columns: repeat(8, minmax(0, 1fr));
      padding: 6px 8px 8px;
      gap: 4px;
      border-top: 1px solid var(--line);
    }
    #thumb button {
      font-size: 12px;
      height: 41px;
      padding: 0;
    }
    #thumb .wide {
      grid-column: span 2;
    }
    main {
      flex-direction: column;
    }
    aside,
    aside.left {
      order: 1;
      width: 100%;
      height: min(72%, 560px);
      border-inline: 0;
      border-top: 1px solid var(--hard);
    }
    .bar {
      padding: 6px 12px 6px 16px;
    }
    main:has(aside) ~ footer,
    main:has(aside) ~ #thumb {
      display: none;
    }
    #alerts {
      padding: 4px 6px;
    }
    #alerts button {
      height: 32px;
    }
    progress {
      width: 48px;
    }
  }
  @media (max-width: 369px) {
    #appliance .compact,
    footer .statline {
      display: none;
    }
  }
</style>
