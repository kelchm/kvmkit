# SPDX-License-Identifier: MIT
# Called by the health service, with a FIT digest only for explicit confirmation.
{ pkgs, bootctl }:

pkgs.writeShellScript "rm1pe-trial-control" ''
  set -euo pipefail
  if [ "$#" -eq 1 ]; then
    ${bootctl} promote --expected-fit-sha256="$1" >&2
    echo "Primary verified. Recording the commitment through Rugix." >&2
  fi
  exec ${bootctl} trial-status
''
