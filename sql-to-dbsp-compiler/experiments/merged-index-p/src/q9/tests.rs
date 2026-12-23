//! V9's three readers over a worked transaction, and its circuit over chosen and
//! random ones. `P⁺`, which other views share, is checked with theirs
//! (`mip_views::tests`).

use std::collections::BTreeMap;

use dbsp::{
    circuit::CircuitConfig,
    trace::merged_index::{Pass, Requests},
    OutputHandle, Runtime,
};
use proptest::{prelude::*, test_runner::TestCaseError};

use super::*;
use crate::{
    mip_deltas::{PartByPartkeyVector, PartsuppByPartkeyVector},
    mip_views::ViewSet,
    prefix_partkey,
    test_support::{
        consolidated, delta, difference, discounted_line_of, evaluate_v9, line, line_of, part,
        part_in, partsupp, partsupp_at, run, sold_row, source, summed, tuples, SoldViewRow,
        SourceRow, SMALL_BOX,
    },
};

const V9_ONLY: ViewSet = ViewSet::NONE.with(MipView::V9, true);

fn prefixes(requests: &Requests) -> Vec<Vec<u8>> {
    requests.iter().map(<[u8]>::to_vec).collect()
}

fn supplies(nodes: &[(i64, i64)]) -> Vec<Vec<u8>> {
    let prefix = |(part, supplier): &(i64, i64)| prefix_partkey_suppkey(*part, *supplier);
    nodes.iter().map(prefix).collect()
}

/// `Old`: part 1 with two supplies and lines of both; part 2 with a supply and its
/// line, and a line whose supply is absent; part 3 with two supplies and a line of
/// each; a supply and a line of absent part 4; and part 5 with a supply and a line.
fn worked_old() -> Vec<SourceRow> {
    vec![
        part(1, "A", 1),
        partsupp_at(1, 10, 100, 1),
        line((1, 10, 100, 1), 1_000, 1),
        line((1, 10, 101, 1), 1_100, 1),
        partsupp_at(1, 20, 200, 1),
        line((1, 20, 99, 1), 990, 1),
        part(2, "B", 1),
        partsupp_at(2, 10, 300, 1),
        line((2, 10, 102, 1), 2_000, 1),
        line((2, 20, 103, 1), 2_100, 1),
        part(3, "C", 1),
        partsupp_at(3, 10, 400, 1),
        line((3, 10, 104, 1), 3_000, 1),
        partsupp_at(3, 20, 500, 1),
        line((3, 20, 105, 1), 3_100, 1),
        partsupp_at(4, 10, 600, 1),
        line((4, 10, 106, 1), 4_000, 1),
        part(5, "E", 1),
        partsupp_at(5, 10, 700, 1),
        line((5, 10, 107, 1), 5_000, 1),
    ]
}

/// Part 1 is renamed, and gains a line of its second supply; part 2 gets the supply
/// that its line waits for, and another line of the first; one supply of part 3
/// changes its cost, and the other a column that V9 does not read; part 4 arrives;
/// part 5 changes a column that V9 does not read, and gains a line of an absent
/// supply.
fn worked_dlt() -> Vec<SourceRow> {
    vec![
        part(1, "A", -1),
        part(1, "AA", 1),
        line((1, 20, 108, 1), 1_200, 1),
        partsupp_at(2, 20, 350, 1),
        line((2, 10, 109, 1), 2_200, 1),
        partsupp_at(3, 10, 400, -1),
        partsupp_at(3, 10, 450, 1),
        partsupp_at(3, 20, 500, -1),
        partsupp(3, 20, 500, 1),
        part(4, "D", 1),
        part(5, "E", -1),
        part_in(5, "E", ("LG PKG", 1), 1),
        line((5, 20, 110, 1), 5_100, 1),
    ]
}

