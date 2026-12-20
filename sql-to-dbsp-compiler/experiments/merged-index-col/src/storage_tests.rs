use std::{
    collections::BTreeMap,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use feldera_storage::tokio::TOKIO;
use feldera_types::{
    config::{StorageConfig, StorageOptions},
    memory_pressure::MemoryPressure,
};

use super::{
    build_batch, decode_payload, encode_payload, prefix_custkey, prefix_custkey_orderkey,
    prefix_custkey_orderkey_then_linenumber, CustomerByCustkeyKey, CustomerByCustkeyPayload,
    CustomerOrdersLineitemDefinition, Key, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};
use dbsp::{
    circuit::{CircuitConfig, CircuitStorageConfig},
    dynamic::{DowncastTrait, DynData, Erase},
    trace::merged_index::MergedIndexDefinition,
    trace::{
        Batch, BatchLocation, BatchReader, BatchReaderFactories, Cursor, OrdIndexedWSet,
        OrdIndexedWSetFactories, Spine, Trace, TraceRole, WithSnapshot,
    },
    DynZWeight, Runtime, ZWeight,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

type IndexBatch = OrdIndexedWSet<DynData, DynData, DynZWeight>;
/// A folded key, its stored payload bytes, and a weight.
type Row = (Vec<u8>, StoredPayload, ZWeight);

const BATCHES: usize = 16;
const CUSTOMERS_PER_BATCH: usize = 10_000;
/// How long the compaction test waits for the background merge to write a file batch.
const MERGE_DEADLINE: Duration = Duration::from_secs(300);
type SourceRow = (Key, Payload, ZWeight);

fn run_in_circuit_with_storage_config<F>(config: CircuitConfig, f: F)
where
    F: FnOnce() + Clone + Send + 'static,
{
    let _handle = Runtime::init_circuit(config, move |_| {
        f();
        Ok(())
    })
    .unwrap();
}

fn customer_segment(id: i64) -> SqlString {
    let segment = format!("{id:08}-{:0<247}", "segment");
    assert_eq!(segment.len(), 256);
    segment.into()
}

fn customer_group(c: i64) -> Vec<SourceRow> {
    let mut rows = vec![(
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey: c }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_mktsegment: customer_segment(c),
            ..crate::placeholder::customer()
        }),
        1,
    )];
    let order_date = c % 365 - 180;
    for j in 0..2 {
        let order_id = 1_000_000 + 2 * c + j;
        rows.push((
            Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey {
                custkey: c,
                orderkey: order_id,
            }),
            Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
                o_orderdate: Date::from_days(order_date as i32),
                o_shippriority: j as i32,
                ..crate::placeholder::orders()
            }),
            1,
        ));
        for line_id in 1..=2 {
            rows.push((
                Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
                    custkey: c,
                    orderkey: order_id,
                    linenumber: line_id,
                }),
                Payload::LineitemByCustkeyOrderkeyLinenumber(
                    LineitemByCustkeyOrderkeyLinenumberPayload {
                        l_shipdate: Date::from_days(order_date as i32 + line_id),
                        l_extendedprice: SqlDecimal::<15, 2>::new(
                            i128::from(10_000 + order_id + i64::from(line_id)),
                            2,
                        )
                        .unwrap(),
                        l_discount: SqlDecimal::<4, 2>::new(i128::from(c % 101), 2).unwrap(),
                        ..crate::placeholder::lineitem()
                    },
                ),
                1,
            ));
        }
    }
    rows
}

// The signed oracle folds source rows independently of batch construction.
fn encoded_row(row: &SourceRow) -> Row {
    (
        CustomerOrdersLineitemDefinition::fold(&row.0)
            .as_bytes()
            .to_vec(),
        encode_payload(&row.1),
        row.2,
    )
}

fn typed_row(row: &Row) -> SourceRow {
    let key = CustomerOrdersLineitemDefinition::unfold(&row.0).unwrap();
    let payload = decode_payload(&key, &row.1).unwrap();
    (key, payload, row.2)
}

fn read_rows(
    batch: &impl BatchReader<Key = DynData, Val = DynData, Time = (), R = DynZWeight>,
) -> Vec<Row> {
    let mut cursor = batch.cursor();
    read_cursor(&mut cursor)
}

