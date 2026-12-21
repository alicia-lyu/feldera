use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::{
    mip_deltas::PartColumns,
    q14, q17, q19, q20, q9,
    test_support::{
        consolidated, delta, difference, evaluate, evaluate_v17, evaluate_v20, evaluate_v9, join,
        join_supplies, line, line_by, line_of, line_row, lines_of, part, part_in, part_row,
        parts_of, partsupp, run, small_line, sold_row, source, summed, supplies_of, supply_row,
        supply_view_row, tuples, v14_keeps, v19_keeps, v19_keeps_line, view_row, SmallLineRow,
        SoldViewRow, SourceRow, SupplyViewRow, ViewRow,
    },
};
use dbsp::{
    circuit::CircuitConfig,
    storage::attribution::Component,
    trace::{merged_index::Requests, RunReads},
    utils::Tup1,
    InputHandle, OrdZSet, OutputHandle, Runtime,
};
use proptest::{prelude::*, test_runner::TestCaseError};

const V14_ONLY: ViewSet = ViewSet::NONE.with(MipView::V14, true);
const V2_ONLY: ViewSet = ViewSet::NONE.with(MipView::V2, true);
const V9_ONLY: ViewSet = ViewSet::NONE.with(MipView::V9, true);
const V16_ONLY: ViewSet = ViewSet::NONE.with(MipView::V16, true);
const V17_ONLY: ViewSet = ViewSet::NONE.with(MipView::V17, true);
const V19_ONLY: ViewSet = ViewSet::NONE.with(MipView::V19, true);
const V20_ONLY: ViewSet = ViewSet::NONE.with(MipView::V20, true);

/// The views whose readers need no hook.
const WITHOUT_HOOKS: ViewSet = ViewSet::NONE
    .with(MipView::V2, true)
    .with(MipView::V14, true)
    .with(MipView::V16, true)
    .with(MipView::V19, true)
    .with(MipView::V20, true);

/// Every view, every view but the two with a hook, and each alone.
const VIEW_SETS: [ViewSet; 9] = [
    ViewSet::ALL,
    WITHOUT_HOOKS,
    V2_ONLY,
    V9_ONLY,
    V14_ONLY,
    V16_ONLY,
    V17_ONLY,
    V19_ONLY,
    V20_ONLY,
];

/// Whether some view of `views` reads the line items.
fn reads_lines(views: ViewSet) -> bool {
    [MipView::V9, MipView::V14, MipView::V17, MipView::V19]
        .into_iter()
        .any(|view| views.contains(view))
}

/// Whether `view` starts with `PS ⋈ P`, whose readers are `P⁺` and `PS⁻`.
fn joins_supplies(view: MipView) -> bool {
    matches!(view, MipView::V2 | MipView::V16 | MipView::V20)
}

/// Whether some view of `views` starts with `PS ⋈ P`.
fn some_view_joins_supplies(views: ViewSet) -> bool {
    MipView::ALL
        .into_iter()
        .any(|view| views.contains(view) && joins_supplies(view))
}

/// Whether some view of `views` reads the supplies: those that start with
/// `PS ⋈ P`, and V9, which joins its line items with their supplies.
fn reads_supplies(views: ViewSet) -> bool {
    some_view_joins_supplies(views) || views.contains(MipView::V9)
}

/// Publishes `old` and `dlt` to a state of `views` whose partner reads check
/// their contract, and collects them with `pass`.
fn published(
    views: ViewSet,
    old: Vec<Vec<SourceRow>>,
    dlt: Vec<SourceRow>,
    pass: Pass,
) -> (MipViews, DrivingDeltas) {
    let state = MipViews::new(views);
    state.enable_contract_check();
    state.publish(source(old), run(dlt)).unwrap();
    let driving = state.collect(pass).unwrap().driving;
    (state, driving)
}

fn with_readers<T>(state: &MipViews, f: impl FnOnce(&CollectedReaders) -> T) -> T {
    let views = state.published().unwrap();
    f(views.collected().unwrap())
}

fn prefixes(requests: &Requests) -> Vec<Vec<u8>> {
    requests.iter().map(<[u8]>::to_vec).collect()
}