#[test]
fn a_worked_transaction_reads_each_join_at_its_own_node() {
    let cost = |cents: i128| Cost::new(cents, 2).unwrap();
    for pass in [Pass::Seek, Pass::Step] {
        let state = MipViews::new(V9_ONLY);
        state
            .publish(source(vec![worked_old()]), run(worked_dlt()))
            .unwrap();
        state.collect(pass).unwrap();
        let published = state.published().unwrap();
        let readers = published.collected().unwrap().q9();

        // `PS⁺` is asked for the supplies of `ΔL`, and has the cost of those that
        // exist.
        assert_eq!(
            prefixes(readers.supplies_after.requests()),
            supplies(&[(1, 20), (2, 10), (5, 20)])
        );
        assert_eq!(
            tuples(&readers.supplies_after.partner()),
            [(Tup2(1, 20), cost(200), 1), (Tup2(2, 10), cost(300), 1)]
        );

        // `L⁻` at a supply is asked for the supplies whose cost changes: not (3, 20),
        // whose change keeps its cost.
        assert_eq!(
            prefixes(readers.lines_before.requests()),
            supplies(&[(2, 20), (3, 10)])
        );
        let lines: Vec<_> = tuples(&readers.lines_before.partner())
            .into_iter()
            .map(|(supply, line, weight)| ((supply.0, supply.1, line.0), weight))
            .collect();
        assert_eq!(lines, [((2, 20, 103), 1), ((3, 10, 104), 1)]);

        // `J₁⁻` is asked for the parts of `ΔP`, and has each of their lines that
        // `Old` holds with its supply's cost there: not part 2's line of an absent
        // supply, nor any line of part 3, which `ΔP` does not change.
        assert_eq!(
            prefixes(readers.costed_before.requests()),
            [1, 4, 5].map(prefix_partkey).to_vec()
        );
        let costed: Vec<_> = tuples(&readers.costed_before.partner())
            .into_iter()
            .map(|(part, line, weight)| ((part.0, line.0, line.1, line.6), weight))
            .collect();
        assert_eq!(
            costed,
            [
                ((1, 10, 100, cost(100)), 1),
                ((1, 10, 101, cost(100)), 1),
                ((1, 20, 99, cost(200)), 1),
                ((4, 10, 106, cost(600)), 1),
                ((5, 10, 107, cost(700)), 1),
            ]
        );

        let names: Vec<_> = state
            .reader_counts()
            .unwrap()
            .into_iter()
            .map(|reader| reader.reader)
            .collect();
        assert_eq!(names, ["P+", "V9 PS+", "V9 L-", "V9 J1-"]);
        state.finish().unwrap();
    }
}