fn read_cursor(cursor: &mut impl Cursor<DynData, DynData, (), DynZWeight>) -> Vec<Row> {
    let mut rows = Vec::new();
    while cursor.key_valid() {
        let key = cursor.key().downcast_checked::<Vec<u8>>().clone();
        while cursor.val_valid() {
            rows.push((
                key.clone(),
                cursor.val().downcast_checked::<StoredPayload>().clone(),
                *cursor.weight().downcast_checked::<ZWeight>(),
            ));
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

fn apply(oracle: &mut BTreeMap<(Vec<u8>, StoredPayload), ZWeight>, row: &Row) {
    let entry = oracle.entry((row.0.clone(), row.1.clone())).or_default();
    *entry += row.2;
    if *entry == 0 {
        oracle.remove(&(row.0.clone(), row.1.clone()));
    }
}

#[test]
fn native_spine_compacts_full_col_runs_to_file_and_preserves_snapshots() {
    let storage_dir = tempfile::tempdir().unwrap();
    let config = CircuitConfig::with_workers(1).with_storage(Some(
        CircuitStorageConfig::for_config(
            StorageConfig {
                path: storage_dir.path().to_string_lossy().into_owned(),
                cache: Default::default(),
            },
            StorageOptions::default(),
        )
        .unwrap(),
    ));
    run_in_circuit_with_storage_config(config, || {
        let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
            Vec<u8>,
            StoredPayload,
            ZWeight,
        >();
        let mut trace = Spine::<IndexBatch>::new(
            &factories,
            Arc::new("merged_index_storage_test".to_owned()),
            TraceRole::Integral,
        );
        let threshold = Runtime::min_merge_storage_bytes().expect("storage enabled");
        assert_eq!(Runtime::memory_pressure(), Some(MemoryPressure::Low));
        assert!(threshold > 0, "the fixture requires low memory pressure");

        let mut first_snapshot = None;
        let mut first_rows = Vec::new();
        let mut first_eight_bytes = 0;
        for batch_number in 0..BATCHES {
            let first_id = (batch_number * CUSTOMERS_PER_BATCH) as i64;
            let source_rows: Vec<_> = (first_id..first_id + CUSTOMERS_PER_BATCH as i64)
                .flat_map(customer_group)
                .collect();
            let rows: Vec<_> = source_rows.iter().map(encoded_row).collect();
            let batch = build_batch(source_rows).unwrap();
            assert_eq!(batch.location(), BatchLocation::Memory);
            assert_eq!(batch.len(), 7 * CUSTOMERS_PER_BATCH);
            if batch_number < 8 {
                first_eight_bytes += batch.approximate_byte_size();
            }
            TOKIO.block_on(trace.insert(batch));
            if batch_number == 0 {
                first_rows = rows;
                first_snapshot = Some(trace.ro_snapshot());
            }
        }
        assert!(
            first_eight_bytes > threshold,
            "eight batches occupy {first_eight_bytes} bytes, merge threshold {threshold} bytes"
        );

        let first_snapshot = first_snapshot.unwrap();
        // The merge runs in the test's build profile. On a 2.2 GHz Xeon Silver 4114 the whole
        // test took 198 s unoptimized and 24 s in release, so a 30 s deadline failed there.
        let deadline = Instant::now() + MERGE_DEADLINE;
        let file_batch = loop {
            let snapshot = trace.ro_snapshot();
            if let Some(batch) = snapshot
                .batches()
                .iter()
                .find(|batch| batch.location() == BatchLocation::Storage)
            {
                break Arc::clone(batch);
            }
            if Instant::now() >= deadline {
                let batches: Vec<_> = snapshot
                    .batches()
                    .iter()
                    .map(|batch| (batch.location(), batch.len(), batch.approximate_byte_size()))
                    .collect();
                panic!(
                    "no file batch after {MERGE_DEADLINE:?}: batches={batches:?}, first_eight_bytes={first_eight_bytes}, threshold={threshold}"
                );
            }
            thread::sleep(Duration::from_millis(100));
        };
        eprintln!(
            "merged-index storage: threshold={threshold}, first_eight_bytes={first_eight_bytes}, batches={:?}",
            trace
                .ro_snapshot()
                .batches()
                .iter()
                .map(|batch| (batch.location(), batch.len(), batch.approximate_byte_size()))
                .collect::<Vec<_>>()
        );

        assert_eq!(read_rows(&first_snapshot), first_rows);
        assert_eq!(first_snapshot.batches().len(), 1);
        assert_eq!(
            first_snapshot.batches()[0].location(),
            BatchLocation::Memory
        );

        let reader = file_batch
            .file_reader()
            .expect("file-backed batch has reader");
        let reopened = IndexBatch::from_path(&factories, reader.path()).unwrap();
        assert_eq!(reopened.location(), BatchLocation::Storage);

        let before_updates = trace.ro_snapshot();
        let mut oracle = BTreeMap::new();
        for id in 0..(BATCHES * CUSTOMERS_PER_BATCH) as i64 {
            for row in customer_group(id) {
                apply(&mut oracle, &encoded_row(&row));
            }
        }
        let expected_before: Vec<_> = oracle
            .iter()
            .map(|((key, value), weight)| (key.clone(), value.clone(), *weight))
            .collect();
        assert_eq!(read_rows(&before_updates), expected_before);
        assert_eq!(expected_before.len(), 1_120_000);
        let file_rows = read_rows(file_batch.as_ref());
        let reopened_rows = read_rows(&reopened);
        assert_eq!(reopened_rows, file_rows);
        let typed_file: Vec<_> = file_rows.iter().map(typed_row).collect();
        assert!(typed_file
            .iter()
            .any(|row| matches!(row.0, Key::CustomerByCustkey(_))));
        assert!(typed_file
            .iter()
            .any(|row| matches!(row.0, Key::OrdersByCustkeyOrderkey(_))));
        assert!(typed_file
            .iter()
            .any(|row| matches!(row.0, Key::LineitemByCustkeyOrderkeyLinenumber(_))));
        assert_eq!(
            reopened_rows.iter().map(typed_row).collect::<Vec<_>>(),
            typed_file
        );
        for row in &file_rows {
            assert_eq!(oracle.get(&(row.0.clone(), row.1.clone())), Some(&row.2));
        }

        drop(typed_file);
        drop(reopened_rows);
        drop(file_rows);

        let mut updates = Vec::new();
        for c in [10, 20, 30] {
            updates.extend(
                customer_group(c)
                    .into_iter()
                    .map(|(key, payload, _)| (key, payload, -1)),
            );
        }
        updates.extend(
            customer_group(20)
                .into_iter()
                .map(|(key, mut payload, weight)| {
                    match &mut payload {
                        Payload::CustomerByCustkey(value) => {
                            value.c_mktsegment = "replacement".into()
                        }
                        Payload::OrdersByCustkeyOrderkey(value) => {
                            value.o_orderdate = Date::from_days(value.o_orderdate.days() + 1);
                            value.o_shippriority += 2;
                        }
                        Payload::LineitemByCustkeyOrderkeyLinenumber(value) => {
                            value.l_shipdate = Date::from_days(value.l_shipdate.days() + 1);
                            value.l_extendedprice += SqlDecimal::<15, 2>::new(100, 2).unwrap();
                            value.l_discount = SqlDecimal::<4, 2>::new(
                                (value.l_discount.internal_representation() + 1) % 101,
                                2,
                            )
                            .unwrap();
                        }
                    }
                    (key, payload, weight)
                }),
        );
        // Move the complete group, preserving payloads while assigning new order IDs.
        updates.extend(
            customer_group(30)
                .into_iter()
                .map(|(mut key, payload, weight)| {
                    match &mut key {
                        Key::CustomerByCustkey(key) => key.custkey = 160_000,
                        Key::OrdersByCustkeyOrderkey(key) => {
                            key.custkey = 160_000;
                            key.orderkey += 2 * (160_000 - 30);
                        }
                        Key::LineitemByCustkeyOrderkeyLinenumber(key) => {
                            key.custkey = 160_000;
                            key.orderkey += 2 * (160_000 - 30);
                        }
                    }
                    (key, payload, weight)
                }),
        );
        TOKIO.block_on(trace.insert(build_batch(updates.clone()).unwrap()));
        let mixed = trace.ro_snapshot();
        assert!(mixed
            .batches()
            .iter()
            .any(|batch| batch.location() == BatchLocation::Memory));
        assert!(mixed
            .batches()
            .iter()
            .any(|batch| batch.location() == BatchLocation::Storage));
        for row in &updates {
            apply(&mut oracle, &encoded_row(row));
        }
        let expected: Vec<_> = oracle
            .into_iter()
            .map(|((key, value), weight)| (key, value, weight))
            .collect();
        assert_eq!(expected.len(), 1_120_000 - 7);
        assert_eq!(read_rows(&mixed), expected);
        assert_eq!(read_rows(&before_updates), expected_before);
        assert_eq!(read_rows(&first_snapshot), first_rows);

        let mut cursor = mixed.cursor();
        // Check exact and absent keys for every source, including the old moved keys.
        for c in [20, 160_000, 10, 30, 200_000] {
            for (key, _, _) in customer_group(c) {
                let folded = CustomerOrdersLineitemDefinition::fold(&key)
                    .as_bytes()
                    .to_vec();
                cursor.rewind_keys();
                assert_eq!(
                    cursor.seek_key_exact(folded.erase(), None),
                    c == 20 || c == 160_000
                );
                if cursor.key_valid() && (c == 20 || c == 160_000) {
                    assert_eq!(cursor.key().downcast_checked::<Vec<u8>>(), &folded);
                }
            }
        }
        cursor.rewind_keys();
        assert_eq!(read_cursor(&mut cursor), expected);
        for c in [20, 40, 160_000] {
            let order = 1_000_000 + 2 * c;
            for (prefix, count) in [
                (prefix_custkey(c), 7),
                (prefix_custkey_orderkey(c, order), 3),
                (prefix_custkey_orderkey_then_linenumber(c, order), 2),
            ] {
                cursor.rewind_keys();
                cursor.seek_key(prefix.erase());
                let mut observed = Vec::new();
                while cursor.key_valid()
                    && cursor
                        .key()
                        .downcast_checked::<Vec<u8>>()
                        .starts_with(&prefix)
                {
                    let key = cursor.key().downcast_checked::<Vec<u8>>().clone();
                    while cursor.val_valid() {
                        observed.push((
                            key.clone(),
                            cursor.val().downcast_checked::<StoredPayload>().clone(),
                            *cursor.weight().downcast_checked::<ZWeight>(),
                        ));
                        cursor.step_val();
                    }
                    cursor.step_key();
                }
                let wanted: Vec<_> = expected
                    .iter()
                    .filter(|row| row.0.starts_with(&prefix))
                    .cloned()
                    .collect();
                assert_eq!(observed.len(), count);
                assert_eq!(observed, wanted);
            }
        }
        cursor.rewind_keys();
        assert_eq!(cursor.key().downcast_checked::<Vec<u8>>(), &expected[0].0);
    });
}

/// A runtime with storage whose step threshold is `min_step_storage_bytes`, stored under `storage_dir`.
fn storage_config_with_step_threshold(
    storage_dir: &tempfile::TempDir,
    min_step_storage_bytes: Option<usize>,
) -> CircuitConfig {
    CircuitConfig::with_workers(1).with_storage(Some(
        CircuitStorageConfig::for_config(
            StorageConfig {
                path: storage_dir.path().to_string_lossy().into_owned(),
                cache: Default::default(),
            },
            StorageOptions {
                min_step_storage_bytes,
                ..Default::default()
            },
        )
        .unwrap(),
    ))
}

/// `build_batch` leaves the placement to the runtime, as it does for an operator's output
/// (user decision of 2026-11-10): a step threshold of zero, as at Critical memory pressure,
/// puts a nonempty batch in a file, and an empty batch holds nothing to spill.
#[test]
fn build_batch_follows_the_runtimes_step_placement_in_files() {
    let storage_dir = tempfile::tempdir().unwrap();
    run_in_circuit_with_storage_config(
        storage_config_with_step_threshold(&storage_dir, Some(0)),
        || {
            assert_eq!(Runtime::min_step_storage_bytes(), Some(0));
            let empty = build_batch(Vec::new()).unwrap();
            assert_eq!(empty.location(), BatchLocation::Memory);
            assert_eq!(read_rows(&empty), Vec::new());

            let rows = customer_group(1);
            let batch = build_batch(rows.clone()).unwrap();
            assert_eq!(batch.location(), BatchLocation::Storage);
            let expected: Vec<_> = rows.iter().map(encoded_row).collect();
            assert_eq!(read_rows(&batch), expected);
        },
    );
}

/// The control of the test above: with no step threshold (storage is available but not asked
/// for) the batch is built in memory.
#[test]
fn build_batch_follows_the_runtimes_step_placement_in_memory() {
    let storage_dir = tempfile::tempdir().unwrap();
    run_in_circuit_with_storage_config(
        storage_config_with_step_threshold(&storage_dir, None),
        || {
            assert_eq!(Runtime::min_step_storage_bytes(), Some(usize::MAX));
            let rows = customer_group(1);
            let batch = build_batch(rows.clone()).unwrap();
            assert_eq!(batch.location(), BatchLocation::Memory);
            let expected: Vec<_> = rows.iter().map(encoded_row).collect();
            assert_eq!(read_rows(&batch), expected);
        },
    );
}
