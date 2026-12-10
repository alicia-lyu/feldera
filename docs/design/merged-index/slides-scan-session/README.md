# The scan session: advisor presentation

This 16:9 Beamer/TikZ deck explains how one scan of MI_C per transaction serves the partner reads of every COL view (`V3`, `V12`, `V4`). It has **10 main slides and five appendix slides**, one page each: the deck has no overlays or transitions (user direction of 2026-12-10, an informal talk). The design it presents is in [shared-traversal.md](../shared-traversal.md) and [pipeline-boundary.md](../pipeline-boundary.md); the directions for the deck are the 2026-12-10 entry of [decisions.md](../decisions.md#2026-12-10-scan-session-deck-directions).

## Build and deliverables

With Beamer, TikZ, Libertine, NewTX and `latexmk`:

```sh
sh build.sh
```

- [Presentation PDF](build/scan-session.pdf).
- [Presentation with source notes](build/scan-session-notes.pdf).

`build.sh` fails on any Overfull box and on a page count other than 15. Render the pages for review as in the October deck's [BUILD.md](../slides-oct-8/BUILD.md), with this deck's file names. Generated files stay in the ignored `build/`; the sources are `main.tex`, `notes.tex`, and `figures/*.tex`.

## Talk structure

One running example threads the deck: the worked transaction of shared-traversal.md (customer `c5` replaced, order `o5` inserted with lines `l10` and `l11`). Its counts on slide 7 are pinned by `q3::tests::collect_reads_the_index_once_and_the_readers_not_at_all` in `merged-index-col`.

| Slides | Subject |
| --- | --- |
| 1–2 | Where partner rows come from in each mode; the running example and Q3's four partner reads |
| 3–4 | Touched groups and the whole-group over-read; the scan's merge of `Old` and `Dlt` as compaction-like work (an idea, not built) |
| 5–7 | `RunMerge`; group reads with a prefix filter instead of an exact probe; decode-once rules and the example's counts |
| 8–9 | The hook for terms over intermediate results; one scan for three views, with DBSP's operators kept |
| 10 | Q10: where the technique stops, at a sort boundary |

Appendices: A path and range reads, B the request filter σ, C the session's counters, D an order that changes customer, E sources and scope.

## Rules for editing the deck

- The user's own edits to the deck are authoritative.
- Minimal text on a slide: a title, one figure or table, at most three short lines. Sources and qualifications go in `\source{...}`, which shows only in the notes PDF. No speaker script.
- No overlays. A new slide changes the page count in `build.sh`.
- A "built" tag (`\built{...}`, teal, bottom right) marks a piece the user implemented. Its date is the decision's date in decisions.md.
- Terms follow the root CLAUDE.md: "run", "transaction delta", "compaction", "driving delta", "DBSP operator reads". Make no performance or savings claim; every count must come from a test.
- After `sh build.sh`, inspect every rendered page. A clean TeX build does not prove the slides look right.

## Style

The preamble is the [October deck's](../slides-oct-8/README.md): Libertine/NewTX, ink titles, teal rules. Teal marks the scan, kept positions, and built pieces; the color `dltc` (magenta) marks `Dlt` and the keys only `Dlt` holds; amber marks what is proposed or a sort boundary; plum marks traces kept by DBSP operators. Source notes use brick red for the write-up and papers, blue for code, and olive for project docs.
