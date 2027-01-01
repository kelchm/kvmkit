# KVM daemon (`kvmkitd` and `kvmkitctl`)

The `daemon/` Cargo workspace implements `kvmkit-core`, `kvmkitd`, and `kvmkitctl`. It owns video capture, H.264 encoding, Direct WebCodecs and WebRTC ICE-lite media transport, authentication and TLS termination, read-only virtual media, local administrative IPC, and read-only Prometheus metrics. HID ownership and downstream switch behavior live in [`hid-and-switch.md`](hid-and-switch.md).

## How it works

`kvmkit-core` defines shared configuration (`DaemonConfig`), wire schemas (`Capabilities`, `SystemStatus`, `BinaryVideoFrame`, `ControlClientMsg`, `ControlServerMsg`, `AuthFile`, `IpcRequest`, `IpcResponse`), hardware traits (`CaptureSource`, `VideoEncoder`, `AudioSource`, `HidSink`, `GadgetManager`, `SwitchController`, `Clock`), USB HID usage tables (`hid_keymap`), and a clean-room Annex-B H.264 Baseline `I_PCM` + PNG test generator (`h264_mock`).

`kvmkitd` assembles the runtime in `start_server_with_clock` (binding HTTP/TLS, optional `/metrics`, optional IPC, and WebRTC UDP sockets upfront before spawning background tasks):

1. **Authentication and TLS (`auth`, `tls`):** `AuthManager` reads root-owned credentials (`auth.json` and optional mandatory `declarative_path`, enforcing `uid == 0`, exact mode `0640` or `0440`, and no symlinks on Unix when `enforce_file_permissions` is enabled). Password verification runs Argon2id (`m=65536`, `t=3`, `p=1`) under a concurrency semaphore of 1 with a 4-slot queue and a bounded per-IP `RemoteAddr` LRU rate limiter. Optional RFC 6238 TOTP persists `last_accepted_step` atomically to `totp-state.json` before login succeeds. Browser sessions (`kvmkit_session`, `HttpOnly; SameSite=Strict`, `Secure` under TLS, cap 16 with oldest eviction) and scoped Bearer tokens (`kvmk_<16hex>_<43b64url>`, scopes `readonly`/`console`/`admin`) register under one unified `PrincipalId` whose cancellation tokens are children of daemon shutdown (zero per-request waiter tasks) and broadcast to all transports, uploads, and `HidEngine`. `TlsManager` loads TLS 1.2+ `rustls` credentials (strictly enforcing `0600` regular-file owner-only private keys), generates and atomically rotates on startup an expired single-file (`fallback.pem`, `0600`, 365-day span) ECDSA P-256 fallback if unconfigured (while failing closed on corrupt fallback files, explicit expired certificates, and `SIGHUP` reloads), and swaps certificates atomically on `SIGHUP` via `ArcSwap`.
2. **Capture and encoding (`capture`):** `build_capture` selects `MockCaptureSource` in `--mock` mode (or non-Linux hosts) and Linux V4L2/ALSA wrappers on Linux hardware. `V4l2CaptureSource` polls packed `V4l2DvTimings` (`132` bytes, treating `ENOLINK`/`ENOLCK`/`ERANGE` as signal loss rather than falling back to stale `VIDIOC_G_DV_TIMINGS`) for `SignalLost`/`SignalLocked`/`ModeChanged` events, captures NV12 frames via V4L2 MMAP when subscribers are active (encoding through `RkmppEncoder` under `--features rkmpp` or `SoftwareIpcmEncoder`, which downscales frames above 1.5 MiB so 1080p fits under the 2 MiB video ring limit), and serves `GET /api/snapshot` from a condition-variable-backed NV12 cache while streaming or transient `/dev/videoN` NV12→PNG capture when idle. `AlsaAudioSource` currently reports `has_audio() == false` until ALSA PCM→Opus hardware capture is verified on board bring-up.
3. **Transports (`transport`):** `ConnectionLimiter` enforces hard caps (4 global / 2 per principal) independently across Direct video WebSockets (`/api/ws/video`), control WebSockets (`/api/ws/control`), and WebRTC peers (`/api/webrtc/offer`, including in-progress negotiation slots). Direct video streams 24-byte framed `BinaryVideoFrame` Annex-B H.264 access units through a bounded 4-frame / 2 MiB ring that clears obsolete inter-frame chains whenever a new IDR requires eviction. WebRTC uses `str0m` ICE-lite multiplexed on a single UDP port (fanning datagrams across the ≤4 active peers, dynamically enumerating local host candidates per offer, zero STUN/TURN, 15 s negotiation timeout).
4. **HTTP API and embedded console (`api`, `api::webui`):** Every response carries a zero-external-origin CSP (`connect-src 'self'`, `worker-src 'self'`, `frame-ancestors 'none'`), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and `Cross-Origin-Opener-Policy: same-origin`, with `Cache-Control: no-store` on `/api/*`. Cookie-authenticated or unauthenticated browser mutations require `X-KVMKit-Request: 1` and a canonical `Origin` match against HTTP/1.1 `Host` or HTTP/2 `:authority` (or `Sec-Fetch-Site: same-origin` when `Origin` is absent). `build.rs` stages `web/dist/` (or a minimal fallback page when `web/dist/` has not been built) for `rust-embed`.
5. **Local IPC and CLI (`ipc`, `kvmkitctl`):** On Linux, `kvmkitd` adopts systemd socket-activated FD 3 (`LISTEN_PID` / `LISTEN_FDS`, checking `S_IFSOCK`, `SOCK_STREAM`, and `AF_UNIX`) and validates `SO_PEERCRED` `uid == 0` on every connection; on non-Linux hosts, IPC binds only in `--mock` mode with `0600` permissions. `kvmkitctl` sends line-delimited JSON requests (`<= 64 KiB`) for `status`, `switch`, `type` (US-ANSI ASCII), `hold`, `cancel`, `release`, `snapshot`, `media`, and `usb`, and manages `/persist/kvmkit/auth.json` directly as root (`auth set-password`, `totp-init`, `totp-disable`, `token-create`, `token-list`, `token-revoke`, `session-revoke`) while notifying a running `kvmkitd` to reload and revoke invalidated sessions or tokens.
6. **Metrics (`metrics`):** An optional separate listener serves unauthenticated read-only Prometheus metrics on `GET /metrics` from a fixed numeric allowlist (`MetricsSnapshot`, exporting `kvmkit_tls_cert_expiry_seconds` as seconds remaining from the daemon clock and honest OS slot/commit status from `/run/kvmkit-boot/{active-slot,committed}`, reporting `0` for both slots when unknown), excluding switch port labels, usernames, client IPs, tokens, and pasted text.

