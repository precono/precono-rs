#!/usr/bin/env bash
# Verify a file against a SHA256SUMS manifest.
# Usage: verify-checksum.sh FILE CHECKSUMS_FILE ASSET_NAME
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: verify-checksum.sh FILE CHECKSUMS_FILE ASSET_NAME" >&2
  exit 2
fi

file="$1"
sums="$2"
name="$3"

expected="$(awk -v name="${name}" '
  NF >= 2 {
    f = $2
    sub(/^\*/, "", f)
    if (f == name) {
      print $1
      exit
    }
  }
' "${sums}")"

if [ -z "${expected}" ]; then
  echo "precono: ${name} not found in ${sums}" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "${file}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "${file}" | awk '{print $1}')"
elif command -v openssl >/dev/null 2>&1; then
  actual="$(openssl dgst -sha256 "${file}" | awk '{print $NF}')"
else
  echo "precono: no SHA-256 tool found (sha256sum, shasum or openssl)" >&2
  exit 2
fi

expected="$(printf '%s' "${expected}" | tr 'A-F' 'a-f')"
actual="$(printf '%s' "${actual}" | tr 'A-F' 'a-f')"
if [ "${expected}" != "${actual}" ]; then
  echo "precono: SHA-256 mismatch for ${name}: expected ${expected}, got ${actual}" >&2
  exit 1
fi
echo "precono: verified SHA-256 for ${name}"