/// The request prefixes of `parts`.
fn groups(parts: impl IntoIterator<Item = i64>) -> Vec<Vec<u8>> {
    parts.into_iter().map(prefix_partkey).collect()
}

/// The requests of `view`'s sources on `reader`, which may serve other views
/// too; `None` if it has none.
fn requests_on<P: PartnerDefinition<Index = Definition>>(
    reader: &CollectedReader<P>,
    view: MipView,
) -> Option<Vec<Vec<u8>>> {
    let sources = reader.sources.iter();
    let of_view: Vec<_> = sources
        .filter(|(views, _)| views.contains(view.name()))
        .map(|(_, source)| prefixes(reader.reader.requests_of(*source)))
        .collect();
    let requests: BTreeSet<_> = of_view.iter().flatten().cloned().collect();
    (!of_view.is_empty()).then(|| requests.into_iter().collect())
}

/// The requests of `view`'s sources on `P⁺`, `PS⁻` and `L⁻`.
fn requests_of(readers: &CollectedReaders, view: MipView) -> [Option<Vec<Vec<u8>>>; 3] {
    [
        requests_on(&readers.parts_after, view),
        requests_on(&readers.supplies_before, view),
        requests_on(&readers.lines_before, view),
    ]
}

#[test]
fn a_view_set_holds_the_views_it_was_given() {
    assert!(ViewSet::NONE.is_empty());
    for view in MipView::ALL {
        assert!(ViewSet::ALL.contains(view));
        assert!(!ViewSet::NONE.contains(view));
        assert!(!ViewSet::NONE.with(view, false).contains(view));
    }
    assert!(V14_ONLY.contains(MipView::V14) && !V14_ONLY.contains(MipView::V19));
    assert!(V19_ONLY.contains(MipView::V19) && !V19_ONLY.contains(MipView::V14));
    assert_eq!(MipViews::default().view_set(), ViewSet::ALL);
}

// ---- A worked transaction ----

/// `Old`: parts 1 to 4 and 6, with supplies and line items. Part 1's second
/// supplier holds an order (99) below the first supplier's (100, 101), so its
/// lines arrive in index order only if their value starts with the supplier.
fn worked_old() -> Vec<Vec<SourceRow>> {
    vec![
        vec![
            part(1, "A", 1),
            partsupp(1, 10, 5, 1),
            line((1, 10, 100, 1), 1_000, 1),
            line((1, 10, 101, 1), 1_100, 1),
            partsupp(1, 20, 6, 1),
            line((1, 20, 99, 1), 990, 1),
            part(2, "B", 1),
            line((2, 10, 102, 1), 2_000, 1),
        ],
        vec![
            part(3, "C", 1),
            line((3, 20, 103, 1), 3_000, 1),
            part(4, "D", 1),
            partsupp(4, 20, 7, 1),
            part(6, "F", 1),
            partsupp(6, 30, 9, 1),
        ],
    ]
}

/// The transaction: part 1's type changes and it gains a line; part 2 is
/// deleted with its line; part 5 is inserted with a line (`Old` has no part
/// 5); line `(103, 1)` moves from part 3 to part 4 (its `l_partkey`
/// changes); part 6's supply changes, and nothing else of part 6.
fn worked_dlt() -> Vec<SourceRow> {
    vec![
        part(1, "A", -1),
        part(1, "AA", 1),
        line((1, 10, 104, 1), 1_200, 1),
        part(2, "B", -1),
        line((2, 10, 102, 1), 2_000, -1),
        line((3, 20, 103, 1), 3_000, -1),
        line((4, 20, 103, 1), 3_000, 1),
        part(5, "E", 1),
        line((5, 30, 105, 1), 5_000, 1),
        partsupp(6, 30, 9, -1),
        partsupp(6, 30, 8, 1),
    ]
}

