#!/usr/bin/env bash
# Generates the two chained circuits of the Q3 baseline:
#   q3-base-circuit/src/lib.rs  from base.sql  (primary-key tables, no view)
#   q3-view-circuit/src/lib.rs  from q3.sql    (keyless tables, V3, V12 and V4), plus plan.json
# This is the native pair. The reconstructed build's view circuit is written by hand
# (q3-trie-view-circuit), so it needs no generation.
#
# `--views LIST` (comma-separated, such as V3,V12) generates the view circuit with only those of
# q3.sql's views (no flag: all). The program is built with a chosen set of views in both modes
# (decision of 2026-12-14): this is the native side, and the driver's Cargo features `view-v3`,
# `view-v12`, `view-v4`, `view-v10`, `view-v5`, `view-v18`, `view-v7`, `view-v8`, `view-v22`, `view-v13` and `view-v21` are the other. The
# generated crate records its set as
# `pub const VIEWS`, which the driver checks at compile time. `views.py` does the filtering.
set -euo pipefail

experiment_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
compiler="${experiment_dir}/../../SQL-compiler/sql-to-dbsp"
# Before the base/view split, the generator wrote src/lib.rs and src/stubs.rs here. They are
# untracked and no longer ignored. In an old checkout Cargo takes src/lib.rs for a library
# target, and the build fails with "failed to resolve mod `udf`". Stop early instead.
for stale in "${experiment_dir}/src/lib.rs" "${experiment_dir}/src/stubs.rs"; do
  if [[ -e "${stale}" ]]; then
    echo "$0: stale pre-split generated file ${stale}" >&2
    echo "Move it to TRASH/ (it is not used any more; the circuits are generated into q3-base-circuit/ and q3-view-circuit/), then rerun." >&2
    exit 1
  fi
done

if [[ -n "${JAVA_HOME:-}" ]]; then
  export PATH="${JAVA_HOME}/bin:${PATH}"
fi

views_requested=""
case "$#" in
  0) ;;
  2)
    if [[ "$1" != "--views" ]]; then
      echo "usage: $0 [--views LIST]" >&2
      exit 2
    fi
    views_requested="$2"
    ;;
  *)
    echo "usage: $0 [--views LIST]" >&2
    exit 2
    ;;
esac

# The view circuit's SQL: q3.sql with only the requested views. views.py refuses an unknown,
# repeated or empty list, and prints the canonical list (q3.sql's order).
view_sql_dir="$(mktemp -d "${TMPDIR:-/tmp}/q3-generate-sql.XXXXXX")"
# perl, since this script moves files rather than deleting them elsewhere.
trap 'perl -e "unlink shift; rmdir shift" "${view_sql}" "${view_sql_dir}"' EXIT
view_sql="${view_sql_dir}/q3.sql"
if [[ "$#" -eq 2 ]]; then
  view_list="$(python3 "${experiment_dir}/views.py" filter --views "${views_requested}" --output "${view_sql}")"
else
  view_list="$(python3 "${experiment_dir}/views.py" filter --output "${view_sql}")"
fi
if [[ -z "${view_list}" ]]; then
  echo "$0: views.py gave no views" >&2
  exit 1
fi

# A regeneration that changes nothing must leave the files' modification times alone: Cargo
# rebuilds a crate whose source is newer than its last build, and every `measure.py` run starts
# with a regeneration, so each would compile both circuits again. `remember FILE` copies a file
# (with its time) before it is replaced, and `restore_if_same FILE` puts the copy back when the
# new file has the same bytes.
remember() {
  if [[ -f "$1" ]]; then
    cp -p -- "$1" "$1.previous"
  fi
}
restore_if_same() {
  if [[ -f "$1.previous" ]]; then
    if cmp -s -- "$1.previous" "$1"; then
      cp -p -- "$1.previous" "$1"
    fi
    perl -e 'unlink shift' "$1.previous"
  fi
}

