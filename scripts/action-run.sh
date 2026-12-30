#!/usr/bin/env bash
# Composite GitHub Action helper.
#
# mode=validate (default): download the matching precono release archive and
# run `precono validate` on PRECONO_FILES.
#
# mode=collect: download precono, run configured checks and/or ingest foreign
# artifacts, then write precono.json, annotations, SARIF, job summary, an
# optional baseline diff and an optional safe-fix diff preview.
set -euo pipefail

action_root="${GITHUB_ACTION_PATH:-$(cd "$(dirname "$0")/.." && pwd)}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "${action_root}/Cargo.toml" | head -n 1)"
if [ -z "${version}" ]; then
  echo "precono-action: cannot read version from ${action_root}/Cargo.toml" >&2
  exit 2
fi

if [ -n "${PRECONO_CLI:-}" ]; then
  cli="${PRECONO_CLI}"
else
  case "$(uname -s)" in
    Linux) os="unknown-linux-gnu" ;;
    Darwin) os="apple-darwin" ;;
    MINGW*|MSYS*|CYGWIN*) os="pc-windows-msvc" ;;
    *) echo "precono-action: unsupported operating system: $(uname -s)" >&2; exit 2 ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch="x86_64" ;;
    arm64|aarch64) arch="aarch64" ;;
    *) echo "precono-action: unsupported architecture: $(uname -m)" >&2; exit 2 ;;
  esac
  target="${arch}-${os}"
  base="${PRECONO_DOWNLOAD_BASE:-https://github.com/precono/precono-rs/releases/download}"
  url="${base}/v${version}/precono-${version}-${target}.tar.gz"
  tmp="$(mktemp -d)"
  trap 'rm -r "${tmp}"' EXIT
  curl -fsSL "${url}" -o "${tmp}/precono.tar.gz"
  curl -fsSL "${base}/v${version}/SHA256SUMS" -o "${tmp}/SHA256SUMS"
  bash "${action_root}/scripts/verify-checksum.sh" \
    "${tmp}/precono.tar.gz" "${tmp}/SHA256SUMS" "precono-${version}-${target}.tar.gz"
  if command -v gh >/dev/null 2>&1; then
    gh attestation verify "${tmp}/precono.tar.gz" --repo precono/precono-rs >/dev/null
  fi
  tar -xzf "${tmp}/precono.tar.gz" -C "${tmp}"
  cli="${tmp}/precono-${version}-${target}/precono"
  if [ ! -x "${cli}" ]; then
    cli="${cli}.exe"
  fi
fi

mode="${PRECONO_MODE:-validate}"

if [ "${mode}" = "validate" ]; then
  read -r -a extra_args <<< "${PRECONO_ARGS:-}"
  read -r -a files <<< "${PRECONO_FILES:-}"
  if [ "${#files[@]}" -eq 0 ]; then
    echo "precono-action: the files input is required in validate mode" >&2
    exit 2
  fi
  exec "${cli}" validate "${extra_args[@]}" "${files[@]}"
fi

if [ "${mode}" != "collect" ]; then
  echo "precono-action: unknown mode: ${mode}" >&2
  exit 2
fi

out_dir="${PRECONO_OUT_DIR:-precono-out}"
mkdir -p "${out_dir}"
work_dir="$(mktemp -d)"
trap 'rm -rf "${work_dir}"' EXIT

from_format="${PRECONO_FROM:-}"
read -r -a input_files <<< "${PRECONO_FILES:-}"
config_path="${PRECONO_CONFIG:-.precono/config.json}"
read -r -a check_names <<< "${PRECONO_CHECKS:-}"
part_files=()

if [ -n "${from_format}" ]; then
  if [ "${#input_files[@]}" -eq 0 ]; then
    echo "precono-action: the files input is required when from is set" >&2
    exit 2
  fi
  from_part="${work_dir}/from.json"
  "${cli}" collect --from "${from_format}" --output "${from_part}" "${input_files[@]}"
  part_files+=("${from_part}")
fi