#[test]
fn a_worked_transaction_reads_the_parts_after_and_their_children_before() {
    for pass in [Pass::Seek, Pass::Step] {
        let (state, driving) = published(ViewSet::ALL, worked_old(), worked_dlt(), pass);

        // The driving deltas, indexed by part.
        assert_eq!(
            tuples(&driving.parts),
            [
                part(1, "A", -1),
                part(1, "AA", 1),
                part(2, "B", -1),
                part(5, "E", 1),
            ]
            .map(part_row)
        );
        assert_eq!(
            tuples(&driving.lines),
            [
                line((1, 10, 104, 1), 1_200, 1),
                line((2, 10, 102, 1), 2_000, -1),
                line((3, 20, 103, 1), 3_000, -1),
                line((4, 20, 103, 1), 3_000, 1),
                line((5, 30, 105, 1), 5_000, 1),
            ]
            .map(line_row)
        );
        assert_eq!(
            tuples(&driving.supplies),
            [partsupp(6, 30, 8, 1), partsupp(6, 30, 9, -1)].map(supply_row)
        );

        with_readers(&state, |readers| {
            // `P⁺` requests the parts of `ΔL`; `L⁻` those of `ΔP`. Every line
            // here passes V19's predicate, so V14 and V19 request the same.
            let of_parts = Some(groups([1, 2, 5]));
            for view in [MipView::V14, MipView::V19] {
                assert_eq!(
                    requests_of(readers, view),
                    [Some(groups([1, 2, 3, 4, 5])), None, of_parts.clone()]
                );
            }
            // V17 requests the parts of `ΔL` of `L⁻` too.
            let of_lines = Some(groups([1, 2, 3, 4, 5]));
            assert_eq!(
                requests_of(readers, MipView::V17),
                [of_lines.clone(), None, of_lines]
            );
            // V2, V16 and V20 request the parts of `ΔPS` of `P⁺`, and those of `ΔP` of
            // `PS⁻`.
            for view in [MipView::V2, MipView::V16, MipView::V20] {
                assert_eq!(
                    requests_of(readers, view),
                    [Some(groups([6])), of_parts.clone(), None]
                );
            }
            // V9 requests the parts of `ΔL` and `ΔPS` of `P⁺`, for its second join;
            // its first join and `J₁⁻` have readers of their own.
            assert_eq!(
                requests_of(readers, MipView::V9),
                [Some(groups([1, 2, 3, 4, 5, 6])), None, None]
            );

            // `P⁺`: part 1 after its change, part 2 gone, parts 3, 4 and 6 as in
            // `Old`, and part 5 from `ΔP` alone.
            assert_eq!(
                tuples(&readers.parts_after.reader.partner()),
                [
                    part(1, "AA", 1),
                    part(3, "C", 1),
                    part(4, "D", 1),
                    part(5, "E", 1),
                    part(6, "F", 1),
                ]
                .map(part_row)
            );
            // `PS⁻`: `Old`'s supplies of part 1; parts 2 and 5 had none.
            assert_eq!(
                tuples(&readers.supplies_before.reader.partner()),
                [partsupp(1, 10, 5, 1), partsupp(1, 20, 6, 1)].map(supply_row)
            );
            // `L⁻`: `Old`'s lines of parts 1 to 3; parts 4 and 5 had none.
            assert_eq!(
                tuples(&readers.lines_before.reader.partner()),
                [
                    line((1, 10, 100, 1), 1_000, 1),
                    line((1, 10, 101, 1), 1_100, 1),
                    line((1, 20, 99, 1), 990, 1),
                    line((2, 10, 102, 1), 2_000, 1),
                    line((3, 20, 103, 1), 3_000, 1),
                ]
                .map(line_row)
            );
        });

        // Part 6, touched by its supply only, is scanned too.
        let reads = state.finish().unwrap();
        assert_eq!(reads.counts.groups, 6, "{pass:?}");
    }
}

