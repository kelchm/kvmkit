#!/usr/bin/env bash
set -euo pipefail

# Verify public-ready and clean-room boundaries across tracked repository files.
# Fails if private local paths, private environment patterns, or forbidden
# GPL/source-available userspace references appear outside permitted directories.

fail=0

check_pattern() {
  local label="$1"
  local pattern="$2"
  shift 2
  local matches rc=0
  matches=$(git grep -n -I -E -- "$pattern" "$@" 2>/dev/null) || rc=$?
  if [ "$rc" -eq 0 ] && [ -n "$matches" ]; then
    echo "ERROR [$label]: forbidden pattern matched:" >&2
    printf '%s\n' "$matches" >&2
    fail=1
  elif [ "$rc" -gt 1 ]; then
    echo "ERROR [$label]: git grep failed with exit code $rc" >&2
    fail=1
  fi
}

# Local machine user paths (exclude AGENTS.md and skills that document the rule itself)
check_pattern "local-user-path" '(/Users/[A-Za-z0-9._-]+|/home/[A-Za-z0-9._-]+|C:\\Users\\[A-Za-z0-9._-]+)' \
  -- . ':!AGENTS.md' ':!.agents/skills/**' ':!scripts/check-public-ready.sh'

# RFC 1918 private LAN ranges (10/8, 172.16/12, 192.168/16) and Tailscale CGNAT literals.
# Use portable POSIX ERE boundaries so BSD (macOS) and GNU (Linux) git grep match identically,
# including sentence-ending addresses like `10.23.45.67.` while ignoring 5-octet version/OID strings.
ip_pre='(^|[^0-9.])'
ip_post='(\.([^0-9]|$)|[^0-9.]|$)'
check_pattern "private-ip-10" "${ip_pre}10\\.[0-9]{1,3}\\.[0-9]{1,3}\\.[0-9]{1,3}${ip_post}" \
  -- . ':!scripts/check-public-ready.sh'
check_pattern "private-ip-172-16" "${ip_pre}172\\.(1[6-9]|2[0-9]|3[01])\\.[0-9]{1,3}\\.[0-9]{1,3}${ip_post}" \
  -- . ':!scripts/check-public-ready.sh'
check_pattern "tailscale-cgnat" "${ip_pre}100\\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\\.[0-9]{1,3}\\.[0-9]{1,3}${ip_post}" \
  -- . ':!scripts/check-public-ready.sh'

# Check 192.168/16 across the repository while narrowly exempting the documented
# stock GL.iNet U-Boot HTTP failsafe address (192.168.1.1) in the hardware contract skill.
matches_192=""
rc_192=0
matches_192=$(git grep -n -I -E -- "${ip_pre}192\\.168\\.[0-9]{1,3}\\.[0-9]{1,3}${ip_post}" \
  -- . ':!scripts/check-public-ready.sh' 2>/dev/null) || rc_192=$?
if [ "$rc_192" -gt 1 ]; then
  echo "ERROR [private-ip-192-168]: git grep failed with exit code $rc_192" >&2
  fail=1
elif [ "$rc_192" -eq 0 ] && [ -n "$matches_192" ]; then
  filtered_192=$(printf '%s\n' "$matches_192" | grep -Ev '^\.agents/skills/kvmkit-hardware/SKILL\.md:[0-9]+:.*U-Boot HTTP failsafe \(`192\.168\.1\.1`\)\.$' || true)
  if [ -n "$filtered_192" ]; then
    echo "ERROR [private-ip-192-168]: forbidden pattern matched:" >&2
    printf '%s\n' "$filtered_192" >&2
    fail=1
  fi
fi

# Private key PEM material accidentally committed
check_pattern "private-key-pem" '-----BEGIN ([A-Z0-9 ]+ )?PRIVATE KEY-----' \
  -- . ':!scripts/check-public-ready.sh'

# Prohibited GPL/PolyForm userspace source headers inside MIT directories
mit_dirs=()
for d in daemon web os docs scripts; do
  [ -d "$d" ] && mit_dirs+=("$d/")
done
if [ "${#mit_dirs[@]}" -gt 0 ]; then
  # REUSE-IgnoreStart
  check_pattern "gpl-in-mit-dir" 'SPDX-License-Identifier:[[:space:]]*GPL-' \
    -- "${mit_dirs[@]}" ':!scripts/check-public-ready.sh'
  # REUSE-IgnoreEnd
  check_pattern "polyform-reference" 'PolyForm-Shield|PolyForm Shield' \
    -- "${mit_dirs[@]}" ':!scripts/check-public-ready.sh'
fi

# Verify no Svelte {@html} directive in web/
if [ -d web/src ]; then
  check_pattern "svelte-at-html" '\{@html([^A-Za-z0-9_]|$)' -- web/src/
fi

if [ "$fail" -ne 0 ]; then
  echo "Public-ready / clean-room check FAILED." >&2
  exit 1
fi

echo "Public-ready / clean-room check passed."
