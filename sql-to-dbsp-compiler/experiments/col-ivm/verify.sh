#!/usr/bin/env bash
set -euo pipefail

experiment_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
manifest="${experiment_dir}/Cargo.toml"
col_manifest="${experiment_dir}/../merged-index-col/Cargo.toml"
col_dir="${experiment_dir}/../merged-index-col"
artifacts="${experiment_dir}/target/r4-verification/$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p "${artifacts}"

export RUSTUP_TOOLCHAIN=1.96.1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${experiment_dir}/target}"

run_check() {
  local name="$1"
  shift
  echo "Running ${name}"
  if "$@" > "${artifacts}/${name}.log" 2>&1; then
    return 0
  else
    local status="$?"
    tail -n 80 "${artifacts}/${name}.log" >&2
    return "${status}"
  fi
}

# Set while the native circuit is generated for a subset of the views (see the subset stage).
subset_generated=0

report_artifacts() {
  local status="$?"
  trap - EXIT
  if [[ "${subset_generated}" -eq 1 ]]; then
    # A stage failed between the subset's generation and the full set's: leave the tree as it was.
    "${experiment_dir}/generate.sh" > "${artifacts}/generation-restore.log" 2>&1 || true
  fi
  echo "Verification artifacts: ${artifacts}"
  exit "${status}"
}
trap report_artifacts EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

run_check native-generation "${experiment_dir}/generate.sh"
run_check native-format cargo +1.96.1 fmt --manifest-path "${manifest}" --all -- --check
run_check native-tests env Q3_VERIFICATION_TRANSCRIPT="${artifacts}/native.json" \
  Q3_GENERAL_TRANSCRIPT="${artifacts}/native-general.json" \
  cargo +1.96.1 test --manifest-path "${manifest}" --offline --locked -j2
run_check native-clippy cargo +1.96.1 clippy --manifest-path "${manifest}" \
  --offline --locked --all-targets --workspace -j2 -- -D warnings

# The reconstructed build needs no generation: its view circuit is written by hand.
run_check reconstructed-format cargo +1.96.1 fmt --manifest-path "${manifest}" --all -- --check
run_check reconstructed-tests env Q3_VERIFICATION_TRANSCRIPT="${artifacts}/reconstructed.json" \
  Q3_GENERAL_TRANSCRIPT="${artifacts}/reconstructed-general.json" \
  cargo +1.96.1 test --manifest-path "${manifest}" --offline --locked -j2 --features merged-index
run_check reconstructed-clippy cargo +1.96.1 clippy --manifest-path "${manifest}" \
  --offline --locked --all-targets --workspace -j2 --features merged-index -- -D warnings

run_check trie-circuit-tests cargo +1.96.1 test --manifest-path "${manifest}" --offline --locked -j2 \
  -p q3-trie-view-circuit

test -s "${artifacts}/native.json"
test -s "${artifacts}/reconstructed.json"
test -s "${artifacts}/native-general.json"
test -s "${artifacts}/reconstructed-general.json"
run_check transcript-comparison cmp "${artifacts}/native.json" "${artifacts}/reconstructed.json"
run_check general-transcript-comparison cmp "${artifacts}/native-general.json" \
  "${artifacts}/reconstructed-general.json"

# The program maintains a build-time set of views in both modes (decision of 2026-12-14), so one
# view's cost is the full set against the set without it. The stages above ran the full set; this
# one builds the set without DROPPED_VIEW, the last view, in both modes, and checks that its RF1/RF2
# and general transcripts are the full set's with that view's objects removed. The next view only
# changes this line.
DROPPED_VIEW=V21
subset_views="$(python3 "${experiment_dir}/views.py" list --without "${DROPPED_VIEW}")"
subset_features="$(python3 "${experiment_dir}/views.py" features "${subset_views}")"
transcript_tests=(--exact verification::rf1_rf2_transcript verification::general_transcript)
subset_generated=1
run_check subset-native-generation "${experiment_dir}/generate.sh" --views "${subset_views}"
run_check subset-native-tests env Q3_VERIFICATION_TRANSCRIPT="${artifacts}/native-subset.json" \
  Q3_GENERAL_TRANSCRIPT="${artifacts}/native-subset-general.json" \
  cargo +1.96.1 test --manifest-path "${manifest}" --offline --locked -j2 \
  --no-default-features --features "${subset_features}" -- "${transcript_tests[@]}"
