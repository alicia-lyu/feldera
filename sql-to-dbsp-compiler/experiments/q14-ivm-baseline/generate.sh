#!/usr/bin/env bash
# Generates the two chained circuits of the native mode:
#   q14-base-circuit/src/lib.rs  from base.sql  (primary-key tables, no view)
#   q14-view-circuit/src/lib.rs  from views/    (keyless tables and the views), plus plan.json
# The reconstructed build's view circuit is written by hand (q14-trie-view-circuit), so it needs
# no generation.
#
# `--views LIST` (comma-separated, in ascending order, such as V14,V20) generates the view circuit
# with only those views of views/ (default: every view). The program is built with a chosen set of
# views in both modes (decision of 2026-12-14): this is the native side, and the Cargo features
# `view-v14` and its siblings are the other. The driver refuses a circuit of another set
# than its features'.
set -euo pipefail

experiment_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
compiler="${experiment_dir}/../../SQL-compiler/sql-to-dbsp"

if [[ -n "${JAVA_HOME:-}" ]]; then
  export PATH="${JAVA_HOME}/bin:${PATH}"
fi

all_views="V2,V9,V14,V16,V17,V19,V20"
views="${all_views}"
if [[ "$#" -eq 2 && "$1" == "--views" ]]; then
  views="$2"
elif [[ "$#" -ne 0 ]]; then
  echo "usage: $0 [--views LIST]" >&2
  exit 2
fi
# The views of the list that exist, in order: the list itself, unless it is malformed.
known_views=""
for view in ${all_views//,/ }; do
  if [[ ",${views}," == *",${view},"* ]]; then
    known_views+="${known_views:+,}${view}"
  fi
done
if [[ -z "${views}" || "${views}" != "${known_views}" ]]; then
  echo "$0: --views takes a list of ${all_views}, in that order, not '${views}'" >&2
  exit 2
fi

# generate_circuit SQL CRATE_DIR PLAN_FILE [COMPILER_ARG...]
# An empty PLAN_FILE skips the relational plan. The compiler wrapper always exits 0, so each
# run goes to a scratch directory and the crate is replaced only when the compiler wrote a
# library.
generate_circuit() {
  local sql="$1" crate="$2" plan="$3"
  shift 3
  local scratch
  scratch="$(mktemp -d "${TMPDIR:-/tmp}/q14-generate.XXXXXX")"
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
  # Each generated library carries a global allocator and a malloc_conf symbol, and a binary
  # can link only one of them. The driver (src/main.rs) defines them for both circuits.
  perl -0pi -e 's{#\[cfg\(not\(target_env = "msvc"\)\)\]\n#\[global_allocator\]\nstatic ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;\n#\[allow\(non_upper_case_globals\)\]\n#\[export_name = "malloc_conf"\]\npub static malloc_conf: &\[u8\] = [^\n]*\n}{}' "${scratch}/lib.rs"
  if grep -q 'global_allocator' "${scratch}/lib.rs"; then
    echo "$0: could not remove the allocator preamble from ${sql}'s circuit" >&2
    exit 1
  fi
  # The compiler emits redundant conversions, references, unwraps and parentheses in generated
  # Rust. Keep their Clippy allowances scoped to this file so handwritten code remains strict.
  perl -0pi -e 's{\A// Automatically-generated file\n}{// Automatically-generated file\n#![allow(clippy::useless_conversion, clippy::explicit_auto_deref, clippy::clone_on_copy, clippy::type_complexity, clippy::redundant_closure, clippy::needless_borrow, clippy::unnecessary_literal_unwrap, clippy::double_parens)]\n}' "${scratch}/lib.rs"
  mv -- "${scratch}/lib.rs" "${crate}/src/lib.rs"
  if [[ -f "${scratch}/stubs.rs" ]]; then
    mv -- "${scratch}/stubs.rs" "${crate}/src/stubs.rs"
  fi
  # rustfmt resolves the `stubs` and `udf` modules, so it runs where they live.
  rustfmt --edition 2021 "${crate}/src/lib.rs"
  if [[ -n "${plan}" ]]; then
    mv -- "${scratch}/plan.json" "${plan}"
  fi
  rmdir -- "${scratch}"
}

generate_circuit "${experiment_dir}/base.sql" "${experiment_dir}/q14-base-circuit" "" --alltables
# The view circuit's SQL is the tables, then the chosen views. plan.json is its relational plan.
view_sql="$(mktemp "${TMPDIR:-/tmp}/q14-views.XXXXXX")"
trap 'rm -f -- "${view_sql}"' EXIT
cat -- "${experiment_dir}/views/tables.sql" > "${view_sql}"
for view in ${views//,/ }; do
  cat -- "${experiment_dir}/views/${view}.sql" >> "${view_sql}"
done
generate_circuit "${view_sql}" "${experiment_dir}/q14-view-circuit" "${experiment_dir}/plan.json"
echo "Generated the native circuits for ${views}."
