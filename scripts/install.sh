#!/bin/sh
# Install precono, preconod, precono-lsp and precono-mcp from a GitHub release.
# Usage:
#   curl -fsSL https://github.com/precono/precono-rs/releases/latest/download/install.sh | sh
# Environment overrides:
#   PRECONO_VERSION      release version (default: latest release)
#   PRECONO_INSTALL_DIR  destination directory (default: ~/.local/bin)
#   PRECONO_TARGET       override the detected Rust target triple
set -eu

need() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "precono-install: required command not found: $1" >&2
    exit 1
  fi
}

need curl
need tar

os="$(uname -s)"
arch="$(uname -m)"
target="${PRECONO_TARGET:-}"
if [ -z "${target}" ]; then
  is_musl=0
  if [ "${os}" = "Linux" ]; then
    if [ -f /etc/alpine-release ]; then
      is_musl=1
    else
      for ld in /lib/ld-musl-*; do
        if [ -e "${ld}" ]; then
          is_musl=1
          break
        fi
      done
    fi
  fi
  case "${os}:${arch}:${is_musl}" in
    Linux:x86_64:1|Linux:amd64:1) target="x86_64-unknown-linux-musl" ;;
    Linux:aarch64:1|Linux:arm64:1) target="aarch64-unknown-linux-musl" ;;
    Linux:x86_64:0|Linux:amd64:0) target="x86_64-unknown-linux-gnu" ;;
    Linux:aarch64:0|Linux:arm64:0) target="aarch64-unknown-linux-gnu" ;;
    Darwin:x86_64:*) target="x86_64-apple-darwin" ;;
    Darwin:arm64:*|Darwin:aarch64:*) target="aarch64-apple-darwin" ;;
    *)
      echo "precono-install: unsupported platform ${os} ${arch}" >&2
      echo "precono-install: download a release archive manually or run: cargo install precono" >&2
      exit 1
      ;;
  esac
fi

version="${PRECONO_VERSION:-}"
if [ -z "${version}" ]; then
  need sed
  latest_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' \
    https://github.com/precono/precono-rs/releases/latest)"
  version="${latest_url##*/}"
fi
version="${version#v}"
if [ -z "${version}" ]; then
  echo "precono-install: could not determine the release version" >&2
  exit 1
fi

base_url="${PRECONO_BASE_URL:-https://github.com/precono/precono-rs/releases/download/v${version}}"
asset="precono-${version}-${target}.tar.gz"
install_dir="${PRECONO_INSTALL_DIR:-${HOME}/.local/bin}"

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

curl -fsSL "${base_url}/${asset}" -o "${tmp}/${asset}"
curl -fsSL "${base_url}/SHA256SUMS" -o "${tmp}/SHA256SUMS"

expected="$(awk -v name="${asset}" '
  NF >= 2 {
    f = $2
    sub(/^\*/, "", f)
    if (f == name) {
      print $1
      exit
    }
  }
' "${tmp}/SHA256SUMS")"
if [ -z "${expected}" ]; then
  echo "precono-install: ${asset} is not listed in SHA256SUMS" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "${tmp}/${asset}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "${tmp}/${asset}" | awk '{print $1}')"
elif command -v openssl >/dev/null 2>&1; then
  actual="$(openssl dgst -sha256 "${tmp}/${asset}" | awk '{print $NF}')"
else
  echo "precono-install: no SHA-256 tool found (sha256sum, shasum or openssl)" >&2
  exit 1
fi
expected="$(printf '%s' "${expected}" | tr 'A-F' 'a-f')"
actual="$(printf '%s' "${actual}" | tr 'A-F' 'a-f')"
if [ "${expected}" != "${actual}" ]; then
  echo "precono-install: SHA-256 mismatch for ${asset}" >&2
  exit 1
fi

tar -xzf "${tmp}/${asset}" -C "${tmp}"
extracted="${tmp}/precono-${version}-${target}"
if [ ! -d "${extracted}" ]; then
  echo "precono-install: archive did not contain ${extracted##*/}/" >&2
  exit 1
fi
mkdir -p "${install_dir}"
for binary in precono preconod precono-lsp precono-mcp; do
  if [ ! -f "${extracted}/${binary}" ]; then
    echo "precono-install: archive is missing ${binary}" >&2
    exit 1
  fi
  cp "${extracted}/${binary}" "${install_dir}/${binary}"
  chmod 0755 "${install_dir}/${binary}"
done

echo "precono-install: installed precono, preconod, precono-lsp and precono-mcp ${version} into ${install_dir}"
case ":${PATH}:" in
  *":${install_dir}:"*) ;;
  *)
    echo "precono-install: add ${install_dir} to PATH to run them from this shell:"
    echo "  export PATH=\"${install_dir}:\$PATH\""
    ;;
esac
