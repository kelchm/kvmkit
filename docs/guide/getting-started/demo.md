# Try kvmkit without a board

The demo runs the web console and daemon on your workstation. It generates a moving test pattern and records input in memory. It cannot operate another computer or validate hardware capture, a physical switch or a boot image.

## Run with Nix

The flake provides the daemon on ARM64 macOS, ARM64 Linux and x86-64 Linux. Enable the `nix-command` and `flakes` features. The first run can take a while because the package includes the web console and Rust service.

From a kvmkit checkout, run the following command. To use the published repository directly, replace `.#kvmkit-daemon` with `github:kelchm/kvmkit#kvmkit-daemon`.

```sh
KVMKIT_MOCK_PASSWORD=local-demo nix run .#kvmkit-daemon -- \
  --mock --insecure-http --listen 127.0.0.1:8080 --metrics-listen none --webrtc-udp-port 0
```

## Run from source

Use Rust 1.89 or newer with Cargo, a C compiler, CMake, Perl and pkg-config. Install the Node.js and pnpm versions pinned in [the tool manifest](../../../.mise.toml). Run from the repository root on macOS or Linux.

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web build
KVMKIT_MOCK_PASSWORD=local-demo cargo run --locked --bin kvmkitd -- \
  --mock --insecure-http --listen 127.0.0.1:8080 --metrics-listen none --webrtc-udp-port 0
```

Build the web bundle first. The daemon embeds the files present in `web/dist` at compile time. If the browser displays a placeholder, build the web bundle and run the Cargo command again.

## Explore

1. Open [http://127.0.0.1:8080/](http://127.0.0.1:8080/) in a current Chromium browser and use the demo password `local-demo`.
2. Open the port picker and choose a different input. Before the first request the button reads **Select port**. The test pattern changes. The port indicator records your request. A real hotkey switch cannot confirm its current position.
3. Try **View** → **Save snapshot** to download the generated frame. On desktop, click the picture to capture input and press **Shift+Escape** to release it. On a phone, try the magnifier and **Send keys**.
4. Open the appliance name to inspect **System** or **Sign out**. Stop the daemon with Ctrl+C in the terminal.

The HTTP listener is restricted to your workstation, metrics are off and WebRTC uses an available loopback UDP port. If TCP port 8080 is occupied, choose another port in both the command and the URL. Only use throwaway data for the demo. Mock uploads can leave files on your workstation under the temporary `kvmkit-mock-<pid>` directory.

For the real device, start with [a site image and your own SSH key](../how-to/build-gl-rm1pe.md).
