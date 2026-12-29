# COL results so far: advisor presentation

This 16:9 Beamer, TikZ and pgfplots deck reports the COL experiment's results with eleven views, for the advisor meeting of 2026-12-28. It has **15 main slides and six appendix slides**, one page each except slide 9, whose six reveals make six pages, and slide 11, whose two make two: 27 pages. The plan it follows is `~/.claude/plans/2026-12-28-advisor-deck-col-experiment-results-so-far-eleven-views.md`, whose design choices the user made on 2026-12-28.

## Build and deliverables

With Beamer, TikZ, pgfplots, Libertine, NewTX and `latexmk`:

```sh
sh build.sh
```

- [Presentation PDF](build/col-results.pdf).
- [Presentation with source notes](build/col-results-notes.pdf).

`build.sh` fails on any Overfull box and on a page count other than 27. Generated files stay in the ignored `build/`. After a build, render the pages and inspect each one: a clean TeX build does not prove the slides look right.

## Talk structure

| Slides | Subject |
| --- | --- |
| 1 | Outline and setup |
| 2 | Every TPC-H query: which merged index serves it (MI\_C, MI\_P or none), its view's tables and its separate indexes, from the thesis's `tab:tpch` and `tab:tpch-ivm` |
| 3–5 | What the merged-index mode stores: V5's query tree split at the sort boundary beside V5's and Q5's SQL, what is stored where in three rows (trie, at boundary, above, matching slide 5's colors), and disk space at version 37 |
| 6–8 | The shared scan: V3's circuit, one scan across a view's readers (symbolic pseudocode, the tree with its reader rows), one scan across views (the starter version: every view registers its own readers) |
| 9–10 | Shared readers: the reader-to-view graph, revealed view by view after the chain's consumers, and `O⁺` handed to three views' joins |
| 11–14 | Latency: total against K (stacked percentile bars), reduction heatmaps, device reads by thread and owner, ten against eleven views |
| 15 | Summary |

Appendices: A setup, B sources and scope, C what the paper counts against what is kept, D prefetch window 4, E and F the CDFs of dbgen K = 10 under budgets and under stock.

## Data

Every plot reads a CSV in `data/`; no plotted number is typed into a figure.

- `data/extract_latency.py RAW_DIR` writes the latency, read and prefetch CSVs. `RAW_DIR` is `r5-out/` from `r5-raw-2026-12-26.tar.gz` (the Linux host's raw manifests: version 38 at prefetch window 0 and version 36). Extract it outside the repository, for example into a scratch directory. The script reuses `col-ivm/summarize.py`'s nearest-rank percentile and `compare_arms.py`'s rule of refreshes 2 and later.
- **Pooled** means the transactions of RF1 and RF2 together, refreshes 2 to 6 (the user's choice). Pooled percentiles are new figures; `MEASUREMENT.md` gives per-RF ones.
- `budgets_cdf.csv` and `stock_cdf.csv` are Appendices E and F's curves (`\cdfplot` in `figures/cdf.tex`): dbgen keys, K = 10, pooled, one nearest-rank value per permille and mode (the last row is the max).
- `prefetch.csv` comes from `MEASUREMENT.md`'s tables, since the window 4 runs are not in the tarball, so that slide (Appendix D) is per RF.
- `mechanism.csv` leaves out the driver thread's `query` reads (`EXCLUDED_SEGMENTS`): RF2 discovery and validation, which TXN latency does not time. The run counters do not split them by phase ([LINUX-HANDOFF.md](../../../../sql-to-dbsp-compiler/experiments/col-ivm/LINUX-HANDOFF.md#pending-split-the-driver-threads-reads-by-phase)).
- `space.csv` is entered by hand from `MEASUREMENT.md`'s disk table and the tarball's `logs/analysis/space-v37-mi.md`. The traces above the pipeline are matched to roles by row count.
- `python3 -m unittest test_extract_latency` (in `data/`) checks every per-RF total against `MEASUREMENT.md`, the pooled counts, and `space.csv` against the disk table.

## Rules for editing the deck

- The user's own edits to the deck are authoritative.
- Keep slide text minimal: a title, one figure or table, and at most three short lines. Sources and qualifications go in `\source{...}`, which shows only in the notes PDF.
- Overlays only for slide 9's reveals (user, 2026-12-28), with the figure's `on=<step>` style, which hides a part but keeps its space, and slide 11's (user, 2026-12-29): the K = 10 panel first, then the other two, whose axes `later panel` hides on the first overlay. A new slide or reveal changes the page count in `build.sh`.
- **Visible term notes.** A slide that shows dbgen, uuid, K, MI, stock or budgets defines them under its caption with `\termnotes{...}` and the `\nkeys`, `\ndbgen`, `\nuuid`, `\nK`, `\nMI`, `\nstock` and `\nbudgets` macros in `main.tex`'s preamble (user, 2026-12-28). These notes are on the slide, not in the speaker notes. K counts changed rows (an order and its line items), not orders.
- **Words, not symbols.** Say "pipeline output", not `W`, and "TXN latency" for the per-transaction total.
- **"Index", never "trace" or "integral", on a slide** (user, 2026-12-28): "Supplier index", "native operator indexes". A join joins a relation; its index is a note beside it. Speaker notes keep code names.
- **What counts as a stored pipeline output.** Only the trie pipeline's own outputs, re-indexed by `l_suppkey` and stored **at** the boundary (the one V5, V7 and V8 share, and V21's), are amber. V8's index by `l_partkey` holds its Supplier join's output, the left input of its Part join: the trace a stock join keeps, so the deck calls it V8's intermediate join (index), plum, above the boundary, with the Supplier and Part indexes. The circuit builds it through `shared_pipeline_output` in a `stored_w` region, so the driver's accounting lists it as a stored W; `data/space.csv` keeps it as `w_p`.
- A "built" tag (`\built{...}`) marks a piece the user implemented.
- Terms follow the root `CLAUDE.md`. Report totals first; every figure must come from a measured artifact or a test.

## Style

The preamble is the [scan-session deck's](../slides-scan-session/README.md). Teal marks the merged index, the scan and its readers; plum marks native and the indexes DBSP operators keep; amber marks the sort boundary and the stored pipeline outputs. Latency bars use linear axes, one panel per K, and stack one distribution's percentiles in fading shades of the mode's hue (solid to p50, lighter to p90 or p95, lightest to p99; `\pctbar` in `figures/plots.tex`). Each bar is named by the tick label under it, not by a legend. Part 3's edges are teal for joins, blue for left joins and amber for aggregates. `figures/vendor/figure-defs.tex` and `figures/col-trees.tex` are copies from the scan-session deck: refresh them by copying again, and never edit the vendored file here. `figures/circuit-feed.tex` began as a copy and now says "index" where the scan-session deck says "trace"; reapply that after a refresh.
