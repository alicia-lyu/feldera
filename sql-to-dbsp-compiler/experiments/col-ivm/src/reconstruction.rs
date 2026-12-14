//! Manual merged-index maintenance: the index's owner thread, and the conversion of a
//! transaction's net delta into the complete `Dlt` that the view circuit's inputs need.

use std::collections::BTreeMap;
use std::sync::{mpsc, Arc};

#[cfg(test)]
use anyhow::bail;
use anyhow::{Context, Result};
use crossbeam::sync::{Parker, Unparker};
use dbsp::dynamic::DynData;
use dbsp::storage::attribution::{with_write_owner, Component};
#[cfg(test)]
use dbsp::storage::buffer_cache::BufferCache;
use dbsp::trace::merged_index::{batch::index_factories, MergedIndexDefinition};
use dbsp::trace::{
    BatchLocation, BatchReader, BatchReaderFactories, OrdIndexedWSetFactories, Spine, Trace,
    TraceRole, WithSnapshot,
};
use dbsp::{DynZWeight, Runtime, ZWeight};
use feldera_sqllib::{Date, SqlDecimal};
use feldera_storage::StoragePath;
use merged_index_col::owners::{self, CustomerRow, LineRow, NetDelta, OrderRow};
use merged_index_col::{
    build_batch, build_batch_in, CustomerByCustkeyPayload, CustomerOrdersLineitemDefinition,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyPayload,
};
#[cfg(test)]
use merged_index_col::{CustomerByCustkeyKey, Key, Payload};

use crate::data::{Customer, Line, Order};
use crate::Change;

type IndexBatch = dbsp::trace::merged_index::MergedIndexBatch;
pub(crate) use merged_index_col::owners::{OrphanLines, Snapshot, SourceRow};

enum Request {
    BackgroundIdle(mpsc::SyncSender<bool>),
    StorageEvidence(mpsc::SyncSender<serde_json::Value>),
    Snapshot(mpsc::SyncSender<Snapshot>),
    /// Builds the rows' run, `Dlt`, inserts it into the spine, and replies with it.
    Append(
        Vec<SourceRow>,
        mpsc::SyncSender<Result<Arc<IndexBatch>, String>>,
    ),
    Save(StoragePath, mpsc::SyncSender<Result<(), String>>),
    Restore(StoragePath, mpsc::SyncSender<Result<(), String>>),
    /// The buffer cache bound to the index's thread. Tests compare it with the view worker's.
    #[cfg(test)]
    BufferCache(mpsc::SyncSender<Arc<BufferCache>>),
    /// Request full compaction of the index's spine.
    StartCompaction(mpsc::SyncSender<()>),
    CompactionComplete(mpsc::SyncSender<bool>),
}

pub(crate) struct ManualIndex {
    requests: mpsc::Sender<Request>,
    unparker: Unparker,
}

impl ManualIndex {
    /// Starts the index's owner thread in `runtime`, the runtime that hosts the base and the view
    /// circuit: the index is secondary storage of the base relations, so its thread, buffer cache
    /// and storage directory are the runtime's. The view circuit's index readers use the same
    /// buffer cache.
    ///
    /// Fails if the thread turns out not to be on the runtime's buffer cache: everything in the
    /// harness uses that one cache, so the index must not run on another.
    ///
    /// With `prefix_filter`, the index's files carry a prefix filter over the customer group and
    /// no whole-key filter (`batch::index_factories`); otherwise DBSP's default filters.
    pub(crate) fn new(runtime: &Runtime, prefix_filter: bool) -> Result<Self> {
        Self::spawn(runtime, Some(runtime.clone()), prefix_filter)
    }

    /// Like `new`, but leaves the thread's buffer cache unbound, so that it falls back to the
    /// process-wide auxiliary cache. Only the test of the one-cache check uses it, to show that
    /// `new` refuses such a thread: production has no unbound path.
    #[cfg(test)]
    pub(crate) fn without_cache_binding(runtime: &Runtime) -> Result<Self> {
        Self::spawn(runtime, None, false)
    }

