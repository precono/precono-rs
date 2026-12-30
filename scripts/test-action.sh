#!/usr/bin/env bash
# Smoke test for the composite GitHub Action scripts in collect mode.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cli="${PRECONO_CLI:-${root}/target/debug/precono}"
if [ ! -x "${cli}" ]; then
  echo "precono-action-test: precono binary not found at ${cli} (set PRECONO_CLI)" >&2
  exit 2
fi

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT
ws="${tmp}/ws"
mkdir -p "${ws}/.precono"

printf 'import os\nx = 1\n' > "${ws}/a.txt"
cat > "${ws}/ruff.json" <<'JSON'
[
  {
    "code": "F401",
    "message": "`os` imported but unused",
    "filename": "a.txt",
    "location": {"row": 1, "column": 8},
    "end_location": {"row": 1, "column": 10},
    "severity": "error",
    "fix": {
      "applicability": "safe",
      "message": "Remove unused import",
      "edits": [
        {
          "content": "",
          "location": {"row": 1, "column": 1},
          "end_location": {"row": 2, "column": 1}
        }
      ]
    }
  }
]
JSON

jq -n --arg cli "${cli}" --arg fixture "${ws}/ruff.json" '{
  checks: {
    ruff: {
      preset: "ruff",
      command: ["cat", $fixture],
      description: "fixture ruff check"
    }
  }
}' > "${ws}/.precono/config.json"

(
  cd "${ws}"
  PRECONO_CLI="${cli}" \
  PRECONO_MODE=collect \
  PRECONO_CONFIG="${ws}/.precono/config.json" \
  PRECONO_OUT_DIR="${tmp}/out" \
  PRECONO_FIX=true \
  PRECONO_FAIL_ON=none \
  GITHUB_OUTPUT="${tmp}/github-output" \
  GITHUB_STEP_SUMMARY="${tmp}/summary.md" \
  bash "${root}/scripts/action-run.sh" > "${tmp}/run.stdout" 2> "${tmp}/run.stderr"
)

for file in precono.json annotations.txt summary.md precono.sarif precono-fixes.diff; do
  if [ ! -f "${tmp}/out/${file}" ]; then
    echo "precono-action-test: missing ${file}" >&2
    cat "${tmp}/run.stderr" >&2
    exit 1
  fi
done
jq -e '.diagnostics[0].code == "RUFF_F401"' "${tmp}/out/precono.json" >/dev/null
grep -q '::error' "${tmp}/out/annotations.txt"
grep -q 'RUFF_F401' "${tmp}/out/summary.md"
jq -e '.runs[0].results | length == 1' "${tmp}/out/precono.sarif" >/dev/null
grep -q -- '-import os' "${tmp}/out/precono-fixes.diff"
grep -q "diagnostics-path=${tmp}/out/precono.json" "${tmp}/github-output"
grep -q 'Precono diagnostics' "${tmp}/summary.md"

set +e
(
  cd "${ws}"
  PRECONO_CLI="${cli}" \
  PRECONO_MODE=collect \
  PRECONO_CONFIG="${ws}/.precono/config.json" \
  PRECONO_OUT_DIR="${tmp}/out-fail" \
  PRECONO_FAIL_ON=error \
  bash "${root}/scripts/action-run.sh" >/dev/null 2>"${tmp}/fail.stderr"
)
fail_rc=$?
set -e
if [ "${fail_rc}" -ne 1 ]; then
  echo "precono-action-test: expected fail-on exit 1, got ${fail_rc}" >&2
  exit 1
fi

cat > "${tmp}/demo.sarif" <<'JSON'
{
  "version": "2.1.0",
  "runs": [{
    "tool": {"driver": {"name": "demo-tool", "rules": [{"id": "rule-one"}]}},
    "results": [{
      "ruleId": "rule-one",
      "level": "error",
      "message": {"text": "bad thing"}
    }]
  }]
}
JSON
(
  cd "${ws}"
  PRECONO_CLI="${cli}" \
  PRECONO_MODE=collect \
  PRECONO_FROM=sarif \
  PRECONO_FILES="${tmp}/demo.sarif" \
  PRECONO_OUT_DIR="${tmp}/out-from" \
  GITHUB_STEP_SUMMARY="${tmp}/summary-from.md" \
  bash "${root}/scripts/action-run.sh" >/dev/null 2>"${tmp}/from.stderr"
)
jq -e '.diagnostics[0].source == "demo_tool"' "${tmp}/out-from/precono.json" >/dev/null
echo "precono-action-test: OK"
