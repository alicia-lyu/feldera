//! Tests of [`Stream::dyn_distinct_with_snapshot_reader`], through its typed wrapper
//! `distinct_with_snapshot_reader`. Filter: `supplied_snapshot_distinct`.
//!
//! The operator is DBSP's own `distinct` with the old weights supplied by a reader, so the tests
//! hand it the true integral before each step and compare its output with the native operator's,
//! step for step.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use proptest::{collection, prelude::*};

use crate::{
    Runtime, ZWeight,
    circuit::CircuitConfig,
    storage::attribution::Component,
    trace::{BatchReaderFactories, RunReads, SpineSnapshot},
    typed_batch::{IndexedZSetReader, OrdZSet, SpineSnapshot as TypedSpineSnapshot, TypedBatch},
    utils::{Tup2, test::CIRCUIT_CASES},
};

/// The input's integral: the net weight of each key.
type Integral = BTreeMap<u64, ZWeight>;

type State = TypedSpineSnapshot<OrdZSet<u64>>;

/// The integral as the operator's delayed trace holds it: a record for each key with a weight.
fn state(integral: &Integral) -> State {
    let factories = BatchReaderFactories::new::<u64, (), ZWeight>();
    let batch = OrdZSet::<u64>::from_keys(
        (),
        integral
            .iter()
            .filter(|(_, weight)| **weight != 0)
            .map(|(key, weight)| Tup2(*key, *weight))
            .collect(),
    );
    TypedBatch::new(SpineSnapshot::with_batches(
        &factories,
        vec![Arc::new(batch.into_inner())],
    ))
}

/// The state restricted to the keys of `delta`: all that the contract asks the reader to hold.
fn state_at_keys_of(integral: &Integral, delta: &State) -> State {
    let keys: Vec<u64> = delta.iter().map(|(key, (), _)| key).collect();
    let restricted: Integral = integral
        .iter()
        .filter(|(key, _)| keys.contains(key))
        .map(|(key, weight)| (*key, *weight))
        .collect();
    state(&restricted)
}

fn rows_of(rows: &[(u64, ZWeight)]) -> Vec<Tup2<u64, ZWeight>> {
    rows.iter()
        .map(|(key, weight)| Tup2(*key, *weight))
        .collect()
}

/// Updates, one per step: a weight crossing zero both ways (key 1: 0 to 2 to 0 to -1 to 1), a
/// weight that stays positive while it changes (key 2: 1 to 3 to 2), a key the reader never held
/// (key 3, first seen with a negative weight), a delta that cancels, and an empty step.
const WORKED_TRANSACTIONS: [&[(u64, ZWeight)]; 9] = [
    &[(1, 2), (2, 1)],
    &[(2, 2)],
    &[(1, -2), (2, -1)],
    &[(3, -1)],
    &[(1, 1), (3, 1)],
    &[(4, 1), (4, -1)],
    &[],
    &[(1, 1)],
    &[(1, -1), (2, -2), (3, 1)],
];

/// `restrict` is whether the reader returns only the keys of the delta (all it must hold) or the
/// whole integral.
fn check_against_native(transactions: &[Vec<(u64, ZWeight)>], restrict: bool) {
    let before = Arc::new(Mutex::new(Integral::new()));
    let reader_state = before.clone();

    let (mut circuit, (input, supplied, native)) =
        Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
            let (stream, input) = circuit.add_input_zset::<u64>();
            let supplied = stream
                .distinct_with_snapshot_reader(move |delta| {
                    let integral = reader_state.lock().unwrap();
                    if restrict {
                        state_at_keys_of(&integral, delta)
                    } else {
                        state(&integral)
                    }
                })
                .accumulate_output();
            let native = stream.distinct().accumulate_output();
            Ok((input, supplied, native))
        })
        .unwrap();

    let mut integral = Integral::new();
    for rows in transactions {
        *before.lock().unwrap() = integral.clone();
        for (key, weight) in rows {
            *integral.entry(*key).or_default() += weight;
        }

        input.append(&mut rows_of(rows));
        circuit.transaction().unwrap();
        assert_eq!(
            supplied.concat().consolidate(),
            native.concat().consolidate(),
            "after {rows:?}"
        );
    }
    circuit.kill().unwrap();
}

/// The supplied `distinct` emits what the native one does, update by update, with the reader
/// holding the whole integral and with it holding only the delta's keys.
#[test]
fn supplied_snapshot_distinct_matches_native_on_a_worked_example() {
    let transactions: Vec<_> = WORKED_TRANSACTIONS
        .iter()
        .map(|rows| rows.to_vec())
        .collect();
    check_against_native(&transactions, false);
    check_against_native(&transactions, true);
}

fn transactions() -> impl Strategy<Value = Vec<Vec<(u64, ZWeight)>>> {
    collection::vec(collection::vec((0u64..6, -2..=2 as ZWeight), 0..6), 1..8)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CIRCUIT_CASES))]

    #[test]
    fn supplied_snapshot_distinct_matches_native(
        transactions in transactions(),
        restrict in any::<bool>(),
    ) {
        check_against_native(&transactions, restrict);
    }
}

/// The supplied integral is read by no trace owner: the delayed trace's owner, the partner trace,
/// reads nothing. (The integral is native's key-only batch, an in-memory `OrdZSet`, which counts no
/// run reads under any owner, as with the aggregate's supplied input integral.)
#[test]
fn supplied_snapshot_distinct_reads_no_partner_trace() {
    let held = Arc::new(Mutex::new(Integral::from([(1, 2)])));
    let reader_state = held.clone();
    let (mut circuit, input) = Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
        let (stream, input) = circuit.add_input_zset::<u64>();
        stream
            .distinct_with_snapshot_reader(move |_| state(&reader_state.lock().unwrap()))
            .accumulate_output();
        Ok(input)
    })
    .unwrap();
    let start = circuit.run_reads().unwrap();
    input.append(&mut rows_of(&[(1, -1)]));
    circuit.transaction().unwrap();
    let end = circuit.run_reads().unwrap();
    circuit.kill().unwrap();
    let reads: [RunReads; Component::ALL.len()] =
        std::array::from_fn(|owner| end[owner].since(start[owner]));

    assert_eq!(reads[Component::PartnerTrace.index()], RunReads::default());
}
