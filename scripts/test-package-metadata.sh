#!/usr/bin/env bash
# Smoke test for package metadata generation.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT
mkdir -p "${tmp}/artifacts" "${tmp}/out"
version="9.9.9"
for target in \
  aarch64-apple-darwin x86_64-apple-darwin \
  aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu \
  x86_64-pc-windows-msvc aarch64-pc-windows-msvc; do
  printf 'archive %s\n' "${target}" > "${tmp}/artifacts/precono-${version}-${target}.tar.gz"
done
python3 "${root}/scripts/generate-package-metadata.py" "${version}" "${tmp}/artifacts" "${tmp}/out"
formula="${tmp}/out/precono.rb"
scoop="${tmp}/out/scoop-precono.json"
grep -q "class Precono < Formula" "${formula}"
grep -q "version \"${version}\"" "${formula}"
grep -q "aarch64-apple-darwin.tar.gz" "${formula}"
grep -q "sha256 \"" "${formula}"
python3 - "${scoop}" <<'PY'
import json
import sys
from pathlib import Path
manifest = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert manifest["version"] == "9.9.9"
for arch, target in [
    ("64bit", "x86_64-pc-windows-msvc"),
    ("arm64", "aarch64-pc-windows-msvc"),
]:
    entry = manifest["architecture"][arch]
    assert entry["url"].endswith(f"/v9.9.9/precono-9.9.9-{target}.tar.gz")
    assert len(entry["hash"]) == 64
assert manifest["bin"] == [
    "precono.exe",
    "preconod.exe",
    "precono-lsp.exe",
    "precono-mcp.exe",
]
PY
echo "precono-package-metadata-test: OK"