### Display controls

`AppState::capabilities` gets `has_edid` from `CaptureSource` and `has_usb_reconnect` from `GadgetManager` through `HidEngine`. Mock backends advertise both. V4L2 leaves EDID presets unadvertised because the shipped LT6911C driver exposes DV timings but lacks a `set_edid` pad operation. An explicit admin request can still try `VIDIOC_SUBDEV_S_EDID` on a configured subdevice.

At startup, `LinuxGadgetManager` checks that it can open the configfs `UDC` attribute for reading and writing and read a bound controller name or fall back to a configured name. It never writes during discovery. The flag stays stable across temporary unbinds and does not indicate whether a host is attached.

### System identity

The System panel and `kvmkitctl status` read the same `SystemStatus.os` snapshot as authenticated `GET /api/status` and the control WebSocket.

| Field | Source |
| --- | --- |
| `kvmkit_version` | Running daemon's `CARGO_PKG_VERSION`. The daemon and the Nix package and bundle defaults in `os/version.nix` use the workspace SemVer from `Cargo.toml`. |
| `image_id` | Full boot fingerprint from `boot-fingerprint` in `DaemonConfig.boot_state_dir`, normally `/run/kvmkit-boot`. |
| `nixos_build_id` | `BUILD_ID` in `/etc/os-release` when `ID=nixos`. It identifies the NixOS base and can stay the same across different appliance profiles. |
| `kernel_release` | Running kernel release from `/proc/sys/kernel/osrelease`. |

On GL-RM1PE the [boot fingerprint](boot-rm1pe.md) includes the kernel, device tree, initramfs `/init` and verified root hash. A profile change that changes the installed NixOS closure therefore changes the image ID. The daemon reads the markers left by the initramfs. It performs no new verification. Missing or malformed digests and a fingerprint equal to `verity-roothash` (the rootfs-only fallback) leave `image_id` null.

