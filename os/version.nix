# SPDX-License-Identifier: MIT
(builtins.fromTOML (builtins.readFile ../Cargo.toml)).workspace.package.version
