# The scan session: advisor presentation

This 16:9 Beamer/TikZ deck explains how one scan of MI_C per transaction serves the partner reads of every COL view (`V3`, `V12`, `V4`). It has **16 main slides and five appendix slides**, one page each: the deck has no overlays or transitions (user direction of 2026-12-10, an informal talk). The design it presents is in [shared-traversal.md](../shared-traversal.md) and [pipeline-boundary.md](../pipeline-boundary.md); the directions for the deck are the 2026-12-10 entry of [decisions.md](../decisions.md#2026-12-10-scan-session-deck-directions).

## Build and deliverables

With Beamer, TikZ, Libertine, NewTX and `latexmk`:

```sh
sh build.sh
```

- [Presentation PDF](build/scan-session.pdf).
- [Presentation with source notes](build/scan-session-notes.pdf).

`build.sh` fails on any Overfull box and on a page count other than 21. Render the pages for review as in the October deck's [BUILD.md](../slides-oct-8/BUILD.md), with this deck's file names. Generated files stay in the ignored `build/`; the sources are `main.tex`, `notes.tex`, and `figures/*.tex`.

## Talk structure

The running example is the three-table join `V = C ⋈ O ⋈ L` and the worked transaction of shared-traversal.md (customer `c5` replaced, order `o5` inserted with lines `l10` and `l11`). Only slide 15 names the program's views `V3`, `V12` and `V4`. The counts on slides 10 and 11 are pinned by two tests in `merged-index-col` (`q3::tests`): `collect_reads_the_index_once_and_the_readers_not_at_all` and `an_insert_under_an_unchanged_customer_decodes_only_the_customer`.

| Slides | Subject |
| --- | --- |
| 1–4 | Where partner rows come from; MI_C as an instance tree; the partner reads the IVM program needs; the transaction on the tree (path and range reads) |
| 5–8 | Touched subtrees; one scan fills the requested slices; one transaction in three steps; the hook builds `ΔJ` and `J⁺` |
| 9–11 | The scan feeds every partner of the circuit; the four slices; decode only what is requested (both transactions) |
| 12–14 | Skipping unrequested subtrees (deferred); the scan's merge as compaction-like work, with `Old`'s frozen memtable (an idea); group seeks with a prefix filter |
| 15–16 | One scan for several views; Q10: where the technique stops, a join-order choice |

Appendices: A `RunMerge`, B the request filter σ, C the session's counters, D an order that changes customer, E sources and scope.

## Figures from the write-up

The instance trees and the requested-slices strip come from the write-up's figures (`~/Local/merged_index_vldb2026_slides/figures/deck/`: `instance_tree.tex`, `instance_tree_new_order.tex`, `requested_slices.tex`). `figures/vendor/figure-defs.tex` is a copy of that repository's `figure-defs.tex` (refresh it by copying again; never edit it here). `figures/col-trees.tex` redraws the trees and the record strip **without invoices**, since Feldera's COL has none; deck-local styles go there.

## Rules for editing the deck

- The user's own edits to the deck are authoritative.
- Minimal text on a slide: a title, one figure or table, at most three short lines. Sources and qualifications go in `\source{...}`, which shows only in the notes PDF. No speaker script.
- No overlays. A new slide changes the page count in `build.sh` (21 now).
- No invoices in any tree or strip; name `V3`, `V12` and `V4` only where one scan serves several views.
- A "built" tag (`\built{...}`, teal, bottom right) marks a piece the user implemented. Its date is the decision's date in decisions.md.
- Terms follow the root CLAUDE.md: "run", "transaction delta", "compaction", "driving delta", "DBSP operator reads". Make no performance or savings claim; every count must come from a test.
- After `sh build.sh`, inspect every rendered page. A clean TeX build does not prove the slides look right.

## Style

The preamble is the [October deck's](../slides-oct-8/README.md): Libertine/NewTX, ink titles, teal rules. Teal marks the scan, kept positions, and built pieces; the color `dltc` (magenta) marks `Dlt` and the keys only `Dlt` holds; amber marks what is proposed or a sort boundary; plum marks traces kept by DBSP operators. Source notes use brick red for the write-up and papers, blue for code, and olive for project docs.
