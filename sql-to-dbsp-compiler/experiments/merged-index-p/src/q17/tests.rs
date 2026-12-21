//! V17's aggregate and predicate at their rounding edges, its readers over a
//! worked transaction, and its circuit over random ones. The delta rules of the
//! shared readers are checked with the other views' (`mip_views::tests`).

use std::{collections::BTreeMap, sync::Arc};

use dbsp::{
    circuit::CircuitConfig,
    trace::merged_index::{Pass, Requests},
    typed_batch::BatchReader,
    utils::Tup1,
    OutputHandle, Runtime,
};
use proptest::{prelude::*, test_runner::TestCaseError};

use super::*;
use crate::{
    mip_views::ViewSet,
    prefix_partkey,
    test_support::{
        consolidated, difference, evaluate_v17, line_of, part, part_in, partsupp, run, small_line,
        source, summed, tuples, SmallLineRow, SourceRow,
    },
};

fn quantity(hundredths: i128) -> Quantity {
    Quantity::new(hundredths, 2).unwrap()
}

/// The total of lines of these quantities, in hundredths.
fn total(quantities: &[i128]) -> QuantityTotal {
    let mut sum = QuantityTotal::zero();
    for hundredths in quantities {
        let (_, weight) = {
            let (key, payload, weight) = line_of((1, 1, 1, 1), *hundredths, 1);
            weighed_line(&key, &payload, &weight).unwrap()
        };
        sum.add_assign_by_ref(&weight);
    }
    sum
}

#[test]
fn the_average_rounds_toward_zero_to_the_quantitys_scale() {
    assert_eq!(average(&total(&[700])), quantity(700));
    assert_eq!(average(&total(&[100, 5_000])), quantity(2_550));
    // 10.00333... and 0.01666...
    assert_eq!(average(&total(&[1_000, 1_000, 1_001])), quantity(1_000));
    assert_eq!(average(&total(&[1, 2, 2])), quantity(1));
}

#[test]
fn a_line_is_small_strictly_below_a_fifth_of_the_average() {
    // A fifth of 10.00 is 2.00, and of 10.01 it is 2.002.
    assert!(is_small(quantity(199), quantity(1_000)));
    assert!(!is_small(quantity(200), quantity(1_000)));
    assert!(is_small(quantity(200), quantity(1_001)));
    assert!(!is_small(quantity(0), quantity(0)));
}

fn prefixes(requests: &Requests) -> Vec<Vec<u8>> {
    requests.iter().map(<[u8]>::to_vec).collect()
}

fn groups(parts: impl IntoIterator<Item = i64>) -> Vec<Vec<u8>> {
    parts.into_iter().map(prefix_partkey).collect()
}

const V17_ONLY: ViewSet = ViewSet::NONE.with(MipView::V17, true);

/// `Old`: part 1 with lines of 1.00 and 50.00; part 2 with a line; part 3 with
/// none; part 4 with a line that stays; and lines of absent part 5.
fn worked_old() -> Vec<SourceRow> {
    vec![
        part(1, "A", 1),
        partsupp(1, 10, 5, 1),
        line_of((1, 10, 100, 1), 100, 1),
        line_of((1, 20, 99, 1), 5_000, 1),
        part(2, "B", 1),
        line_of((2, 10, 101, 1), 700, 1),
        part(3, "C", 1),
        part(4, "D", 1),
        line_of((4, 10, 102, 1), 300, 1),
        line_of((5, 10, 103, 1), 900, 1),
    ]
}

/// Part 1 gains a line of 3.00; part 2 loses its only line; part 3 gets its
/// first; part 4 changes its container alone; part 5 arrives with nothing else;
/// part 6's supply changes alone.
fn worked_dlt() -> Vec<SourceRow> {
    vec![
        line_of((1, 10, 104, 1), 300, 1),
        line_of((2, 10, 101, 1), 700, -1),
        line_of((3, 10, 105, 1), 400, 1),
        part(4, "D", -1),
        part_in(4, "D", ("JUMBO PKG", 1), 1),
        part(5, "E", 1),
        partsupp(6, 10, 1, 1),
    ]
}