    /// Starts the owner thread in `runtime`. The thread binds the foreground cache of
    /// `cache_owner`, when there is one, and then checks that it is on the runtime's own cache.
    fn spawn(runtime: &Runtime, cache_owner: Option<Runtime>, prefix_filter: bool) -> Result<Self> {
        let (requests, incoming) = mpsc::channel();
        let parker = Parker::new();
        let unparker = parker.unparker().clone();
        let (started, startup) = mpsc::sync_channel(1);
        let expected_cache_owner = runtime.clone();
        runtime.spawn_aux_thread("q3-manual-merged-index", parker, move |parker| {
            // Every file this thread creates, and every spine it owns and that
            // spine's background compaction, belongs to the merged index.
            with_write_owner(Component::MergedIndex, || {
                bound_to_cache(cache_owner.as_ref(), || {
                    // Before the thread builds anything, so that nothing is written elsewhere.
                    let on_runtime_cache = check_on_runtime_cache(&expected_cache_owner);
                    let refused = on_runtime_cache.is_err();
                    let _ = started.send(on_runtime_cache);
                    if refused {
                        return;
                    }
                    // Folded byte keys; packed payload bytes. With the prefix filter, every
                    // file run gets a filter over the customer group, which the scan session's
                    // group seeks probe, and no whole-key filter (measurement version 17).
                    let factories = if prefix_filter {
                        index_factories::<Vec<u8>>(&CustomerOrdersLineitemDefinition::TRIE)
                    } else {
                        OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
                            Vec<u8>,
                            Vec<u8>,
                            ZWeight,
                        >()
                    };
                    let mut trace = Spine::<IndexBatch>::new(
                        &factories,
                        Arc::new("q3_manual_merged_index".to_owned()),
                        TraceRole::Integral,
                    );
                    while !Runtime::kill_in_progress() {
                        match incoming.try_recv() {
                            Ok(Request::BackgroundIdle(reply)) => {
                                let _ = reply.send(trace.is_background_merge_idle());
                            }
                            #[cfg(test)]
                            Ok(Request::BufferCache(reply)) => {
                                let _ = reply.send(
                                    Runtime::buffer_cache().expect("the index thread has a cache"),
                                );
                            }
                            Ok(Request::StartCompaction(reply)) => {
                                trace.initiate_compaction();
                                let _ = reply.send(());
                            }
                            Ok(Request::CompactionComplete(reply)) => {
                                let _ = reply.send(trace.is_compaction_complete());
                            }
                            Ok(Request::StorageEvidence(reply)) => {
                                let batches = trace.get_batches();
                                let memory_batches = batches
                                    .iter()
                                    .filter(|batch| {
                                        !batch.is_empty()
                                            && batch.location() != BatchLocation::Storage
                                    })
                                    .count();
                                let storage_batches = batches
                                    .iter()
                                    .filter(|batch| {
                                        !batch.is_empty()
                                            && batch.location() == BatchLocation::Storage
                                    })
                                    .count();
                                let _ = reply.send(serde_json::json!({
                                    "snapshot_batch_count": batches.len(),
                                    "memory_batch_count": memory_batches,
                                    "storage_batch_count": storage_batches,
                                    "file_backed": memory_batches == 0,
                                }));
                            }
                            Ok(Request::Snapshot(reply)) => {
                                let _ = reply.send(trace.ro_snapshot());
                            }
                            Ok(Request::Append(rows, reply)) => {
                                let result = build_batch_in(&factories, rows).map(|batch| {
                                    let dlt = Arc::new(batch);
                                    feldera_storage::tokio::TOKIO
                                        .block_on(trace.insert(dlt.clone()));
                                    dlt
                                });
                                let _ = reply.send(result);
                            }
                            Ok(Request::Save(path, reply)) => {
                                let result = (|| {
                                    let mut files = Vec::new();
                                    trace
                                        .save(&path, "q3_manual_merged_index", &mut files)
                                        .map_err(|error| error.to_string())?;
                                    Runtime::storage_backend()
                                        .map_err(|error| error.to_string())?
                                        .commit_all(&files)
                                        .map_err(|error| error.to_string())
                                })();
                                let _ = reply.send(result);
                            }
                            Ok(Request::Restore(path, reply)) => {
                                let result = trace
                                    .restore(&path, "q3_manual_merged_index")
                                    .map_err(|error| error.to_string());
                                let _ = reply.send(result);
                            }
                            Err(mpsc::TryRecvError::Empty) => parker.park(),
                            Err(mpsc::TryRecvError::Disconnected) => break,
                        }
                    }
                });
            });
        });
        startup
            .recv()
            .context("merged-index owner exited at start")?
            .map_err(anyhow::Error::msg)?;
        Ok(Self { requests, unparker })
    }

