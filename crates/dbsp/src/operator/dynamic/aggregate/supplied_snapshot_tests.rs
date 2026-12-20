//! Tests of [`Stream::dyn_aggregate_linear_with_snapshot_readers`], through its typed wrapper
//! `aggregate_linear_postprocess_with_snapshot_readers`. Filter: `supplied_snapshot_aggregate`.
//!
//! The operator is DBSP's own aggregate with the two integrals supplied by readers, so the tests
//! hand it the true integrals and compare it with the native operator. They run it with two
//! accumulators: `ZWeight`, as a count, and a `Tup3` of three sums, which is the shape of a SQL
//! `SUM` with counts (the weight that Q18's aggregate has).

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use proptest::{collection, prelude::*};

use crate::{
    DBWeight, Runtime, ZWeight,
    algebra::MulByRef,
    circuit::CircuitConfig,
    dynamic::DynWeight,
    storage::attribution::Component,
    trace::{BatchReaderFactories, RunReads, SpineSnapshot},
    typed_batch::{OrdIndexedZSet, OrdWSet, SpineSnapshot as TypedSpineSnapshot, TypedBatch},
    utils::{Tup2, Tup3, test::CIRCUIT_CASES},
};

/// The aggregate's input integral: the total weight of each key, in the accumulator `A`.
type Counts<A> = BTreeMap<u64, A>;

/// The accumulator of a count.
fn weigh(value: &u64) -> ZWeight {
    *value as ZWeight - 1
}

/// The output value of a key whose total weight is `total`.
fn scale(total: ZWeight) -> ZWeight {
    total * 10
}

/// A SQL `SUM` with two counts: the accumulator `(sum, rows, squares)`.
type Sums = Tup3<ZWeight, ZWeight, ZWeight>;

fn weigh_sums(value: &u64) -> Sums {
    Tup3(*value as ZWeight, 1, (*value * *value) as ZWeight)
}

fn scale_sums(Tup3(sum, rows, squares): Sums) -> ZWeight {
    sum * 100 + rows * 10 + squares
}

type InputState<A> = TypedSpineSnapshot<OrdWSet<u64, A, DynWeight>>;
type OutputState = TypedSpineSnapshot<OrdIndexedZSet<u64, ZWeight>>;

fn one_snapshot<B: crate::typed_batch::Batch<Time = ()>>(batch: B) -> TypedSpineSnapshot<B> {
    let factories = BatchReaderFactories::new::<B::Key, B::Val, B::R>();
    TypedBatch::new(SpineSnapshot::with_batches(
        &factories,
        vec![Arc::new(batch.into_inner())],
    ))
}

/// The input integral as the aggregate's trace holds it: a key-only record for each key with a
/// total, weighed by the total.
fn input_state<A: DBWeight>(counts: &Counts<A>) -> InputState<A> {
    one_snapshot(OrdWSet::<u64, A, DynWeight>::from_keys(
        (),
        counts
            .iter()
            .filter(|(_, total)| !total.is_zero())
            .map(|(key, total)| Tup2(*key, total.clone()))
            .collect(),
    ))
}

/// The output integral as the upsert's trace holds it: `(key, scale(total))` for each key with a
/// total.
fn output_state<A: DBWeight>(counts: &Counts<A>, scale: fn(A) -> ZWeight) -> OutputState {
    one_snapshot(OrdIndexedZSet::<u64, ZWeight>::from_tuples(
        (),
        counts
            .iter()
            .filter(|(_, total)| !total.is_zero())
            .map(|(key, total)| Tup2(Tup2(*key, scale(total.clone())), 1))
            .collect(),
    ))
}

/// Adds one transaction's rows to the integral.
fn apply<A: DBWeight + MulByRef<ZWeight, Output = A>>(
    counts: &mut Counts<A>,
    rows: &[(u64, u64, ZWeight)],
    weigh: fn(&u64) -> A,
) {
    for (key, value, weight) in rows {
        counts
            .entry(*key)
            .or_insert_with(A::zero)
            .add_assign_by_ref(&weigh(value).mul_by_ref(weight));
    }
}

fn rows_of(rows: &[(u64, u64, ZWeight)]) -> Vec<Tup2<u64, Tup2<u64, ZWeight>>> {
    rows.iter()
        .map(|(key, value, weight)| Tup2(*key, Tup2(*value, *weight)))
        .collect()
}

