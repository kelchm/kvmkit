{ lib
, rustPlatform
, aws-lc
, cmake
, perl
, pkg-config
, kvmkitWeb
, enableRkmpp ? false
, rockchipMpp ? null
}:

let
  fs = lib.fileset;
  daemonSrc = fs.toSource {
    root = ../..;
    fileset = fs.unions [
      ../../Cargo.toml
      ../../Cargo.lock
      ../../daemon
      ../../boards/gl-rm1pe/bootctl
    ];
  };
in
rustPlatform.buildRustPackage {
  pname = "kvmkit-daemon";
  version = import ../version.nix;

  src = daemonSrc;

  cargoLock = {
    lockFile = ../../Cargo.lock;
  };

  nativeBuildInputs = [
    cmake
    perl
    pkg-config
  ];

  buildInputs =
    [ aws-lc ]
    ++ lib.optionals (enableRkmpp && rockchipMpp != null) [
      rockchipMpp
    ];

  cargoBuildFlags = [
    "-p" "kvmkitd"
    "-p" "kvmkitctl"
  ];

  buildFeatures = lib.optionals enableRkmpp [ "kvmkitd/rkmpp" ];

  # Populate web/dist from the built Svelte 5 bundle so daemon/crates/kvmkitd/build.rs
  # embeds the real production console via rust-embed.
  preBuild = ''
    mkdir -p web/dist
    cp -r ${kvmkitWeb}/. web/dist/
  '';

  # Daemon unit and integration tests run in CI via `cargo test --workspace`;
  # skip redundant re-execution during appliance image builds.
  doCheck = false;

  meta = with lib; {
    description = "kvmkitd IP-KVM daemon and kvmkitctl local administrative CLI";
    license = licenses.mit;
    mainProgram = "kvmkitd";
  };
}