#[test]
fn a_worked_transaction_totals_the_parts_whose_lines_or_row_changed() {
    let averages = |rows: &[(i64, i128)]| {
        rows.iter()
            .map(|(part, average)| (Tup1(*part), quantity(*average), 1))
            .collect::<Vec<_>>()
    };
    for pass in [Pass::Seek, Pass::Step] {
        let state = MipViews::new(V17_ONLY);
        state
            .publish(source(vec![worked_old()]), run(worked_dlt()))
            .unwrap();
        state.collect(pass).unwrap();
        let published = state.published().unwrap();
        let readers = published.collected().unwrap().q17();

        // `S⁺`, `A⁻` and `J₁⁻` ask for the parts of `ΔL`, and `A⁺` for those of
        // `ΔP` too.
        for requests in [
            readers.totals_after.requests(),
            readers.averages_before.requests(),
            readers.joined_before.requests(),
        ] {
            assert_eq!(prefixes(requests), groups([1, 2, 3]));
        }
        assert_eq!(readers.averages_after.counts().requests, 5);

        // `A⁻`: the averages before, of the parts of `ΔL` that had a line.
        assert_eq!(
            tuples(&readers.averages_before.partner()),
            averages(&[(1, 2_550), (2, 700)])
        );
        // `A⁺`: the averages after, of every requested part that has a line, part
        // 5 included, whose lines wait for it.
        assert_eq!(
            tuples(&readers.averages_after.partner()),
            averages(&[(1, 1_800), (3, 400), (4, 300), (5, 900)])
        );
        // `J₁⁻`: `Old`'s lines of the parts of `ΔL`, each with `Old`'s part.
        let joined: Vec<_> = tuples(&readers.joined_before.partner())
            .into_iter()
            .map(|(part, Tup3(line, brand, container), weight)| {
                (part.0, line.0, line.1, brand, container, weight)
            })
            .collect();
        let sm_box = |part, supplier, order| {
            let (brand, container) = ("Brand#12".into(), "SM BOX".into());
            (part, supplier, order, brand, container, 1)
        };
        assert_eq!(
            joined,
            [sm_box(1, 10, 100), sm_box(1, 20, 99), sm_box(2, 10, 101)]
        );
        // `S⁺`: the totals of the parts of `ΔL` that have a line after.
        let totals = readers.totals_after.partner();
        assert_eq!(
            total_rows(&totals),
            [
                (Tup1(1), total(&[100, 5_000, 300])),
                (Tup1(3), total(&[400]))
            ]
        );

        let names: Vec<_> = state
            .reader_counts()
            .unwrap()
            .into_iter()
            .map(|reader| reader.reader)
            .collect();
        assert_eq!(names, ["P+", "L-", "S+", "A-", "A+", "V17 J1-"]);
        state.finish().unwrap();
    }
}

/// The rows of `S⁺`.
fn total_rows(totals: &SpineSnapshot<QuantityTotals>) -> Vec<(PartNode, QuantityTotal)> {
    use dbsp::{
        dynamic::DowncastTrait,
        trace::{BatchReader as _, Cursor},
    };
    let mut cursor = totals.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        let key = *cursor.key().downcast_checked::<PartNode>();
        rows.push((key, *cursor.weight().downcast_checked::<QuantityTotal>()));
        cursor.step_key();
    }
    rows
}

/// `J₁⁻` weighs each line by its own weight times its part's, as a join of
/// Z-sets does: `Old` may hold any weight (general deltas, 2026-11-10). Here
/// two runs each insert part 1, and one inserts its line three times.
#[test]
fn a_joined_line_before_carries_the_product_of_the_weights() {
    let state = MipViews::new(V17_ONLY);
    let old = vec![
        vec![part(1, "A", 1), line_of((1, 10, 100, 1), 100, 3)],
        vec![part(1, "A", 1)],
    ];
    state
        .publish(source(old), run(vec![line_of((1, 10, 104, 1), 300, 1)]))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    let published = state.published().unwrap();
    let readers = published.collected().unwrap().q17();
    let weights: Vec<_> = tuples(&readers.joined_before.partner())
        .into_iter()
        .map(|(part, Tup3(line, _, _), weight)| (part.0, line.1, weight))
        .collect();
    assert_eq!(weights, [(1, 100, 6)]);
    state.finish().unwrap();
}

#[test]
fn a_part_outside_the_requests_is_a_broken_contract() {
    let state = MipViews::new(V17_ONLY);
    state.enable_contract_check();
    state
        .publish(source(vec![worked_old()]), run(worked_dlt()))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    let joined = |partkey: i64| -> SpineSnapshot<JoinedLineVector> {
        crate::test_support::delta(vec![(Tup1(partkey), Default::default(), 1)])
    };
    let averages = |partkey: i64| -> SpineSnapshot<AverageByPartkeyVector> {
        crate::test_support::delta(vec![(Tup1(partkey), Default::default(), 1)])
    };
    // `A⁺` is asked for the parts of `ΔP` too, `J₁⁻` only for those of `ΔL`.
    assert!(state.averages_after(&joined(4)).is_ok());
    assert!(state
        .averages_after(&joined(6))
        .unwrap_err()
        .contains("part 6 is outside the requests of A⁺"));
    assert!(state.joined_lines_before(&averages(1)).is_ok());
    assert!(state
        .joined_lines_before(&averages(4))
        .unwrap_err()
        .contains("part 4 is outside the requests of J₁⁻"));
}

// ---- The circuit over transactions ----

