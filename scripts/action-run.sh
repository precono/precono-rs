#!/usr/bin/env bash
# Composite GitHub Action helper: download the matching precono release archive
# and run `precono validate` on the given files.
set -euo pipefail

action_root="${GITHUB_ACTION_PATH:-$(cd "$(dirname "$0")/.." && pwd)}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "${action_root}/Cargo.toml" | head -n 1)"
if [ -z "${version}" ]; then
  echo "precono-action: cannot read version from ${action_root}/Cargo.toml" >&2
  exit 2
fi

if [ -n "${PRECONO_CLI:-}" ]; then
  cli="${PRECONO_CLI}"
else
  case "$(uname -s)" in
    Linux) os="unknown-linux-gnu" ;;
    Darwin) os="apple-darwin" ;;
    MINGW*|MSYS*|CYGWIN*) os="pc-windows-msvc" ;;
    *) echo "precono-action: unsupported operating system: $(uname -s)" >&2; exit 2 ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch="x86_64" ;;
    arm64|aarch64) arch="aarch64" ;;
    *) echo "precono-action: unsupported architecture: $(uname -m)" >&2; exit 2 ;;
  esac
  target="${arch}-${os}"
  base="${PRECONO_DOWNLOAD_BASE:-https://github.com/precono/precono-rs/releases/download}"
  url="${base}/v${version}/precono-${version}-${target}.tar.gz"
  tmp="$(mktemp -d)"
  trap 'rm -r "${tmp}"' EXIT
  curl -fsSL "${url}" -o "${tmp}/precono.tar.gz"
  tar -xzf "${tmp}/precono.tar.gz" -C "${tmp}"
  cli="${tmp}/precono-${version}-${target}/precono"
  if [ ! -x "${cli}" ]; then
    cli="${cli}.exe"
  fi
fi

read -r -a extra_args <<< "${PRECONO_ARGS:-}"
read -r -a files <<< "${PRECONO_FILES:-}"
if [ "${#files[@]}" -eq 0 ]; then
  echo "precono-action: the files input is required" >&2
  exit 2
fi
exec "${cli}" validate "${extra_args[@]}" "${files[@]}"
