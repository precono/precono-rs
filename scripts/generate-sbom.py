#!/usr/bin/env python3
"""Generate a deterministic CycloneDX 1.5 SBOM from Cargo.lock."""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path


def parse_lock(text: str) -> list[dict]:
    packages: list[dict] = []
    current: dict | None = None
    in_dependencies = False
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line == "[[package]]":
            if current is not None:
                packages.append(current)
            current = {"dependencies": []}
            in_dependencies = False
            continue
        if current is None:
            continue
        if line == "]":
            in_dependencies = False
            continue
        if in_dependencies:
            match = re.fullmatch(r'"([^"]+)"', line.rstrip(","))
            if match:
                current["dependencies"].append(match.group(1))
            continue
        if line == "dependencies = [":
            in_dependencies = True
            continue
        match = re.fullmatch(r'([a-zA-Z0-9_-]+) = "([^"]*)"', line)
        if match:
            current[match.group(1)] = match.group(2)
    if current is not None:
        packages.append(current)
    return packages


def dependency_name(entry: str) -> str:
    parts = entry.split()
    return parts[0] if parts else entry


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: generate-sbom.py <Cargo.lock> <output.json>", file=sys.stderr)
        return 2
    lock_path = Path(sys.argv[1])
    output_path = Path(sys.argv[2])
    packages = parse_lock(lock_path.read_text(encoding="utf-8"))

    by_name: dict[str, list[dict]] = {}
    for package in packages:
        if "name" not in package or "version" not in package:
            raise SystemExit(f"malformed Cargo.lock package entry: {package!r}")
        by_name.setdefault(package["name"], []).append(package)

    root = next(
        (p for p in packages if "source" not in p and p["name"] == "precono"),
        None,
    )
    if root is None:
        raise SystemExit("Cargo.lock does not contain the precono root package")

    def purl(package: dict) -> str:
        return f"pkg:cargo/{package['name']}@{package['version']}"

    def resolve(entry: str) -> dict:
        parts = entry.split()
        name = parts[0]
        candidates = by_name.get(name, [])
        if len(parts) > 1:
            for candidate in candidates:
                if candidate["version"] == parts[1]:
                    return candidate
        if len(candidates) == 1:
            return candidates[0]
        raise SystemExit(f"cannot resolve Cargo.lock dependency {entry!r}")

    components = []
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        if package is root:
            continue
        component = {
            "type": "library",
            "bom-ref": purl(package),
            "name": package["name"],
            "version": package["version"],
            "purl": purl(package),
        }
        checksum = package.get("checksum")
        if checksum and re.fullmatch(r"[0-9a-fA-F]{64}", checksum):
            component["hashes"] = [{"alg": "SHA-256", "content": checksum.lower()}]
        components.append(component)

    depends_on = {purl(p): sorted(purl(resolve(dep)) for dep in p["dependencies"]) for p in packages}
    dependencies = [
        {"ref": ref, "dependsOn": depends_on[ref]}
        for ref in sorted(depends_on)
    ]

    root_ref = purl(root)
    document = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "tools": {
                "components": [
                    {
                        "type": "application",
                        "name": "precono-sbom-generator",
                        "version": "1.0.0",
                    }
                ]
            },
            "component": {
                "type": "application",
                "bom-ref": root_ref,
                "name": root["name"],
                "version": root["version"],
                "purl": root_ref,
            },
        },
        "components": components,
        "dependencies": dependencies,
    }
    output_path.write_text(
        json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"wrote {output_path} ({len(components)} components)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