/// `J₁⁻` weighs each line by its own weight times its supply's, as a join of
/// Z-sets does: `Old` may hold any weight (general deltas, 2026-11-10). Here
/// two runs each insert part 1's supply, and one inserts its line three times;
/// `ΔP` renames the part, so `J₁⁻` reads it.
#[test]
fn a_costed_line_before_carries_the_product_of_the_weights() {
    let state = MipViews::new(V9_ONLY);
    let old = vec![
        vec![
            part(1, "A", 1),
            partsupp_at(1, 10, 100, 1),
            line((1, 10, 100, 1), 1_000, 3),
        ],
        vec![partsupp_at(1, 10, 100, 1)],
    ];
    let dlt = vec![part(1, "A", -1), part(1, "AA", 1)];
    state.publish(source(old), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    let published = state.published().unwrap();
    let readers = published.collected().unwrap().q9();
    let costed: Vec<_> = tuples(&readers.costed_before.partner())
        .into_iter()
        .map(|(part, line, weight)| ((part.0, line.0, line.1, line.6), weight))
        .collect();
    assert_eq!(costed, [((1, 10, 100, Cost::new(100, 2).unwrap()), 6)]);
    state.finish().unwrap();
}

#[test]
fn a_key_outside_the_requests_is_a_broken_contract() {
    let state = MipViews::new(V9_ONLY);
    state.enable_contract_check();
    state
        .publish(source(vec![worked_old()]), run(worked_dlt()))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    let lines = |supplier| delta(vec![(Tup2(1, supplier), SoldLine::default(), 1)]);
    assert!(state.supplies_after(&lines(20)).is_ok());
    assert!(state
        .supplies_after(&lines(10))
        .unwrap_err()
        .contains("supply (1, 10) is outside the requests of PS⁺"));
    let costs = |supplier| delta(vec![(Tup2(3, supplier), Cost::default(), 1)]);
    assert!(state.sold_lines_before(&costs(10)).is_ok());
    assert!(state
        .sold_lines_before(&costs(20))
        .unwrap_err()
        .contains("supply (3, 20) is outside the requests of L⁻ at a supply"));
    let parts = |part| delta(vec![(Tup1(part), PartColumns::default(), 1)]);
    assert!(state.costed_lines_before(&parts(1)).is_ok());
    assert!(state
        .costed_lines_before(&parts(2))
        .unwrap_err()
        .contains("part 2 is outside the requests of J₁⁻"));
}

// ---- The circuit over transactions ----

/// Runs `transactions` (each the rows of its `Dlt`) through V9's two joins; after
/// each, the output must be the brute-force change of `W`.
fn check_circuit(transactions: Vec<Vec<SourceRow>>, pass: Pass) -> Result<(), TestCaseError> {
    let state = MipViews::new(V9_ONLY);
    state.enable_contract_check();
    let build_state = state.clone();
    let (mut circuit, (parts, supplies, lines, output)) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (part_stream, parts) = circuit.add_input_stream::<PartByPartkeyVector>();
            let (supply_stream, supplies) = circuit.add_input_stream::<PartsuppByPartkeyVector>();
            let (line_stream, lines) = circuit.add_input_stream::<LineitemByPartkeyVector>();
            let sold = join_lines_supplies_parts(
                &line_stream,
                &supply_stream,
                &part_stream,
                build_state.clone(),
                sold_row,
            );
            let output: OutputHandle<OrdZSet<SoldViewRow>> = sold.output();
            Ok((parts, supplies, lines, output))
        })
        .unwrap();

    let mut runs: Vec<Vec<SourceRow>> = Vec::new();
    for (number, rows) in transactions.into_iter().enumerate() {
        let before = evaluate_v9(&consolidated(&runs));
        state
            .publish(source(runs.clone()), run(rows.clone()))
            .unwrap();
        runs.push(rows);
        let after = evaluate_v9(&consolidated(&runs));

        let driving = state.collect(pass).unwrap().driving;
        parts.set_for_worker(0, driving.parts);
        supplies.set_for_worker(0, driving.supplies);
        lines.set_for_worker(0, driving.lines);
        circuit.transaction().unwrap();
        state.finish().unwrap();

        let rows = tuples(&output.consolidate()).into_iter();
        let observed: BTreeMap<SoldViewRow, i64> =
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

/// Every way a row enters or leaves: each of the three tables changes alone, any two
/// at once, and all three; a part, a supply and a line each wait for the others.
#[test]
fn the_view_follows_the_line_the_supply_and_the_part() {
    let sold = (1, 10, 100, 1);
    let transactions = vec![
        worked_old(),
        worked_dlt(),
        // A supply changes its cost with its part's name and a line of it.
        vec![
            part(1, "AA", -1),
            part(1, "AB", 1),
            partsupp_at(1, 10, 100, -1),
            partsupp_at(1, 10, 150, 1),
            line(sold, 1_000, -1),
            line_of(sold, 900, 1),
        ],
        // The supply goes while its lines stay, then returns at another cost.
        vec![partsupp_at(1, 10, 150, -1)],
        vec![partsupp_at(1, 10, 175, 1)],
        // The part goes while a line moves to another of its supplies, then returns.
        vec![
            part(1, "AB", -1),
            line((1, 10, 101, 1), 1_100, -1),
            line((1, 20, 101, 1), 1_100, 1),
        ],
        vec![part(1, "AC", 1), partsupp_at(1, 30, 50, 1)],
        // A line moves to a supply that arrives with it, of another part.
        vec![
            line((1, 20, 101, 1), 1_100, -1),
            line((3, 30, 101, 1), 1_100, 1),
            partsupp_at(3, 30, 75, 1),
        ],
        // A part goes with its supplies and their lines.
        vec![
            part(2, "B", -1),
            partsupp_at(2, 10, 300, -1),
            partsupp_at(2, 20, 350, -1),
            line((2, 10, 102, 1), 2_000, -1),
            line((2, 10, 109, 1), 2_200, -1),
            line((2, 20, 103, 1), 2_100, -1),
        ],
        vec![],
    ];
    for pass in [Pass::Seek, Pass::Step] {
        check_circuit(transactions.clone(), pass).unwrap();
    }
}

/// A state of small tables: 3 parts, each absent or with one of 2 names and one of 2
/// packages; 3 suppliers of each, absent or at one of 2 costs with one of 2
/// quantities; and up to 8 lines, each of some supply.
fn small_state() -> impl Strategy<Value = Vec<SourceRow>> {
    let choice = || proptest::option::of((any::<bool>(), any::<bool>()));
    let parts = proptest::collection::vec(choice(), 3);
    let supplies = proptest::collection::vec(choice(), 9);
    let line = (0..3_i64, 0..3_i64, 1..3_i128, 4..6_i128);
    let lines = proptest::collection::vec(proptest::option::of(line), 8);
    (parts, supplies, lines).prop_map(|(parts, supplies, lines)| {
        let mut rows = Vec::new();
        for (partkey, columns) in (0..).zip(parts) {
            if let Some((name, package)) = columns {
                let name = if name { "AAA" } else { "B" };
                let package = if package { ("LG PKG", 1) } else { SMALL_BOX };
                rows.push(part_in(partkey, name, package, 1));
            }
        }
        for (slot, columns) in (0..).zip(supplies) {
            let (partkey, suppkey) = (slot / 3, slot % 3);
            match columns {
                // Both have the same cost, and other quantities.
                Some((true, true)) => rows.push(partsupp(partkey, suppkey, 300, 1)),
                Some((true, false)) => rows.push(partsupp_at(partkey, suppkey, 300, 1)),
                Some((false, _)) => rows.push(partsupp_at(partkey, suppkey, 400, 1)),
                None => {}
            }
        }
        for (slot, line) in (0_i64..).zip(lines) {
            if let Some((partkey, suppkey, quantity, discount)) = line {
                // Orderkeys fall as `slot` rises, so a later supplier's line can
                // carry a smaller orderkey.
                let path = (partkey, suppkey, 10 - slot / 2, (slot % 2) as i32);
                rows.push(discounted_line_of(path, quantity * 100, discount, 1));
            }
        }
        rows
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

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
