{ lib
, runCommand
, formats
, rugix
}:

{ name ? "kvmkit-update"
, boardId
, rootfsImage
, fitImage ? null
, securityEpoch ? 1
, version ? import ../version.nix
}:

let
  tomlFormat = formats.toml { };

  payloads =
    [
      {
        filename = "rootfs.verity.img";
        delivery = {
          type = "slot";
          slot = "${boardId}-rootfs";
        };
        block-encoding = {
          hash-algorithm = "sha512-256";
          chunker = "casync-64";
          deduplicate = true;
        };
      }
    ]
    ++ lib.optionals (fitImage != null) [
      {
        filename = "boot.fit";
        delivery = {
          type = "slot";
          slot = "${boardId}-fit";
        };
        block-encoding = {
          hash-algorithm = "sha512-256";
          chunker = "casync-64";
          deduplicate = true;
        };
      }
    ];

  bundleManifest = tomlFormat.generate "rugix-bundle.toml" {
    update-type = "full";
    hash-algorithm = "sha512-256";
    inherit payloads;
  };

  # Rugix v1.5.1 forbids declaring both `version` and `value` on the same capability:
  # `kvmkit.board` uses exact string matching (`value`) and `kvmkit.security-epoch` uses
  # semver requirement matching (`version`).
  osComponent = tomlFormat.generate "kvmkit-os.toml" {
    id = "kvmkit-os";
    inherit version;
    provides = [
      {
        id = "kvmkit.board";
        value = boardId;
      }
      {
        id = "kvmkit.security-epoch";
        version = "${toString securityEpoch}.0.0";
      }
    ];
  };
in
runCommand "${name}-${boardId}-rugixb" {
  # Staging independently checks the component and reproduces the unsigned bundle.
  passthru = { inherit osComponent; };
  nativeBuildInputs = [ rugix ];
} ''
  set -euo pipefail

  mkdir -p bundle/payloads bundle/components "$out"

  cp ${bundleManifest} bundle/rugix-bundle.toml
  cp ${osComponent} bundle/components/kvmkit-os.toml
  ln -s ${rootfsImage}/rootfs.verity.img bundle/payloads/rootfs.verity.img
  ${lib.optionalString (fitImage != null) ''
    ln -s ${fitImage} bundle/payloads/boot.fit
  ''}

  # Emit unsigned bundles from Nix so signing private keys never enter /nix/store.
  # Sign out-of-band on the operator host with os/updater/sign-bundle.sh.
  rugix-bundler bundle bundle "$out/update.rugixb"
  rugix-bundler hash "$out/update.rugixb" > "$out/update.rugixb-hash"

  cat > "$out/metadata.json" <<EOF
{"board_id":${builtins.toJSON boardId},"version":${builtins.toJSON version},"security_epoch":${toString securityEpoch},"signed":false}
EOF
''
