use dbsp::trace::merged_index::{Pass, SourceCounts};

use super::*;
use crate::{
    mip_views::{MipView, ViewSet},
    test_support::{
        line, line_by, line_row, part, part_in, part_row, partsupp, run, source, tuples,
        v19_keeps_line, v19_keeps_part, SourceRow,
    },
};

const CONTAINERS: [&str; 5] = ["SM", "MED", "LG", "JUMBO", "WRAP"];
const KINDS: [&str; 8] = ["CASE", "BOX", "BAG", "JAR", "PKG", "PACK", "CAN", "DRUM"];

/// Every container that dbgen writes, at every size it writes and just outside,
/// against the predicate written a second way.
#[test]
fn the_part_predicate_is_the_union_of_the_arms() {
    let mut passing = 0;
    for container in CONTAINERS {
        for kind in KINDS {
            let name: &'static str = format!("{container} {kind}").leak();
            for size in 0..=51 {
                let (_, columns, _) = part_row(part_in(1, "T", (name, size), 1));
                assert_eq!(
                    passes_part_predicate(&columns),
                    v19_keeps_part(&columns),
                    "{name} of size {size}"
                );
                passing += usize::from(passes_part_predicate(&columns));
            }
        }
    }
    // Four containers in each arm, of 5, 10 and 15 sizes.
    assert_eq!(passing, 4 * (5 + 10 + 15));
}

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

/// Parts 1 (passes) with a passing and a failing line, 2 and 3 (fail), 4
/// (passes), each with a passing line.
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

/// Part 2 enters the view, part 4 leaves it, and part 3 changes outside it.
/// Part 1 gains a line outside the view, and its line 101 enters. Part 5's
/// supply changes alone.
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

/// V19 alone requests only for the driving rows that pass: a part whose old or
/// new row passes, and a line likewise. Beside V14, the readers keep the union,
/// and each view's source counts stay its own.
#[test]
fn the_sources_request_only_for_rows_that_pass() {
    let requests = |requests, entries_filtered| SourceCounts {
        requests,
        entries_filtered,
    };
    // Lines 105 and 106 fail, so part 3 is not requested of `P⁺`; part 3 fails
    // before and after, so it is not requested of `L⁻`.
    let v19 = [requests(1, 2), requests(2, 1)];
    let v14 = [requests(2, 0), requests(3, 0)];
    let v19_only = ViewSet::NONE.with(MipView::V19, true);
    for (views, sources, kept_parts, kept_lines) in [
        (v19_only, vec![("V19", v19)], vec![1], vec![2, 4]),
        (
            v19_only.with(MipView::V14, true),
            vec![("V14", v14), ("V19", v19)],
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
        for (position, reader) in counts.iter().enumerate() {
            let wanted: Vec<_> = sources
                .iter()
                .map(|(view, counts)| ((*view).to_owned(), counts[position]))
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
