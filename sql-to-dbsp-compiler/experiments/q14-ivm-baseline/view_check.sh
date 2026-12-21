#!/usr/bin/env bash
# The small-scale check of MI_P's views, on real generator data (decided 2026-12-14: every new view
# gets one before it lands), as col-ivm/view_check.sh is Q3's. It runs the steps below at scale
# factor 0.01, in release mode, and writes all of its output under target/view-check/ (git-ignored):
#
#   1. data        dbgen (tables c, n, s, r, o, p and -U 3), then col-ivm's prepare_inputs.py
#                  --pairs 2 (the clustered workload); reused if present
#   2. images      generate.sh, then measure.py build: both release drivers and both images
#   3. verified    each release driver without --no-verify and without images: each transaction of
#                  the load, RF1 and RF2 is checked against the Rust reference, in both modes
#   4. pilot       measure.py run --smoke --runs 1 from the images: one refresh run of each mode,
#                  with no cgroup, whose reports carry both circuits' profile graphs
#   5. inventory   col-ivm's trace_inventory.py matches each image's traces to expected_traces.json
#                  and counts their rows against SQLite over the base .tbl files
#   6. sizes       col-ivm's image_space.py per image
#   7. summary     summary.md: each step's outcome, the inventory, the per-trace table
#
# Timings on a Mac mean nothing. Sizes at SF 0.01 reflect the size difference between the modes
# (decided 2026-12-18), so 0.01 is the scale.
#
# Usage: view_check.sh
# Environment: DBGEN_DIR (default ~/Local/tpch-kit/dbgen, where `dbgen` and dists.dss live),
# JAVA_HOME (default JDK 21), and LAYER_BLOCKS, a layer_blocks binary built in another checkout
# (by default the check builds col-ivm's). Needs the compiler built (sql-to-dbsp-compiler/SQL-compiler).
set -euo pipefail

experiment_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
col_dir="$(cd "${experiment_dir}/../col-ivm" && pwd)"
cd "${experiment_dir}"
if [[ "$#" -ne 0 ]]; then
  echo "usage: $0" >&2
  exit 2
fi

export RUSTUP_TOOLCHAIN=1.96.1
export JAVA_HOME="${JAVA_HOME:-/opt/homebrew/opt/openjdk@21}"
dbgen_dir="${DBGEN_DIR:-${HOME}/Local/tpch-kit/dbgen}"
scale=0.01
cache_bytes=536870912
# The base tables the drivers load, each from its own file.
tables=(region nation supplier part partsupp orders lineitem)

