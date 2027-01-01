#!/usr/bin/env python3
"""Generate Homebrew formula and Scoop manifest from release archives."""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

BASE_URL = "https://github.com/precono/precono-rs/releases/download"

TARGETS = {
    "macos-arm": "aarch64-apple-darwin",
    "macos-x64": "x86_64-apple-darwin",
    "linux-arm": "aarch64-unknown-linux-gnu",
    "linux-x64": "x86_64-unknown-linux-gnu",
    "windows-x64": "x86_64-pc-windows-msvc",
    "windows-arm": "aarch64-pc-windows-msvc",
}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def archive_path(artifacts_dir: Path, version: str, target: str) -> Path:
    return artifacts_dir / f"precono-{version}-{target}.tar.gz"


def formula(version: str, hashes: dict[str, str]) -> str:
    tag = f"v{version}"
    def url(key: str) -> str:
        target = TARGETS[key]
        return f"{BASE_URL}/{tag}/precono-{version}-{target}.tar.gz"

    return f'''class Precono < Formula
  desc "Schema-driven diagnostics and logging-channel message contract"
  homepage "https://www.precono.org/"
  version "{version}"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "{url("macos-arm")}"
      sha256 "{hashes["macos-arm"]}"
    else
      url "{url("macos-x64")}"
      sha256 "{hashes["macos-x64"]}"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "{url("linux-arm")}"
      sha256 "{hashes["linux-arm"]}"
    else
      url "{url("linux-x64")}"
      sha256 "{hashes["linux-x64"]}"
    end
  end

  def install
    archive_dir = Dir["precono-*"].find {{ |entry| File.directory?(entry) }} || "."
    %w[precono preconod precono-lsp precono-mcp].each do |name|
      bin.install "#{{archive_dir}}/#{{name}}"
    end
  end

  test do
    system "#{{bin}}/precono", "version"
  end
end
'''


def scoop_manifest(version: str, hashes: dict[str, str]) -> dict:
    def architecture(key: str) -> dict[str, str]:
        target = TARGETS[key]
        return {
            "url": f"{BASE_URL}/v{version}/precono-{version}-{target}.tar.gz",
            "hash": hashes[key],
            "extract_dir": f"precono-{version}-{target}",
        }

    return {
        "version": version,
        "description": "Schema-driven diagnostics and logging-channel message contract",
        "homepage": "https://www.precono.org/",
        "license": "MIT",
        "architecture": {
            "64bit": architecture("windows-x64"),
            "arm64": architecture("windows-arm"),
        },
        "bin": ["precono.exe", "preconod.exe", "precono-lsp.exe", "precono-mcp.exe"],
    }


def main() -> int:
    if len(sys.argv) != 4:
        print(
            "usage: generate-package-metadata.py <version> <artifacts-dir> <output-dir>",
            file=sys.stderr,
        )
        return 2
    version = sys.argv[1]
    artifacts_dir = Path(sys.argv[2])
    output_dir = Path(sys.argv[3])
    hashes: dict[str, str] = {}
    for key, target in TARGETS.items():
        path = archive_path(artifacts_dir, version, target)
        if not path.is_file():
            print(f"error: missing release archive {path}", file=sys.stderr)
            return 1
        hashes[key] = sha256(path)
    output_dir.mkdir(parents=True, exist_ok=True)
    formula_path = output_dir / "precono.rb"
    scoop_path = output_dir / "scoop-precono.json"
    formula_path.write_text(formula(version, hashes), encoding="utf-8")
    scoop_path.write_text(
        json.dumps(scoop_manifest(version, hashes), indent=2) + "\n", encoding="utf-8"
    )
    print(f"wrote {formula_path}")
    print(f"wrote {scoop_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
