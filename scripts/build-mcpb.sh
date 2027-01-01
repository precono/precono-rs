#!/usr/bin/env bash
# Build a universal MCPB bundle from release archives.
#
# Usage: scripts/build-mcpb.sh <version> <artifacts-dir> <output.mcpb>
#
# <artifacts-dir> must contain precono-<version>-<target>.tar.gz for the five
# release targets. The resulting bundle contains mcpb/manifest.json,
# mcpb/package.json, the Node launcher (server/index.js) and precono-mcp
# binaries under server/bin/<platform>-<arch>/.
set -euo pipefail

version="${1:?usage: build-mcpb.sh <version> <artifacts-dir> <output.mcpb>}"
artifacts_dir="${2:?usage: build-mcpb.sh <version> <artifacts-dir> <output.mcpb>}"
output="${3:-dist/precono-mcp-${version}.mcpb}"

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
artifacts_dir="$(cd "${artifacts_dir}" && pwd)"
output_dir="$(cd "$(dirname "${output}")" 2>/dev/null && pwd || true)"
if [ -z "${output_dir}" ]; then
  mkdir -p "$(dirname "${output}")"
  output_dir="$(cd "$(dirname "${output}")" && pwd)"
fi
output="${output_dir}/$(basename "${output}")"

stage="$(mktemp -d)"
trap 'rm -rf "${stage}"' EXIT

mkdir -p "${stage}/server/bin"
cp "${repo_root}/mcpb/server/index.js" "${stage}/server/index.js"
jq --arg v "${version}" '.version = $v' "${repo_root}/mcpb/manifest.json" > "${stage}/manifest.json"
jq --arg v "${version}" '.version = $v' "${repo_root}/mcpb/package.json" > "${stage}/package.json"

targets=(
  "aarch64-apple-darwin:darwin-arm64"
  "x86_64-apple-darwin:darwin-x64"
  "aarch64-unknown-linux-gnu:linux-arm64"
  "x86_64-unknown-linux-gnu:linux-x64"
  "x86_64-pc-windows-msvc:win32-x64"
  "aarch64-pc-windows-msvc:win32-arm64"
)

for entry in "${targets[@]}"; do
  target="${entry%%:*}"
  platform_arch="${entry##*:}"
  archive="${artifacts_dir}/precono-${version}-${target}.tar.gz"
  if [ ! -f "${archive}" ]; then
    echo "error: missing release archive ${archive}" >&2
    exit 1
  fi

  extract="${stage}/extract-${target}"
  mkdir -p "${extract}"
  tar -xzf "${archive}" -C "${extract}"

  bin_name="precono-mcp"
  case "${target}" in
    *windows*) bin_name="precono-mcp.exe" ;;
  esac
  src="$(find "${extract}" -type f -name "${bin_name}" | head -n 1)"
  if [ -z "${src}" ]; then
    echo "error: ${bin_name} not found in ${archive}" >&2
    exit 1
  fi

  dest="${stage}/server/bin/${platform_arch}"
  mkdir -p "${dest}"
  cp "${src}" "${dest}/${bin_name}"
  if [ "${bin_name}" = "precono-mcp" ]; then
    chmod +x "${dest}/${bin_name}"
  fi
  rm -rf "${extract}"
done

# Normalise timestamps and entry order so identical inputs produce an
# identical MCPB archive (reproducible builds).
find "${stage}" -exec touch -t 198001010000 {} +
tmp_output="${output}.tmp.$$"
(
  cd "${stage}"
  TZ=UTC find manifest.json package.json server -type f \
    | LC_ALL=C sort \
    | zip -q -X -D "${tmp_output}" -@
)
mv "${tmp_output}" "${output}"
echo "built ${output}"
