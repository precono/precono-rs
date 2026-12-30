#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
python3 "${root}/scripts/check-release-metadata.py" >/dev/null
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
mkdir -p "${work}/mcpb"
cp "${root}/Cargo.toml" "${root}/Cargo.lock" "${root}/server.json" "${work}/"
cp "${root}/mcpb/manifest.json" "${root}/mcpb/package.json" "${work}/mcpb/"
python3 - "${work}/mcpb/package.json" <<'PY'
import json, sys
p = sys.argv[1]
d = json.load(open(p))
d["version"] = "9.9.9"
with open(p, "w") as f:
    json.dump(d, f)
PY
if python3 "${root}/scripts/check-release-metadata.py" --root "${work}" >/dev/null 2>&1; then
  echo "precono-release-metadata-test: drift was not rejected" >&2
  exit 1
fi
echo "precono-release-metadata-test: OK"
