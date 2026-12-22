#!/usr/bin/env bash
# A small-scale check of every view of the Q3 program, on real generator data (decided 2026-12-14:
# every new view gets one before it lands). It runs the steps below at scale factor 0.01, in
# release mode, and writes all of its output under target/view-check/<view set>/ (git-ignored):
#
#   1. data        dbgen (tables c, n, s, r, o and -U 3), then prepare_inputs.py --pairs 2; reused if present
#   2. verified    measure.py without --no-verify and without images: each transaction of the load,
#                  RF1 and RF2 is checked against the Rust reference join, in both modes
#   3. images      measure.py --build-images, then the 1-run pilot from them (--no-verify);
#                  report_problems and the reader health checks (check_manifest.py)
#   4. inventory   trace_inventory.py matches each image's traces to expected_traces.json and
#                  resolves the trace that size comparisons exclude
#   5. sizes       image_space.py per image, with that trace excluded in the native one
#   6. summary     summary.md: each step's outcome, the per-trace table, the inventory
#
# Timings on a Mac mean nothing. Sizes at SF 0.01 reflect the size difference between the modes
# (decided 2026-12-18: every part grows in step with scale), so 0.01 stays the default. Without cgroup flags measure.py gives status "smoke" on macOS.
#
# Usage: view_check.sh [--views V3,V12,...] [--scale SF]
#   --views LIST  check a subset of the views (default: all). The images record their set, so a
#                 subset builds its own. The inventory file lists the full set only, so the
#                 inventory and the excluded trace are skipped for a subset.
#   --scale SF    dbgen's scale factor (default 0.01). Another scale writes under
#                 target/view-check/<view set>-sf<SF>/, with its own data.
# Environment: DBGEN_DIR (default ~/Local/tpch-kit/dbgen, where `dbgen` and dists.dss live) and
# JAVA_HOME (default JDK 21). Needs the compiler built (sql-to-dbsp-compiler/SQL-compiler).
set -euo pipefail

experiment_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${experiment_dir}"

usage() {
  echo "usage: $0 [--views LIST] [--scale SF]" >&2
  exit 2
}

default_scale=0.01
views=""
scale="${default_scale}"
while [[ "$#" -gt 0 ]]; do
  [[ "$#" -ge 2 ]] || usage
  case "$1" in
    --views) views="$2" ;;
    --scale) scale="$2" ;;
    *) usage ;;
  esac
  shift 2
