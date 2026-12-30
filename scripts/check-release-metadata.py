#!/usr/bin/env python3
"""Check release metadata consistency across the repository (stdlib only)."""

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path


def cargo_toml_version(root: Path) -> str:
    text = (root / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M)
    if not match:
        raise ValueError("Cargo.toml has no package version")
    return match.group(1)


def cargo_lock_version(root: Path) -> str:
    text = (root / "Cargo.lock").read_text(encoding="utf-8")
    match = re.search(
        r'\[\[package\]\]\nname = "precono"\nversion = "([^"]+)"', text
    )
    if not match:
        raise ValueError("Cargo.lock has no precono package entry")
    return match.group(1)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))
    parser.add_argument("--mcpb", help="optional MCPB bundle file to hash and compare")
    args = parser.parse_args()
    root = Path(args.root)
    errors = []
    version = cargo_toml_version(root)

    lock_version = cargo_lock_version(root)
    if lock_version != version:
        errors.append(f"Cargo.lock precono version {lock_version} != Cargo.toml {version}")

    server = json.loads((root / "server.json").read_text(encoding="utf-8"))
    if server.get("version") != version:
        errors.append(f"server.json version {server.get('version')} != {version}")
    packages = server.get("packages") or []
    if not packages:
        errors.append("server.json has no packages")
    expected_url = (
        f"https://github.com/precono/precono-rs/releases/download/"
        f"v{version}/precono-mcp-{version}.mcpb"
    )
    actual_mcpb_sha = None
    if args.mcpb:
        actual_mcpb_sha = hashlib.sha256(Path(args.mcpb).read_bytes()).hexdigest()
    for index, package in enumerate(packages):
        if package.get("version") != version:
            errors.append(
                f"server.json packages[{index}].version {package.get('version')} != {version}"
            )
        if package.get("identifier") != expected_url:
            errors.append(
                f"server.json packages[{index}].identifier {package.get('identifier')} != {expected_url}"
            )
        sha = package.get("fileSha256", "")
        if not re.fullmatch(r"[0-9a-f]{64}", sha):
            errors.append(f"server.json packages[{index}].fileSha256 is not lowercase hex SHA-256")
        if actual_mcpb_sha and sha != actual_mcpb_sha:
            errors.append(
                f"server.json packages[{index}].fileSha256 {sha} != bundle {actual_mcpb_sha}"
            )

    manifest = json.loads((root / "mcpb" / "manifest.json").read_text(encoding="utf-8"))
    if manifest.get("version") != version:
        errors.append(f"mcpb/manifest.json version {manifest.get('version')} != {version}")
    package = json.loads((root / "mcpb" / "package.json").read_text(encoding="utf-8"))
    if package.get("version") != version:
        errors.append(f"mcpb/package.json version {package.get('version')} != {version}")
    tool_names = [tool.get("name") for tool in manifest.get("tools", [])]
    expected_tools = [
        "precono_agent_context",
        "precono_apply_fix",
        "precono_canonicalize",
        "precono_ci_format",
        "precono_collect",
        "precono_context",
        "precono_fix",
        "precono_list_checks",
        "precono_migrate",
        "precono_negotiate_schema",
        "precono_preview_fix",
        "precono_profile_trust",
        "precono_schema",
        "precono_validate",
        "precono_verify",
    ]
    if sorted(tool_names) != sorted(expected_tools):
        errors.append("mcpb/manifest.json tools list is out of sync with the MCP server")

    if errors:
        for error in errors:
            print(f"release-metadata: {error}", file=sys.stderr)
        return 1
    print(f"release-metadata: OK ({version}, {len(tool_names)} tools)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
