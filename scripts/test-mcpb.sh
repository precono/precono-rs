#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
version="9.9.9"
targets=(
  aarch64-apple-darwin
  x86_64-apple-darwin
  aarch64-unknown-linux-gnu
  x86_64-unknown-linux-gnu
  x86_64-pc-windows-msvc
  aarch64-pc-windows-msvc
)
mkdir -p "${work}/artifacts" "${work}/stage"
for target in "${targets[@]}"; do
  name="precono-mcp"
  case "${target}" in
    *windows*) name="precono-mcp.exe" ;;
  esac
  mkdir -p "${work}/stage/precono-${version}-${target}"
  printf '#!/bin/sh\necho %s\n' "${target}" > "${work}/stage/precono-${version}-${target}/${name}"
  tar -czf "${work}/artifacts/precono-${version}-${target}.tar.gz" \
    -C "${work}/stage" "precono-${version}-${target}"
done

bash "${root}/scripts/build-mcpb.sh" "${version}" "${work}/artifacts" "${work}/one.mcpb" >/dev/null
sleep 1
find "${work}/artifacts" "${work}/stage" -exec touch {} +
bash "${root}/scripts/build-mcpb.sh" "${version}" "${work}/artifacts" "${work}/two.mcpb" >/dev/null
if ! cmp -s "${work}/one.mcpb" "${work}/two.mcpb"; then
  echo "precono-mcpb-test: repeated builds differ" >&2
  exit 1
fi

python3 - "${work}/one.mcpb" "${version}" <<'PY'
import json
import sys
import zipfile

archive = zipfile.ZipFile(sys.argv[1])
names = archive.namelist()
expected = [
    "manifest.json",
    "package.json",
    "server/bin/darwin-arm64/precono-mcp",
    "server/bin/darwin-x64/precono-mcp",
    "server/bin/linux-arm64/precono-mcp",
    "server/bin/linux-x64/precono-mcp",
    "server/bin/win32-arm64/precono-mcp.exe",
    "server/bin/win32-x64/precono-mcp.exe",
    "server/index.js",
]
assert names == sorted(expected), names
assert all(info.date_time == (1980, 1, 1, 0, 0, 0) for info in archive.infolist())
manifest = json.loads(archive.read("manifest.json"))
package = json.loads(archive.read("package.json"))
assert manifest["version"] == sys.argv[2]
assert package["version"] == sys.argv[2]
print("precono-mcpb-test: OK")
PY
