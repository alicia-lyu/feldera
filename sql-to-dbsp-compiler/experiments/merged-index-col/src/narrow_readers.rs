//! Test support: what each view's sources requested of the shared readers, and the readers' rows
//! with each view's own columns. Compiled for the tests only, since it reads the sealed readers
//! that a `ColViews` keeps for the joins.

use dbsp::{
    typed_batch::{SpineSnapshot, TypedBatch},
    utils::{Tup1, Tup2},
    DBData, OrdIndexedZSet,
};

use crate::{
    col_scan::CollectedReaders,
    narrow::{
        narrow_snapshot, q12_line, q3_customer, q3_joined, q3_line, restrict_to_requests, rows,
        CustomerByCustkeyVector, JoinedByCustkeyOrderkeyVector, LineitemByCustkeyOrderkeyVector,
        OrderPriorityByNodeVector, Q12LineitemVector,
    },
    q3::ChainReaders,
};
use dbsp::trace::WithSnapshot;

/// The chain's collected partner batches, with V3's own columns.
pub(crate) fn q3_customers_partner(
    readers: &ChainReaders,
) -> SpineSnapshot<CustomerByCustkeyVector> {
    narrow_snapshot(&readers.customers.partner(), |key, value| {
        (*key, q3_customer(value))
    })
}

pub(crate) fn q3_joined_partner(
    readers: &ChainReaders,
) -> SpineSnapshot<JoinedByCustkeyOrderkeyVector> {
    narrow_snapshot(&readers.joined.partner(), |key, value| {
        (*key, q3_joined(value))
    })
}

/// The lines the chain's source requested. `L⁻` is shared with V12, whose source may have kept
/// more, so the rows are the chain's requests only.
pub(crate) fn q3_lines_partner(
    readers: &CollectedReaders,
) -> SpineSnapshot<LineitemByCustkeyOrderkeyVector> {
    let requests = chain_lines_requests(readers);
    let kept = narrow_snapshot(&readers.lines_before.partner(), |key, value| {
        (*key, q3_line(value))
    });
    let rows = restrict_to_requests(rows(&kept), &requests);
    snapshot_of_rows(rows)
}

fn snapshot_of_rows<K: DBData, V: DBData>(
    rows: Vec<(K, V, i64)>,
) -> SpineSnapshot<OrdIndexedZSet<K, V>> {
    let batch = OrdIndexedZSet::from_tuples(
        (),
        rows.into_iter()
            .map(|(key, value, weight)| Tup2(Tup2(key, value), weight))
            .collect(),
    );
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// The requests of the chain's source on `L⁻`.
pub(crate) fn chain_lines_requests(readers: &CollectedReaders) -> Vec<Vec<u8>> {
    source_requests(
        readers
            .lines_before
            .requests_of(readers.sources.lines_chain),
    )
}

/// The requests of V12's source on `O⁺` and on `L⁻`, and the shared partner batches as V12 reads
/// them. In a state of V12 alone the partner batches hold only V12's rows.
pub(crate) fn q12_orders_requests(readers: &CollectedReaders) -> Vec<Vec<u8>> {
    source_requests(readers.orders_after.requests_of(readers.sources.orders_v12))
}

pub(crate) fn q12_lines_requests(readers: &CollectedReaders) -> Vec<Vec<u8>> {
    source_requests(readers.lines_before.requests_of(readers.sources.lines_v12))
}

pub(crate) fn q12_orders_partner(
    readers: &CollectedReaders,
) -> SpineSnapshot<OrderPriorityByNodeVector> {
    narrow_snapshot(&readers.orders_after.partner(), |key, value| {
        (*key, Tup1(value.1.clone()))
    })
}

pub(crate) fn q12_lines_partner(readers: &CollectedReaders) -> SpineSnapshot<Q12LineitemVector> {
    narrow_snapshot(&readers.lines_before.partner(), |key, value| {
        (*key, q12_line(value))
    })
}

/// The requests of V4's source on `O⁺`.
pub(crate) fn q4_orders_requests(readers: &CollectedReaders) -> Vec<Vec<u8>> {
    source_requests(readers.orders_after.requests_of(readers.sources.orders_v4))
}

fn source_requests(requests: &dbsp::trace::merged_index::Requests) -> Vec<Vec<u8>> {
    requests.iter().map(<[u8]>::to_vec).collect()
}