const WORKED_TRANSACTIONS: [&[(u64, u64, ZWeight)]; 5] = [
    // A new key.
    &[(1, 3, 1)],
    // The same key grows.
    &[(1, 2, 1), (2, 3, 1)],
    // A key's total goes to zero, so its output is taken back.
    &[(1, 3, -1), (1, 2, -1)],
    // A change that weighs nothing.
    &[(2, 1, 1)],
    // An empty update.
    &[],
];

/// The supplied aggregate emits what the native one does, update by update, when its readers
/// hand back the true integrals: the input after the update and the output before it.
#[test]
fn supplied_snapshot_aggregate_matches_the_native_aggregate_on_a_worked_example() {
    let transactions: Vec<_> = WORKED_TRANSACTIONS
        .iter()
        .map(|rows| rows.to_vec())
        .collect();
    check_against_native(&transactions, weigh, scale);
}

/// The same with a `Tup3` accumulator, the weight of a SQL `SUM` with counts. The accumulator is
/// native's own `DynWeight`, so the readers' input batch is native's `OrdWSet`.
#[test]
fn supplied_snapshot_aggregate_matches_the_native_aggregate_with_a_tuple_weight() {
    let transactions: Vec<_> = WORKED_TRANSACTIONS
        .iter()
        .map(|rows| rows.to_vec())
        .collect();
    check_against_native(&transactions, weigh_sums, scale_sums);
}

fn check_against_native<A>(
    transactions: &[Vec<(u64, u64, ZWeight)>],
    weigh: fn(&u64) -> A,
    scale: fn(A) -> ZWeight,
) where
    A: DBWeight + MulByRef<ZWeight, Output = A>,
{
    let input_after = Arc::new(Mutex::new(input_state(&Counts::<A>::new())));
    let output_before = Arc::new(Mutex::new(output_state(&Counts::<A>::new(), scale)));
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

    let mut counts = Counts::<A>::new();
    for rows in transactions {
        // The output before is the state the update starts from; the input after, the state it
        // ends in.
        *output_before.lock().unwrap() = output_state(&counts, scale);
        apply(&mut counts, rows, weigh);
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

fn transactions() -> impl Strategy<Value = Vec<Vec<(u64, u64, ZWeight)>>> {
    collection::vec(
        collection::vec((0u64..6, 0u64..4, -2..=2 as ZWeight), 0..6),
        1..8,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CIRCUIT_CASES))]

    #[test]
    fn supplied_snapshot_aggregate_equals_the_native_aggregate(transactions in transactions()) {
        check_against_native(&transactions, weigh, scale);
    }

    #[test]
    fn supplied_snapshot_aggregate_equals_the_native_aggregate_with_a_tuple_weight(
        transactions in transactions()
    ) {
        check_against_native(&transactions, weigh_sums, scale_sums);
    }
}

/// The reads of the supplied integrals are the requested-slice owner's; the aggregate's own (its
/// delta's) stay with the query, and the native owner reads nothing.
#[test]
fn supplied_snapshot_aggregate_charges_state_reads_to_the_requested_slice() {
    // The reads of one update of key 1, with `counts` as the integral after it, and `before` the
    // output before it.
    fn reads(
        counts: &Counts<ZWeight>,
        before: &Counts<ZWeight>,
    ) -> [RunReads; Component::ALL.len()] {
        let input_after = Arc::new(Mutex::new(input_state(counts)));
        let output_before = Arc::new(Mutex::new(output_state(before, scale)));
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

    let empty = reads(&Counts::<ZWeight>::new(), &Counts::<ZWeight>::new());
    let populated = reads(
        &Counts::<ZWeight>::from([(1, 4)]),
        &Counts::<ZWeight>::from([(1, 2)]),
    );
    let slice = Component::RequestedSlice.index();
    let query = Component::Query.index();

    // The output reader's snapshot (an indexed Z-set) is sought once. With no state at the key
    // nothing else is read; with state there, its row is read, for the requested slice. The input
    // integral is native's key-only batch (`OrdWSet`), whose in-memory cursor counts no run reads,
    // as in native's own trace, so it adds none here.
    assert_eq!(empty[slice].seeks, 1);
    assert_eq!(empty[slice].memory_weight_reads, 0);
    assert_eq!(populated[slice].seeks, 1);
    assert!(populated[slice].memory_weight_reads >= 1);
    // The operator's own reads (its delta's, and its output's, which the state changes) stay
    // with the query.
    assert!(populated[query].memory_key_reads > 0);
    assert_eq!(
        populated[Component::PartnerTrace.index()],
        RunReads::default()
    );
}
