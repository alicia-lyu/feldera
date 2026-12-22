//! Tests of [`Stream::dyn_left_join_with_snapshot_readers`], through its typed wrapper
//! `left_join_flatmap_with_snapshot_readers`. Filter: `supplied_snapshot_left_join`.
//!
//! The operator is DBSP's left join with its three state reads supplied: the right side before
//! the transaction (for the saturating term and for the saturation of the right delta), and the
//! left side after it. The tests hand it the true states, cut down to the keys each delta
//! requests, and compare it with native's `left_join_flatmap`.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use proptest::{collection, prelude::*};

use crate::{
    Runtime, ZWeight,
    circuit::CircuitConfig,
    storage::attribution::Component,
    trace::{BatchReaderFactories, RunReads, SpineSnapshot},
    typed_batch::{
        IndexedZSetReader as _, OrdIndexedZSet, SpineSnapshot as TypedSpineSnapshot, TypedBatch,
    },
    utils::{Tup2, test::CIRCUIT_CASES},
};

/// A side's integral: the total weight of each `(key, value)` row.
type State<V> = BTreeMap<(u64, V), ZWeight>;

/// One step's rows: `(key, value, weight)` for the left side and for the right side.
type Step = (Vec<(u64, u64, ZWeight)>, Vec<(u64, u64, ZWeight)>);

type Left = OrdIndexedZSet<u64, u64>;
type Right = OrdIndexedZSet<u64, Option<u64>>;

fn snapshot_of<V: crate::DBData>(
    state: &State<V>,
    keys: &BTreeSet<u64>,
) -> TypedSpineSnapshot<OrdIndexedZSet<u64, V>> {
    let batch = OrdIndexedZSet::<u64, V>::from_tuples(
        (),
        state
            .iter()
            .filter(|((key, _), weight)| **weight != 0 && keys.contains(key))
            .map(|((key, value), weight)| Tup2(Tup2(*key, value.clone()), *weight))
            .collect(),
    );
    let factories = BatchReaderFactories::new::<u64, V, ZWeight>();
    TypedBatch::new(SpineSnapshot::with_batches(
        &factories,
        vec![Arc::new(batch.into_inner())],
    ))
}

/// The keys a delta requests.
fn keys_of<V: crate::DBData>(delta: &TypedSpineSnapshot<OrdIndexedZSet<u64, V>>) -> BTreeSet<u64> {
    delta.iter().map(|(key, _, _)| key).collect()
}

fn apply<V: Ord + Clone>(state: &mut State<V>, rows: impl Iterator<Item = (u64, V, ZWeight)>) {
    for (key, value, weight) in rows {
        *state.entry((key, value)).or_insert(0) += weight;
    }
}

fn right_value(value: u64) -> Option<u64> {
    Some(value)
}

/// The output row of the join: the left row, and the right value or `None` when the left key
/// has no right rows.
fn output(key: &u64, left: &u64, right: &Option<u64>) -> Option<Tup2<u64, Tup2<u64, Option<u64>>>> {
    Some(Tup2(*key, Tup2(*left, *right)))
}

fn check_against_native(transactions: &[Vec<Step>]) {
    let right_before = Arc::new(Mutex::new(State::<Option<u64>>::new()));
    let left_after = Arc::new(Mutex::new(State::<u64>::new()));
    let (right_at_left, right_at_right, left_reader) = (
        right_before.clone(),
        right_before.clone(),
        left_after.clone(),
    );

    let (mut circuit, (left_input, right_input, supplied, native)) =
        Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
            let (left, left_input) = circuit.add_input_indexed_zset::<u64, u64>();
            let (right, right_input) = circuit.add_input_indexed_zset::<u64, Option<u64>>();
            let supplied = left
                .left_join_flatmap_with_snapshot_readers(
                    &right,
                    move |delta: &TypedSpineSnapshot<Left>| {
                        snapshot_of(&right_at_left.lock().unwrap(), &keys_of(delta))
                    },
                    move |delta: &TypedSpineSnapshot<Right>| {
                        snapshot_of(&right_at_right.lock().unwrap(), &keys_of(delta))
                    },
                    move |delta: &TypedSpineSnapshot<Right>| {
                        snapshot_of(&left_reader.lock().unwrap(), &keys_of(delta))
                    },
                    output,
                )
                .accumulate_output();
            let native = left.left_join_flatmap(&right, output).accumulate_output();
            Ok((left_input, right_input, supplied, native))
        })
        .unwrap();

    let (mut left_state, mut right_state) = (State::<u64>::new(), State::<Option<u64>>::new());
    for steps in transactions {
        // The right side before is the state the transaction starts from; the left side after,
        // the state it ends in.
        *right_before.lock().unwrap() = right_state.clone();
        for (left_rows, right_rows) in steps {
            apply(&mut left_state, left_rows.iter().cloned());
            apply(
                &mut right_state,
                right_rows.iter().map(|(k, v, w)| (*k, right_value(*v), *w)),
            );
        }
        *left_after.lock().unwrap() = left_state.clone();

        circuit.start_transaction().unwrap();
        for (left_rows, right_rows) in steps {
            left_input.append(
                &mut left_rows
                    .iter()
                    .map(|(k, v, w)| Tup2(*k, Tup2(*v, *w)))
                    .collect(),
            );
            right_input.append(
                &mut right_rows
                    .iter()
                    .map(|(k, v, w)| Tup2(*k, Tup2(right_value(*v), *w)))
                    .collect(),
            );
            circuit.step().unwrap();
        }
        circuit.commit_transaction().unwrap();
        assert_eq!(
            supplied.concat().consolidate(),
            native.concat().consolidate(),
            "after {steps:?}"
        );
    }
    circuit.kill().unwrap();
}