done
if ! [[ "${scale}" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
  echo "--scale takes a positive number, not '${scale}'" >&2
  exit 2
fi

export RUSTUP_TOOLCHAIN=1.96.1
export JAVA_HOME="${JAVA_HOME:-/opt/homebrew/opt/openjdk@21}"
dbgen_dir="${DBGEN_DIR:-${HOME}/Local/tpch-kit/dbgen}"
cache_bytes=536870912
memory_target_bytes=536870912
views_flag=()
set_name=full
if [[ -n "${views}" ]]; then
  views="$(python3 "${experiment_dir}/views.py" filter --views "${views}" --output /dev/null)"
  views_flag=(--views "${views}")
  set_name="${views//,/-}"
fi

# Each scale has its own data (data/ is reused), so a scale other than the default gets its own root.
if [[ "${scale}" != "${default_scale}" ]]; then
  set_name="${set_name}-sf${scale}"
fi
root="${experiment_dir}/target/view-check/${set_name}"
data="${root}/data"
run="${root}/$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "${data}" "${run}"
steps="${run}/steps.tsv"
: > "${steps}"
started=${SECONDS}

# summarize: written on every exit, so that a failed check still leaves its summary.
summarize() {
  local status="$?"
  trap - EXIT
  {
    echo "# View check, ${set_name} view set"
    echo
    echo "Scale factor ${scale} on $(uname -sm); sizes below reflect the size difference between the"
    echo "modes; timings mean nothing. Revision $(git rev-parse --short HEAD)."
    echo
    echo "| Step | Outcome | Seconds | Log |"
    echo "| --- | --- | ---: | --- |"
    while IFS=$'\t' read -r name outcome seconds; do
      echo "| ${name} | ${outcome} | ${seconds} | \`${name}.log\` |"
    done < "${steps}"
    echo
    echo "Total: $((SECONDS - started)) s."
    for part in manifests.md inventory-native.md inventory-reconstructed.md sizes.md; do
      if [[ -s "${run}/${part}" ]]; then
        echo
        cat "${run}/${part}"
      fi
    done
  } > "${run}/summary.md"
  echo "View check output: ${run}"
  echo "Summary: ${run}/summary.md (exit ${status})"
  exit "${status}"
}
trap summarize EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# step NAME COMMAND...: runs a command with its output in NAME.log and records its outcome; the
# first failure ends the check.
step() {
  local name="$1"
  shift
  local began=${SECONDS}
  echo "== ${name}"
  if "$@" > "${run}/${name}.log" 2>&1; then
    printf '%s\tpass\t%s\n' "${name}" "$((SECONDS - began))" >> "${steps}"
  else
    printf '%s\tFAIL\t%s\n' "${name}" "$((SECONDS - began))" >> "${steps}"
    tail -n 40 "${run}/${name}.log" >&2
    exit 1
  fi
}

# --- 1. data ---------------------------------------------------------------------------------
dbgen_tables() (
  # A subshell, so that the cd stays here. dbgen runs from inside its output directory with a
  # short DSS_PATH, since it formats update paths into a 128-byte buffer; its output never goes
  # into the tpch-kit directory or the repository tree.
  cd "${data}/dbgen"
  export DSS_CONFIG="${dbgen_dir}"
  export DSS_PATH=.
  "${dbgen_dir}/dbgen" -s "${scale}" -T c -f
  "${dbgen_dir}/dbgen" -s "${scale}" -T n -f
  "${dbgen_dir}/dbgen" -s "${scale}" -T s -f
  "${dbgen_dir}/dbgen" -s "${scale}" -T r -f
  "${dbgen_dir}/dbgen" -s "${scale}" -T P -f
  "${dbgen_dir}/dbgen" -s "${scale}" -T o -f
  "${dbgen_dir}/dbgen" -s "${scale}" -U 3
)
# Reuse the data only if every table it needs is there: a view that adds a table (V5's Supplier and
# Region, V8's Part) must not reuse an older set without it.
data_complete() {
  local table
  for table in customer nation supplier region part orders lineitem; do
    [[ -s "${data}/dbgen/${table}.tbl" ]] || return 1
  done
  [[ -s "${data}/dbgen/lineitem.tbl.u2" ]]
}
if ! data_complete; then
  mkdir -p "${data}/dbgen"
  step data-dbgen dbgen_tables
  regenerated_data=1
else
  printf 'data-dbgen\treused\t0\n' >> "${steps}"
fi
if [[ "${regenerated_data:-}" == 1 || ! -s "${data}/inputs/clustered/refreshes.json" ]]; then
  step data-prepare python3 "${experiment_dir}/prepare_inputs.py" --base "${data}/dbgen" \
    --updates "${data}/dbgen" --out "${data}/inputs" --seed 1 --pairs 2
else
  printf 'data-prepare\treused\t0\n' >> "${steps}"
fi
base_files=(--customer "${data}/dbgen/customer.tbl" --nation "${data}/dbgen/nation.tbl"
            --supplier "${data}/dbgen/supplier.tbl" --region "${data}/dbgen/region.tbl"
            --part "${data}/dbgen/part.tbl"
            --orders "${data}/dbgen/orders.tbl" --lineitem "${data}/dbgen/lineitem.tbl")
refreshes="${data}/inputs/clustered/refreshes.json"
budget=(--cache-bytes "${cache_bytes}" --memory-target-bytes "${memory_target_bytes}" --runs 1)

# --- 2. the verified run: no images, so the single-process mode, which checks each transaction -
step verified-run python3 "${experiment_dir}/measure.py" "${base_files[@]}" \
  --refresh-list "${refreshes}" --report "${run}/verified/manifest.json" \
  --storage-path "${run}/verified/runs" "${budget[@]}" "${views_flag[@]+"${views_flag[@]}"}"
step verified-manifest python3 "${experiment_dir}/check_manifest.py" "${run}/verified/manifest.json" --verified

# --- 3. images and the 1-run pilot -----------------------------------------------------------
step build-images python3 "${experiment_dir}/measure.py" --build-images "${run}/images" \
  "${base_files[@]}" --sequential-loads "${views_flag[@]+"${views_flag[@]}"}"
step pilot python3 "${experiment_dir}/measure.py" --images "${run}/images" \
  --refresh-list "${refreshes}" --report "${run}/pilot/manifest.json" \
  --storage-path "${run}/pilot/runs" "${budget[@]}" --no-verify "${views_flag[@]+"${views_flag[@]}"}"
step pilot-manifest python3 "${experiment_dir}/check_manifest.py" "${run}/pilot/manifest.json"
{
  echo "**Runs (checked by check_manifest.py)**"
  echo
  echo "Verified run (every transaction against the Rust reference):"
  echo
  python3 "${experiment_dir}/check_manifest.py" "${run}/verified/manifest.json" --verified | sed 's/^/- /'
  echo
  echo "Pilot (from images, no verification):"
  echo
  python3 "${experiment_dir}/check_manifest.py" "${run}/pilot/manifest.json" | sed 's/^/- /'
} > "${run}/manifests.md"

# --- 4. the trace inventory ------------------------------------------------------------------
step layer-blocks cargo +1.96.1 build --release --offline --locked -j2 --bin layer_blocks
excluded=""
if [[ -z "${views}" ]]; then
  # trace_inventory.py fails on a missing, unlisted or miscounted trace; its exit status is the
  # step's. The native run also writes the persistent id of the excluded trace.
  step inventory-native python3 "${experiment_dir}/trace_inventory.py" --mode native \
    --expected "${experiment_dir}/expected_traces.json" --image "${run}/images/native-A" \
    --runs "${run}/pilot/runs" --tables "${data}/dbgen" \
    --generated "${experiment_dir}/q3-view-circuit/src/lib.rs" \
    --markdown "${run}/inventory-native.md" --excluded-out "${run}/excluded.txt"
  step inventory-reconstructed python3 "${experiment_dir}/trace_inventory.py" \
    --mode reconstructed --expected "${experiment_dir}/expected_traces.json" \
    --image "${run}/images/merged-index-A" --runs "${run}/pilot/runs" --tables "${data}/dbgen" \
    --markdown "${run}/inventory-reconstructed.md"
  excluded="$(paste -sd, "${run}/excluded.txt")"
else
  printf 'inventory\tskipped (full set only)\t0\n' >> "${steps}"
fi

# --- 5. per-trace sizes ----------------------------------------------------------------------
sizes() {
  local excluded_flag=()
  if [[ -n "${excluded}" ]]; then
    excluded_flag=(--excluded "${excluded}")
  fi
  python3 "${experiment_dir}/image_space.py" --runs "${run}/pilot/runs" \
    "${excluded_flag[@]+"${excluded_flag[@]}"}" "${run}/images/native-A" > "${run}/sizes-native.md"
  python3 "${experiment_dir}/image_space.py" --runs "${run}/pilot/runs" \
    "${run}/images/merged-index-A" > "${run}/sizes-reconstructed.md"
  {
    echo "**Per-trace sizes at SF ${scale} (on the Mac).** The excluded trace"
    echo "(${excluded:-none}) is the native trace that only an unchanging table's delta term reads."
    echo
    cat "${run}/sizes-native.md"
    echo
    cat "${run}/sizes-reconstructed.md"
  } > "${run}/sizes.md"
}
step sizes sizes

echo "view check passed in $((SECONDS - started)) s"