run_check subset-reconstructed-tests env \
  Q3_VERIFICATION_TRANSCRIPT="${artifacts}/reconstructed-subset.json" \
  Q3_GENERAL_TRANSCRIPT="${artifacts}/reconstructed-subset-general.json" \
  cargo +1.96.1 test --manifest-path "${manifest}" --offline --locked -j2 \
  --no-default-features --features "${subset_features},merged-index" -- "${transcript_tests[@]}"
# Leave the generated circuit as the other stages and a later build expect it: the full set.
run_check native-generation-restored "${experiment_dir}/generate.sh"
subset_generated=0
test -s "${artifacts}/native-subset.json"
test -s "${artifacts}/reconstructed-subset.json"
test -s "${artifacts}/native-subset-general.json"
test -s "${artifacts}/reconstructed-subset-general.json"
run_check subset-transcript-comparison cmp "${artifacts}/native-subset.json" \
  "${artifacts}/reconstructed-subset.json"
run_check subset-general-transcript-comparison cmp "${artifacts}/native-subset-general.json" \
  "${artifacts}/reconstructed-subset-general.json"
run_check subset-is-full-without-dropped python3 "${experiment_dir}/views.py" transcripts \
  "${artifacts}/native.json" "${artifacts}/native-subset.json" --dropped "${DROPPED_VIEW}"
run_check subset-general-is-full-without-dropped python3 "${experiment_dir}/views.py" transcripts \
  "${artifacts}/native-general.json" "${artifacts}/native-subset-general.json" \
  --dropped "${DROPPED_VIEW}"

# The committed generated module must match what col.mi and the compiler produce now.
run_check col-generation "${col_dir}/generate.sh" "${artifacts}/generated.rs"
run_check col-generated-fresh cmp "${artifacts}/generated.rs" "${col_dir}/src/generated.rs"
run_check col-format cargo +1.96.1 fmt --manifest-path "${col_manifest}" --all -- --check
run_check col-tests cargo +1.96.1 test --manifest-path "${col_manifest}" --offline --locked -j2
run_check col-clippy cargo +1.96.1 clippy --manifest-path "${col_manifest}" \
  --offline --locked --all-targets -j2 -- -D warnings
run_check runner-tests python3 -m unittest discover -s "${experiment_dir}" -p test_measure.py -v
run_check views-tests python3 -m unittest discover -s "${experiment_dir}" -p test_views.py -v
run_check summarize-tests python3 -m unittest discover -s "${experiment_dir}" -p test_summarize.py -v
run_check prepare-inputs-tests python3 -m unittest discover -s "${experiment_dir}" -p test_prepare_inputs.py -v
run_check spill-kinds-tests python3 -m unittest discover -s "${experiment_dir}" -p test_spill_kinds.py -v
run_check compare-arms-tests python3 -m unittest discover -s "${experiment_dir}" -p test_compare_arms.py -v
run_check image-space-tests python3 -m unittest discover -s "${experiment_dir}" -p test_image_space.py -v
run_check trace-inventory-tests python3 -m unittest discover -s "${experiment_dir}" -p test_trace_inventory.py -v
run_check check-manifest-tests python3 -m unittest discover -s "${experiment_dir}" -p test_check_manifest.py -v
# bash -n checks only its first file, so check each script separately.
for script in "${experiment_dir}/generate.sh" "${experiment_dir}/verify.sh" "${experiment_dir}/view_check.sh" "${col_dir}/generate.sh"; do
  run_check "shell-syntax-$(basename "$(dirname "${script}")")-$(basename "${script}" .sh)" bash -n "${script}"
done
run_check whitespace git -C "${experiment_dir}" diff --check -- . ../merged-index-col
echo "RF1/RF2 and general suites, reader rows, and exact transaction transcripts agree."