    fn request<T>(&self, make: impl FnOnce(mpsc::SyncSender<T>) -> Request) -> Result<T> {
        let (reply, result) = mpsc::sync_channel(1);
        self.requests
            .send(make(reply))
            .context("merged-index owner exited")?;
        self.unparker.unpark();
        result.recv().context("merged-index owner exited")
    }

    /// The buffer cache that the index's thread writes its files through.
    #[cfg(test)]
    pub(crate) fn buffer_cache(&self) -> Result<Arc<BufferCache>> {
        self.request(Request::BufferCache)
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot> {
        self.request(Request::Snapshot)
    }

    /// Appends `rows` and returns `(Old, Dlt)`: the snapshot before the append, and the
    /// appended run. The index after the append is `Old + Dlt`.
    pub(crate) fn append(&self, rows: Vec<SourceRow>) -> Result<(Snapshot, Arc<IndexBatch>)> {
        let old = self.snapshot()?;
        let dlt = self.request(|reply| Request::Append(rows, reply))?;
        Ok((old, dlt.map_err(anyhow::Error::msg)?))
    }

    pub(crate) fn is_background_merge_idle(&self) -> Result<bool> {
        self.request(Request::BackgroundIdle)
    }

    /// Requests full compaction; it runs in the background.
    pub(crate) fn start_compaction(&self) -> Result<()> {
        self.request(Request::StartCompaction)
    }

    /// Whether the spine has compacted to at most one run with no merge pending.
    pub(crate) fn is_compaction_complete(&self) -> Result<bool> {
        self.request(Request::CompactionComplete)
    }

    pub(crate) fn storage_evidence(&self) -> Result<serde_json::Value> {
        self.request(Request::StorageEvidence)
    }

    /// Saves the index's trace into the checkpoint directory `path` and commits its files, on
    /// the index's thread. The checkpoint's own commit, which must follow, then records the
    /// trace's batch files as the checkpoint's.
    pub(crate) fn save(&self, path: StoragePath) -> Result<()> {
        self.request(|reply| Request::Save(path, reply))?
            .map_err(anyhow::Error::msg)
    }

    /// Replaces the index's (empty) trace with the one saved in the checkpoint directory
    /// `path`, before the first append.
    pub(crate) fn restore(&self, path: StoragePath) -> Result<()> {
        self.request(|reply| Request::Restore(path, reply))?
            .map_err(anyhow::Error::msg)
    }
}

/// Runs `f` with `cache_owner`'s buffer cache bound to the calling thread, or with the thread's
/// default binding when there is no owner.
fn bound_to_cache<R>(cache_owner: Option<&Runtime>, f: impl FnOnce() -> R) -> R {
    match cache_owner {
        Some(runtime) => runtime.with_buffer_cache(0, f),
        None => f(),
    }
}

/// Checks, on the calling thread, that its buffer cache is `runtime`'s foreground cache of
/// worker 0, the cache that the view circuit's worker uses.
fn check_on_runtime_cache(runtime: &Runtime) -> Result<(), String> {
    let thread_cache = Runtime::buffer_cache().ok_or("merged-index thread has no buffer cache")?;
    if Arc::ptr_eq(&thread_cache, &runtime.foreground_buffer_cache(0)) {
        Ok(())
    } else {
        Err("merged-index thread is not on the runtime's buffer cache".to_owned())
    }
}

/// A `Dlt` with no entries, for a view transaction that changes no base table.
pub(crate) fn empty_run() -> Result<Arc<IndexBatch>> {
    Ok(Arc::new(
        build_batch(Vec::new()).map_err(anyhow::Error::msg)?,
    ))
}

/// Where nonempty runs are: how many, and their approximate bytes, in files
/// and in memory. File runs count decodes and in-memory runs count `memory_*`
/// reads, so this qualifies every index read count.
pub(crate) fn runs_layout<'a>(
    runs: impl IntoIterator<Item = &'a Arc<IndexBatch>>,
) -> serde_json::Value {
    let mut layout = BTreeMap::from([("file", (0_usize, 0_usize)), ("memory", (0, 0))]);
    for batch in runs.into_iter().filter(|batch| !batch.is_empty()) {
        let location = match batch.location() {
            BatchLocation::Storage => "file",
            BatchLocation::Memory => "memory",
        };
        let (runs, bytes) = layout
            .get_mut(location)
            .expect("both locations are present");
        *runs += 1;
        *bytes += batch.approximate_byte_size();
    }
    layout
        .into_iter()
        .map(|(location, (runs, bytes))| {
            (
                location.to_owned(),
                serde_json::json!({"runs": runs, "bytes": bytes}),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn sql_date(text: &str) -> Result<Date> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .context("invalid source date")
}

/// A SQL decimal of scale two as a count of hundredths.
fn hundredths(decimal: &impl std::fmt::Display) -> Result<i64> {
    crate::data::decimal_hundredths(&decimal.to_string(), false)
}

fn sql_decimal<const P: usize, const S: usize>(hundredths: i64) -> Result<SqlDecimal<P, S>> {
    SqlDecimal::<P, S>::new(i128::from(hundredths), 2)
        .context("source decimal outside SQL precision")
}

// Q3's base tables carry every column of COL's payloads (user decision of 2026-12-03), so a COL
// row takes all its columns, with their real values, from the net delta.

fn col_customer(row: &Customer) -> Result<CustomerRow> {
    Ok(CustomerRow {
        custkey: row.key,
        payload: CustomerByCustkeyPayload {
            c_name: row.name.clone().into(),
            c_address: row.address.clone().into(),
            c_nationkey: row.nation_key,
            c_phone: row.phone.clone().into(),
            c_acctbal: sql_decimal(row.balance_cents)?,
            c_mktsegment: row.segment.clone().into(),
            c_comment: row.comment.clone().into(),
        },
    })
}

fn col_order(row: &Order) -> Result<OrderRow> {
    Ok(OrderRow {
        custkey: row.customer_key,
        orderkey: row.key,
        payload: OrdersByCustkeyOrderkeyPayload {
            o_orderstatus: row.status.clone().into(),
            o_totalprice: sql_decimal(row.total_price_cents)?,
            o_orderdate: sql_date(&row.date)?,
            o_orderpriority: row.priority.clone().into(),
            o_shippriority: row.ship_priority,
            o_comment: row.comment.clone().into(),
        },
    })
}

fn col_line(row: &Line) -> Result<LineRow> {
    Ok(LineRow {
        orderkey: row.order_key,
        linenumber: row.number,
        payload: LineitemByCustkeyOrderkeyLinenumberPayload {
            l_partkey: row.part_key,
            l_suppkey: row.supplier_key,
            l_quantity: sql_decimal(row.quantity_hundredths)?,
            l_extendedprice: sql_decimal(row.price_cents)?,
            l_discount: sql_decimal(row.discount_hundredths)?,
            l_returnflag: row.return_flag.clone().into(),
            l_shipdate: sql_date(&row.ship_date)?,
            l_commitdate: sql_date(&row.commit_date)?,
            l_receiptdate: sql_date(&row.receipt_date)?,
            l_shipmode: row.ship_mode.clone().into(),
        },
    })
}

/// Q3's net delta as COL's, every column with its real value.
fn col_delta(change: &Change) -> Result<NetDelta> {
    Ok(NetDelta {
        customers: change
            .customers
            .iter()
            .map(|(row, insert)| Ok((col_customer(row)?, *insert)))
            .collect::<Result<_>>()?,
        orders: change
            .orders
            .iter()
            .map(|(row, insert)| Ok((col_order(row)?, *insert)))
            .collect::<Result<_>>()?,
        lines: change
            .lines
            .iter()
            .map(|(row, insert)| Ok((col_line(row)?, *insert)))
            .collect::<Result<_>>()?,
    })
}

/// Converts the base tables' net delta (`workload::net_delta`) into the rows of `Dlt`, by
/// `merged_index_col::owners::prepare`: the owner derivation, whose cases and side store are
/// described there, is the same for any query COL serves. Deletions carry complete rows.
pub(crate) fn prepare(
    change: &Change,
    old: &Snapshot,
    orphans: &mut OrphanLines,
    base_owner: &mut dyn FnMut(i64) -> Result<Option<i64>>,
) -> Result<Vec<SourceRow>> {
    let mut col_base_owner =
        |order_key: i64| base_owner(order_key).map_err(|error| format!("{error:#}"));
    owners::prepare(&col_delta(change)?, old, orphans, &mut col_base_owner)
        .map_err(anyhow::Error::msg)
}

/// The current lines of `order`, read from `snapshot`.
pub(crate) fn lines(snapshot: &Snapshot, order: &Order) -> Result<Vec<Line>> {
    owners::lines_below(snapshot, order.customer_key, order.key)
        .map_err(anyhow::Error::msg)?
        .into_iter()
        .map(|row| {
            let payload = &row.payload;
            Ok(Line {
                order_key: row.orderkey,
                number: row.linenumber,
                part_key: payload.l_partkey,
                supplier_key: payload.l_suppkey,
                quantity_hundredths: hundredths(&payload.l_quantity)?,
                price_cents: hundredths(&payload.l_extendedprice)?,
                discount_hundredths: hundredths(&payload.l_discount)?,
                return_flag: payload.l_returnflag.str().to_owned(),
                ship_date: payload.l_shipdate.to_string(),
                commit_date: payload.l_commitdate.to_string(),
                receipt_date: payload.l_receiptdate.to_string(),
                ship_mode: payload.l_shipmode.str().to_owned(),
            })
        })
        .collect()
}

/// Group each order and all of its lines so loading never exposes an orphan.
#[cfg(test)]
pub(crate) fn grouped_load(load: Change, target: usize) -> Result<Vec<Change>> {
    let mut batches = Vec::new();
    let mut customers = Change::default();
    for row in load.customers {
        customers.customers.push(row);
        if customers.len() >= target {
            batches.push(std::mem::take(&mut customers));
        }
    }
    if customers.len() > 0 {
        batches.push(customers);
    }
    let mut lines_by_order: BTreeMap<i64, Vec<(Line, bool)>> = BTreeMap::new();
    for row in load.lines {
        lines_by_order.entry(row.0.order_key).or_default().push(row);
    }
    let mut batch = Change::default();
    for order in load.orders {
        let group_lines = lines_by_order.remove(&order.0.key).unwrap_or_default();
        let group_size = 1 + group_lines.len();
        if batch.len() > 0 && batch.len() + group_size > target {
            batches.push(std::mem::take(&mut batch));
        }
        batch.orders.push(order);
        batch.lines.extend(group_lines);
    }
    if !lines_by_order.is_empty() {
        bail!("initial Lineitem load contains Orders not in this load");
    }
    if batch.len() > 0 {
        batches.push(batch);
    }
    Ok(batches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_layout_counts_nonempty_runs_by_location() {
        let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
            Vec<u8>,
            merged_index_col::StoredPayload,
            ZWeight,
        >();
        let run = Arc::new(
            build_batch(vec![(
                Key::CustomerByCustkey(CustomerByCustkeyKey { custkey: 1 }),
                Payload::CustomerByCustkey(col_customer(&Customer::sample()).unwrap().payload),
                1,
            )])
            .unwrap(),
        );
        let empty = Arc::new(build_batch(Vec::new()).unwrap());
        let bytes = run.approximate_byte_size();
        let layout = runs_layout(Snapshot::with_batches(&factories, vec![run, empty]).batches());
        assert_eq!(
            layout,
            serde_json::json!({
                "file": {"runs": 0, "bytes": 0},
                "memory": {"runs": 1, "bytes": bytes},
            })
        );
    }

    fn customer(key: i64) -> Customer {
        Customer {
            key,
            ..Customer::sample()
        }
    }

    fn order(key: i64, customer_key: i64) -> Order {
        Order {
            key,
            customer_key,
            ship_priority: 3,
            ..Order::sample()
        }
    }

    fn line(order_key: i64, number: i32) -> Line {
        Line {
            order_key,
            number,
            price_cents: 100,
            ..Line::sample()
        }
    }

    fn empty_index() -> Snapshot {
        let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
            Vec<u8>,
            merged_index_col::StoredPayload,
            ZWeight,
        >();
        Snapshot::with_batches(&factories, vec![Arc::new(build_batch(Vec::new()).unwrap())])
    }

    /// Q3's rows reach COL with every column and its real value (user decision of 2026-12-03):
    /// no payload holds a placeholder. The owner derivation itself is tested in
    /// `merged_index_col::owners`.
    #[test]
    fn q3_rows_reach_col_with_all_their_columns() {
        let change = Change {
            customers: vec![(customer(2), true)],
            orders: vec![(order(20, 2), true)],
            lines: vec![(line(20, 1), true)],
            ..Change::default()
        };
        let rows = prepare(
            &change,
            &empty_index(),
            &mut OrphanLines::default(),
            &mut |_| Ok(None),
        )
        .unwrap();
        let [(_, Payload::CustomerByCustkey(customer), _), (_, Payload::OrdersByCustkeyOrderkey(order), _), (_, Payload::LineitemByCustkeyOrderkeyLinenumber(line), _)] =
            &rows[..]
        else {
            panic!("expected one row of each table, got {rows:?}");
        };
        assert_eq!(
            *customer,
            CustomerByCustkeyPayload {
                c_name: "Customer#000000001".into(),
                c_address: "IVhzIApeRb ot,c,E".into(),
                c_nationkey: 15,
                c_phone: "25-989-741-2988".into(),
                c_acctbal: SqlDecimal::<15, 2>::new(71_156, 2).unwrap(),
                c_mktsegment: "BUILDING".into(),
                c_comment: "to the even, regular platelets".into(),
            }
        );
        assert_eq!(
            *order,
            OrdersByCustkeyOrderkeyPayload {
                o_orderstatus: "O".into(),
                o_totalprice: SqlDecimal::<15, 2>::new(17_366_547, 2).unwrap(),
                o_orderdate: sql_date("1996-01-02").unwrap(),
                o_orderpriority: "5-LOW".into(),
                o_shippriority: 3,
                o_comment: "nstructions sleep furiously".into(),
            }
        );
        assert_eq!(
            *line,
            LineitemByCustkeyOrderkeyLinenumberPayload {
                l_partkey: 155_190,
                l_suppkey: 7_706,
                l_quantity: SqlDecimal::<15, 2>::new(1_700, 2).unwrap(),
                l_extendedprice: SqlDecimal::<15, 2>::new(100, 2).unwrap(),
                l_discount: SqlDecimal::<4, 2>::new(4, 2).unwrap(),
                l_returnflag: "N".into(),
                l_shipdate: sql_date("1996-03-13").unwrap(),
                l_commitdate: sql_date("1996-02-12").unwrap(),
                l_receiptdate: sql_date("1996-03-22").unwrap(),
                l_shipmode: "TRUCK".into(),
            }
        );
    }

    /// An order that moves between customers takes its lines, which `lines` reads back in
    /// Q3's own terms, and a base owner's error reaches the caller.
    #[test]
    fn lines_read_back_as_q3_rows_and_owner_errors_propagate() {
        let setup = Change {
            orders: vec![(order(20, 2), true)],
            lines: vec![(line(20, 1), true), (line(20, 2), true)],
            ..Change::default()
        };
        let rows = prepare(
            &setup,
            &empty_index(),
            &mut OrphanLines::default(),
            &mut |_| Ok(None),
        )
        .unwrap();
        let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
            Vec<u8>,
            merged_index_col::StoredPayload,
            ZWeight,
        >();
        let old = Snapshot::with_batches(&factories, vec![Arc::new(build_batch(rows).unwrap())]);
        assert_eq!(
            lines(&old, &order(20, 2)).unwrap(),
            vec![line(20, 1), line(20, 2)]
        );

        // The order is untouched and its lines change: the base state names its owner.
        let delta = Change {
            lines: vec![(line(20, 3), true)],
            ..Change::default()
        };
        let error = prepare(&delta, &old, &mut OrphanLines::default(), &mut |_| {
            anyhow::bail!("no base state")
        })
        .unwrap_err();
        assert!(error.to_string().contains("no base state"));
    }
}
