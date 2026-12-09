//! Tests of [`Stream::dyn_aggregate_linear_with_snapshot_readers`], through its typed wrapper
//! `aggregate_linear_postprocess_with_snapshot_readers`. Filter: `supplied_snapshot_aggregate`.
//!
//! The operator is DBSP's own aggregate with the two integrals supplied by readers, so the tests
//! hand it the true integrals and compare it with the native operator.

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
    typed_batch::{OrdIndexedZSet, SpineSnapshot as TypedSpineSnapshot, TypedBatch},
    utils::{Tup2, test::CIRCUIT_CASES},
};

/// The aggregate's input integral: the total weight of each key.
type Counts = BTreeMap<u64, ZWeight>;

/// The weight of one input row: the value minus one, so some rows weigh nothing and some negative.
fn weigh(value: &u64) -> ZWeight {
    *value as ZWeight - 1
}

/// The output value of a key whose total weight is `total`.
fn scale(total: ZWeight) -> ZWeight {
    total * 10
}

type InputState = TypedSpineSnapshot<OrdIndexedZSet<u64, ()>>;
type OutputState = TypedSpineSnapshot<OrdIndexedZSet<u64, ZWeight>>;

fn one_batch<V: crate::DBData>(
    rows: Vec<Tup2<Tup2<u64, V>, ZWeight>>,
) -> TypedSpineSnapshot<OrdIndexedZSet<u64, V>> {
    let factories = BatchReaderFactories::new::<u64, V, ZWeight>();
    let batch = OrdIndexedZSet::<u64, V>::from_tuples((), rows);
    TypedBatch::new(SpineSnapshot::with_batches(
        &factories,
        vec![Arc::new(batch.into_inner())],
    ))
}

/// The input integral as the aggregate's trace holds it: `(key, ())` weighed by the total.
fn input_state(counts: &Counts) -> InputState {
    one_batch(
        counts
            .iter()
            .filter(|(_, total)| **total != 0)
            .map(|(key, total)| Tup2(Tup2(*key, ()), *total))
            .collect(),
    )
}

/// The output integral as the upsert's trace holds it: `(key, scale(total))` for each key with a
/// total.
fn output_state(counts: &Counts) -> OutputState {
    one_batch(
        counts
            .iter()
            .filter(|(_, total)| **total != 0)
            .map(|(key, total)| Tup2(Tup2(*key, scale(*total)), 1))
            .collect(),
    )
}

/// Adds one transaction's rows to the integral.
fn apply(counts: &mut Counts, rows: &[(u64, u64, ZWeight)]) {
    for (key, value, weight) in rows {
        *counts.entry(*key).or_default() += weigh(value) * weight;
    }
}

fn rows_of(rows: &[(u64, u64, ZWeight)]) -> Vec<Tup2<u64, Tup2<u64, ZWeight>>> {
    rows.iter()
        .map(|(key, value, weight)| Tup2(*key, Tup2(*value, *weight)))
        .collect()
}

/// The supplied aggregate emits what the native one does, update by update, when its readers
/// hand back the true integrals: the input after the update and the output before it.
#[test]
fn supplied_snapshot_aggregate_matches_the_native_aggregate_on_a_worked_example() {
    check_against_native(&[
        // A new key.
        vec![(1, 3, 1)],
        // The same key grows.
        vec![(1, 2, 1), (2, 3, 1)],
        // A key's total goes to zero, so its output is taken back.
        vec![(1, 3, -1), (1, 2, -1)],
        // A change that weighs nothing.
        vec![(2, 1, 1)],
        // An empty update.
        vec![],
    ]);
}

fn check_against_native(transactions: &[Vec<(u64, u64, ZWeight)>]) {
    let input_after = Arc::new(Mutex::new(input_state(&Counts::new())));
    let output_before = Arc::new(Mutex::new(output_state(&Counts::new())));
    let (input_reader, output_reader) = (input_after.clone(), output_before.clone());

    let (mut circuit, (input, supplied, native)) =
        Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
            let (stream, input) = circuit.add_input_indexed_zset::<u64, u64>();
            let supplied = stream
                .aggregate_linear_postprocess_with_snapshot_readers(
                    weigh,
                    scale,
                    move |_| input_reader.lock().unwrap().clone(),
                    move |_| output_reader.lock().unwrap().clone(),
                )
                .accumulate_output();
            let native = stream
                .aggregate_linear_postprocess(weigh, scale)
                .accumulate_output();
            Ok((input, supplied, native))
        })
        .unwrap();

    let mut counts = Counts::new();
    for rows in transactions {
        // The output before is the state the update starts from; the input after, the state it
        // ends in.
        *output_before.lock().unwrap() = output_state(&counts);
        apply(&mut counts, rows);
        *input_after.lock().unwrap() = input_state(&counts);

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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CIRCUIT_CASES))]

    #[test]
    fn supplied_snapshot_aggregate_equals_the_native_aggregate(
        transactions in collection::vec(
            collection::vec((0u64..6, 0u64..4, -2..=2 as ZWeight), 0..6),
            1..8,
        )
    ) {
        check_against_native(&transactions);
    }
}

/// The reads of the supplied integrals are the requested-slice owner's; the aggregate's own (its
/// delta's) stay with the query, and the native owner reads nothing.
#[test]
fn supplied_snapshot_aggregate_charges_state_reads_to_the_requested_slice() {
    // The reads of one update of key 1, with `counts` as the integral after it, and `before` the
    // output before it.
    fn reads(counts: &Counts, before: &Counts) -> [RunReads; Component::ALL.len()] {
        let input_after = Arc::new(Mutex::new(input_state(counts)));
        let output_before = Arc::new(Mutex::new(output_state(before)));
        let (mut circuit, input) = Runtime::init_circuit(CircuitConfig::from(1), move |circuit| {
            let (stream, input) = circuit.add_input_indexed_zset::<u64, u64>();
            stream
                .aggregate_linear_postprocess_with_snapshot_readers(
                    weigh,
                    scale,
                    move |_| input_after.lock().unwrap().clone(),
                    move |_| output_before.lock().unwrap().clone(),
                )
                .accumulate_output();
            Ok(input)
        })
        .unwrap();
        let start = circuit.run_reads().unwrap();
        input.append(&mut rows_of(&[(1, 3, 1)]));
        circuit.transaction().unwrap();
        let end = circuit.run_reads().unwrap();
        circuit.kill().unwrap();
        std::array::from_fn(|owner| end[owner].since(start[owner]))
    }

    let empty = reads(&Counts::new(), &Counts::new());
    let populated = reads(&Counts::from([(1, 4)]), &Counts::from([(1, 2)]));
    let slice = Component::RequestedSlice.index();
    let query = Component::Query.index();

    // Each reader's snapshot is sought once. With no state at the key nothing else is read; with
    // state there, both snapshots' rows are read, for the requested slice.
    assert_eq!(empty[slice].seeks, 2);
    assert_eq!(empty[slice].memory_weight_reads, 0);
    assert_eq!(populated[slice].seeks, 2);
    assert!(populated[slice].memory_weight_reads >= 2);
    // The operator's own reads (its delta's, and its output's, which the state changes) stay
    // with the query.
    assert!(populated[query].memory_key_reads > 0);
    assert_eq!(
        populated[Component::PartnerTrace.index()],
        RunReads::default()
    );
}
