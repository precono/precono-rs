#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
printf 'precono checksum fixture\n' > "${work}/asset.tar.gz"
printf 'different content\n' > "${work}/other.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then
  hash="$(sha256sum "${work}/asset.tar.gz" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  hash="$(shasum -a 256 "${work}/asset.tar.gz" | awk '{print $1}')"
else
  hash="$(openssl dgst -sha256 "${work}/asset.tar.gz" | awk '{print $NF}')"
fi
printf '%s  asset.tar.gz\n' "${hash}" > "${work}/SHA256SUMS"
bash "${root}/scripts/verify-checksum.sh" "${work}/asset.tar.gz" "${work}/SHA256SUMS" asset.tar.gz >/dev/null
if bash "${root}/scripts/verify-checksum.sh" "${work}/other.tar.gz" "${work}/SHA256SUMS" asset.tar.gz >/dev/null 2>&1; then
  echo "precono-checksum-test: mismatch was not rejected" >&2
  exit 1
fi
if bash "${root}/scripts/verify-checksum.sh" "${work}/asset.tar.gz" "${work}/SHA256SUMS" missing.tar.gz >/dev/null 2>&1; then
  echo "precono-checksum-test: missing asset was not rejected" >&2
  exit 1
fi
echo "precono-checksum-test: OK"
