#!/usr/bin/env bash
# Optionally publish generated package metadata to the Precono Homebrew tap
# and Scoop bucket using GitHub API file updates. Skipped safely when tokens
# are not configured.
set -euo pipefail

version="${1:?usage: publish-package-metadata.sh <version> <formula.rb> <scoop.json>}"
formula="${2:?usage: publish-package-metadata.sh <version> <formula.rb> <scoop.json>}"
scoop="${3:?usage: publish-package-metadata.sh <version> <formula.rb> <scoop.json>}"

publish_file() {
  local token="$1" repo="$2" path="$3" file="$4" message="$5"
  local encoded sha
  encoded="$(base64 < "${file}" | tr -d '\n')"
  sha="$(GH_TOKEN="${token}" gh api "repos/${repo}/contents/${path}" --jq '.sha' 2>/dev/null || true)"
  if [ -n "${sha}" ]; then
    GH_TOKEN="${token}" gh api --method PUT "repos/${repo}/contents/${path}" \
      -f message="${message}" -f content="${encoded}" -f sha="${sha}" >/dev/null
  else
    GH_TOKEN="${token}" gh api --method PUT "repos/${repo}/contents/${path}" \
      -f message="${message}" -f content="${encoded}" >/dev/null
  fi
  echo "published ${repo}/${path}"
}

if [ -n "${HOMEBREW_TAP_TOKEN:-}" ]; then
  publish_file "${HOMEBREW_TAP_TOKEN}" "${HOMEBREW_TAP_REPO:-precono/homebrew-tap}" \
    "Formula/precono.rb" "${formula}" "Update precono to ${version}"
else
  echo "HOMEBREW_TAP_TOKEN not set; skipping Homebrew tap update"
fi

if [ -n "${SCOOP_BUCKET_TOKEN:-}" ]; then
  publish_file "${SCOOP_BUCKET_TOKEN}" "${SCOOP_BUCKET_REPO:-precono/scoop-bucket}" \
    "bucket/precono.json" "${scoop}" "Update precono to ${version}"
else
  echo "SCOOP_BUCKET_TOKEN not set; skipping Scoop bucket update"
fi
