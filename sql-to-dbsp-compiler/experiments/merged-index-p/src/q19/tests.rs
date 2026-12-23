use dbsp::trace::merged_index::{Pass, SourceCounts};

use super::*;
use crate::{
    mip_views::{MipView, ViewSet},
    test_support::{
        line, line_by, line_row, part, part_in, partsupp, run, source, tuples, v19_keeps_line,
        SourceRow,
    },
};

#[test]
fn the_line_predicate_needs_the_instruction_and_an_air_mode() {
    let instructions = [
        "DELIVER IN PERSON",
        "COLLECT COD",
        "NONE",
        "TAKE BACK RETURN",
    ];
    let modes = [
        "AIR", "AIR REG", "REG AIR", "FOB", "MAIL", "RAIL", "SHIP", "TRUCK",
    ];
    let mut passing = Vec::new();
    for instruction in instructions {
        for mode in modes {
            let (_, row, _) = line_row(line_by((1, 1, 1, 1), 100, (instruction, mode), 1));
            assert_eq!(passes_line_predicate(&row), v19_keeps_line(&row));
            if passes_line_predicate(&row) {
                passing.push((instruction, mode));
            }
        }
    }
    assert_eq!(
        passing,
        [
            ("DELIVER IN PERSON", "AIR"),
            ("DELIVER IN PERSON", "AIR REG")
        ]
    );
}

const JUMBO: (&str, i32) = ("JUMBO PKG", 3);
const BY_TRUCK: (&str, &str) = ("DELIVER IN PERSON", "TRUCK");
const BY_REGULAR_AIR: (&str, &str) = ("DELIVER IN PERSON", "AIR REG");

/// Parts 1 (of the first arm) with a passing and a failing line, 2 and 3 (of
/// no arm), and 4 (of the third arm), each with a passing line. V19 keeps every
/// part's passing lines: the arms are the residual query's.
fn old() -> Vec<SourceRow> {
    vec![
        part(1, "A", 1),
        line((1, 10, 100, 1), 1_000, 1),
        line_by((1, 10, 101, 1), 1_100, BY_TRUCK, 1),
        part_in(2, "B", JUMBO, 1),
        line((2, 10, 102, 1), 2_000, 1),
        part_in(3, "C", JUMBO, 1),
        line((3, 10, 103, 1), 3_000, 1),
        part_in(4, "D", ("LG PKG", 15), 1),
        line((4, 10, 104, 1), 4_000, 1),
    ]
}

/// Part 2 moves into an arm, part 4 out of its arm, and part 3 changes its
/// type. Part 1 gains a line outside the view, and its line 101 enters. Part
/// 5's supply changes alone.
fn dlt() -> Vec<SourceRow> {
    vec![
        line_by((1, 10, 101, 1), 1_100, BY_TRUCK, -1),
        line_by((1, 10, 101, 1), 1_100, BY_REGULAR_AIR, 1),
        line_by((1, 10, 105, 1), 1_200, BY_TRUCK, 1),
        part_in(2, "B", JUMBO, -1),
        part_in(2, "B", ("MED BAG", 10), 1),
        part_in(3, "C", JUMBO, -1),
        part_in(3, "CC", JUMBO, 1),
        line_by((3, 10, 106, 1), 3_100, BY_TRUCK, 1),
        part_in(4, "D", ("LG PKG", 15), -1),
        part_in(4, "D", ("LG PKG", 16), 1),
        partsupp(5, 10, 1, 1),
    ]
}

/// V19 requests `P⁺` only for the lines of `ΔL` that pass, and `L⁻` for every
/// part of `ΔP`, as V14 does, since the part's columns are the residual query's
/// to test. Beside V14, the readers keep the union: each view keeps its own
/// source of `P⁺`, and the two share their source of `L⁻`.
#[test]
fn v19_requests_the_parts_of_passing_lines_and_every_changed_part() {
    let requests = |requests, entries_filtered| SourceCounts {
        requests,
        entries_filtered,
    };
    // Lines 105 and 106 fail, so part 3 is not requested of `P⁺`; every
    // changed part is requested of `L⁻`.
    let changed_parts = requests(3, 0);
    let v19_only = ViewSet::NONE.with(MipView::V19, true);
    for (views, sources, kept_parts, kept_lines) in [
        (
            v19_only,
            [vec![("V19", requests(1, 2))], vec![("V19", changed_parts)]],
            vec![1],
            vec![2, 3, 4],
        ),
        (
            v19_only.with(MipView::V14, true),
            [
                vec![("V14", requests(2, 0)), ("V19", requests(1, 2))],
                vec![("V14+V19", changed_parts)],
            ],
            vec![1, 3],
            vec![2, 3, 4],
        ),
    ] {
        let state = MipViews::new(views);
        state.publish(source(vec![old()]), run(dlt())).unwrap();
        state.collect(Pass::Seek).unwrap();

        let counts = state.reader_counts().unwrap();
        assert_eq!(
            counts
                .iter()
                .map(|reader| reader.reader)
                .collect::<Vec<_>>(),
            ["P+", "L-"]
        );
        for (reader, sources) in counts.iter().zip(&sources) {
            let wanted: Vec<_> = sources
                .iter()
                .map(|(label, counts)| ((*label).to_owned(), *counts))
                .collect();
            assert_eq!(reader.sources, wanted, "{}", reader.reader);
        }

        let published = state.published().unwrap();
        let readers = published.collected().unwrap();
        let parts: Vec<_> = tuples(&readers.parts_after.reader.partner())
            .into_iter()
            .map(|(part, ..)| part.0)
            .collect();
        let lines: Vec<_> = tuples(&readers.lines_before.reader.partner())
            .into_iter()
            .map(|(part, ..)| part.0)
            .collect();
        assert_eq!((parts, lines), (kept_parts, kept_lines));
        state.finish().unwrap();
    }
}
