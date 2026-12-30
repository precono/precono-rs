#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

python3 "${root}/scripts/generate-sbom.py" "${root}/Cargo.lock" "${work}/one.json" >/dev/null
python3 "${root}/scripts/generate-sbom.py" "${root}/Cargo.lock" "${work}/two.json" >/dev/null
if ! cmp -s "${work}/one.json" "${work}/two.json"; then
  echo "precono-sbom-test: generator output is not deterministic" >&2
  exit 1
fi

python3 - "${work}/one.json" "${root}/Cargo.lock" <<'PY'
import json
import re
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
lock = open(sys.argv[2], encoding="utf-8").read()
assert document["bomFormat"] == "CycloneDX"
assert document["specVersion"] == "1.5"
root = document["metadata"]["component"]
assert root["name"] == "precono" and root["purl"].startswith("pkg:cargo/precono@")
refs = {component["bom-ref"] for component in document["components"]}
assert all(component["type"] == "library" for component in document["components"])
assert all(component["bom-ref"] == component["purl"] for component in document["components"])
assert len(refs) == len(document["components"])
lock_names = re.findall(r'^name = "([^"]+)"$', lock, re.M)
assert "precono" in lock_names
assert len(document["components"]) == len(lock_names) - 1
dependency_refs = {entry["ref"] for entry in document["dependencies"]}
assert root["bom-ref"] in dependency_refs
assert all(entry["ref"] in dependency_refs for entry in document["dependencies"])
assert all(dep in refs or dep in {root["bom-ref"]} for entry in document["dependencies"] for dep in entry["dependsOn"])
print("precono-sbom-test: OK")
PY
