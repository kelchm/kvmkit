# kvmkit

kvmkit is an open-source operating system and browser console for an IP-KVM. It replaces the firmware on a **GL.iNet Comet PoE (GL-RM1PE)**. You can see a computer’s HDMI output, control its keyboard and mouse, and present a read-only installer image over USB.

The appliance has its own network connection. The computer you control needs no agent, network connection or working operating system. A compatible HDMI/USB switch lets one appliance serve several computers.

**Pre-release.** One GL-RM1PE has completed installation and normal reboots. Start with the demo if you’re evaluating the project. Installing on a board changes its internal storage, and a full factory restore has yet to be demonstrated.

[Try the console](#try-the-console) · [Hardware support](#hardware-support) · [Install on a GL-RM1PE](docs/guide/how-to/install-gl-rm1pe.md) · [Use the console](docs/guide/how-to/use-the-console.md)

## Try the console

On a machine with Nix and flakes enabled, run this local demo. It uses a simulated video source, eight sample ports and mock USB devices. It sends no keyboard or mouse input to real computers.

```sh
KVMKIT_MOCK_PASSWORD=local-demo nix run github:kelchm/kvmkit#kvmkit-daemon -- \
  --mock --insecure-http --listen 127.0.0.1:8080 --metrics-listen none --webrtc-udp-port 0
```

Open [the demo](http://127.0.0.1:8080/) in Chrome or Chromium and enter `local-demo`. Choose a port to change the test pattern. Stop the process with Ctrl+C. This password and loopback HTTP setup are for the demo only.

The [local demo guide](docs/guide/getting-started/demo.md) covers the supported development systems, building with Cargo and pnpm, and troubleshooting.

## Hardware support

| Component | Current status |
| --- | --- |
| GL.iNet Comet PoE **GL-RM1PE** (Rockchip RV1126B-P) | First hardware target. One unit passed recovery boot, installation, verified normal boot and subsequent reboots. |
| Other GL.iNet models, other ARM boards and x86 PCs | No supported board image or installation procedure. Do not use the GL-RM1PE files on them. |
| Video | Automatic HDMI detection and hardware H.264 encoding. Direct streaming tested at 1080p60 and 1440p60. Hardware audio capture is unavailable. |
| USB input and storage | Boot keyboard, absolute and relative pointing devices, and read-only virtual media. Attach and detach reconnect USB. |
| Downstream switches | Configurable keyboard shortcuts. Tested on two channels of one eight-port switch. The console reports the last request and any video transition. Confirm the displayed host before typing. |
| Updates and recovery | Read-only root filesystem verified with `dm-verity`. A/B and failure handling tested in software. A subsequent physical A/B update, watchdog reset and full restore remain unverified. |

See the [hardware evidence](docs/internals/boot-rm1pe.md#known-limits) and [capture measurements](docs/internals/daemon.md#known-limits) for the exact limits.

## Use a real appliance

1. **[Build a site image](docs/guide/how-to/build-gl-rm1pe.md)** with your own SSH public key. A separate Nix flake pins kvmkit and supplies network, switch and optional service settings.
2. **[Install on the GL-RM1PE](docs/guide/how-to/install-gl-rm1pe.md)** after checking recovery access and verifying a complete backup. Boot the trial and test it before deciding whether to make it permanent.
3. **[Operate the console](docs/guide/how-to/use-the-console.md)** over HTTPS on a trusted management network or VPN. SSH uses keys. Set the web password separately with `kvmkitctl auth set-password`.

The appliance image can include NetBird, Tailscale, WireGuard, ACME certificate renewal and Prometheus metrics. Provision credentials on the device. Keep private material out of the build and use a separate backup for device state.

## Project map

| Area | Source and internals |
| --- | --- |
| Web console | [Svelte and TypeScript](web/) · [Video, input and browser support](docs/internals/web-console.md) |
| KVM service and local CLI | [Rust workspace](daemon/) · [Capture and transport](docs/internals/daemon.md) · [USB and switch control](docs/internals/hid-and-switch.md) |
| Operating system | [NixOS modules and image tooling](os/) · [Verified boot and updates](docs/internals/os-and-updates.md) |
| Hardware | [Boards](boards/) · [SoC support](platforms/) · [GL-RM1PE boot controller](boards/gl-rm1pe/bootctl/) |

Read the [architecture](ARCHITECTURE.md) and [contribution guide](CONTRIBUTING.md) before proposing a change. For a sensitive report, follow [the private reporting instructions](SECURITY.md).

## Licence

[MIT](LICENSE) by default. Linux kernel patches and device trees have separate terms. See [the file mappings](REUSE.toml) and [licence texts](LICENSES/).