The panel shows a dash for unavailable identifiers. Older daemons supply only the generic OS build and kernel rows. For compatibility, `build_id` still falls back from `BUILD_ID` to `VERSION_ID` to the daemon version.

## Decisions

**Frame pacing.** At the source rate, V4L2 paces capture. For a lower `max_fps`, `FramePacer` selects frames against successive deadlines so small variations in dequeue time do not accumulate. A forced keyframe starts a new schedule.

**HDMI changes.** A change in input width, height or refresh rate invalidates the cached snapshot and starts a new encoder, even if the viewer cap hides a refresh change. Signal loss also clears the cache. The encoder selects an H.264 level that covers the full input rate up to 60 fps, including Level 5.1 for 2560×1440.

**Encoder buffer ownership.** `RkmppEncoder` uses an internal MPP group limited to four input buffers. MPP recycles each buffer once all references are released. The CPU writes both active planes and clears only padding before submission. After the encoder finishes borrowing the captured NV12 frame, `SnapshotCache` takes ownership of it without another full-frame copy.

**Bearer precedence over browser cookies.** When both `Authorization: Bearer` and `kvmkit_session` arrive on a request, Bearer authentication is evaluated exclusively and cookie auth is ignored (including on `POST /api/auth/logout`) so API automation never collides with browser CSRF checks.

**No daemon-side remote media fetch.** `kvmkitd` exposes `POST /api/media/upload` (serialized single transfer, free-space floor enforced on streamed bytes, `O_NOFOLLOW` regular-file validation, cancelable on principal revocation) and omits remote URL pulling so UID `kvmkit` never initiates outbound network or DNS traffic.

**Plain HTTP restricted to loopback.** `--insecure-http` refuses to bind non-loopback addresses at startup, keeping cleartext transport strictly scoped to local development and CI tests.

## Later

`VideoEncoder`, `CaptureSource`, and `AudioSource` traits keep room for V4L2 M2M, VA-API, BSD-licensed OpenH264 software encoding, and ALSA PCM→Opus capture without altering transport or API code.

## Known limits

- `[hardware]` One GL-RM1PE booted with the [packaged driver and device links](boot-rm1pe.md#kernel-device-tree-and-mpp). A direct client decoded 3,600 H.264 frames at 59.77 fps from a measured 59.797 Hz 1080p input. Chrome rendered 1080p and 1440p. The display rate describes the input, and 1440p60 capture delivered fewer than 60 fps. The trial used uncached DMA buffers. Cached heap synchronization is `[static]` only.
- `[hardware]` After a software reboot with the HDMI source unchanged, the GL-RM1PE captured a 640×480 frame before the first switch request. Direct video stayed live in Orion on an iPhone over cellular while switching between three 640×480 sources. The driver logged two frame-size errors within 0.6 seconds after capture restarted on one 640×480 input. It also logged vertical blanking warnings at stream startup. The warnings stopped once capture settled.
- `[static]` The [LT6911C driver](boot-rm1pe.md#kernel-device-tree-and-mpp) recognizes 640×480, 720×480, 720×576, 1280×720, 1920×1080 and 2560×1440. Unsupported sizes and inconsistent timings report no signal. An external `S_DV_TIMINGS` call can change the configured format until the next detected mode change. The daemon uses `QUERY_DV_TIMINGS` and never sets the input timing.
- Changing `max_fps` during a stream adjusts frame selection. MPP keeps the rate control and GOP length set when the stream opened, so lowering the cap can reduce bitrate and lengthen the interval between keyframes. Raising it can increase bitrate and shorten that interval.
- If capture or encoding fails after consuming a keyframe request, the viewer may need to request another keyframe or wait for the next GOP.
- Linux hardware HDMI audio (`capture::alsa`) currently reports `has_audio() == false` until ALSA PCM→Opus encoding is wired and tested on target hardware (mock mode streams silent Opus DTX frames over WebRTC).
- `h264_mock` and `SoftwareIpcmEncoder` emit `I_PCM` macroblocks for deterministic zero-dependency decoding; frame size scales linearly with resolution and hardware appliances use `--features rkmpp`.
- WebRTC playback has no recorded hardware test yet; browser tests exercise it in mock mode.
