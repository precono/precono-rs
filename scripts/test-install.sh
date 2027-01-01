#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
version="9.9.9"
os="$(uname -s)"
arch="$(uname -m)"
case "${os}:${arch}" in
  Linux:x86_64|Linux:amd64) target="x86_64-unknown-linux-gnu" ;;
  Linux:aarch64|Linux:arm64) target="aarch64-unknown-linux-gnu" ;;
  Darwin:x86_64) target="x86_64-apple-darwin" ;;
  Darwin:arm64|Darwin:aarch64) target="aarch64-apple-darwin" ;;
  *) echo "precono-install-test: skipped unsupported platform"; exit 0 ;;
esac

mkdir -p "${work}/release" "${work}/stage/precono-${version}-${target}"
for binary in precono preconod precono-lsp precono-mcp; do
  printf '#!/bin/sh\necho %s %s\n' "${binary}" "${version}" \
    > "${work}/stage/precono-${version}-${target}/${binary}"
  chmod 0755 "${work}/stage/precono-${version}-${target}/${binary}"
done
tar -czf "${work}/release/precono-${version}-${target}.tar.gz" \
  -C "${work}/stage" "precono-${version}-${target}"
(
  cd "${work}/release"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum ./*.tar.gz | sed 's#  \./#  #' > SHA256SUMS
  else
    shasum -a 256 ./*.tar.gz > SHA256SUMS
  fi
)

PRECONO_VERSION="${version}" \
PRECONO_BASE_URL="file://${work}/release" \
PRECONO_INSTALL_DIR="${work}/bin" \
  sh "${root}/scripts/install.sh" >/dev/null
for binary in precono preconod precono-lsp precono-mcp; do
  actual="$(${work}/bin/${binary})"
  [ "${actual}" = "${binary} ${version}" ] || {
    echo "precono-install-test: unexpected output from ${binary}: ${actual}" >&2
    exit 1
  }
done

printf 'corrupt\n' > "${work}/release/precono-${version}-${target}.tar.gz"
if PRECONO_VERSION="${version}" \
  PRECONO_BASE_URL="file://${work}/release" \
  PRECONO_INSTALL_DIR="${work}/bad-bin" \
  sh "${root}/scripts/install.sh" >/dev/null 2>&1; then
  echo "precono-install-test: corrupted archive was not rejected" >&2
  exit 1
fi
musl_target="x86_64-unknown-linux-musl"
mkdir -p "${work}/stage-musl/precono-${version}-${musl_target}"
for binary in precono preconod precono-lsp precono-mcp; do
  printf '#!/bin/sh\necho %s %s\n' "${binary}" "${version}" \
    > "${work}/stage-musl/precono-${version}-${musl_target}/${binary}"
  chmod 0755 "${work}/stage-musl/precono-${version}-${musl_target}/${binary}"
done
tar -czf "${work}/release/precono-${version}-${musl_target}.tar.gz" \
  -C "${work}/stage-musl" "precono-${version}-${musl_target}"
(
  cd "${work}/release"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum ./*.tar.gz | sed 's#  \./#  #' > SHA256SUMS
  else
    shasum -a 256 ./*.tar.gz > SHA256SUMS
  fi
)
PRECONO_VERSION="${version}" \
PRECONO_TARGET="${musl_target}" \
PRECONO_BASE_URL="file://${work}/release" \
PRECONO_INSTALL_DIR="${work}/musl-bin" \
  sh "${root}/scripts/install.sh" >/dev/null
[ "$(${work}/musl-bin/precono)" = "precono ${version}" ] || {
  echo "precono-install-test: musl target override failed" >&2
  exit 1
}
echo "precono-install-test: OK"
