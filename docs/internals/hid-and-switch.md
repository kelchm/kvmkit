# HID engine, USB gadget, and switch coordination

`kvmkitd::hid`, `kvmkitd::switch`, and `kvmkitd::media` serialize all keyboard, mouse, USB gadget, virtual media, and external KVM switch operations behind one coordinator (`HidEngine`) so disconnects, tab takeovers, job cancellations, and CLI overrides never leave stuck keys or misreported switch state.

## How it works

### Generation-tracked HID ownership (`HidEngine`)

The CLI and web console share the same input state.

- **Capture ownership** advances with the monotonic `owner_gen`. An exclusive job blocks `acquire_capture` with `Conflict`. Otherwise the engine advances the generation and releases the keyboard and relative mouse before granting the lease. If an absolute mouse release is pending, it uses the last coordinates so releasing buttons does not move the pointer. Late input and disconnect cleanup from an older generation leave the new owner undisturbed.
- **Release triggers** include browser blur (`ReleaseAll`), WebSocket disconnect, principal revocation, explicit `POST /api/hid/release`, job completion or cancellation, and switch or gadget transitions. On `SIGTERM`, `shutdown_bounded` has 500 ms for a best-effort final release.
- **A failed release** sets `pending_neutral`. Later input retries the release first and is rejected with `PendingNeutral` until it succeeds.
- **Exclusive jobs** share one slot. These include `Paste` (up to 16 KiB, paced via `ascii_char_to_hid` without logging text), `BiosHold` (400 ms down and 100 ms up for 1–120 s across USB re-enumeration), `Switch` and `UsbReconnect`. Conflicting requests receive `409 Conflict`.

### Raw nonblocking Linux HID and pure-HID gadget (`linux_hidg`, `linux_gadget`)

On Linux, `LinuxHidSink` opens `/dev/hidg0..2` with `O_WRONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW` and runs raw `libc::write` + `libc::poll` loops inside `spawn_blocking` under bounded per-report (250 ms) and cumulative deadlines. `EAGAIN` timeouts increment `write_stalls_total`; `ESHUTDOWN` / `ENODEV` / `EPIPE` closes the cached descriptor cleanly without spinning.

`LinuxGadgetManager` defaults to pure HID (`00/00/00`) with `mass_storage.0` unlinked. When attaching a validated regular `.iso`/`.img` file, it opens the file with `O_NOFOLLOW | O_NONBLOCK` and passes `/proc/self/fd/<fd>` to `functions/mass_storage.0/lun.0/file` while leaving `lun.0/ro` untouched (locked to `1` and owned `root:root` by the boot-time gadget unit).

Before unbinding `UDC`, `HidEngine` attempts a neutral release and closes the HID handles. If an attach or reconnect fails during rebind, the gadget manager attempts to unlink storage, clear the backing file and restore pure HID. If the local HID nodes fail to reopen after a successful attach or reconnect, the engine also attempts to detach storage.

After reconnect, detach or a rollback following a failed reopen, `neutral_after_rebind` always attempts a release when the nodes reopen, unless shutdown takes over. It retries only on `HidDisconnected`. Reopening and waiting for the host share a two-second window. The final attempt retains the normal 250 ms deadline per report. The coordinator holds the USB job throughout. A failed release keeps input blocked until a release succeeds. The media manager continues tracking any image still attached.

### Honest switch state (`SwitchCoordinator`)

`SwitchCoordinator` implements `HidHotkey` switching without pretending port readback exists (`has_readback: false`):

1. Subscribes to `CaptureSource::subscribe_events()` **before** sending hotkeys so short blanking pulses are never missed.
2. Acquires the exclusive `Switch` slot on `HidEngine`, sending the configured prefix + port digit (`LCtrl, LCtrl, <n>` by default) with configurable hold and inter-key pacing.
3. Watches real-time `CaptureEvent` transitions up to `observe_timeout_ms` and reports one honest `SwitchEvidence` value (`video_returned`, `video_detected`, `video_changed`, `no_transition_observed`, or `timeout`) alongside `last_requested_port`.

## Decisions

**Single coordinator for both HID and gadget transitions.** Serializing media attach/detach and USB soft-reconnect through `HidEngine` guarantees active paste/hold jobs are blocked or cancelled and `/dev/hidgN` descriptors are closed and reopened cleanly across UDC re-enumeration.

**Read-only virtual media only in v1.** `MediaManager` enforces `read_only = true`, flat `.iso`/`.img` filenames, zero symlinks (`O_NOFOLLOW`), one upload at a time with a free-space floor (`statvfs`), and `409 Conflict` when attempting to overwrite or delete the attached image.

## Known limits

- `[hardware]` On one eight-port switch, two left Ctrl presses followed by a digit selected another input and returned to the original one. USB logs on the original host showed the hub disconnect and all three HID interfaces reappear. The longer transition between 1080p60 and 1440p60 exceeded the default 3.5-second observation window.
- `[hardware]` With a 10-second observation window, 14 requests covered all eight ports. Twelve produced a mode change. A switch between two 640×480 sources produced signal loss and recovery. A switch between two 1080p sources produced no observable transition. Requesting the same destination from 1440p produced a mode change. All 14 snapshots matched the reported dimensions. The switch provided no port readback.
- `[hardware]` On one GL-RM1PE recovery trial, the HID nodes reopened and the UDC still showed `configured` about 450 ms before the Linux host completed enumeration. With the updated daemon running from RAM, ten reconnects took 674–752 ms each over HTTP. The target received keyboard, absolute mouse and relative mouse events after every cycle. Physical USB disconnect and recovery, read-only ISO reconnect and return to pure HID also passed. This test used a staged ISO and did not exercise firmware setup screens or persistent uploads; read-only `.img` files are also accepted by the daemon without a recorded hardware attach.
- Status requests that read media state can wait for the current USB transition to complete. If the target stops polling a previously queued release, a repeated write can time out and leave a release pending.
- A successful HID write queues a report at the USB endpoint. The daemon cannot confirm that the target application consumed it.
- External hotkey KVM switches provide no port readback; when switching to the already-active port, `SwitchCoordinator` reports `no_transition_observed` rather than claiming confirmed port truth.