/// Without V9 and V17, a transaction with no `ΔP` requests nothing of `L⁻` or `PS⁻`, so
/// the session takes no step: each seek passes the rest of the group before it, whether `Old` or
/// `Dlt` holds it (part 1's new line and part 6's supply are only in `Dlt`).
#[test]
fn a_group_that_no_child_reader_requests_is_left_after_its_first_entry() {
    let dlt = || {
        vec![
            line((1, 10, 104, 1), 1_200, 1),
            line((3, 20, 103, 1), 3_000, -1),
            line((4, 20, 103, 1), 3_000, 1),
            partsupp(6, 40, 8, 1),
        ]
    };
    for pass in [Pass::Seek, Pass::Step] {
        let (state, _) = published(WITHOUT_HOOKS, worked_old(), dlt(), pass);
        with_readers(&state, |readers| {
            assert_eq!(
                tuples(&readers.parts_after.reader.partner()),
                [
                    part(1, "A", 1),
                    part(3, "C", 1),
                    part(4, "D", 1),
                    part(6, "F", 1),
                ]
                .map(part_row),
                "{pass:?}"
            );
            assert!(
                tuples(&readers.lines_before.reader.partner()).is_empty(),
                "{pass:?}"
            );
            assert!(
                tuples(&readers.supplies_before.reader.partner()).is_empty(),
                "{pass:?}"
            );
        });
        let counts = state.finish().unwrap().counts;
        assert_eq!(counts.groups, 4, "{pass:?}");
        if pass == Pass::Seek {
            assert_eq!(counts.logical_steps, 0);
        }
    }
}

/// The worked transaction changes parts 1, 2 and 5, so `L⁻` or `PS⁻`, whichever
/// the views read, requests their groups and the session steps through all 7, 2
/// and 2 of their entries; it takes no step in the groups of parts 3, 4 and 6, except for V9 and V17.
/// V2, V16 or V20 alone reads no line items, so the capture leaves the two lines that only
/// `Dlt` has, of parts 1 and 5, out of the session. V17 also requests the parts of
/// `ΔL`, so the session steps through the 2 and 3 entries of parts 3 and 4. V9 reads every
/// touched group whole, with the 2 entries of part 6 too.
#[test]
fn a_group_that_a_child_reader_requests_is_scanned_whole() {
    for views in VIEW_SETS {
        let (state, _) = published(views, worked_old(), worked_dlt(), Pass::Seek);
        let counts = state.finish().unwrap().counts;
        assert_eq!(counts.groups, 6, "{views:?}");
        let steps = if !reads_lines(views) {
            6 + 2 + 1
        } else if views.contains(MipView::V9) {
            7 + 2 + 2 + 2 + 3 + 2
        } else if views.contains(MipView::V17) {
            7 + 2 + 2 + 2 + 3
        } else {
            7 + 2 + 2
        };
        assert_eq!(counts.logical_steps, steps, "{views:?}");
    }
}

/// A delta that no built view reads is not built.
#[test]
fn a_view_set_gets_only_the_deltas_it_reads() {
    for views in VIEW_SETS {
        let (state, driving) = published(views, worked_old(), worked_dlt(), Pass::Seek);
        assert!(!tuples(&driving.parts).is_empty(), "{views:?}");
        assert_eq!(
            !tuples(&driving.lines).is_empty(),
            reads_lines(views),
            "{views:?}"
        );
        assert_eq!(
            !tuples(&driving.supplies).is_empty(),
            reads_supplies(views),
            "{views:?}"
        );
        state.finish().unwrap();
    }
}

#[test]
fn a_partner_read_refuses_a_part_outside_its_requests_when_checked() {
    let (state, ..) = published(ViewSet::ALL, worked_old(), worked_dlt(), Pass::Seek);
    let key = |partkey: i64| delta(vec![(Tup1(partkey), (), 1)]);
    assert!(state.parts_after(&key(3)).is_ok());
    assert!(state
        .parts_after(&key(7))
        .unwrap_err()
        .contains("part 7 is outside the requests of P⁺"));
    assert!(state
        .lines_before(&key(6))
        .unwrap_err()
        .contains("part 6 is outside the requests of L⁻"));
    assert!(state
        .supplies_before(&key(6))
        .unwrap_err()
        .contains("part 6 is outside the requests of PS⁻"));
    state.finish().unwrap();

    // Off by default: the same read returns the partner batch.
    let state = MipViews::default();
    state
        .publish(source(worked_old()), run(worked_dlt()))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    assert!(state.parts_after(&key(7)).is_ok());
}