/// A worked sequence: a left row with no partner, its first partner, a second one, both
/// removed, a partner that arrives with its left row, and a left row that leaves.
#[test]
fn supplied_snapshot_left_join_matches_the_native_left_join_on_a_worked_example() {
    let transactions = vec![
        vec![(vec![(1, 10, 1)], vec![])],
        vec![(vec![], vec![(1, 5, 1)])],
        vec![(vec![], vec![(1, 6, 1)])],
        vec![(vec![], vec![(1, 5, -1)]), (vec![], vec![(1, 6, -1)])],
        vec![(vec![(2, 20, 1)], vec![(2, 7, 1)])],
        vec![(vec![(2, 20, -1), (1, 11, 1)], vec![(2, 7, -1)])],
        vec![(vec![], vec![])],
    ];
    check_against_native(&transactions);
}

fn rows() -> impl Strategy<Value = Vec<(u64, u64, ZWeight)>> {
    collection::vec((0u64..6, 0u64..3, -2..=2 as ZWeight), 0..5)
}

fn transactions() -> impl Strategy<Value = Vec<Vec<Step>>> {
    collection::vec(collection::vec((rows(), rows()), 1..4), 1..8)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CIRCUIT_CASES))]

    /// Random deltas to both sides, each transaction cut into several steps.
    #[test]
    fn supplied_snapshot_left_join_equals_the_native_left_join(transactions in transactions()) {
        check_against_native(&transactions);
    }
}

/// The reads of the supplied states are the requested-slice owner's; the operator's own (its
/// deltas') stay with the query, and the native partner owner reads nothing.
#[test]
fn supplied_snapshot_left_join_charges_state_reads_to_the_requested_slice() {
    // The reads of one transaction that adds a right row at key 1, with `left` as the left side
    // after it and `right` as the right side before it.
    fn reads(left: State<u64>, right: State<Option<u64>>) -> [RunReads; Component::ALL.len()] {
        let all = BTreeSet::from([1]);
        let (all_left, all_right) = (all.clone(), all.clone());
        let right = Arc::new(right);
        let right2 = right.clone();
        let (mut circuit, right_input) =
            Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
                let (left_stream, _left_input) = circuit.add_input_indexed_zset::<u64, u64>();
                let (right_stream, right_input) =
                    circuit.add_input_indexed_zset::<u64, Option<u64>>();
                left_stream
                    .left_join_flatmap_with_snapshot_readers(
                        &right_stream,
                        move |_: &TypedSpineSnapshot<Left>| snapshot_of(&right, &all_right),
                        move |_: &TypedSpineSnapshot<Right>| snapshot_of(&right2, &all),
                        move |_: &TypedSpineSnapshot<Right>| snapshot_of(&left, &all_left),
                        output,
                    )
                    .accumulate_output();
                Ok(right_input)
            })
            .unwrap();
        let start = circuit.run_reads().unwrap();
        right_input.append(&mut vec![Tup2(1, Tup2(Some(3), 1))]);
        circuit.transaction().unwrap();
        let end = circuit.run_reads().unwrap();
        circuit.kill().unwrap();
        std::array::from_fn(|owner| end[owner].since(start[owner]))
    }

    // Both right states hold key 1, so the saturation of the right delta, and with it the
    // query's own reads, is the same in both.
    let small = reads(
        State::from([((1, 10), 1)]),
        State::from([((1, Some(4)), 1)]),
    );
    let large = reads(
        State::from([((1, 10), 1), ((1, 11), 1), ((1, 12), 1)]),
        State::from([((1, Some(4)), 1), ((1, Some(5)), 1)]),
    );
    let slice = Component::RequestedSlice.index();
    let query = Component::Query.index();

    // More state rows cost more requested-slice reads.
    assert!(small[slice].memory_weight_reads > 0);
    assert!(large[slice].memory_weight_reads > small[slice].memory_weight_reads);
    // Native's owner of partner reads reads nothing.
    assert_eq!(small[Component::PartnerTrace.index()], RunReads::default());
    assert_eq!(large[Component::PartnerTrace.index()], RunReads::default());
    // The query's reads do not depend on the supplied state.
    assert_eq!(small[query], large[query]);
}
