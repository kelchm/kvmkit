# SPDX-License-Identifier: MIT
# Builds the GL-RM1PE Rugix custom boot-flow controller (rm1pe-bootctl).

{ lib
, rustPlatform
}:

let
  fs = lib.fileset;
  bootctlSrc = fs.toSource {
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
  pname = "rm1pe-bootctl";
  version = import ../../os/version.nix;

  src = bootctlSrc;

  cargoLock = {
    lockFile = ../../Cargo.lock;
  };

  cargoBuildFlags = [
    "-p" "rm1pe-bootctl"
  ];

  # Unit and crash-recovery integration tests run via `cargo test --workspace`.
  doCheck = false;

  meta = with lib; {
    description = "Power-loss safe Rugix custom boot-flow controller for GL-RM1PE";
    license = licenses.mit;
    mainProgram = "rm1pe-bootctl";
  };
}