/// Runs `transactions` (each the rows of its `Dlt`) through V17's circuit; after
/// each, the output must be the brute-force change of the view.
fn check_circuit(transactions: Vec<Vec<SourceRow>>, pass: Pass) -> Result<(), TestCaseError> {
    let state = MipViews::new(V17_ONLY);
    state.enable_contract_check();
    let build_state = state.clone();
    let (mut circuit, (parts, lines, output)) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (part_stream, parts) = circuit.add_input_stream::<PartByPartkeyVector>();
            let (line_stream, lines) = circuit.add_input_stream::<LineitemByPartkeyVector>();
            let view = view_v17(&line_stream, &part_stream, build_state.clone(), small_line);
            let output: OutputHandle<OrdZSet<SmallLineRow>> = view.output();
            Ok((parts, lines, output))
        })
        .unwrap();

    let mut runs: Vec<Vec<SourceRow>> = Vec::new();
    for (number, rows) in transactions.into_iter().enumerate() {
        let before = evaluate_v17(&consolidated(&runs));
        let dlt: Arc<_> = run(rows.clone());
        state.publish(source(runs.clone()), dlt).unwrap();
        runs.push(rows);
        let after = evaluate_v17(&consolidated(&runs));

        let driving = state.collect(pass).unwrap().driving;
        parts.set_for_worker(0, driving.parts);
        lines.set_for_worker(0, driving.lines);
        circuit.transaction().unwrap();
        state.finish().unwrap();

        let rows = tuples(&output.consolidate()).into_iter();
        let observed: BTreeMap<SmallLineRow, i64> =
            summed(rows.map(|(row, (), weight)| (row, weight)));
        prop_assert_eq!(
            observed,
            difference(&after, &before),
            "transaction {}",
            number
        );
    }
    Ok(())
}

/// Every way a line enters or leaves: the average moves past it, its own
/// quantity changes, its part changes, goes, or returns, and it moves to another
/// part. `Old`'s line (100, 1) of part 1 has quantity 1.00.
#[test]
fn the_view_follows_the_average_and_the_part() {
    let heavy = (1, 20, 99, 1);
    let light = (1, 10, 100, 1);
    let transactions = vec![
        worked_old(),
        worked_dlt(),
        // The heavy line goes, so the average falls and the light line leaves.
        vec![line_of(heavy, 5_000, -1)],
        // It returns, and the light line enters again without a change of its own.
        vec![line_of(heavy, 5_000, 1)],
        // The light line's quantity grows past a fifth of the average.
        vec![line_of(light, 100, -1), line_of(light, 1_000, 1)],
        vec![line_of(light, 1_000, -1), line_of(light, 200, 1)],
        // A change that keeps the average: the sum and the count both double.
        vec![
            line_of((1, 10, 106, 1), 200, 1),
            line_of((1, 10, 106, 2), 5_000, 1),
            line_of((1, 10, 106, 3), 300, 1),
        ],
        // The part changes a column that V17 selects, then goes, then returns.
        vec![part(1, "A", -1), part_in(1, "A", ("LG PKG", 1), 1)],
        vec![part_in(1, "A", ("LG PKG", 1), -1)],
        // Its heavy line moves to part 3 while the part is absent.
        vec![line_of(heavy, 5_000, -1), line_of((3, 20, 99, 1), 5_000, 1)],
        vec![part(1, "AA", 1), line_of((1, 10, 107, 1), 9_000, 1)],
        // A part and every one of its lines go at once.
        vec![
            part(3, "C", -1),
            line_of((3, 10, 105, 1), 400, -1),
            line_of((3, 20, 99, 1), 5_000, -1),
        ],
        vec![],
    ];
    for pass in [Pass::Seek, Pass::Step] {
        check_circuit(transactions.clone(), pass).unwrap();
    }
}

/// A state of small tables: 3 parts, each absent or in one of 2 containers, and
/// up to 8 lines, each on some part with one of 4 quantities far enough apart
/// that a fifth of an average falls between them.
fn small_state() -> impl Strategy<Value = Vec<SourceRow>> {
    let parts = proptest::collection::vec(proptest::option::of(any::<bool>()), 3);
    let line = (
        0..3_i64,
        0..2_i64,
        proptest::sample::select(vec![0, 100, 900, 5_000_i128]),
    );
    let lines = proptest::collection::vec(proptest::option::of(line), 8);
    (parts, lines).prop_map(|(parts, lines)| {
        let mut rows = Vec::new();
        for (partkey, container) in parts.into_iter().enumerate() {
            if let Some(large) = container {
                let container = if large { "LG PKG" } else { "SM BOX" };
                rows.push(part_in(partkey as i64, "T", (container, 1), 1));
            }
        }
        for (slot, line) in lines.into_iter().enumerate() {
            if let Some((partkey, suppkey, quantity)) = line {
                // Orderkeys fall as `slot` rises, so a later supplier's line can
                // carry a smaller orderkey.
                let path = (partkey, suppkey, 10 - slot as i64 / 2, slot as i32 % 2);
                rows.push(line_of(path, quantity, 1));
            }
        }
        rows
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Random sequences of states: every transaction is the general delta
    /// between two of them.
    #[test]
    fn random_transactions_match_a_brute_force(
        states in proptest::collection::vec(small_state(), 1..5),
        step_pass in any::<bool>(),
    ) {
        let mut before = Vec::new();
        let mut transactions = Vec::new();
        for after in states {
            let change = difference(
                &consolidated(std::slice::from_ref(&after)),
                &consolidated(std::slice::from_ref(&before)),
            );
            let rows = change.into_iter().map(|((key, payload), weight)| (key, payload, weight));
            transactions.push(rows.collect());
            before = after;
        }
        check_circuit(transactions, if step_pass { Pass::Step } else { Pass::Seek })?;
    }
}
