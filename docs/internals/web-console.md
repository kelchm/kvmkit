# Web console

The Svelte 5 console in `web/` owns the browser session, video presentation, input capture and appliance controls. [KVM daemon](daemon.md) covers the server, authentication and asset packaging. [HID engine, USB gadget, and switch coordination](hid-and-switch.md) covers input ownership, exclusive jobs and USB transitions.

## How it works

Vite emits the page, styles, scripts and decoder worker into `web/dist/`. Run `pnpm build` in `web/` before building `kvmkitd`. The daemon stages the assets for `rust-embed`. Playwright runs the compiled daemon with `--mock` on an ephemeral loopback port and loads those assets under the daemon’s content security policy.

`App.svelte` checks `GET /api/auth/session` on entry. `LoginView` shows setup instructions or the [sign-in form](../guide/how-to/sign-in.md). The read-only username `admin` identifies the single account to password managers. At submission, `LoginView` reads the inputs directly so autofill works even without an `input` event. Only the password and optional one-time code go to `POST /api/auth/login`.

A `totp_required` response retains the password and focuses the empty code field. Other failures clear both fields and focus the password. On success, `App.svelte` removes the form while it loads `Capabilities` and `SystemStatus` together. `Console` uses the appliance name, port list and feature flags from the daemon. The control socket supplies subsequent status snapshots.

### Video

| Transport | Browser path |
| --- | --- |
| Direct | `directVideo` transfers the canvas and each binary WebSocket message to `webcodecs-worker.ts`. The worker reads the 24-byte big-endian `KVMV` header, checks the payload length and waits for `VIDEO_FLAG_KEYFRAME`. It derives the AVC codec string from the Annex-B SPS, decodes the access unit, draws to `OffscreenCanvas` and closes each `VideoFrame` in a `finally` block. |
| WebRTC | `webRtcVideo` creates receive-only transceivers for video and any advertised audio. It gathers host candidates for up to three seconds, posts the SDP to `/api/webrtc/offer` and plays incoming tracks through a `MediaStream`. |

Direct requests hardware acceleration first. A decoder failure requests an IDR and lets the browser choose acceleration on retry. When six frames are already queued, the worker skips dependent frames until the next keyframe. Pending output can still draw until then. Queue pressure does not count as decoder failure. Each Direct session requests at most one IDR per second. A request inside that window can wait for the next periodic keyframe. Five consecutive visible one-second samples with video bytes but no drawn frames trigger a decoder retry. Ten trigger the startup fallback or an explicit retry prompt. Drawing a frame, losing the socket, a quiet interval or a hidden tab clears the count.

Only automatic startup can switch from Direct to WebRTC after missing browser support or repeated failures before the first drawn frame. Once Direct has worked, a fatal error offers an explicit retry. A manual transport selection stays selected. Changing transports tears down the previous video session. WebRTC reports failed ICE or a missing playback start after 20 seconds of HDMI signal and offers Direct when available. Audio uses WebRTC. The snapshot action downloads the daemon’s PNG independently of zoom and transport.

### Input and switching

`ControlClient` connects to `/api/ws/control`. A mouse click inside the picture requests capture even when a small window uses the phone layout. On phones, **Take control** requests capture and opens a relative touchpad after the grant. The client forwards interactive keys and pointer reports only after a grant, clears capture on a newer owner generation and sends `release_all` on blur, page hide, Shift+Escape or a local port change; one-shot key combos use a separate `key_combo` message without holding a capture lease. Reconnecting starts without a lease. `stageInput` maps absolute coordinates against the displayed image after fit, zoom and pan. Uncaptured drags can pan the image. Picture touches stay local, even with a live capture grant. `touchpadInput` handles taps, relative motion, deliberate button drags and two-finger scroll. While a button is held, only the surface that pressed it can send pointer reports. A gesture cannot continue into a new capture generation.

A keyboard grant survives HDMI and video socket interruptions during boot. A lost picture pauses pointing and prevents new capture. An interrupted stage drag releases capture. The Live indicator requires control connectivity and a positive frame rate. A separate check once per second blanks the picture after more than two seconds without a new Direct draw or WebRTC playback frame. When the browser lacks video frame callbacks, the console counts presented frames using playback quality statistics. Audio progress alone cannot keep pointing enabled.

The keypad sends one-shot commands independently of live capture. Opening a panel releases capture. A shortcut neutralizes held keys and mouse buttons, including those held by another window, without claiming that window’s capture lease.

The port picker displays the pending or last requested port. `switch-evidence.ts` labels the observed video transition separately. A repeated request with no HDMI transition shows “No transition observed”. While a paste or BIOS hold occupies the HID job slot, port requests are disabled and a floating control shows progress and cancellation.

## Decisions

**Same-origin requests** in `api.ts` use the browser’s session cookie and mark mutations with `X-KVMKit-Request: 1`. Browsers including WebKit can send `Origin: null` on a same-origin POST under the page’s `no-referrer` policy. Mutating fetches use `strict-origin` so the server can verify the origin without receiving the page path or query. Fetches stay on the same origin and reject redirects. Uploads use `XMLHttpRequest`, which retains the page’s `no-referrer` policy and supports progress and cancellation. Attach and detach warn about USB re-enumeration. The target receives a read-only image.

**Stable controls.** The header separates the appliance name, requested port and HDMI evidence. Video retry only restarts playback. A port request always comes from the switch controls. A floating alert keeps job cancellation accessible without moving the toolbars. Desktop panels open over the picture. Compact windows use a horizontal strip for quick keys. Mobile tools sit below the picture in portrait and beside it in landscape.

**Local inspection.** On mobile, Detail copies a crop of the fitted canvas or video into a second canvas. It shares the current decoder and opens no additional stream. The crop and reticle use the same coordinates. Drawing pauses when hidden and stops when a panel opens or the viewer takes control. The selected point stays in view as magnification increases, even when the initial crop meets an edge. The point and magnification survive panel changes within the session. A new port request resets both.

**Local layout.** `layout-prefs.ts` validates the theme, toolbar, switcher and shortcut settings stored under `kvmkit.layout.v1`. Mobile ignores desktop shortcut and bar preferences. View holds local controls and the Detail preference. The appliance menu holds shared video source and USB settings, media, system information and sign-out. Passwords, pasted text and capture ownership stay out of layout storage.

## Later

The `Capabilities` flags let the same console omit the port picker on a single-input appliance and expose audio when the capture backend advertises it.

## Known limits

- A switch without port readback can return video after a request without establishing which input is active.
- WebRTC uses host candidates only. Playback requires a reachable UDP path to the appliance.
- Browser tests exercise mock HDMI, HID and virtual media. They do not verify a physical target’s response to input or USB re-enumeration.