#[test]
fn a_publication_is_collected_once() {
    let state = MipViews::default();
    state
        .publish(source(worked_old()), run(worked_dlt()))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    assert!(state
        .collect(Pass::Seek)
        .err()
        .unwrap()
        .contains("already collected"));
    state.finish().unwrap();
    assert!(state.collect(Pass::Seek).is_err());
}

// ---- The readers and the delta rules against a brute force ----

fn partkeys<V>(rows: &[(PartNode, V, i64)], requests: impl Fn(&V) -> bool) -> BTreeSet<i64> {
    rows.iter()
        .filter(|(_, value, _)| requests(value))
        .map(|(part, ..)| part.0)
        .collect()
}

/// The rows of `rows` whose part is in `parts`.
fn at_parts<V: Clone>(
    rows: Vec<(PartNode, V, i64)>,
    parts: &BTreeSet<i64>,
) -> Vec<(PartNode, V, i64)> {
    rows.into_iter()
        .filter(|(part, ..)| parts.contains(&part.0))
        .collect()
}

/// Collects `old_runs` and `dlt_rows` with `pass` for `views` and checks
/// against a brute force over the consolidated states:
///
/// * each view's requests: the parts of its driving rows, those that pass V19's
///   predicate for V19; V17 asks for the lines of the parts of `ΔL` too, and V9
///   asks `P⁺` alone, for the parts of `ΔL` and `ΔPS`;
/// * `P⁺`, the parts after, and `L⁻` and `PS⁻`, the lines and the supplies
///   before, at the union of the built views' requests;
/// * each built view's delta rule, `ΔL ⋈ P⁺ + L⁻ ⋈ ΔP = V(after) - V(before)`
///   under the view's predicates, or with Partsupp for `PS ⋈ P`, the join that V2,
///   V16 and V20 share, from the readers alone. V17's and V9's, whose readers are
///   their own, are checked through their circuits.
fn check_readers(
    views: ViewSet,
    old_runs: Vec<Vec<SourceRow>>,
    dlt_rows: Vec<SourceRow>,
    pass: Pass,
) -> Result<(), TestCaseError> {
    let (state, driving) = published(views, old_runs.clone(), dlt_rows.clone(), pass);

    let before = consolidated(&old_runs);
    let dlt = consolidated(std::slice::from_ref(&dlt_rows));
    let mut every_run = old_runs;
    every_run.push(dlt_rows);
    let after = consolidated(&every_run);

    let delta_parts = tuples(&driving.parts);
    let delta_lines = tuples(&driving.lines);
    let delta_supplies = tuples(&driving.supplies);
    prop_assert_eq!(&delta_parts, &parts_of(&dlt));
    if reads_lines(views) {
        prop_assert_eq!(&delta_lines, &lines_of(&dlt));
    }
    if reads_supplies(views) {
        prop_assert_eq!(&delta_supplies, &supplies_of(&dlt));
    }

    let mut requested_parts = BTreeSet::new();
    let mut requested_supplies = BTreeSet::new();
    let mut requested_lines = BTreeSet::new();
    let (parts_after, supplies_before, lines_before) = with_readers(&state, |readers| {
        for view in MipView::ALL
            .into_iter()
            .filter(|view| views.contains(*view))
        {
            let (of_children, of_parts) = match view {
                MipView::V14 => (
                    partkeys(&delta_lines, |_| true),
                    partkeys(&delta_parts, |_| true),
                ),
                MipView::V17 => {
                    let of_lines = partkeys(&delta_lines, |_| true);
                    let of_parts = partkeys(&delta_parts, |_| true);
                    let of_either = &of_lines | &of_parts;
                    (of_lines, of_either)
                }
                MipView::V19 => (
                    partkeys(&delta_lines, v19_keeps_line),
                    partkeys(&delta_parts, |_| true),
                ),
                MipView::V9 => {
                    let of_lines = partkeys(&delta_lines, |_| true);
                    let of_supplies = partkeys(&delta_supplies, |_| true);
                    let of_either = &of_lines | &of_supplies;
                    prop_assert_eq!(
                        requests_of(readers, view),
                        [Some(groups(of_either.clone())), None, None]
                    );
                    requested_parts.extend(of_either);
                    continue;
                }
                MipView::V2 | MipView::V16 | MipView::V20 => (
                    partkeys(&delta_supplies, |_| true),
                    partkeys(&delta_parts, |_| true),
                ),
            };
            let (parts, children) = (groups(of_children.clone()), groups(of_parts.clone()));
            let wanted = if joins_supplies(view) {
                requested_supplies.extend(of_parts);
                [Some(parts), Some(children), None]
            } else {
                requested_lines.extend(of_parts);
                [Some(parts), None, Some(children)]
            };
            prop_assert_eq!(requests_of(readers, view), wanted);
            requested_parts.extend(of_children);
        }
        prop_assert_eq!(
            readers.parts_after.reader.counts().requests,
            requested_parts.len() as u64
        );
        prop_assert_eq!(
            readers.supplies_before.reader.counts().requests,
            requested_supplies.len() as u64
        );
        prop_assert_eq!(
            readers.lines_before.reader.counts().requests,
            requested_lines.len() as u64
        );
        Ok((
            tuples(&readers.parts_after.reader.partner()),
            tuples(&readers.supplies_before.reader.partner()),
            tuples(&readers.lines_before.reader.partner()),
        ))
    })?;
    prop_assert_eq!(&parts_after, &at_parts(parts_of(&after), &requested_parts));
    prop_assert_eq!(
        &supplies_before,
        &at_parts(supplies_of(&before), &requested_supplies)
    );
    prop_assert_eq!(
        &lines_before,
        &at_parts(lines_of(&before), &requested_lines)
    );

    for (view, keeps) in [
        (
            MipView::V14,
            v14_keeps as fn(&LineRow, &PartColumns) -> bool,
        ),
        (MipView::V19, v19_keeps),
    ] {
        if views.contains(view) {
            let terms = join(&delta_lines, &parts_after, keeps)
                .into_iter()
                .chain(join(&lines_before, &delta_parts, keeps));
            prop_assert_eq!(
                summed(terms),
                difference(&evaluate(&after, keeps), &evaluate(&before, keeps)),
                "{:?}",
                view
            );
        }
    }
    if some_view_joins_supplies(views) {
        let terms = join_supplies(&delta_supplies, &parts_after)
            .into_iter()
            .chain(join_supplies(&supplies_before, &delta_parts));
        prop_assert_eq!(
            summed(terms),
            difference(&evaluate_v20(&after), &evaluate_v20(&before)),
            "PS ⋈ P"
        );
    }

    // The collecting thread reads under no owner but the index's and the
    // requested slice's.
    let reads = state.finish().unwrap();
    for silent in [
        Component::Query,
        Component::BaseRelation,
        Component::PartnerTrace,
    ] {
        prop_assert_eq!(reads.driver_reads[silent as usize], RunReads::default());
    }
    Ok(())
}

