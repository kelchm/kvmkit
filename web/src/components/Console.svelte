<script lang="ts">
  import { onMount, tick, untrack } from 'svelte'
  import type { SystemStatus, Capabilities } from '../lib/types'
  import * as api from '../lib/api'
  import { ControlClient } from '../lib/control-client'
  import { evidence } from '../lib/switch-evidence'
  import { type Layout } from '../lib/layout-prefs'
  import { videoRect, type Scale } from '../lib/hid-input'
  import { stageInput } from '../lib/stage'
  import Icon from './Icon.svelte'
  import Detail from './Detail.svelte'
  import Touchpad from './Touchpad.svelte'
  import Ports from './Ports.svelte'
  import View from './View.svelte'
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
  const titles = {
    device: 'Appliance',
    system: 'System',
    media: 'Virtual media',
    usb: 'USB & input',
    display: 'Video source',
    keys: 'Send keys',
    ports: 'Request port',
    view: 'View',
    scale: 'Picture size',
  }
  type Panel = keyof typeof titles
  let status = $state(untrack(() => initial))
  let panel = $state<Panel>()
  let hostWidth = $state(window.innerWidth),
    hostHeight = $state(window.innerHeight)
  const coarse = window.matchMedia('(pointer:coarse)')
  let touch = $state(coarse.matches)
  let mobile = $derived(hostWidth < 690 || hostHeight < 465 || touch)
  let landscape = $derived(mobile && hostWidth > hostHeight && hostWidth >= 510)
  let compact = $derived(!mobile && hostWidth < 1150)
  let expanded = $state(false)
  let quick = $derived(!mobile && panel === 'keys' && hostWidth < 1300 && !expanded)
  let focused = $state(false)
  let full = $state(false)
  let pending = $state(false)
  let launcher: HTMLElement | undefined
  let drawer = $state<HTMLElement>()
  let error = $state(''),
    online = $state(false),
    captured = $state(false),
    relative = $state(false)
  let stage = $state<HTMLButtonElement>()!
  let control = $state<ControlClient>()!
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
  let resume = $state<(() => Promise<void>) | undefined>()

  let sw = $derived(status.switch)
  let result = $derived(evidence(sw.evidence, caps.switch_has_readback, sw.last_requested_port))
  let port = $derived(sw.pending_port ?? sw.last_requested_port)
  let portName = $derived(
    caps.switch_ports.find((p) => p.port === port)?.name ?? sw.last_requested_name ?? 'Select port',
  )
  let job = $derived(status.hid.active_job)
  let blocked = $derived(!online || !!job || requesting || result.busy)
  let signal = $derived(status.video.signal)
  const playable = $derived(signal && ready && !videoError)
  const live = $derived(playable && online && stats.fps > 0)
  // Session-local inspection survives a keypad round trip, never a port change.
  let detail = $state.raw({ x: 0.5, y: 0.5, zoom: 2 })
  const inspecting = $derived(
    mobile &&
      layout.detail &&
      zoom === 'Fit' &&
      !captured &&
      !pending &&
      !panel &&
      playable &&
      !result.busy,
  )
  const showPorts = $derived(caps.switch_ports.length > 0 && (mobile || layout.switch !== 'hidden'))
  const bar = $derived(
    !mobile && !compact && hostHeight >= 600 && showPorts && layout.switch === 'bar',
  )
  const action = $derived(
    pending
      ? 'Requesting'
      : captured
        ? 'Controlling'
        : panel === 'keys'
          ? 'Keypad active'
          : 'Viewing',
  )
  const hideStatus = $derived(
    !mobile && (focused || layout.status === 'hidden') && !captured && !pending && !panel,
  )
  const appName = $derived(caps.appliance_name)
  function shorten(name: string, n: number) {
    const chars = Array.from(name)
    return chars.length <= n
      ? name
      : chars.slice(0, n - 6).join('') + '…' + chars.slice(-5).join('')
  }
  let rect = $derived(
    videoRect({ width, height }, signal ? status.video : { width: 1, height: 1 }, zoom, pan),
  )
  let attached = $derived(!!status.media.attached_image)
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
  function close(restore = true) {
    panel = undefined
    expanded = false
    if (restore) launcher?.focus({ preventScroll: true })
    launcher = undefined
  }
  function show(next: Panel, trigger?: HTMLElement) {
    control.release()
    if (panel === next) {
      close()
      return
    }
    if (trigger) launcher = trigger
    panel = next
    expanded = false
    void tick().then(() => {
      if (panel === next) drawer?.focus({ preventScroll: true })
    })
  }
  function keepKeyboardFocus(e: MouseEvent) {
    if (captured || pending) e.preventDefault()
  }
  function take() {
    if (captured || pending) {
      control.release()
      return
    }
    if (!playable || blocked) return
    close(false)
    control.acquire()
  }
  function focus() {
    if (mobile) return
    control.release()
    close(false)
    focused = !focused
  }
  function fullscreen() {
    close()
    void run(() =>
      document.fullscreenElement
        ? document.exitFullscreen()
        : document.documentElement.requestFullscreen(),
    )
  }
  function signOut() {
    close(false)
    control.release()
    void run(async () => {
      await api.logout()
      signedOut()
    })
  }
  function hotkey(event: KeyboardEvent) {
    if (!mobile && event.shiftKey && event.code === 'F11') {
      event.preventDefault()
      if (!event.repeat) focus()
    } else if (event.code === 'Escape' && !event.defaultPrevented) {
      if (panel) close()
      else if (focused) focus()
    }
  }
  function release() {
    control.release()
    void run(api.releaseAllKeys)
  }
  function scale(value: Scale) {
    zoom = value
    pan = { x: 0, y: 0 }
    if (panel === 'scale') close()
  }
  async function request(n: number) {
    if (blocked) return
    control.release()
    close(false)
    requesting = true
    scale('Fit')
    await run(() => api.switchPort(n))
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
    close()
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
    control?.release()
    muted = true
    allowInitialFallback = false
    transport = value
    videoError = ''
    error = ''
    restart++
  }
  function fallback(played: boolean) {
    if (allowInitialFallback && !played && caps.transports.includes('webrtc'))
      selectTransport('webrtc')
    else videoError = played ? 'Direct video stopped.' : 'Direct video unavailable.'
  }
  function videoFailed(e: unknown) {
    if (e instanceof api.ApiError && e.status === 401) return signedOut()
    videoError = e instanceof Error ? e.message : 'Video unavailable'
  }
  function audio() {
    if (transport !== 'webrtc') selectTransport('webrtc')
    muted = !muted
  }
  // Revoke capture before changing interaction surfaces. Keep the video
  // component mounted during rotation, panel changes and inspection.
  $effect(() => {
    void mobile
    void landscape
    untrack(() => {
      if (mobile) focused = false
      if (panel === 'scale' && mobile) close(false)
      control?.release()
    })
  })

  onMount(() => {
    const updateTouch = () => (touch = coarse.matches)
    coarse.addEventListener('change', updateTouch)
    control = new ControlClient(stage, {
      status: (next) => {
        if (
          next.switch.last_requested_port !== sw.last_requested_port ||
          next.switch.evidence !== sw.evidence
        ) {
          dismissed = false
        }
        if (next.switch.pending_port !== null && sw.pending_port === null) {
          control.release()
          detail = { x: 0.5, y: 0.5, zoom: 2 }
          if (panel === 'keys' || panel === 'ports') close(false)
        }
        status = next
      },
      signal: (event) => {
        status.video.signal = event.type !== 'signal_lost'
        if (event.type !== 'signal_lost')
          Object.assign(status.video, { width: event.width, height: event.height, fps: event.fps })
      },
      capture: (value) => {
        captured = value
        if (value && error === 'Control ended elsewhere') error = ''
      },
      pending: (value) => (pending = value),
      online: (value) => {
        online = value
        // A reconnect can miss an entire request, even one with the same outcome.
        if (value) dismissed = false
      },
      error: (message) => (error = message),
      expired: signedOut,
    })
    // Losing video stops pointer gestures, including a held drag. An idle
    // keyboard grant must survive HDMI renegotiation during POST.
    $effect(() => {
      if (!playable) return
      return stageInput(stage, () => ({
        control,
        captured,
        blocked,
        panelOpen: !!panel,
        inspecting,
        playable,
        relative,
        zoom,
        zoomTo: (value) => (zoom = value),
        pan: (x, y) => {
          pan = {
            x: rect.left + (rect.width - width) / 2 + x,
            y: rect.top + (rect.height - height) / 2 + y,
          }
        },
      }))
    })
    return () => {
      coarse.removeEventListener('change', updateTouch)
      control.close()
      uploadController?.abort()
    }
  })