# generate_circuit SQL CRATE_DIR PLAN_FILE [COMPILER_ARG...]
# An empty PLAN_FILE skips the relational plan. The compiler wrapper always exits 0, so each
# run goes to a scratch directory and the crate is replaced only when the compiler wrote a
# library.
generate_circuit() {
  local sql="$1" crate="$2" plan="$3"
  shift 3
  local scratch
  scratch="$(mktemp -d "${TMPDIR:-/tmp}/q3-generate.XXXXXX")"
  local plan_args=()
  if [[ -n "${plan}" ]]; then
    plan_args+=(--plan "${scratch}/plan.json")
  fi
  "${compiler}" "${sql}" -i -o "${scratch}/lib.rs" "${plan_args[@]+"${plan_args[@]}"}" "$@"
  if [[ ! -s "${scratch}/lib.rs" ]]; then
    echo "$0: the compiler did not write a circuit for ${sql}" >&2
    exit 1
  fi
  perl -pi -e 's/[ \t]+$//' "${scratch}/lib.rs"
  # A generated view circuit records the views it maintains, for the driver's compile-time check.
  if [[ -n "${views_const:-}" ]]; then
    printf '\n%s\n' "${views_const}" >> "${scratch}/lib.rs"
  fi
  # Each generated library carries a global allocator and a malloc_conf symbol, and a binary
  # can link only one of them. The driver (src/main.rs) defines them for both circuits.
  perl -0pi -e 's{#\[cfg\(not\(target_env = "msvc"\)\)\]\n#\[global_allocator\]\nstatic ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;\n#\[allow\(non_upper_case_globals\)\]\n#\[export_name = "malloc_conf"\]\npub static malloc_conf: &\[u8\] = [^\n]*\n}{}' "${scratch}/lib.rs"
  if grep -q 'global_allocator' "${scratch}/lib.rs"; then
    echo "$0: could not remove the allocator preamble from ${sql}'s circuit" >&2
    exit 1
  fi
  # The compiler emits redundant conversions, dereferences, and closures in generated Rust
  # (`init(move || Tup0::new())` for V4's unit value), a borrow of `sourceMap` that is dereferenced
  # again, an `unwrap` of a literal `Some` (V18's decimal casts), and a doubled pair of
  # parentheses (V18's aggregate output).
  # Keep their Clippy allowances scoped to this file so handwritten code remains strict.
  perl -0pi -e 's{\A// Automatically-generated file\n}{// Automatically-generated file\n#![allow(clippy::useless_conversion, clippy::explicit_auto_deref, clippy::clone_on_copy, clippy::type_complexity, clippy::redundant_closure, clippy::needless_borrow, clippy::unnecessary_literal_unwrap, clippy::double_parens)]\n}' "${scratch}/lib.rs"
  remember "${crate}/src/lib.rs"
  remember "${crate}/src/stubs.rs"
  mv -- "${scratch}/lib.rs" "${crate}/src/lib.rs"
  if [[ -f "${scratch}/stubs.rs" ]]; then
    mv -- "${scratch}/stubs.rs" "${crate}/src/stubs.rs"
  fi
  # rustfmt resolves the `stubs` and `udf` modules, so it runs where they live.
  rustfmt --edition 2021 "${crate}/src/lib.rs"
  restore_if_same "${crate}/src/lib.rs"
  restore_if_same "${crate}/src/stubs.rs"
  if [[ -n "${plan}" ]]; then
    remember "${plan}"
    mv -- "${scratch}/plan.json" "${plan}"
    restore_if_same "${plan}"
  fi
  rmdir -- "${scratch}"
}

generate_circuit "${experiment_dir}/base.sql" "${experiment_dir}/q3-base-circuit" "" --alltables
# plan.json is the relational plan of the view circuit.
views_const="pub const VIEWS: &[&str] = &[\"${view_list//,/\", \"}\"];"
generate_circuit "${view_sql}" "${experiment_dir}/q3-view-circuit" \
  "${experiment_dir}/plan.json"
