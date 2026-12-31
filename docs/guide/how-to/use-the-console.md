# Use the console

Open the appliance’s HTTPS address in a browser. For initial access, follow [the first connection steps](install-gl-rm1pe.md#sign-in-to-the-trial). The web password and the SSH key are separate. If a one-time code is configured, use the current code from your authenticator.

## Connect the target

| From | To |
| --- | --- |
| Target’s HDMI output | GL-RM1PE **HD IN** |
| Target’s USB host port | GL-RM1PE USB-C **beside HDMI** with a data cable |
| Management network | GL-RM1PE Ethernet |
| Power | PoE or the separate power input |

With a KVM switch, use its shared HDMI output and keyboard or hotkey socket in place of the target’s ports. Leave the GL-RM1PE’s USB-A host port free. See [GL.iNet’s port diagram](https://docs.gl-inet.com/kvm/en/user_guide/gl-rm1pe/quick_setup_guide/).

## See and control a computer

- **Video.** Start with Direct in a browser with H.264 WebCodecs support. Direct uses the same HTTPS connection origin for its WebSocket. WebRTC is an alternative when the browser has a UDP path to the appliance. The NixOS appliance defaults to UDP port 3478. The [hardware frame-rate measurements](../../internals/daemon.md#known-limits) use Direct. Hardware audio capture is unavailable.
- **Input.** Click the video to request control. Wait for **Captured** before typing. Press **Shift+Escape** to release control. The **Keys** menu can send combinations the browser normally handles. Use **Release all keys** if a key appears stuck.
- **Mouse.** Absolute mode sends a position. Relative mode sends motion. If the HDMI screen is part of an extended desktop, the computer may map absolute positions across the entire desktop. Try Relative or temporarily mirror the displays.
- **Display.** Use **Fit** to keep the full picture visible. **Shift+F11** toggles focus mode. **Snapshot** downloads a PNG of the current frame.

The appliance emulates a keyboard and two pointing devices over USB. Closing the console releases held keys and buttons. A pending release after a USB interruption is retried when control is requested again.

## Change inputs

If your [site module](build-gl-rm1pe.md#create-a-site-flake) defines ports, open the port picker and choose one. The appliance sends the configured key sequence. Give the target time to renegotiate HDMI.

**Verify the computer on screen before entering commands or credentials.** The selected number is the last request. A video change is evidence of a transition and cannot identify a host. A timeout can also mean that video took longer than the observation window. Wait for the picture before retrying. A switch that passes through a shortcut can send the digit to the current computer.

## Present read-only media

1. Open **Virtual media**. Upload an `.iso` or `.img` file and select the image on the device.
2. Check that a brief keyboard and mouse disconnect is safe, then choose **Attach**. The target sees a read-only USB storage device.
3. After the target finishes reading, eject the device on the target and choose **Detach**. Detach before rebooting the appliance.

Some hotkey controllers accept only keyboards and mice. Use a direct target USB connection for storage if the switch rejects composite devices. Uploading files uses appliance storage. The GL-RM1PE module mounts the existing exFAT partition without formatting it. If the mount fails, the free-space display can reflect temporary RAM and the default permissions prevent uploads. Check `findmnt /var/lib/kvmkit/media` on the appliance if uploads fail and before relying on persistence.

## Diagnose a problem

| Symptom | First checks |
| --- | --- |
| No HDMI signal | Wake the target and confirm the cable goes to HD IN. Check the actual HDMI output against the [recognized input sizes](../../internals/daemon.md#known-limits). A scaled desktop can use a different wire resolution. Try 1920×1080 at 60 Hz. |
| Picture works, input does not | Run `kvmkitctl status` over SSH. A configured USB device controller (UDC) means the USB host has selected a configuration. Check the data cable and the target’s USB device list if it has not. |
| Input works directly but fails through a switch | Check the switch’s USB hub and keyboard controller on the selected computer. If the controller itself fails to enumerate, changing the appliance’s key sequence cannot help. Arrange a console interruption before restarting the switch. |
| Direct freezes after a burst | Give the decoder a moment to catch up at the next keyframe. If playback stops, choose **Retry video** to reconnect over Direct. |
| WebRTC does not connect | With HDMI present, the console reports a startup failure after about 20 seconds. Choose **Try Direct** for a connection over HTTPS. A VPN that permits HTTPS may still block WebRTC’s UDP traffic. |
| Direct video is unavailable | Check browser H.264 support and the HTTPS origin. Try the other transport. WebRTC requires reachable host candidates and has no relay service built into kvmkit. |
| SSH says `Permission denied (publickey)` | Use the `root` account and the key corresponding to `operator.pub`. The password set by `kvmkitctl` only signs in to the web console. |

## Local control

From an authenticated shell on the appliance, inspect the current state with `kvmkitctl status`. Use `kvmkitctl release` to release input and `kvmkitctl media list` to inspect media. The CLI and browser share one input coordinator. A command can interrupt the current operator. Never write directly to the USB gadget nodes.

See `kvmkitctl --help` for commands and [HID and switch behavior](../../internals/hid-and-switch.md) for timing and recovery details.