</script>

<svelte:head><title>{appName} · kvmkit</title></svelte:head>
<svelte:window
  onkeydown={hotkey}
  onmousedown={(e) => {
    // Tapping passive chrome must not blur the keyboard sink.
    if (
      captured &&
      e.target instanceof Element &&
      (!e.target.closest('button,input,select,textarea,a') || stage.contains(e.target))
    )
      e.preventDefault()
  }}
/>
<svelte:document onfullscreenchange={() => (full = !!document.fullscreenElement)} />
{#snippet more()}<Icon name="down" size={14} />{/snippet}
{#snippet actions()}
  {#if mobile || layout.visible.keys}
    <button
      id="keysBtn"
      class="outline"
      aria-expanded={panel === 'keys'}
      onclick={(e) => show('keys', e.currentTarget)}
    >
      <Icon name="keys" size={18} />{mobile && panel === 'keys' ? 'Hide keys' : 'Send keys'}
    </button>
  {/if}
  <button
    id="capture"
    class="primary"
    aria-pressed={captured}
    disabled={!pending && !captured && (blocked || !playable)}
    onpointerdown={keepKeyboardFocus}
    onmousedown={keepKeyboardFocus}
    onclick={take}
    title={captured ? 'Release with Shift+Escape' : undefined}
  >
    <Icon name={captured ? 'release' : 'cursor'} />{captured
      ? 'Release'
      : pending
        ? 'Cancel'
        : 'Take control'}
  </button>
{/snippet}
{#snippet viewButton()}
  <button id="more" aria-expanded={panel === 'view'} onclick={(e) => show('view', e.currentTarget)}>
    <Icon name="view" />View{#if !mobile && !compact}{@render more()}{/if}
  </button>
{/snippet}
{#snippet observation()}
  <span id="result" class={{ warn: result.warning }}>{result.label}</span>
{/snippet}
{#snippet mediaButton()}
  <button
    id="mediaBtn"
    aria-label="Virtual media"
    aria-expanded={panel === 'media'}
    class={{ selected: attached }}
    onclick={(e) => show('media', e.currentTarget)}
  >
    <Icon name="media" />{attached ? 'Attached' : 'Media'}
  </button>
{/snippet}

<div
  bind:clientWidth={hostWidth}
  bind:clientHeight={hostHeight}
  class={{
    console: true,
    mobile,
    landscape,
    compact,
    focused,
    overlayStatus: !mobile && layout.status === 'hidden',
    quick,
    small: hostWidth < 360 || hostHeight < 770,
    split: mobile && hostWidth < 510 && hostHeight < 440 && hostWidth >= 375,
    fullframe:
      mobile && !panel && !captured && !pending && (!layout.detail || zoom !== 'Fit') && playable,
  }}
  style:--image-height={Math.min(
    hostWidth * (signal && status.video.width ? status.video.height / status.video.width : 9 / 16),
    hostHeight * 0.36,
  ) + 'px'}
>
  <header>
    {#if !focused}
      <button
        id="systemBtn"
        aria-label={'Appliance · ' + appName}
        title={appName}
        aria-expanded={panel === 'device'}
        onclick={(e) => show('device', e.currentTarget)}
      >
        <Icon name="server" size={19} /><span class="id">
          <span class="caption">Appliance</span><span class="truncate">
            {shorten(appName, mobile ? 9 : compact ? 12 : 28)}
          </span>
        </span>{@render more()}
      </button>
      {#if showPorts}
        <div id="switcher">
          <button
            id="picker"
            aria-label={'Choose port · ' +
              (port == null
                ? 'No request'
                : (sw.pending_port != null ? 'Requesting ' : 'Requested ') +
                  port +
                  ' · ' +
                  portName +
                  (mobile ? ' · ' + result.label : ''))}
            disabled={blocked}
            aria-expanded={panel === 'ports'}
            onclick={(e) => show('ports', e.currentTarget)}
          >
            {#if !compact && !mobile}<Icon name="ports" />{/if}
            <span class="id">
              <span class="request">
                {#if port != null}{sw.pending_port != null ? 'Requesting' : 'Requested'}
                  <span class="portid" id="portNum">{port}</span>{/if}
                {#if mobile}<span class="evidence">{@render observation()}</span>{/if}
              </span>
              <span class="truncate" id="portName">
                {shorten(portName, mobile ? 16 : compact ? 12 : 21)}
              </span>
            </span>{@render more()}
          </button>
          {#if !mobile && !compact}<span class="evidence">
              <Icon name="activity" size={15} />{@render observation()}
            </span>{/if}
        </div>
      {/if}
      {#if !mobile}
        <div class="spacer"></div>
        {#if !compact && caps.has_virtual_media && layout.visible.media}{@render mediaButton()}{/if}
        {@render viewButton()}
      {/if}
    {:else}
      <button id="exitFocus" class="outline" onclick={focus}>
        <Icon name="shrink" />Exit focus
      </button>
    {/if}
    {#if !mobile}<div class="actions">{@render actions()}</div>{/if}
  </header>
  {#if bar && !focused}
    <nav id="ports" aria-label="Pinned ports">
      {#each caps.switch_ports as p}
        <button
          class="outline"
          title={p.name}
          disabled={blocked}
          onclick={(e) => (p.port === port ? show('ports', e.currentTarget) : request(p.port))}
        >
          <span class="portid">{p.port}</span><span class="truncate">{shorten(p.name, 14)}</span>
        </button>
      {/each}
    </nav>
  {/if}
  <main>
    <button
      id="stage"
      class={{ captured }}
      aria-label="Remote console"
      aria-pressed={captured}
      bind:this={stage}
      bind:clientWidth={width}
      bind:clientHeight={height}
      onclick={(e) => {
        if (e.detail === 0 && !mobile && !panel && !captured && !pending) take()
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
          bind:resume
          bind:ready
        />
      {/key}
      {#if !playable}
        <span id="blank">
          <Icon name="nocable" size={30} />{!signal
            ? 'Waiting for HDMI'
            : videoError
              ? 'Video unavailable'
              : resume
                ? 'Video paused'
                : 'Connecting video…'}
          {#if !signal && !result.busy}<small>
              Check the video source or send a wake key.
            </small>{/if}
        </span>
      {/if}
    </button>
    {#if panel && !mobile}<button
        class="shield"
        tabindex="-1"
        aria-label="Dismiss panel"
        onclick={() => close()}
      ></button>{/if}
    <div class="alerts" role="status">
      {#if !dismissed && result.warning && port != null && (!showPorts || focused || (compact && hideStatus))}
        <div>
          Requested port {port} · {result.label}
          <button
            onpointerdown={keepKeyboardFocus}
            onmousedown={keepKeyboardFocus}
            aria-label="Dismiss switch warning"
            onclick={() => (dismissed = true)}
          >
            <Icon name="close" />
          </button>
        </div>
      {/if}
      {#if !online}<div>Control disconnected · Reconnecting…</div>{/if}
      {#if resume && !videoError && signal}
        <div>
          <button
            onpointerdown={keepKeyboardFocus}
            onmousedown={keepKeyboardFocus}
            onclick={() => resume && run(resume)}
          >
            Resume video
          </button>
        </div>
      {/if}
      {#if videoError}
        <div>
          {videoError}
          {#if transport === 'webrtc' && caps.transports.includes('direct')}<button
              onclick={() => selectTransport('direct')}
            >
              Try Direct
            </button>
          {:else}<button onclick={() => selectTransport(transport)}>Retry video</button>{/if}
        </div>
      {/if}
      {#if error}<div>
          {error}<button aria-label="Dismiss" onclick={() => (error = '')}>
            <Icon name="close" />
          </button>
        </div>{/if}
      {#if status.hid.pending_neutral}<div>
          Release pending<button onclick={release}>Release all</button>
        </div>{/if}
      {#if job}
        <div id="jobPill">
          {#if job.kind === 'paste'}Paste {job.progress} / {job.total}
          {:else if job.kind === 'bios_hold'}BIOS hold · {Math.ceil((job.remaining_ms ?? 0) / 1000)} s
          {:else}{job.label}{/if}
          {#if job.kind === 'paste' || job.kind === 'bios_hold'}<progress
              value={job.progress}
              max={job.total}
            ></progress><button onclick={() => run(api.cancelHidJob)}>Cancel</button>{/if}
        </div>
      {/if}
      {#if progress !== null && panel !== 'media'}
        <div>
          Upload {Math.round(progress * 100)}%<button onclick={() => uploadController?.abort()}>
            Cancel
          </button>
        </div>
      {/if}
    </div>
  </main>

  {#if !hideStatus}
    <footer>
      <span class={{ live: true, lost: !live }}>
        <i></i>{!signal ? 'No signal' : live ? 'Live' : 'Waiting'}
      </span>
      {#if signal}<span class="resolution">{status.video.width} × {status.video.height}</span>{/if}
      {#if !mobile && layout.status === 'standard'}
        {#if signal}<span class="fps">{stats.fps.toFixed(1)} fps</span>{/if}
        <span class="transport">{transport === 'direct' ? 'Direct' : 'WebRTC'}</span>
        {#if !compact}<span class="rate">{signal ? stats.mbps.toFixed(1) : '–'} Mbps</span>{/if}
      {/if}
      {#if compact && showPorts}{@render observation()}{/if}
      <div class="spacer"></div>
      {#if !mobile && captured}<kbd>Shift</kbd><kbd>Esc</kbd>{/if}
      {#if status.hid.held_modifiers.length}<span class="truncate">
          {status.hid.held_modifiers.join(' + ')}
        </span>{/if}
      <span role="status" class={{ state: true, active: captured || panel === 'keys' }}>
        <Icon name={panel === 'keys' ? 'keys' : captured ? 'cursor' : 'eye'} size={16} />{action}
      </span>
      {#if !mobile && !focused && layout.status !== 'hidden'}
        <div class="shortcuts">
          {#if layout.visible.scale}
            <button
              id="zoom"
              aria-label="Scale"
              aria-expanded={panel === 'scale'}
              onclick={(e) => show('scale', e.currentTarget)}
            >
              <Icon name="fit" size={16} />{zoom === 'Fit' ? zoom : zoom + '%'}{@render more()}
            </button>
          {/if}
          {#if layout.visible.snapshot}<button
              id="snap"
              class="sq"
              aria-label="Snapshot"
              title="Save snapshot"
              disabled={!signal}
              onclick={snapshot}
            >
              <Icon name="camera" size={16} />
            </button>{/if}
          {#if layout.visible.fullscreen && document.fullscreenEnabled}<button
              class="sq"
              aria-label={full ? 'Exit fullscreen' : 'Fullscreen'}
              onclick={fullscreen}
            >
              <Icon name={full ? 'shrink' : 'full'} size={17} />
            </button>{/if}
        </div>
      {/if}
    </footer>
  {/if}

  {#if panel}
    <aside
      id="drawer"
      class={{ portPanel: panel === 'ports', scalePanel: panel === 'scale' }}
      aria-label={titles[panel]}
      tabindex="-1"
      bind:this={drawer}
    >
      {#if !quick && !(mobile && panel === 'keys')}
        <div class="paneltitle">
          {#if panel === 'display' || panel === 'usb' || panel === 'system' || panel === 'media'}
            <button class="sq" aria-label="Back to appliance" onclick={() => show('device')}>
              <Icon name="left" />
            </button>
          {/if}
          <h2>{titles[panel]}</h2>
          <button class="sq" aria-label="Close panel" onclick={() => close()}>
            <Icon name="close" />
          </button>
        </div>
      {/if}
      {#if panel === 'keys'}
        <Keys
          {mobile}
          {quick}
          {blocked}
          {run}
          {release}
          expand={() => (expanded = true)}
          combo={(keys) => {
            if (!blocked) control.combo(keys)
          }}
        />
      {:else if panel === 'ports'}
        <Ports {caps} {sw} {result} {blocked} {request} />
      {:else if panel === 'device'}
        <div class="scroller">
          <div class="section">
            <div class="line">
              <strong>{appName}</strong><small>{caps.mock_mode ? 'Mock' : status.board_id}</small>
            </div>
          </div>
          <div class="navlist">
            {#if caps.has_virtual_media}<button onclick={() => show('media')}>
                <Icon name="media" />Virtual media<span class="trail">
                  {attached ? 'Attached' : 'Empty'}
                </span><Icon name="right" size={15} />
              </button>{/if}
            <button onclick={() => show('usb')}>
              <Icon name="usb" />USB & input<span class="trail">{status.hid.udc_state}</span><Icon
                name="right"
                size={15}
              />
            </button>
            <button onclick={() => show('display')}>
              <Icon name="monitor" />Video source<span class="trail">
                {signal ? 'HDMI' : 'No signal'}
              </span><Icon name="right" size={15} />
            </button>
            <button onclick={() => show('system')}>
              <Icon name="info" />System<span class="spacer"></span><Icon name="right" size={15} />
            </button>
          </div>
          <div class="navlist">
            <button onclick={signOut}><Icon name="logout" />Sign out</button>
          </div>
        </div>
      {:else if panel === 'system'}<System {status} />
      {:else if panel === 'display' || panel === 'usb'}<Display
          {caps}
          {status}
          {run}
          {blocked}
          usb={panel === 'usb'}
        />
      {:else if panel === 'media'}
        <Media
          media={status.media}
          {run}
          {blocked}
          {upload}
          {progress}
          cancel={() => uploadController?.abort()}
        />
      {:else if panel === 'scale'}
        <div class="navlist">
          {#each ['Fit', 50, 100, 200] as const as value}
            <button aria-pressed={value === zoom} onclick={() => scale(value)}>
              {value === 'Fit' ? value : value + '%'}{#if value === zoom}<Icon
                  name="check"
                  size={15}
                />{/if}
            </button>
          {/each}
        </div>
      {:else}
        <View
          {caps}
          {mobile}
          bind:layout
          {zoom}
          {scale}
          {transport}
          {selectTransport}
          {muted}
          {audio}
          bind:relative
          {snapshot}
          {signal}
          {focus}
          {fullscreen}
          {full}
          fps={stats.fps}
          openKeys={() => show('keys')}
          openPorts={() => show('ports')}
        />
      {/if}
    </aside>
  {:else if mobile}
    {#if inspecting}
      <Detail {stage} {detail} />
    {:else if captured && !playable}
      <div class="empty">Keyboard active · Pointer paused</div>
    {:else if captured}
      <Touchpad {control} {blocked} />
    {:else if !signal || pending || !playable || result.busy}
      <div class="empty">
        {#if result.warning && showPorts}
          <button class="outline" onclick={(e) => show('ports', e.currentTarget)}>
            Port details <Icon name="right" />
          </button>
        {:else if pending}Requesting control…{/if}
      </div>
    {/if}
  {/if}
  {#if mobile}
    <nav class="dock" aria-label="Console tools">{@render actions()}{@render viewButton()}</nav>
  {/if}
</div>

<style>
  .console {
    -webkit-tap-highlight-color: transparent;
    --head: 56px;
    --foot: 34px;
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: grid;
    position: relative;
    grid-template-rows: auto auto minmax(0, 1fr) auto auto;
    grid-template-columns: minmax(0, 1fr);
    grid-template-areas: 'head' 'pinned' 'screen' 'tools' 'status';
    overflow: hidden;
    background: var(--base);
    font-variant-numeric: tabular-nums;
  }
  header,
  footer,
  .dock,
  #ports {
    display: flex;
    align-items: center;
    background: var(--chrome);
  }
  header {
    grid-area: head;
    height: var(--head);
    padding: 0 15px;
    border-bottom: 1px solid var(--stroke);
    gap: 4px;
    min-width: 0;
  }
  .spacer {
    flex: 1;
    min-width: 0;
  }
  .id {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    text-align: left;
  }
  .caption {
    display: none;
  }
  #systemBtn,
  #picker {
    font-size: 14px;
    font-weight: 600;
    color: var(--text);
    padding-inline: 7px;
    gap: 9px;
    max-width: 26%;
    flex-shrink: 0;
    min-width: 0;
  }
  #systemBtn :global(svg),
  #picker :global(svg) {
    color: var(--mid);
  }
  #switcher {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    border-left: 1px solid var(--stroke);
    padding-left: 9px;
    margin-left: 5px;
    width: min(470px, 44%);
  }
  #picker {
    max-width: 100%;
    justify-content: flex-start;
    flex: 1;
  }
  .request,
  .evidence {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    color: var(--quiet);
    font-size: 12px;
    font-weight: 460;
    white-space: nowrap;
  }
  .evidence {
    min-width: 0;
  }
  .console:not(.mobile) #switcher .evidence {
    width: 161px;
    flex: none;
  }
  #result {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .actions,
  .shortcuts {
    display: flex;
    gap: 7px;
    padding-left: 14px;
    border-left: 1px solid var(--stroke);
    margin-left: 6px;
    align-items: center;
  }
  .actions button {
    white-space: nowrap;
    padding-inline: 13px;
  }
  #capture {
    min-width: 136px;
  }
  #ports {
    grid-area: pinned;
    gap: 5px;
    padding: 5px 15px;
    border-bottom: 1px solid var(--stroke);
  }
  #ports button {
    flex: 1;
    justify-content: flex-start;
    padding-inline: 6px;
  }
  main {
    grid-area: screen;
    position: relative;
    min-width: 0;
    min-height: 0;
    background: #060709;
  }
  #stage {
    position: absolute;
    inset: 0;
    display: block;
    width: 100%;
    height: 100%;
    border: 0;
    border-radius: 0;
    touch-action: none;
    user-select: none;
    cursor: default;
    overflow: hidden;
    padding: 0;
    background: #060709;
  }
  #stage.captured:after {
    content: '';
    position: absolute;
    inset: 0;
    border: 2px solid var(--glow);
    pointer-events: none;
  }
  #stage:focus-visible {
    outline: 1px dashed var(--mid);
  }
  #blank,
  .empty {
    display: flex;
    flex-direction: column;
    gap: 8px;
    align-items: center;
    justify-content: center;
    text-align: center;
    font-size: 15px;
    white-space: normal;
    color: var(--quiet);
  }
  #blank {
    position: absolute;
    inset: 0;
    background: #090b0e;
    color: #e3e8ef;
    padding: 5px;
  }
  #blank small {
    color: #adbacc;
  }
  .shield {
    position: absolute;
    inset: 0;
    z-index: 1;
    width: 100%;
    height: 100%;
    border: none;
    border-radius: 0;
    cursor: default;
  }
  .shield:hover:enabled {
    background: transparent;
  }
  .alerts {
    position: absolute;
    z-index: 2;
    inset: 9px 8px auto;
    display: flex;
    flex-direction: column;
    gap: 5px;
    align-items: center;
    pointer-events: none;
    max-height: calc(100% - 12px);
  }
  .alerts:has(div) {
    overflow: auto;
    pointer-events: auto;
    width: fit-content;
    max-width: calc(100% - 16px);
    margin: auto;
  }
  .console:not(.mobile, .quick):has(aside:not(.portPanel)) .alerts {
    right: 372px;
  }
  .console:not(.mobile):has(.portPanel) .alerts {
    left: 372px;
  }
  .alerts > div {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    justify-content: center;
    max-width: 100%;
    padding: 6px 10px;
    pointer-events: auto;
    color: var(--amber);
    background: var(--chrome);
    border: 1px solid var(--strong);
    border-radius: 9px;
    overflow-wrap: anywhere;
  }
  .alerts button {
    height: 30px;
    color: var(--text);
    background: var(--raised);
    border-color: var(--strong);
  }
  progress {
    width: 70px;
    height: 6px;
  }
  footer {
    grid-area: status;
    min-width: 0;
    font-size: 12px;
    height: var(--foot);
    border-top: 1px solid var(--stroke);
    color: var(--quiet);
    padding: 0 17px;
    gap: 14px;
    white-space: nowrap;
  }
  .live,
  .state {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-weight: 550;
    color: var(--text);
  }
  .live i {
    height: 7px;
    width: 7px;
    border-radius: 50%;
    background: var(--green);
  }
  .live.lost i {
    background: var(--amber);
  }
  .lost {
    color: var(--amber);
  }
  .state {
    color: var(--mid);
    font-weight: 450;
  }
  .state.active {
    color: var(--blue);
  }
  .transport {
    padding-left: 14px;
    border-left: 1px solid var(--stroke);
  }
  .shortcuts {
    gap: 4px;
    margin-left: 0;
    padding-left: 8px;
  }
  footer button {
    height: 28px;
    font-size: 12px;
    gap: 5px;
    padding-inline: 7px;
  }
  footer .sq {
    width: 30px;
  }
  kbd {
    border-radius: 4px;
    font: 11px var(--mono);
    border: 1px solid var(--strong);
    padding: 1px 5px;
  }
  kbd + kbd {
    margin-left: -10px;
  }
  aside {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    overflow: hidden;
    outline: none;
  }
  .console:not(.mobile, .quick) aside {
    position: absolute;
    z-index: 3;
    right: 12px;
    top: calc(var(--head) + 8px);
    width: 350px;
    max-height: calc(100% - var(--head) - var(--foot) - 16px);
    border-radius: 12px;
    background: var(--chrome);
    border: 1px solid var(--strong);
    box-shadow: 0 14px 45px var(--drop);
  }
  .console:not(.mobile, .quick) aside.portPanel {
    left: 12px;
    right: auto;
  }
  .console:not(.mobile, .quick) aside.scalePanel {
    width: 200px;
    top: auto;
    bottom: calc(var(--foot) + 6px);
  }
  .paneltitle {
    display: flex;
    flex: none;
    align-items: center;
    gap: 6px;
    padding: 6px 9px 6px 16px;
    border-bottom: 1px solid var(--stroke);
  }
  .paneltitle h2 {
    flex: 1;
  }
  .paneltitle button {
    width: 32px;
    height: 32px;
  }
  .line strong {
    overflow-wrap: anywhere;
  }
  .quick aside {
    grid-area: tools;
    background: var(--chrome);
    border-top: 1px solid var(--stroke);
  }
  .compact {
    --head: 50px;
  }
  .compact header {
    padding-inline: 7px;
    gap: 1px;
  }
  .compact #switcher,
  .compact .actions {
    gap: 4px;
    padding-left: 5px;
    margin-left: 4px;
  }
  .compact header button,
  .compact #systemBtn,
  .compact #picker {
    min-width: 0;
    padding-inline: 6px;
    gap: 5px;
    font-size: 12.5px;
  }
  .compact footer {
    padding-inline: 9px;
    gap: 9px;
  }

  .compact .actions #capture {
    min-width: 118px;
  }
  #mediaBtn {
    min-width: 98px;
  }
  #ports {
    overflow: auto;
  }
  #ports button {
    min-width: 84px;
  }
  .compact #result {
    max-width: 125px;
  }
  .compact .id {
    gap: 4px;
  }
  .compact #switcher {
    width: 33%;
  }
  .focused header,
  .overlayStatus footer,
  .focused footer {
    position: absolute;
    z-index: 3;
    right: 6px;
    width: fit-content;
    border-radius: 9px;
    border: 1px solid var(--strong);
    padding: 5px;
    height: auto;
  }
  .focused header {
    top: 6px;
  }
  .overlayStatus footer,
  .focused footer {
    bottom: 6px;
    pointer-events: none;
  }
  .overlayStatus footer {
    grid-area: screen;
  }
  .focused .actions {
    padding-left: 0;
    border: 0;
  }
  .mobile {
    --head: 59px;
    --foot: 36px;
    --bottom: 77px;
    grid-template-areas: 'head' 'screen' 'status' 'tools' 'dock';
    grid-template-rows:
      var(--head) minmax(75px, min(var(--image-height), 100% - 410px)) var(--foot)
      minmax(0, 1fr) var(--bottom);
  }
  .mobile.small {
    --head: 53px;
    --foot: 32px;
    --bottom: 63px;
    grid-template-rows:
      var(--head) minmax(75px, min(var(--image-height), 100% - 388px)) var(--foot)
      minmax(0, 1fr) var(--bottom);
  }
  .mobile.fullframe:not(.landscape) {
    grid-template-rows: var(--head) 1fr var(--foot) 0 var(--bottom);
  }
  .mobile header {
    padding-inline: 10px;
    gap: 0;
  }
  .mobile header button {
    height: 48px;
  }
  .mobile #systemBtn {
    max-width: 39%;
    width: 39%;
    padding: 0 6px;
    gap: 6px;
  }
  .mobile #switcher {
    flex: 1;
    max-width: none;
    margin-left: 6px;
    padding-left: 7px;
    min-width: 0;
    width: auto;
  }
  .mobile #picker {
    gap: 4px;
    padding: 0 4px;
  }
  .mobile #systemBtn:only-child {
    width: 100%;
    max-width: none;
  }
  .mobile .id {
    flex: 1;
    flex-direction: column;
    align-items: start;
    gap: 2px;
    line-height: 1.2;
  }
  .mobile .id .truncate {
    max-width: 100%;
  }
  .mobile .caption,
  .mobile .request {
    display: flex;
    font-size: 11px;
    color: var(--quiet);
    font-weight: 500;
    gap: 3px;
    max-width: 100%;
    letter-spacing: -0.1px;
  }
  .mobile .portid {
    display: inline;
    min-width: 0;
    height: auto;
    box-shadow: none;
    background: none;
    padding: 0;
    color: var(--mid);
    font: inherit;
    font-weight: 600;
  }
  .mobile .evidence {
    font-size: inherit;
    gap: 4px;
  }
  .mobile .portid + .evidence:before {
    content: '·';
    margin-left: 1px;
  }
  .mobile footer {
    gap: 10px;
    padding-inline: 14px;
    border-bottom: 1px solid var(--stroke);
  }
  .mobile aside,
  .empty,
  .console > :global(.inspection),
  .console > :global(.touchpad-mode) {
    grid-area: tools;
  }
  .mobile:not(.landscape) aside {
    overflow: auto;
  }
  .mobile .paneltitle {
    height: 52px;
    border-bottom: 0;
  }
  .mobile .paneltitle h2 {
    font-size: 18px;
  }
  .mobile .paneltitle button {
    height: 44px;
    width: 44px;
  }
  .mobile .alerts button {
    height: 36px;
  }
  .mobile .alerts progress {
    width: 46px;
  }
  .dock {
    grid-area: dock;
    gap: 7px;
    border-top: 1px solid var(--stroke);
    padding: 10px 12px 14px;
    min-width: 0;
  }
  .dock button,
  .dock #capture {
    height: 50px;
    min-width: 0;
    flex: 1;
    border-radius: 10px;
    padding: 0 5px;
    gap: 6px;
    font-size: 14px;
  }
  .dock #keysBtn {
    flex: 1.22;
  }
  .dock #capture {
    flex: 1.48;
  }
  .dock #capture:not([aria-pressed='true']) {
    background: var(--raised);
    border-color: var(--strong);
    color: var(--text);
    font-weight: 540;
  }
  .small .dock {
    padding: 7px 9px;
    gap: 5px;
  }
  .small .dock button,
  .small .dock #capture {
    height: 45px;
    font-size: 13px;
  }
  .mobile.landscape {
    --head: 48px;
    --foot: 28px;
    --bottom: 54px;
    grid-template-columns: minmax(0, 1fr) clamp(216px, 32%, 336px);
    grid-template-rows: var(--head) minmax(0, 1fr) calc(var(--bottom) - var(--foot)) var(--foot);
    grid-template-areas: 'head tools' 'screen tools' 'screen dock' 'status dock';
  }
  /* A short split window cannot fit the whole header beside the tools. */
  .mobile.split:not(.fullframe) {
    --head: 48px;
    --bottom: 54px;
    --foot: 28px;
    --gap: 10px;
    grid-template-columns: minmax(0, 1fr) 216px;
    grid-template-rows: var(--head) minmax(0, 1fr) var(--foot) var(--bottom);
    grid-template-areas: 'head head' 'screen tools' 'status tools' 'dock dock';
  }
  .split footer {
    gap: 5px;
    padding-inline: 5px;
    font-size: 11px;
  }
  .split .resolution {
    display: none;
  }
  .landscape.fullframe {
    grid-template-columns: minmax(0, 1fr) 145px;
    grid-template-areas: 'head dock' 'screen dock' 'screen dock' 'status dock';
  }
  .landscape.fullframe .dock {
    flex-direction: column;
    justify-content: center;
  }
  .landscape.fullframe .dock button,
  .landscape.fullframe .dock #keysBtn,
  .landscape.fullframe .dock #capture {
    width: 100%;
    flex: none;
  }
  .landscape .dock {
    border: 0;
    border-left: 1px solid var(--stroke);
    padding: 4px 7px;
  }
  .landscape .dock button,
  .landscape .dock #capture {
    font-size: 12px;
    height: 44px;
    padding: 0 2px;
  }
  .landscape .dock button :global(svg) {
    display: none;
  }
  .landscape aside {
    border-left: 1px solid var(--stroke);
  }
  .landscape .paneltitle {
    height: 44px;
  }
  .landscape .paneltitle h2 {
    font-size: 16px;
  }
  .landscape :global(.navlist button) {
    font-size: 13px;
  }
  @media (max-width: 370px), (max-height: 365px) {
    .mobile header {
      padding-inline: 4px;
    }
    .mobile #systemBtn {
      width: 36%;
      gap: 4px;
    }
    .mobile #systemBtn :global(.server) {
      display: none;
    }
    .mobile #systemBtn,
    .mobile #picker {
      font-size: 13px;
    }
    .mobile .request {
      font-size: 10.5px;
    }
    .mobile #switcher {
      padding-left: 2px;
      margin-left: 2px;
    }
    .dock #capture :global(svg),
    .dock #more :global(svg) {
      display: none;
    }
    .landscape .dock button,
    .landscape .dock #capture {
      font-size: 11px;
    }
  }
</style>
