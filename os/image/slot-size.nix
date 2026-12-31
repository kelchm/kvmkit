# SPDX-License-Identifier: MIT
# Two equal slots must fit a signed 64-bit device size. Verity uses 4 KiB blocks.
let
  maxBytes = builtins.div 9223372036854775807 2;
  valid = n: builtins.isInt n && n > 0;
in
{
  validMiB = n: valid n && n <= builtins.div maxBytes (1024 * 1024);
  validBytes = n: valid n && n <= maxBytes && (builtins.div n 4096) * 4096 == n;
}