/// A key of a small trie: parts 1 to 3, suppliers 1 to 2, orders 1 to 2, and
/// line numbers 1 to 2.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Part(i64),
    Partsupp(i64, i64),
    Line(i64, i64, i64, i32),
}

fn small_key() -> impl Strategy<Value = SmallKey> {
    prop_oneof![
        (1_i64..=3).prop_map(SmallKey::Part),
        (1_i64..=3, 1_i64..=2).prop_map(|(p, s)| SmallKey::Partsupp(p, s)),
        (1_i64..=3, 1_i64..=2, 1_i64..=2, 1_i32..=2)
            .prop_map(|(p, s, o, l)| SmallKey::Line(p, s, o, l)),
    ]
}

/// The row of `key` with one of four payloads (`variant`) and `weight`. The
/// types are ordered against their packed form (`AAA` < `BB` < `C`, but the
/// packed length comes first), so a replaced type arrives in `Dlt` against
/// the typed order. Two of the four line payloads pass V19's predicate.
fn small_row(key: &SmallKey, variant: u8, weight: i64) -> SourceRow {
    let variant = usize::from(variant);
    match *key {
        SmallKey::Part(p) => {
            let (part_type, package) = [
                ("AAA", ("SM BOX", 5)),
                ("BB", ("SM BOX", 6)),
                ("C", ("LG PKG", 15)),
                ("C", ("JUMBO PKG", 1)),
            ][variant];
            part_in(p, part_type, package, weight)
        }
        SmallKey::Partsupp(p, s) => partsupp(p, s, variant as i32, weight),
        SmallKey::Line(p, s, o, l) => {
            let shipping = [
                ("DELIVER IN PERSON", "AIR"),
                ("DELIVER IN PERSON", "TRUCK"),
                ("DELIVER IN PERSON", "AIR REG"),
                ("NONE", "AIR"),
            ][variant];
            line_by((p, s, o, l), 100 + variant as i128, shipping, weight)
        }
    }
}

