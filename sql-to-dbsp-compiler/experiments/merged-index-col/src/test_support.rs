//! Helpers that the per-view test modules (`q3`, `q4`, `q10`, `q12`, `col_chain`, `col_scan`) share.
//!
//! A view's own fixtures (`order`, `line`, `delta_of`, `view_row`, `circuit_delta`) stay with
//! the view, because each sets that view's columns.

use std::sync::Arc;

use dbsp::{
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, ReaderDefinition, SealedReader, SourceSnapshot},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        WithSnapshot,
    },
    typed_batch::{BatchReader, SpineSnapshot, TypedBatch},
    DBData, DynZWeight, OrdIndexedZSet,
};

use crate::{build_batch, Key, Payload, StoredPayload};

/// One weighted row of the index: a folded key's columns, its payload, and its weight.
pub(crate) type SourceRow = (Key, Payload, i64);

/// A source of the scan: one run of the index for each element of `batches`.
pub(crate) fn source(batches: Vec<Vec<SourceRow>>) -> SourceSnapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    SourceSnapshot::with_batches(
        &factories,
        batches
            .into_iter()
            .map(|rows| Arc::new(build_batch(rows).unwrap()))
            .collect(),
    )
}

/// One run of `rows` (an `Old` run or `Dlt`).
pub(crate) fn run(rows: Vec<SourceRow>) -> Arc<MergedIndexBatch> {
    Arc::new(build_batch(rows).unwrap())
}

/// The rows of `batch` with nonzero weights. The cursor of a snapshot of several runs sums each
/// row's weights across them.
pub(crate) fn tuples<K: DBData, V: DBData>(
    batch: &impl BatchReader<Key = K, Val = V, DynR = DynZWeight, Time = ()>,
) -> Vec<(K, V, i64)> {
    let mut cursor = batch.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        while cursor.val_valid() {
            let weight = **cursor.weight();
            if weight != 0 {
                rows.push((
                    cursor.key().downcast_checked::<K>().clone(),
                    cursor.val().downcast_checked::<V>().clone(),
                    weight,
                ));
            }
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

/// A driving delta as the snapshot that a join hands its reader.
pub(crate) fn snap<K: DBData, V: DBData>(
    batch: OrdIndexedZSet<K, V>,
) -> SpineSnapshot<OrdIndexedZSet<K, V>> {
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// The folded keys that a sealed reader will serve.
pub(crate) fn requests_of<R: ReaderDefinition>(reader: &SealedReader<R>) -> Vec<Vec<u8>> {
    reader.requests().iter().map(<[u8]>::to_vec).collect()
}
