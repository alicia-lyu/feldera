# COL results so far: advisor presentation

This 16:9 Beamer, TikZ and pgfplots deck reports the COL experiment's results with eleven views, for the advisor meeting of 2026-12-28. It has **18 main slides and two appendix slides**, one page each, with no overlays. The plan it follows is `~/.claude/plans/2026-12-28-advisor-deck-col-experiment-results-so-far-eleven-views.md`, whose design choices the user made on 2026-12-28.

## Build and deliverables

With Beamer, TikZ, pgfplots, Libertine, NewTX and `latexmk`:

```sh
sh build.sh
```

- [Presentation PDF](build/col-results.pdf).
- [Presentation with source notes](build/col-results-notes.pdf).

`build.sh` fails on any Overfull box and on a page count other than 20. Generated files stay in the ignored `build/`. After a build, render the pages and inspect each one: a clean TeX build does not prove the slides look right.

## Talk structure

| Slides | Subject |
| --- | --- |
| 1 | Outline and setup |
| 2–5 | What the merged-index mode stores: V5 split at the sort boundary, the inventory of structures, the gap against the paper's space claim, and disk space at version 37 |
| 6–8 | The shared scan: V3's circuit, one scan across a view's readers, one scan across views |
| 9–10 | Shared readers: the reader-to-view graph, and `O⁺` handed to three views' joins |
| 11–17 | Latency: total against K (stacked percentile bars), CDFs of dbgen K = 10 under budgets and under stock, reduction heatmaps, device reads by thread and owner, prefetch window 4, ten against eleven views |
| 18 | Summary |

Appendices: A setup, B sources and scope.

## Data

Every plot reads a CSV in `data/`; no plotted number is typed into a figure.

- `data/extract_latency.py RAW_DIR` writes the latency, read and prefetch CSVs. `RAW_DIR` is `r5-out/` from `r5-raw-2026-12-26.tar.gz` (the Linux host's raw manifests: version 38 at prefetch window 0 and version 36). Extract it outside the repository, for example into a scratch directory. The script reuses `col-ivm/summarize.py`'s nearest-rank percentile and `compare_arms.py`'s rule of refreshes 2 and later.
- **Pooled** means the transactions of RF1 and RF2 together, refreshes 2 to 6 (the user's choice). Pooled percentiles are new figures; `MEASUREMENT.md` gives per-RF ones.
- `budgets_cdf.csv` and `stock_cdf.csv` are slides 12 and 13's curves (`\cdfplot` in `figures/cdf.tex`): dbgen keys, K = 10, pooled, one nearest-rank value per permille and mode (the last row is the max).
- `prefetch.csv` comes from `MEASUREMENT.md`'s tables, since the window 4 runs are not in the tarball, so that slide is per RF.
- `space.csv` is entered by hand from `MEASUREMENT.md`'s disk table and the tarball's `logs/analysis/space-v37-mi.md`. The traces above the pipeline are matched to roles by row count.
- `python3 -m unittest test_extract_latency` (in `data/`) checks every per-RF total against `MEASUREMENT.md`, the pooled counts, and `space.csv` against the disk table.

## Rules for editing the deck

- The user's own edits to the deck are authoritative.
- Keep slide text minimal: a title, one figure or table, and at most three short lines. Sources and qualifications go in `\source{...}`, which shows only in the notes PDF.
- No overlays. A new slide changes the page count in `build.sh`.
- **Visible term notes.** A slide that shows dbgen, uuid, K, MI, stock or budgets defines them under its caption with `\termnotes{...}` and the `\nkeys`, `\ndbgen`, `\nuuid`, `\nK`, `\nMI`, `\nstock` and `\nbudgets` macros in `main.tex`'s preamble (user, 2026-12-28). These notes are on the slide, not in the speaker notes. K counts changed rows (an order and its line items), not orders.
- **Words, not symbols.** Say "pipeline output", not `W`, and "TXN latency" for the per-transaction total.
- A "built" tag (`\built{...}`) marks a piece the user implemented.
- Terms follow the root `CLAUDE.md`. Report totals first; every figure must come from a measured artifact or a test.

## Style

The preamble is the [scan-session deck's](../slides-scan-session/README.md). Teal marks the merged index, the scan and its readers; plum marks native and the traces DBSP operators keep; amber marks the sort boundary and the stored `W`. Latency bars use linear axes, one panel per K, and stack one distribution's percentiles in fading shades of the mode's hue (solid to p50, lighter to p90 or p95, lightest to p99; `\pctbar` in `figures/plots.tex`). Each bar is named by the tick label under it, not by a legend. Part 3's edges are teal for joins, blue for left joins and amber for aggregates. `figures/vendor/figure-defs.tex`, `figures/col-trees.tex` and `figures/circuit-feed.tex` are copies from the scan-session deck: refresh them by copying again, and never edit the vendored file here.
