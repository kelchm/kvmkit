#!/usr/bin/env bash
# Sign an unsigned kvmkit .rugixb update bundle out-of-band using rugix-bundler.
# Private signing keys stay strictly on the operator host and never enter the Nix store.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: sign-bundle.sh [--intermediate-cert <cert.pem>]... <unsigned.rugixb> <cert.pem> <key.pem> <signed.rugixb>

Signs an unsigned Rugix update bundle with CMS via `rugix-bundler signatures sign`
and writes the signed bundle atomically alongside `<signed.rugixb>-hash`.
EOF
}

intermediate_args=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --intermediate-cert)
      if [ "$#" -lt 2 ]; then
        echo "ERROR: --intermediate-cert requires a path argument" >&2
        exit 2
      fi
      if [ ! -r "$2" ]; then
        echo "ERROR: intermediate certificate not readable: $2" >&2
        exit 1
      fi
      intermediate_args+=(--intermediate-cert "$2")
      shift 2
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "ERROR: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done

if [ "$#" -ne 4 ]; then
  usage >&2
  exit 2
fi

unsigned_bundle="$1"
sign_cert="$2"
sign_key="$3"
output_bundle="$4"

for required in "$unsigned_bundle" "$sign_cert" "$sign_key"; do
  if [ ! -r "$required" ]; then
    echo "ERROR: required input not readable: $required" >&2
    exit 1
  fi
done

if ! command -v rugix-bundler >/dev/null 2>&1; then
  echo "ERROR: rugix-bundler not found in PATH" >&2
  exit 1
fi

out_dir=$(dirname "$output_bundle")
mkdir -p "$out_dir"

tmp_bundle=$(mktemp "${output_bundle}.tmp.XXXXXX")
tmp_hash=$(mktemp "${output_bundle}-hash.tmp.XXXXXX")
cleanup() {
  local rc=$?
  rm -f "$tmp_bundle" "$tmp_hash"
  return "$rc"
}
trap cleanup EXIT

rugix-bundler signatures sign \
  ${intermediate_args[@]+"${intermediate_args[@]}"} \
  "$unsigned_bundle" \
  "$sign_cert" \
  "$sign_key" \
  "$tmp_bundle"

rugix-bundler hash "$tmp_bundle" > "$tmp_hash"
chmod 0644 "$tmp_bundle" "$tmp_hash"
mv -f "$tmp_bundle" "$output_bundle"
mv -f "$tmp_hash" "${output_bundle}-hash"
trap - EXIT