root="${experiment_dir}/target/view-check"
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
    echo "# MI_P view check"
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
    for part in inventory-native.md inventory-reconstructed.md sizes.md; do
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
  # short DSS_PATH, since it formats update paths into a 128-byte buffer. Customer is only for
  # prepare_inputs.py, which reads it; MI_P's drivers do not.
  cd "${data}/dbgen"
  export DSS_CONFIG="${dbgen_dir}"
  export DSS_PATH=.
  local table
  for table in c n s r o p; do
    "${dbgen_dir}/dbgen" -s "${scale}" -T "${table}" -f
  done
  "${dbgen_dir}/dbgen" -s "${scale}" -U 3
)
data_complete() {
  local table
  for table in customer nation supplier region orders lineitem part partsupp; do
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
  step data-prepare python3 "${col_dir}/prepare_inputs.py" --base "${data}/dbgen" \
    --updates "${data}/dbgen" --out "${data}/inputs" --seed 1 --pairs 2
else
  printf 'data-prepare\treused\t0\n' >> "${steps}"
fi
refreshes="${data}/inputs/clustered/refreshes.json"
base_files=()
for table in "${tables[@]}"; do
  base_files+=("--${table}" "${data}/dbgen/${table}.tbl")
done

# --- 2. the drivers and the images -----------------------------------------------------------
step generate ./generate.sh
step build-images python3 "${experiment_dir}/measure.py" build --storage "${run}" \
  --inputs "${data}/dbgen" --cache-bytes "${cache_bytes}"

# --- 3. the verified run: no images, so each transaction is checked ---------------------------
verified_run() {
  local mode
  mkdir -p "${run}/verified"
  for mode in native reconstructed; do
    "${run}/images/bin/q14-${mode}" "${base_files[@]}" --refresh-list "${refreshes}" \
      --storage-path "${run}/verified/${mode}-storage" --cache-bytes "${cache_bytes}" \
      --front-code-byte-keys --elide-value-headers --report "${run}/verified/${mode}.json"
    grep -q '"verified": true' "${run}/verified/${mode}.json"
  done
}
step verified-run verified_run

# --- 4. the pilot from the images -------------------------------------------------------------
step pilot python3 "${experiment_dir}/measure.py" run --smoke --storage "${run}" \
  --refresh-list "${refreshes}" --out "${run}/pilot" --runs 1 --cache-bytes "${cache_bytes}"
pilot_runs="$(find "${run}/pilot" -mindepth 1 -maxdepth 1 -type d | head -n 1)"

# --- 5. the trace inventory ------------------------------------------------------------------
layer_blocks() (
  # col-ivm's tool, which reads any DBSP run file; its package needs Q3's generated circuits.
  cd "${col_dir}"
  if [[ ! -s q3-base-circuit/src/lib.rs ]]; then
    ./generate.sh
  fi
  cargo build --release --offline --locked --bin layer_blocks
)
if [[ -n "${LAYER_BLOCKS:-}" ]]; then
  [[ -x "${LAYER_BLOCKS}" ]] || { echo "LAYER_BLOCKS=${LAYER_BLOCKS} is not executable" >&2; exit 2; }
  printf 'layer-blocks\tgiven\t0\n' >> "${steps}"
else
  step layer-blocks layer_blocks
fi
layer_blocks_bin="${LAYER_BLOCKS:-${col_dir}/target/release/layer_blocks}"
step inventory-native python3 "${col_dir}/trace_inventory.py" --mode native \
  --expected "${experiment_dir}/expected_traces.json" --image "${run}/images/native" \
  --runs "${pilot_runs}" --tables "${data}/dbgen" --layer-blocks "${layer_blocks_bin}" \
  --generated "${experiment_dir}/q14-view-circuit/src/lib.rs" \
  --markdown "${run}/inventory-native.md" --excluded-out "${run}/excluded.txt"
step inventory-reconstructed python3 "${col_dir}/trace_inventory.py" --mode reconstructed \
  --expected "${experiment_dir}/expected_traces.json" --image "${run}/images/reconstructed" \
  --runs "${pilot_runs}" --tables "${data}/dbgen" --layer-blocks "${layer_blocks_bin}" \
  --markdown "${run}/inventory-reconstructed.md"
excluded="$(paste -sd, "${run}/excluded.txt")"

# --- 6. per-trace sizes ----------------------------------------------------------------------
sizes() {
  local excluded_flag=()
  if [[ -n "${excluded}" ]]; then
    excluded_flag=(--excluded "${excluded}")
  fi
  python3 "${col_dir}/image_space.py" --runs "${pilot_runs}" --layer-blocks "${layer_blocks_bin}" \
    "${excluded_flag[@]+"${excluded_flag[@]}"}" "${run}/images/native" > "${run}/sizes-native.md"
  python3 "${col_dir}/image_space.py" --runs "${pilot_runs}" --layer-blocks "${layer_blocks_bin}" \
    "${run}/images/reconstructed" > "${run}/sizes-reconstructed.md"
  {
    echo "**Per-trace sizes at SF ${scale} (on the Mac).** Excluded native traces: ${excluded:-none}."
    echo
    cat "${run}/sizes-native.md"
    echo
    cat "${run}/sizes-reconstructed.md"
  } > "${run}/sizes.md"
}
step sizes sizes

echo "view check passed in $((SECONDS - started)) s"
