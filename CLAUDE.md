# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

- To gather more context beyond README.md:
  - Look at the outstanding changes in the tree
  - If on a branch check the last 2-3 to commits
  - Look at relevant README.md in sub-folders

- Write production quality code.
  - Adhere to rules in "Code Complete" by Steve McConnell.
  - Adhere to rules in "The Art of Readable Code" by Dustin Boswell & Trevor Foucher.
- Make sure the code compiles.
- When adding code always ensure that tests cover the newly added code:
  - Unit tests that validate for regular and exceptional inputs
  - Use property based testing/model based testing/fuzzing when appropriate
  - Integration tests for big platform-level features (in @python/tests)

- Add/update documenation and comments.
  - Adhere to rules in "Bugs in Writing: A Guide to Debugging Your Prose" by Lyn Dupre.
  - Adhere to rules in "The Elements of Style, Fourth Edition" by William Strunk Jr. & E. B. White

On this fork, commit `CLAUDE.md` files in the same commits and branch as the code and docs they describe. Do not use a separate `claude-context` branch or `scripts/claude.sh push`.

## Architecture

SQL flows through four layers:

1. `sql-to-dbsp-compiler/` (Java, Calcite) compiles tables and views into a Rust DBSP circuit. Flags are documented in `sql-to-dbsp-compiler/using.md`.
2. The generated crate depends on `crates/sqllib` (SQL runtime functions) and `crates/dbsp` (the incremental engine: circuits, operators, Z-set batches, `Spine` traces, file-backed storage).
3. `crates/adapters` (with `adapterlib`, `feldera-types`) connects circuits to input and output connectors.
4. `crates/pipeline-manager` is the REST server that compiles and runs pipelines. `python/` holds the SDK and integration tests; `js-packages/web-console` is the SvelteKit UI, whose API client is generated from `openapi.json`.

## Commands

Toolchain: Rust 1.96.1 (`rust-version` in `Cargo.toml`; no toolchain file, so pass `+1.96.1`). The SQL compiler needs JDK 19–21; the default JDK on this machine is 17, so export `JAVA_HOME=/opt/homebrew/opt/openjdk@21`.

```bash
# Rust: one crate, one test filter
cargo +1.96.1 test -p dbsp --lib <test_name_substring>

# Lint, as scripts/pre-push runs it
cargo fmt --all -- --check
cargo clippy --workspace -- -D warnings

# SQL compiler: full build (also builds Calcite), or the compiler alone
cd sql-to-dbsp-compiler && ./build.sh
cd sql-to-dbsp-compiler/SQL-compiler && mvn package -DskipTests
# One JUnit test (generated Rust lands in sql-to-dbsp-compiler/temp/); tests that cargo-check
# the generated crate call plain `cargo`, so also export RUSTUP_TOOLCHAIN=1.96.1
mvn test -pl SQL-compiler -Dtest=<TestClass> -Dsurefire.failIfNoSpecifiedTests=false

# Pipeline manager (needs the compiler built first)
cargo run --bin=pipeline-manager

# Python tests (from python/, need a running manager)
uv run python -m pytest tests/platform/test_pipeline_crud.py::test_pipeline_post
```

## Merged-index research: range-aligned IVM

Active branch: `main` (since 2026-11-17; `docs/merged-index-tidy-up` is retired and was fast-forwarded into it). Commit and push to `main`. The former `feat/merged-index-storage` is archived as `archive/q3-investigation-abandoned`; do not build on it.

The fork maintains SQL views incrementally by reading join partners from a secondary *merged index* instead of DBSP's integrator traces. A merged index stores several tables in one run, sorted by folded keys along a key trie (for COL, also called MI_C: customer > order > line). The first prototype is TPC-H Q3 over COL, with Q12 and Q4 as further views in the same program. Each view (`V3 = Customer ⋈ Orders ⋈ Lineitem`, `V12 = Orders ⋈ σ(Lineitem)`) is compared in two modes. **Native** is ordinary Feldera state. **Reconstructed** uses the same DBSP operators, but their partner reads come from the index (user decision of 2026-11-11). The second index is MI_P (Part > Partsupp > Lineitem) for Q2, Q9, Q14, Q16, Q17, Q19, and Q20, all seven built; start with [Building a second merged index](docs/design/merged-index/new-merged-index.md).

### Where to read

Each code directory has a short `CLAUDE.md` that Claude loads when it works there. Rules that bind any index or experiment are kept one level up, here or in `experiments/CLAUDE.md`, so a new sibling directory inherits them.