/// A logical `Old` (each key holds one payload with weight 1 or 2), split at
/// random into two runs, and a `Dlt` that replaces, deletes, or inserts some
/// keys: for each changed key, `-old` if it has one and `+new` if it gets
/// one. A line that leaves one part and enters another is a delete and an
/// insert of two keys.
fn old_runs_and_dlt() -> impl Strategy<Value = (Vec<Vec<SourceRow>>, Vec<SourceRow>)> {
    let old =
        proptest::collection::btree_map(small_key(), (0_u8..4, 1_i64..=2, any::<bool>()), 0..12);
    let changes = proptest::collection::btree_map(small_key(), proptest::option::of(0_u8..4), 0..8);
    (old, changes).prop_map(|(old, changes)| {
        let mut runs = vec![Vec::new(), Vec::new()];
        for (key, (variant, weight, second)) in &old {
            runs[usize::from(*second)].push(small_row(key, *variant, *weight));
        }
        let mut dlt = Vec::new();
        for (key, new) in changes {
            if let Some((variant, weight, _)) = old.get(&key) {
                dlt.push(small_row(&key, *variant, -*weight));
            }
            if let Some(variant) = new {
                dlt.push(small_row(&key, variant, 1));
            }
        }
        (runs, dlt)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Every reader, every view's requests, and every view's delta rule equal a
    /// brute force, whatever the view set, the split of `Old` into runs, and
    /// the pass.
    #[test]
    fn readers_and_the_delta_rules_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        views in prop::sample::select(VIEW_SETS.to_vec()),
        step_pass in any::<bool>(),
    ) {
        check_readers(
            views,
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

#[test]
fn the_worked_transaction_satisfies_the_delta_rules() {
    for views in VIEW_SETS {
        for pass in [Pass::Seek, Pass::Step] {
            check_readers(views, worked_old(), worked_dlt(), pass).unwrap();
        }
    }
}

// ---- The joins in one circuit ----

type ViewOutput<T> = OutputHandle<OrdZSet<T>>;

/// The last transaction's change of a view.
fn observed<T: DBData>(output: &ViewOutput<T>) -> BTreeMap<T, i64> {
    let rows = tuples(&output.consolidate()).into_iter();
    summed(rows.map(|(row, (), weight)| (row, weight)))
}

/// Runs `transactions` (each the rows of its `Dlt`) through a circuit of every
/// view's join over one state; after each, each output must be the
/// brute-force change of its view.
fn check_circuit(transactions: Vec<Vec<SourceRow>>) {
    let state = MipViews::default();
    state.enable_contract_check();
    let build_state = state.clone();
    type Inputs = (
        InputHandle<PartByPartkeyVector>,
        InputHandle<PartsuppByPartkeyVector>,
        InputHandle<LineitemByPartkeyVector>,
    );
    type Outputs = (
        [ViewOutput<ViewRow>; 2],
        ViewOutput<SmallLineRow>,
        ViewOutput<SupplyViewRow>,
        ViewOutput<SoldViewRow>,
    );
    let (mut circuit, ((parts, supplies, lines), (outputs, v17, v20, v9))): (_, (Inputs, Outputs)) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (part_stream, parts) = circuit.add_input_stream::<PartByPartkeyVector>();
            let (supply_stream, supplies) = circuit.add_input_stream::<PartsuppByPartkeyVector>();
            let (line_stream, lines) = circuit.add_input_stream::<LineitemByPartkeyVector>();
            let state = || build_state.clone();
            let v14 = q14::join_lineitems_parts(&line_stream, &part_stream, state(), view_row);
            let v19 = q19::join_lineitems_parts(&line_stream, &part_stream, state(), view_row);
            let v20 =
                q20::join_supplies_parts(&supply_stream, &part_stream, state(), supply_view_row);
            let v9 = q9::join_lines_supplies_parts(
                &line_stream,
                &supply_stream,
                &part_stream,
                state(),
                sold_row,
            );
            let v17 = q17::view_v17(&line_stream, &part_stream, state(), small_line);
            let outputs = (
                [v14.output(), v19.output()],
                v17.output(),
                v20.output(),
                v9.output(),
            );
            Ok(((parts, supplies, lines), outputs))
        })
        .unwrap();

    let mut runs: Vec<Vec<SourceRow>> = Vec::new();
    for (number, rows) in transactions.into_iter().enumerate() {
        let before = consolidated(&runs);
        state
            .publish(source(runs.clone()), run(rows.clone()))
            .unwrap();
        runs.push(rows);
        let after = consolidated(&runs);

        let driving = state.collect(Pass::Seek).unwrap().driving;
        parts.set_for_worker(0, driving.parts);
        supplies.set_for_worker(0, driving.supplies);
        lines.set_for_worker(0, driving.lines);
        circuit.transaction().unwrap();
        state.finish().unwrap();

        for (view, output, keeps) in [
            (
                "V14",
                &outputs[0],
                v14_keeps as fn(&LineRow, &PartColumns) -> bool,
            ),
            ("V19", &outputs[1], v19_keeps),
        ] {
            let wanted = difference(&evaluate(&after, keeps), &evaluate(&before, keeps));
            assert_eq!(observed(output), wanted, "transaction {number} of {view}");
        }
        let wanted = difference(&evaluate_v17(&after), &evaluate_v17(&before));
        assert_eq!(observed(&v17), wanted, "transaction {number} of V17");
        let wanted = difference(&evaluate_v20(&after), &evaluate_v20(&before));
        assert_eq!(observed(&v20), wanted, "transaction {number} of V20");
        let wanted = difference(&evaluate_v9(&after), &evaluate_v9(&before));
        assert_eq!(observed(&v9), wanted, "transaction {number} of V9");
    }
}

/// The load, then the worked transaction, then one that deletes part 1 while
/// its line items stay (they join nothing until the part returns), then its
/// return with a new type and a new line. Then part 1 changes its size while
/// one of its lines leaves V19 by its ship mode; and it changes its container,
/// with that line still out. V19 keeps the part's size and container, so each
/// change of the part changes V19's rows of its passing lines. Last, part 1 is
/// renamed while one of its supplies changes, another goes, and a third
/// arrives, and an absent part gets a supply; and part 1 gains a line heavy
/// enough that its others enter V17.
#[test]
fn the_joins_emit_the_changes_of_every_view_over_transactions() {
    let by_truck = ("DELIVER IN PERSON", "TRUCK");
    check_circuit(vec![
        worked_old().concat(),
        worked_dlt(),
        vec![part(1, "AA", -1)],
        vec![part(1, "AB", 1), line((1, 10, 106, 2), 1_300, 1)],
        vec![
            part(1, "AB", -1),
            part_in(1, "AB", ("SM BOX", 6), 1),
            line((1, 10, 100, 1), 1_000, -1),
            line_by((1, 10, 100, 1), 1_000, by_truck, 1),
        ],
        vec![
            part_in(1, "AB", ("SM BOX", 6), -1),
            part_in(1, "AB", ("MED BAG", 6), 1),
        ],
        vec![
            part_in(1, "AB", ("MED BAG", 6), -1),
            part_in(1, "AC", ("MED BAG", 6), 1),
            partsupp(1, 10, 5, -1),
            partsupp(1, 10, 4, 1),
            partsupp(1, 20, 6, -1),
            partsupp(1, 30, 1, 1),
            partsupp(7, 10, 1, 1),
        ],
        vec![line_of((1, 30, 108, 1), 50_000, 1)],
    ]);
}
