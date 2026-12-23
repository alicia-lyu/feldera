#!/usr/bin/env bash
# Build one image set (native-A and merged-index-A) with measure.py --build-images.
# About 2.3 h and 62 GB at version 28 (2026-12-09: warm release builds of 3 min, then the two
# loads at once, 107 and 134 min); version 29's time and size are unmeasured. Run it as a
# background job, one set at a time. The base files include nation.tbl, supplier.tbl,
# region.tbl and part.tbl, which the views above the merged index join (measure.py's
# OFF_TRIE_INPUTS); a set without those views ignores them.
# Usage: linux/build-images.sh <name> [measure.py flags...]
#   name:  the set's directory under $R5_OUT, by the convention images-v<version>[-<keys>]
#   flags: for another --order-keys arm, pass
#          R5_BASE=$R5_INPUTS/<arm>-k10/base to load its re-keyed base tables.
#          measure.py always loads with prefix truncation, value-header elision and the index
#          prefix filter (decided 2026-12-03).
# Never pass the campaign's --cache-bytes or --batch: loading has its own defaults.
set -euo pipefail
. "$HOME/r5-env.sh"
name="$1"; shift
out="$R5_OUT/$name"
[[ ! -e "$out" ]] || { echo "refusing: $out exists" >&2; exit 2; }
base="${R5_BASE:-$DBGEN_OUT}"
cd "$REPO/sql-to-dbsp-compiler/experiments/col-ivm"
[[ -z "$(git status --short)" ]] || { echo "refusing: the checkout is dirty" >&2; exit 2; }
echo "$(date -u +%FT%TZ) images $name at $(git rev-parse --short HEAD)"
python3 measure.py --build-images "$out" \
  --customer "$base/customer.tbl" --nation "$base/nation.tbl" \
  --supplier "$base/supplier.tbl" --region "$base/region.tbl" --part "$base/part.tbl" \
  --orders "$base/orders.tbl" --lineitem "$base/lineitem.tbl" \
  --device-label ssd "$@"
echo "$(date -u +%FT%TZ) images $name done"