if [ "${#part_files[@]}" -eq 0 ] || [ "${#check_names[@]}" -gt 0 ]; then
  checks_part="${work_dir}/checks.json"
  set +e
  if [ "${#check_names[@]}" -eq 0 ]; then
    "${cli}" run --config "${config_path}" --all-checks --output "${checks_part}"
  else
    check_args=()
    for name in "${check_names[@]}"; do
      check_args+=(--check "${name}")
    done
    "${cli}" run --config "${config_path}" "${check_args[@]}" --output "${checks_part}"
  fi
  check_rc=$?
  set -e
  if [ ! -f "${checks_part}" ]; then
    echo "precono-action: configured checks failed to produce diagnostics (exit ${check_rc})" >&2
    exit "${check_rc}"
  fi
  part_files+=("${checks_part}")
fi

if [ "${#part_files[@]}" -eq 0 ]; then
  echo "precono-action: provide checks/config or from/files in collect mode" >&2
  exit 2
fi

diag="${out_dir}/precono.json"
if [ "${#part_files[@]}" -eq 1 ]; then
  cp "${part_files[0]}" "${diag}"
else
  "${cli}" collect --merge --output "${diag}" "${part_files[@]}"
fi

baseline_path="${PRECONO_BASELINE:-}"
update_baseline="${PRECONO_UPDATE_BASELINE:-false}"
if [ -n "${baseline_path}" ]; then
  filtered="${work_dir}/filtered.json"
  merge_args=(collect --merge --output "${filtered}" --baseline "${baseline_path}" --diff-out "${out_dir}/precono-diff.json")
  if [ "${update_baseline}" = "true" ]; then
    merge_args+=(--update-baseline "${out_dir}/baseline.json")
  fi
  merge_args+=("${diag}")
  "${cli}" "${merge_args[@]}"
  mv "${filtered}" "${diag}"
fi

max_classification="${PRECONO_MAX_CLASSIFICATION:-}"
if [ -n "${max_classification}" ]; then
  redaction_mode="${PRECONO_REDACTION_MODE:-redact}"
  boundary_out="${work_dir}/boundary.json"
  "${cli}" collect --merge --output "${boundary_out}" \
    --max-classification "${max_classification}" \
    --redaction-mode "${redaction_mode}" "${diag}"
  mv "${boundary_out}" "${diag}"
fi

"${cli}" report --format github-annotations "${diag}" > "${out_dir}/annotations.txt"
cat "${out_dir}/annotations.txt"

summary="${out_dir}/summary.md"
"${cli}" report --format agent "${diag}" > "${summary}"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Precono diagnostics"
    echo
    cat "${summary}"
  } >> "${GITHUB_STEP_SUMMARY}"
fi

sarif="${out_dir}/precono.sarif"
"${cli}" report --format sarif "${diag}" > "${sarif}"

fix_diff=""
if [ "${PRECONO_FIX:-false}" = "true" ]; then
  fix_diff="${out_dir}/precono-fixes.diff"
  artifact_args=()
  while IFS= read -r artifact; do
    [ -z "${artifact}" ] && continue
    if [ -f "${artifact}" ]; then
      artifact_args+=("${artifact}")
    fi
  done < <(jq -r '[.diagnostics[].location.artifact? // empty] | unique[]' "${diag}")
  if [ "${#artifact_args[@]}" -gt 0 ]; then
    "${cli}" fix --diff "${diag}" "${artifact_args[@]}" > "${fix_diff}" || true
  else
    : > "${fix_diff}"
  fi
fi

if [ -n "${GITHUB_OUTPUT:-}" ]; then
  {
    echo "diagnostics-path=${diag}"
    echo "out-dir=${out_dir}"
    echo "summary-path=${summary}"
    echo "sarif-path=${sarif}"
    echo "annotations-path=${out_dir}/annotations.txt"
    echo "fix-diff-path=${fix_diff}"
  } >> "${GITHUB_OUTPUT}"
fi

fail_on="${PRECONO_FAIL_ON:-none}"
if [ "${fail_on}" != "none" ]; then
  threshold=0
  case "${fail_on}" in
    error) threshold=4 ;;
    warning) threshold=3 ;;
    info) threshold=2 ;;
    hint) threshold=1 ;;
    *) echo "precono-action: unknown fail-on value: ${fail_on}" >&2; exit 2 ;;
  esac
  worst="$(jq -r '
    def rank: {"error":4,"warning":3,"info":2,"hint":1}[.] // 0;
    [.diagnostics[].severity | rank] | max // 0
  ' "${diag}")"
  if [ "${worst}" -ge "${threshold}" ]; then
    echo "precono-action: diagnostics reached fail-on threshold ${fail_on}" >&2
    exit 1
  fi
fi
