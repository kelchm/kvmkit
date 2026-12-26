# KVM daemon (`kvmkitd` and `kvmkitctl`)

The `daemon/` Cargo workspace implements `kvmkit-core`, `kvmkitd`, and `kvmkitctl`. It owns video capture, H.264 encoding, HDMI audio capture, Direct WebCodecs and WebRTC ICE-lite media transport, authentication and TLS termination, read-only virtual media, local administrative IPC, and read-only Prometheus metrics. HID ownership and downstream switch behavior live in [`hid-and-switch.md`](hid-and-switch.md).

## How it works

`kvmkit-core` defines shared configuration (`DaemonConfig`), wire schemas (`Capabilities`, `SystemStatus`, `BinaryVideoFrame`, `ControlClientMsg`, `ControlServerMsg`, `AuthFile`, `IpcRequest`, `IpcResponse`), hardware traits (`CaptureSource`, `VideoEncoder`, `AudioSource`, `HidSink`, `GadgetManager`, `SwitchController`, `Clock`), USB HID usage tables (`hid_keymap`), and a clean-room Annex-B H.264 Baseline `I_PCM` + PNG test generator (`h264_mock`).

`kvmkitd` assembles the runtime in `start_server_with_clock`:

1. **Authentication and TLS (`auth`, `tls`):** `AuthManager` reads root-owned credentials (`auth.json` and optional mandatory `declarative_path`, enforcing `uid == 0`, exact mode `0640` or `0440`, and no symlinks on Unix when `enforce_file_permissions` is enabled). Password verification runs Argon2id (`m=65536`, `t=3`, `p=1`) under a concurrency semaphore of 1 with a 4-slot queue and a bounded per-IP `RemoteAddr` LRU rate limiter. Optional RFC 6238 TOTP persists `last_accepted_step` atomically to `totp-state.json` before login succeeds. Browser sessions (`kvmkit_session`, `HttpOnly; SameSite=Strict`, `Secure` under TLS, cap 16 with oldest eviction) and scoped Bearer tokens (`kvmk_<16hex>_<43b64url>`, scopes `readonly`/`console`/`admin`) register under one unified `PrincipalId` with cancellation tokens broadcast to all transports and `HidEngine`. `TlsManager` loads TLS 1.2+ `rustls` credentials (strictly enforcing `0600` regular-file owner-only private keys), generates an ECDSA P-256 fallback if unconfigured, and swaps certificates atomically on `SIGHUP` via `ArcSwap`.
2. **Capture and encoding (`capture`):** `build_capture` selects `MockCaptureSource` in `--mock` mode (or non-Linux hosts) and Linux V4L2/ALSA wrappers on Linux hardware. Rockchip MPP zero-copy H.264 encoding lives behind `#[cfg(all(target_os = "linux", feature = "rkmpp"))]` in `capture::rkmpp`, keeping default `cargo test` free of vendor SDKs. `GET /api/snapshot` works 24/7 with or without active browser viewers and returns `503 no_hdmi_signal` when dark.
3. **Transports (`transport`):** `ConnectionLimiter` enforces hard caps (4 global / 2 per principal) independently across Direct video WebSockets (`/api/ws/video`), control WebSockets (`/api/ws/control`), and WebRTC peers (`/api/webrtc/offer`, including in-progress negotiation slots). Direct video streams 24-byte framed `BinaryVideoFrame` Annex-B H.264 access units through a bounded 4-frame / 2 MiB ring that drops inter-frames on slow peers until the next IDR. WebRTC uses `str0m` ICE-lite multiplexed on a single UDP port with zero STUN/TURN servers and a 15 s negotiation timeout.
4. **HTTP API and embedded console (`api`, `api::webui`):** Every response carries a zero-external-origin CSP (`connect-src 'self'`, `worker-src 'self'`, `frame-ancestors 'none'`), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and `Cross-Origin-Opener-Policy: same-origin`, with `Cache-Control: no-store` on `/api/*`. Cookie-authenticated or unauthenticated browser mutations require `X-KVMKit-Request: 1` and a canonical `Origin` match (or `Sec-Fetch-Site: same-origin` when `Origin` is absent). `build.rs` stages `web/dist/` (or a minimal fallback page when `web/dist/` has not been built) for `rust-embed`.
5. **Local IPC and CLI (`ipc`, `kvmkitctl`):** On Linux, `kvmkitd` adopts systemd socket-activated FD 3 (`LISTEN_PID` / `LISTEN_FDS`) and validates `SO_PEERCRED` `uid == 0` on every connection; on non-Linux hosts, IPC binds only in `--mock` mode with `0600` permissions. `kvmkitctl` sends line-delimited JSON requests (`<= 64 KiB`) for `status`, `switch`, `type`, `hold`, `cancel`, `release`, `snapshot`, `media`, and `usb`, and manages `/persist/kvmkit/auth.json` directly as root (`auth set-password`, `totp-init`, `totp-disable`, `token-create`, `token-list`, `token-revoke`, `session-revoke`) while notifying a running `kvmkitd` to reload and revoke invalidated sessions or tokens.
6. **Metrics (`metrics`):** An optional separate listener serves unauthenticated read-only Prometheus metrics on `GET /metrics` from a fixed numeric allowlist (`MetricsSnapshot`), excluding switch port labels, usernames, client IPs, tokens, and pasted text.

## Decisions

**Bearer precedence over browser cookies.** When both `Authorization: Bearer` and `kvmkit_session` arrive on a request, Bearer authentication is evaluated exclusively and cookie auth is ignored so API automation never collides with browser CSRF checks.

**No daemon-side remote media fetch.** `kvmkitd` exposes `POST /api/media/upload` (serialized single transfer, free-space floor enforced on streamed bytes, `O_NOFOLLOW` regular-file validation) and omits remote URL pulling so UID `kvmkit` never initiates outbound network or DNS traffic.

**Plain HTTP restricted to loopback.** `--insecure-http` refuses to bind non-loopback addresses at startup, keeping cleartext transport strictly scoped to local development and CI tests.

## Later

`VideoEncoder` and `CaptureSource` traits keep room for V4L2 M2M, VA-API, and BSD-licensed OpenH264 software encoding alongside `rkmpp` without altering transport or API code.

## Known limits

- Linux V4L2 capture (`capture::v4l2`), ALSA capture (`capture::alsa`), Rockchip MPP FFI (`capture::rkmpp`), `SO_PEERCRED`, and systemd FD 3 socket activation are compiled or unit-tested statically (`[static]`) and have not yet been verified on physical GL-RM1PE hardware (`[hardware]`).
- `h264_mock` emits `I_PCM` macroblocks for deterministic zero-dependency WebCodecs decoding in mock mode; frame size scales linearly with resolution and is intended only for mock/CI viewports.