| Directory | Its `CLAUDE.md` covers |
| --- | --- |
| [`docs/design/merged-index/`](docs/design/merged-index/README.md) | Entry point: design, R1–R5 status, code map, terms; cross-directory commands in `WORKFLOW.md` |
| [`crates/dbsp/`](crates/dbsp/CLAUDE.md) | Fork additions to DBSP: several circuits in one runtime, the supplied-snapshot join, run counters and read owners |
| [`crates/dbsp/src/trace/merged_index/`](crates/dbsp/src/trace/merged_index/CLAUDE.md) | The generic index machinery: key trie, encoders, folded keys, `RunMerge`, `ScanSession`, readers |
| [`sql-to-dbsp-compiler/SQL-compiler/`](sql-to-dbsp-compiler/SQL-compiler/CLAUDE.md) | `.mi` spec parser and validator, Rust emitter, `SqlCircuit::build`, generated names |
| [`sql-to-dbsp-compiler/experiments/`](sql-to-dbsp-compiler/experiments/CLAUDE.md) | Rules for any merged index and IVM experiment: one runtime, accounting, transactions, general deltas, placement, images |
| [`.../experiments/merged-index-col/`](sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md) | COL's definition, its own `schema.sql` (the union of eleven queries' columns), the shared owner derivation, the one COL scan (`col_transaction`), the state of every COL view (`col_views`), and the Q3, Q12, Q4, Q10, Q18, Q22 and Q21 readers (V5, V7 and V8 are consumers of the chain: `q3::LINE_CONSUMERS`; V13 is a consumer of its shared `O⁻` and `C⁺`, with no reader of its own; Q4, Q18 and Q22 share the per-node aggregate, `per_node`; Q21 has five readers keyed by a pair that sorts under its order) |
| [`.../experiments/merged-index-p/`](sql-to-dbsp-compiler/experiments/merged-index-p/CLAUDE.md) | MI_P's definition (Part > Partsupp > Lineitem), steps 1 to 3: spec, generated module, encoding and storage tests, and the shared readers (`mip_views`) and operators of Q2, Q9, Q14, Q16, Q17, Q19 and Q20 |
| [`.../experiments/q14-ivm-baseline/`](sql-to-dbsp-compiler/experiments/q14-ivm-baseline/CLAUDE.md) | The experiment over MI_P for Q2, Q9, Q14, Q16, Q17, Q19 and Q20 (steps 4 and 5), which maintains `V2`, `V9` (the first with a join below the trie's root), `V14`, `V16` (the first above a sort boundary), `V17`, `V19` and `V20` or a build-time subset: base and native view circuits from SQL, the hand-written `q14-trie-view-circuit`, `Pipeline`, `ManualIndex`, `verify.sh`, `measure.py` |
| [`.../experiments/col-ivm/`](sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md) | The Q3 experiment, which maintains `V3`, Q12's `V12`, Q4's `V4`, Q10's `V10`, the first view above a sort boundary, and Q5's `V5`, the first with a stored `W`, and Q18's `V18`, the second view over an aggregate, and Q7's `V7` and Q8's `V8`, which join the shared stored `W`, and Q22's `V22`, the first `NOT EXISTS`, and Q13's `V13`, the first left join with no aggregate, and Q21's `V21`, the first `EXISTS` with a `NOT EXISTS` (a build-time view set chooses which): circuits, `ManualIndex`, `verify.sh`, `measure.py`; siblings `MEASUREMENT.md`, `NARROW-PAYLOAD-RESULTS.md` (the pilots of versions 14 to 23), `LINUX-HANDOFF.md`, `DECISIONS.md`, `CIRCUIT.md` |
| [`docs/design/merged-index/slides-oct-8/`](docs/design/merged-index/slides-oct-8/README.md) | The 2026-10-08 advisor deck (DBSP's physical design); its README holds the editing rules |
| [`docs/design/merged-index/slides-scan-session/`](docs/design/merged-index/slides-scan-session/README.md) | The 2026-12-10 advisor deck on the scan session; its README holds the editing rules |
| [`docs/design/merged-index/slides-col-results/`](docs/design/merged-index/slides-col-results/README.md) | The 2026-12-28 advisor deck on COL's eleven-view results; its README holds the editing rules and how `data/extract_latency.py` cuts the raw manifests into the plotted CSVs |

### Research-wide rules

- **One worker.** Maintenance and initial loading both use one DBSP worker (user decision of 2026-10-12). Say "the worker", not per-worker detail.
- **Fair mechanism, not imitation.** Compare both modes under the same real mechanism and config; state a limit as a caveat instead of staging a typical placement.
- **Report only what was measured.** Never infer an unmeasured quantity from leftover arithmetic, such as assigning residual storage to the index; the user rejected this as circular. Make no performance or savings claim without a raw artifact. Raw artifacts live in git-ignored `target/` and are local-only. Always report the base and IVM phases side by side.
- **Terms.**
  - Say "run" for any immutable sorted collection, in memory or in a file; Feldera's code calls it a batch.
  - Say "transaction delta" for one transaction's change set, and "compaction", not "merge".
  - Say "prefix truncation", not "front coding"; "driving delta", not "driving stream"; and "DBSP operator seeks/reads", not "view seeks". Never say "projection" for converting an index entry to a row.
  - Code identifiers keep their names.
  - "Residual execution" is an acceptable term.

### Working with the user

Lessons from the 2026-11-17 to 2026-11-21 sessions. The user corrected each of these at least once.

- **Lead with the view circuit,** except in `col-ivm`, whose reports lead with the total latency now that most of its views are implemented ([decided 2026-12-23](sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-23-the-total-latency-leads-the-breakdown-is-secondary)). Report IVM figures and view-side reads first. Base cost, index upkeep included, is amortized over the many views one index serves, so it comes last. A base effect that leaks into the view, such as flooding the shared cache, is something to mitigate in both modes alike, not a result.
- **Define every term a choice turns on,** kernel and DBSP terms included, the first time it appears. Name the program (the Q3 driver, `measure.py`, the load program, the refresh program), never "harness". Say "memory-resident" (always in RAM) or "storage-resident" (on disk, read through the buffer cache), never a bare "resident"; that ambiguity once nearly flipped a default.
- **Prefer the simplest separation of phases** over in-process workarounds. Separate load and refresh programs sharing an image replaced a staged-reclaim plan. Question inherited constraints instead of designing around them.
- **Designs are reuse-first.** Present a design's existing components first: key and value types, the spine, how data becomes a file run. Then present the bridging pieces, and only then what is genuinely new. Ground a new data structure in a paper or an existing crate (RocksDB, LMDB, imbl, ART, Masstree), and offer options after checking `std` and existing crates.
- **A request to update or reorganize a doc means a full pass** for consistency and tightness: one fact in one place, stale facts fixed, and a note on where future changes go. Settled items read "Decided ‹date›: ‹setting›", never "archived".
- **Combinations are the user's to drop.** Before a matrix, list the full cross of the active dimensions and say how many combinations will run; leaving one out, or gating breadth behind another question, needs the user's decision (2026-12-04).
- **Reuse images across versions.** If a new version's image change is orthogonal or adjacent to what the runs test, measure on the existing images from a checkout at their version instead of reloading; rebuild only when the change is under test or the user asks (decided 2026-12-04, [decisions.md](docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test)).
- **Check facts while planning, and start a view from the workbook.** Compile the native plan and read the operator before the design, not in a later step; mirror the existing reconstruction (a component swap) instead of a new operator. A new view starts from the TPC-H workbook's definition, reviewed with the user before it is adopted (2026-12-08 and 2026-12-09; the workflow is in [new-merged-index.md](docs/design/merged-index/new-merged-index.md#workflow)).
- **Each mode has its own plan; the technique stops at the trie** (2026-12-09). Native runs the optimizer's plan. The reconstructed plan is ours, provided an optimizer could reach it (the trie's shape, the 100:1 ratio). Tables outside the index join above a sort boundary in stock DBSP; invent nothing there, and interleave no off-trie join into the trie pipeline ([pipeline-boundary.md](docs/design/merged-index/pipeline-boundary.md)).
- **Settings are the user's to choose.** Measure, report, and stop. Decided 2026-12-03: the prefix filter is on, and the one open A/B is the memory model, `stock` (`rss`, no memtable) against `budgets`, both kept for the paper; `budgets` runs with a 64 MiB memtable (2026-12-04); `rss` with the memtable is dropped ([Q3 decisions](sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)).

### Collaborating on this fork

Two people push to `main`: the user, and the MI_P contributor (GitHub `HarukiMoriarty`). Decided 2026-12-03 (see `decisions.md`):

- **Owned directories take direct pushes.** The MI_P contributor commits straight to `main` inside `experiments/merged-index-p/` and `experiments/q14-ivm-baseline/`, docs and `CLAUDE.md` files there included.
- **Shared code takes a pull request.** Open one for any change outside those directories (`crates/dbsp/`, `merged-index-col/`, `col-ivm/`, the SQL compiler, `decisions.md`, this file) and for any change that turns on a user decision, such as a default or a measurement claim.
- **A decision already given needs no review.** The pull request is for a decision the user has not yet made. Work that carries out a decision the user gave, in planning or in chat, goes straight to `main` once its checks pass (clarified 2026-12-03).
- **Merge on approval.** Whoever approves, or the author, merges at once. Stack pull requests at most two deep, and keep them current with `main`.
- **Review after the fact otherwise.** Comment on the commit; fix with a new commit, not a revert war.
- Before every commit, fetch and merge `origin/main`, since the other person's work lands there too.

### Trusting the docs

- Prefer code and tests. Docs cite code by symbol name, since line anchors drift.
- The user's confirmed decisions are dated and split by owner. Generic design and process decisions are in [`docs/design/merged-index/decisions.md`](docs/design/merged-index/decisions.md). Q3 experiment and measurement decisions are in [`col-ivm/DECISIONS.md`](sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md). A "decision" without an entry in one of them is unconfirmed. Record new decisions in the file that owns them.
- R1–R5 is the only numbering scheme. `history.md` and `TRASH/` hold superseded material and are not authoritative.
