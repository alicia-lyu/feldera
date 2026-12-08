//! Query-specific partner reads for the Q3 view circuit.
//!
//! [`Q3State`] is the harness's state of one COL transaction, which serves two views from one
//! scan: Q3's `V3` (this module) and Q12's `V12` ([`crate::q12`], with two more readers and no
//! hook). The name stays Q3's; [`Q3State::collect`] collects both queries.
//!
//! The view is `V = L ⋈ (O ⋈ C)`. The caller maintains the secondary index,
//! publishes the transaction's `Old` (the snapshot before it) and `Dlt` (its
//! signed index changes), and [`Q3State::collect`] runs COL's one scan of them
//! ([`ColTransaction::scan`](crate::col_transaction::ColTransaction::scan)),
//! with Q3 as its query:
//!
//! 1. A pass over `Dlt` ([`capture`](dbsp::trace::merged_index::capture)) lists
//!    the touched customers, notes each reader's requests, and decodes each
//!    payload of `Dlt` once.
//! 2. One scan session visits the touched customers' groups of `Old` and of
//!    those decoded entries together, in key order, so a key that only `Dlt`
//!    holds is a position like any other. It decides from the folded key alone
//!    whether a reader keeps an entry, and reads, decodes, and unfolds a kept
//!    entry of `Old` once. A reader of the *after* state is handed `Dlt`'s
//!    values with `Old`'s; a reader of the *before* state gets `Old`'s alone.
//! 3. The driving deltas `ΔC`, `ΔO`, and `ΔL` are built from the decoded
//!    entries that the scan has finished with, into the hand-off structure
//!    [`DrivingDeltas`].
//!
//! The four partner reads of the delta rules are four [`Reader`]s. Each holds
//! the request prefixes of its driving delta and keeps only the rows that it
//! requests; the deltas are not the readers': the routing borrows `ΔC` and
//! `ΔO` for the rows it needs (a requested customer's `ΔC` rows are copied
//! into `C⁺`'s slice), and the driver moves all three to the circuit:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`], after) | `ΔO` | the customers of `ΔO`, after: `Old`'s row and `ΔC`'s rows |
//! | `O⁻` ([`OrdersBefore`], before) | `ΔC` | the orders of each customer in `ΔC`, before |
//! | `J⁺` ([`JoinedAfter`]) | `ΔL` | `J`'s rows at the `(custkey, orderkey)` of `ΔL`, after |
//! | `L⁻` ([`LineitemsBefore`], before) | `ΔJ`, as requests only | the line items of each order in `ΔJ`, before |
//!
//! The folded keys put a customer first, then each of its orders followed by
//! its line items, so one forward pass over a group knows both terms of `ΔJ`
//! (`ΔO ⋈ C⁺` and `O⁻ ⋈ ΔC`) and `J⁺`'s rows before an order's line items
//! arrive. `J⁺` and `ΔJ` are therefore computed during the scan: `J⁺`'s rows are
//! pushed into its batch, and `ΔJ`'s keys are `L⁻`'s requests. `ΔJ` is not
//! handed to the circuit, which computes its own through its join. The routing
//! of the three stored readers is [`route`], which gives each reader the values
//! of its state; this module adds only what `J` needs (a hook of the generic
//! reader machinery, which has no notion of a join). The hook fires at the
//! customer, once, and at the orders where `J⁺` requests the order, `Dlt`
//! holds it, or `ΔC` makes `O⁻` request its customer; never at a line item.
//!
//! The circuit's driving deltas are the batches that `build_deltas` made, moved
//! out to the caller of [`Q3State::collect`] ([`Collection`]); no after read
//! shares them. When `collect` ends, each reader is sealed ([`SealedReader`]): its
//! requests and its finished partner batch are immutable, so the joins on the
//! worker thread read them through `&self` with no lock. A partner read errors
//! on a delta key outside its reader's requests: every delta key lies in a
//! request, and a request outside the touched groups breaks that contract.

use std::{sync::Arc, time::Duration};

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        consolidate, measure_collection, multiply_weights, route, Delta, DeltaReader, DeltaSink,
        DrivingDelta, MergedIndexBatch, OrderedKey, PartnerState, Pass, Position, Published,
        Reader, ReaderCounts, ReaderDefinition, SealedReader, StoredReader, Weighted,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup3, Tup4},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use super::q12::{Q12DrivingDeltas, Q12Query, Q12Readers};
use super::{
    col_transaction::{ColQuery, ColTransaction},
    prefix_custkey, prefix_custkey_orderkey, CustomerOrdersLineitemDefinition, Key, Payload,
    INDEX_ID_CUSTOMER_BY_CUSTKEY, INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
    INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY, TAG_CUSTKEY, TAG_ORDERKEY,
};

// A *vector* is DBSP's unit of pipelining: a weighted, key-sorted set of rows
// that flows between operators. It is the counterpart of an X100 vector, not
// of a Volcano row.

/// The customers, indexed by `custkey`.
pub type CustomerByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;
/// The orders, indexed by their customer: `(orderkey, orderdate, shippriority)`.
pub type OrdersByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup3<i64, Date, i32>>;
/// The joined orders `J`, indexed by `(custkey, orderkey)`, the node at which
/// `V` reads them: `(mktsegment, orderdate, shippriority)`.
pub type JoinedByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, Tup3<SqlString, Date, i32>>;
/// The line items, indexed by `(custkey, orderkey)`.
pub type LineitemByCustkeyOrderkeyVector =
    OrdIndexedZSet<Tup2<i64, i64>, Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>>;

type LineValue = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

type Definition = CustomerOrdersLineitemDefinition;

pub use dbsp::trace::merged_index::{OwnerExpansions, OwnerReads, SessionReads, SourceSnapshot};

/// The driving deltas of one transaction, `ΔC`, `ΔO`, and `ΔL`: the batches
/// that `build_deltas` made from `Dlt`'s decoded entries, indexed by the joins'
/// keys. Every row carries its trie keys.
pub struct DrivingDeltas {
    pub customers: CustomerByCustkeyVector,
    pub orders: OrdersByCustkeyVector,
    pub lines: LineitemByCustkeyOrderkeyVector,
}

/// What [`Q3State::collect`] hands the driver.
pub struct Collection {
    /// Q3's driving deltas, for the view circuit's input handles. They leave
    /// `Q3State` here, once per transaction: collecting again errors.
    pub driving: DrivingDeltas,
    /// Q12's driving deltas, `ΔO` and `ΔL`, which leave the same way.
    pub q12: Q12DrivingDeltas,
    /// The time spent preparing the driving deltas (the capture of `Dlt`, and
    /// the build of `ΔC`, `ΔO`, and `ΔL` from its decoded entries after the
    /// scan), which the harness books as the preparation of the view's
    /// transaction delta, apart from the scan.
    pub delta_preparation: Duration,
}

// ---- The four reader definitions: the static part of each partner read ----

/// `C⁺`: the customers after the transaction, driven by `ΔO`. A path read of
/// the Customer stream at `custkey`.
pub struct CustomersAfter;

impl ReaderDefinition for CustomersAfter {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = Tup1<SqlString>;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = Tup3<i64, Date, i32>;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_CUSTOMER_BY_CUSTKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (Key::CustomerByCustkey(key), Payload::CustomerByCustkey(payload)) => {
                Ok((Tup1(key.custkey), Tup1(payload.c_mktsegment.clone())))
            }
            other => Err(format!("expected a Customer entry, found {other:?}")),
        }
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_order_by_custkey(key, payload)
    }
}

/// `O⁻`: the orders before the transaction, driven by `ΔC`. A range read of
/// the Orders stream below the customer.
pub struct OrdersBefore;

impl ReaderDefinition for OrdersBefore {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = Tup3<i64, Date, i32>;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = Tup1<SqlString>;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_CUSTOMER_BY_CUSTKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_order_by_custkey(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        CustomersAfter::unfold(key, payload)
    }
}

/// `J⁺`: the joined orders after the transaction, driven by `ΔL`. `J` is not
/// stored: `Q3Query::visit` builds its rows during the scan, from the customer
/// and the order of each requested `(custkey, orderkey)` after the transaction.
/// Those two reads are in the after state; `STATE` below is unused, since the
/// reader stores no partner stream.
pub struct JoinedAfter;

impl ReaderDefinition for JoinedAfter {
    type Index = Definition;
    type Key = Tup2<i64, i64>;
    type Val = Tup3<SqlString, Date, i32>;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = LineValue;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, driven by `ΔJ`. A range read
/// of the Lineitem stream below the order. Its driving delta is a join: only
/// the requests exist, and `Q3Query::visit` computes them.
pub struct LineitemsBefore;

impl ReaderDefinition for LineitemsBefore {
    type Index = Definition;
    type Key = Tup2<i64, i64>;
    type Val = LineValue;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = Tup3<SqlString, Date, i32>;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_line(key, payload)
    }
}

/// A row of a reader's batch, or why the entry is not one.
type Unfolded<K, V> = Result<(K, V), String>;

fn unfold_order_by_custkey(
    key: &Key,
    payload: &Payload,
) -> Unfolded<Tup1<i64>, Tup3<i64, Date, i32>> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup1(key.custkey),
            Tup3(key.orderkey, payload.o_orderdate, payload.o_shippriority),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

fn unfold_line(key: &Key, payload: &Payload) -> Result<(Tup2<i64, i64>, LineValue), String> {
    match (key, payload) {
        (
            Key::LineitemByCustkeyOrderkeyLinenumber(key),
            Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup4(
                key.linenumber,
                payload.l_extendedprice,
                payload.l_discount,
                payload.l_shipdate,
            ),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

// ---- Routing: what J needs beyond the generic reader machinery ----

/// The length of a group prefix: the customer field's tag and value.
const GROUP_WIDTH: usize = 1 + <i64 as OrderedKey>::WIDTH;

/// The customer of a group prefix.
fn custkey_of_group(group: &[u8]) -> Result<i64, String> {
    match group {
        [tag, value @ ..] if *tag == TAG_CUSTKEY => <i64 as OrderedKey>::decode_ordered(value)
            .ok_or_else(|| format!("group prefix {group:?} has a malformed custkey")),
        _ => Err(format!(
            "group prefix {group:?} does not start with the custkey tag"
        )),
    }
}

/// The order of a key below an order node: the customer field, then the
/// orderkey field.
fn orderkey_of(key: &[u8]) -> Result<i64, String> {
    match key.get(GROUP_WIDTH..GROUP_WIDTH + 1 + <i64 as OrderedKey>::WIDTH) {
        Some([tag, value @ ..]) if *tag == TAG_ORDERKEY => {
            <i64 as OrderedKey>::decode_ordered(value)
                .ok_or_else(|| format!("key {key:?} has a malformed orderkey"))
        }
        _ => Err(format!("key {key:?} is not below an order node")),
    }
}

fn segment_of(payload: &Payload) -> Result<SqlString, String> {
    match payload {
        Payload::CustomerByCustkey(payload) => Ok(payload.c_mktsegment.clone()),
        other => Err(format!("expected a Customer payload, found {other:?}")),
    }
}

fn order_day_and_priority(payload: &Payload) -> Result<Tup2<Date, i32>, String> {
    match payload {
        Payload::OrdersByCustkeyOrderkey(payload) => {
            Ok(Tup2(payload.o_orderdate, payload.o_shippriority))
        }
        other => Err(format!("expected an Orders payload, found {other:?}")),
    }
}

/// One touched customer's group as Q3's steps see it.
#[derive(Default)]
struct Group {
    custkey: i64,
    prefix: Vec<u8>,
    /// `ΔC`'s rows of this customer, consolidated: `Dlt`'s values at the
    /// customer's entry, which `Dlt` alone holds. Empty if `Dlt` has none, or if
    /// they cancel in the columns Q3 reads.
    delta_customers: Weighted<Tup1<SqlString>>,
    /// The customer's rows after the transaction (`Old`'s plus `ΔC`'s), when
    /// the customer step needed them: `ΔO` or `ΔL` is in the group. Empty
    /// otherwise, and when the group has no customer entry at all.
    customer_after: Weighted<SqlString>,
}

/// Q3 as one query of COL's scan: the four readers, the three driving deltas,
/// and the steps that compute `J⁺` and `ΔJ`. The deltas are built after the scan.
pub(crate) struct Q3Query {
    customers: Reader<CustomersAfter>,
    orders: Reader<OrdersBefore>,
    joined: Reader<JoinedAfter>,
    lines: Reader<LineitemsBefore>,
    /// `ΔO` of `C⁺`, `ΔC` of `O⁻`, and `ΔL` of `J⁺`. `L⁻`'s is a join, so it has
    /// requests only. The readers keep the requests, not the deltas.
    delta_orders: Delta<CustomersAfter>,
    delta_customers: Delta<OrdersBefore>,
    delta_lines: Delta<JoinedAfter>,
    group: Group,
}

impl Q3Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            customers: Reader::new()?,
            orders: Reader::new()?,
            joined: Reader::new()?,
            lines: Reader::new()?,
            delta_orders: Delta::new()?,
            delta_customers: Delta::new()?,
            delta_lines: Delta::new()?,
            group: Group::default(),
        })
    }

    /// Seals the readers, so that the worker thread can share them, and moves the
    /// driving deltas out, not cloned: no after read shares them. `q12` is the other
    /// query's sealed readers, which the state holds with Q3's.
    pub(crate) fn into_collected(
        self,
        q12: Q12Readers,
    ) -> Result<(CollectedReaders, DrivingDeltas), String> {
        let readers = CollectedReaders {
            customers: self.customers.into_sealed()?,
            orders: self.orders.into_sealed()?,
            joined: self.joined.into_sealed()?,
            lines: self.lines.into_sealed()?,
            q12,
        };
        let driving = DrivingDeltas {
            customers: self.delta_customers.into_batch()?,
            orders: self.delta_orders.into_batch()?,
            lines: self.delta_lines.into_batch()?,
        };
        Ok((readers, driving))
    }

    /// The customer's step, at its entry (of `Old`, of `Dlt`, or both): takes
    /// `ΔC`'s rows from `Dlt`'s values there, and computes the customer's rows
    /// after the transaction (`Old`'s plus `ΔC`'s) if `ΔO` or `ΔL` is in the
    /// group. `C⁺` is an after reader, so `route` gives it the same two parts.
    fn customer(
        &mut self,
        position: &mut Position<'_, '_, CustomerOrdersLineitemDefinition>,
    ) -> Result<(), String> {
        let mut delta_customers: Weighted<Tup1<SqlString>> = Vec::new();
        for (payload, weight) in position.dlt() {
            delta_customers.push((Tup1(segment_of(payload)?), *weight));
        }
        self.group.delta_customers = consolidate(delta_customers)?;

        // `C⁺` requests the group exactly if `ΔO` has a row in it.
        let delta_orders_here = self.customers.requests_mut().has(&self.group.prefix);
        let lines_here = self.joined.requests_mut().has_below(&self.group.prefix);
        if !delta_orders_here && !lines_here {
            return Ok(());
        }

        let mut rows: Weighted<SqlString> = Vec::new();
        for (payload, weight) in &position.decoded()?.old {
            rows.push((segment_of(payload)?, *weight));
        }
        for (Tup1(segment), weight) in &self.group.delta_customers {
            rows.push((segment.clone(), *weight));
        }
        self.group.customer_after = consolidate(rows)?;
        Ok(())
    }

    /// The order step at an order entry (of `Old`, of `Dlt`, or both): builds
    /// `J⁺`'s rows if `ΔL` is at the order, and requests the order's line items
    /// for `L⁻` if `ΔJ` has a row at it. `ΔO`'s rows are `Dlt`'s values at the
    /// entry. Orders arrive in ascending order, each once, and the step does
    /// nothing at an order that neither `ΔL`, `ΔO`, nor `ΔC` touches.
    fn order(
        &mut self,
        position: &mut Position<'_, '_, CustomerOrdersLineitemDefinition>,
    ) -> Result<(), String> {
        let order = orderkey_of(position.key().ok_or("a routed position has a key")?)?;
        let prefix = prefix_custkey_orderkey(self.group.custkey, order);
        let mut delta_here: Weighted<Tup2<Date, i32>> = Vec::new();
        for (payload, weight) in position.dlt() {
            delta_here.push((order_day_and_priority(payload)?, *weight));
        }
        let delta_here = consolidate(delta_here)?;
        let lines_here = self.joined.requests_mut().has(&prefix);
        // `O⁻` requests the customer exactly if `ΔC` has a row in the group, and
        // `O⁻ ⋈ ΔC` then reaches every order of it.
        let customer_delta_here = !self.group.delta_customers.is_empty();
        if !lines_here && !customer_delta_here && delta_here.is_empty() {
            return Ok(());
        }

        let mut order_before: Weighted<Tup2<Date, i32>> = Vec::new();
        if customer_delta_here || lines_here {
            for (payload, weight) in &position.decoded()?.old {
                order_before.push((order_day_and_priority(payload)?, *weight));
            }
        }

        if lines_here {
            // `J⁺`: the customer after, times the order after.
            let order_after = consolidate(
                order_before
                    .iter()
                    .chain(&delta_here)
                    .map(|(value, weight)| (*value, *weight))
                    .collect(),
            )?;
            for (segment, customer_weight) in &self.group.customer_after {
                for (Tup2(date, priority), order_weight) in &order_after {
                    self.joined.push_ordered_row(
                        Tup2(self.group.custkey, order),
                        Tup3(segment.clone(), *date, *priority),
                        multiply_weights(*customer_weight, *order_weight)?,
                    )?;
                }
            }
        }

        // `ΔJ` at the order: `ΔO ⋈ C⁺` plus `O⁻ ⋈ ΔC`. It has a row there only
        // if the two terms do not cancel.
        let mut delta_joined: Weighted<Tup3<SqlString, Date, i32>> = Vec::new();
        for (Tup2(date, priority), delta_weight) in &delta_here {
            for (segment, customer_weight) in &self.group.customer_after {
                delta_joined.push((
                    Tup3(segment.clone(), *date, *priority),
                    multiply_weights(*delta_weight, *customer_weight)?,
                ));
            }
        }
        for (Tup2(date, priority), order_weight) in &order_before {
            for (Tup1(segment), delta_weight) in &self.group.delta_customers {
                delta_joined.push((
                    Tup3(segment.clone(), *date, *priority),
                    multiply_weights(*order_weight, *delta_weight)?,
                ));
            }
        }
        if !consolidate(delta_joined)?.is_empty() {
            self.lines.request(&prefix)?;
        }
        Ok(())
    }
}

impl ColQuery for Q3Query {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<CustomerOrdersLineitemDefinition>> {
        vec![&mut self.customers, &mut self.orders, &mut self.joined]
    }

    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<CustomerOrdersLineitemDefinition>> {
        vec![
            &mut self.delta_orders,
            &mut self.delta_customers,
            &mut self.delta_lines,
        ]
    }

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.group = Group {
            custkey: custkey_of_group(prefix)?,
            prefix: prefix.to_vec(),
            ..Group::default()
        };
        Ok(())
    }

    /// The hook, then the routing of the three stored readers. A line item
    /// needs no step: `J⁺` and `ΔJ` are built at their order.
    fn visit(
        &mut self,
        position: &mut Position<'_, '_, CustomerOrdersLineitemDefinition>,
    ) -> Result<(), String> {
        let stream = *position
            .key()
            .and_then(|key| key.last())
            .ok_or("a routed position has a key")?;
        match stream {
            INDEX_ID_CUSTOMER_BY_CUSTKEY => self.customer(position)?,
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => self.order(position)?,
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => {}
            other => return Err(format!("unknown index stream {other}")),
        }
        let readers: &mut [&mut dyn StoredReader<CustomerOrdersLineitemDefinition>] =
            &mut [&mut self.customers, &mut self.orders, &mut self.lines];
        route(position, readers)
    }
}

// ---- The state of one transaction ----

/// The readers of one transaction, sealed by [`Q3State::collect`]. Nothing
/// in it changes after `collect`, so it is `Sync` and the joins' callbacks
/// share it without a lock.
pub(crate) struct CollectedReaders {
    pub(crate) customers: SealedReader<CustomersAfter>,
    pub(crate) orders: SealedReader<OrdersBefore>,
    pub(crate) joined: SealedReader<JoinedAfter>,
    pub(crate) lines: SealedReader<LineitemsBefore>,
    pub(crate) q12: Q12Readers,
}

/// What one reader did in the last collection, with the view it serves and its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NamedReaderCounts {
    /// `"V3"` or `"V12"`.
    pub view: &'static str,
    /// The reader's name in the delta rules, such as `"C+"` or `"L-"`.
    pub reader: &'static str,
    pub counts: ReaderCounts,
}

/// One externally prepared transaction's index views and readers, shared by
/// the view circuit's source and joins: Q3's part of a COL transaction
/// ([`ColTransaction`]).
///
/// Publish `Old`, the index snapshot before the transaction, and `Dlt`, the
/// run of the transaction's signed index changes, after index maintenance and
/// before the view transaction. [`Self::collect`] then runs COL's scan with Q3
/// as its query: it fills and seals the readers and hands the driver the
/// driving deltas for the circuit's input handles ([`Collection`]), and the
/// joins take the partner reads.
/// Keep the publication unchanged until `DBSPHandle::transaction` or the
/// equivalent multi-step commit has completed, then call [`Self::finish`]: the
/// readers are held until then, since `J` and `V` are separate operators and
/// `V` flushes only after `J` has passed every customer. The caller must
/// restore the index, base state, and the view circuit at the same completed
/// transaction.
///
/// The partner reads can check the contract that every key of the circuit's delta is one of
/// their reader's requests ([`Self::enable_contract_check`]). The check walks the circuit's
/// delta, so it is off by default and the measured driver never enables it; tests and the
/// harness's validation runs do.
///
/// The publication, the sealed readers, and the contract check are the generic
/// `TransactionViews` inside the [`ColTransaction`]; this type adds Q3's
/// readers and steps.
#[derive(Clone)]
pub struct Q3State {
    pub(crate) transaction: ColTransaction<CollectedReaders>,
}

impl Default for Q3State {
    fn default() -> Self {
        Self {
            transaction: ColTransaction::new("Q3"),
        }
    }
}

impl Q3State {
    /// Makes every partner read check its contract (all clones of this state share the
    /// setting): each key of the circuit's delta must be one of its reader's requests, or the
    /// read errors. The check reads the circuit's delta once more, so a measured run must not
    /// enable it.
    pub fn enable_contract_check(&self) {
        self.transaction.views().enable_contract_check();
    }

    pub fn publish(&self, old: SourceSnapshot, dlt: Arc<MergedIndexBatch>) -> Result<(), String> {
        self.transaction.views().publish(old, dlt)
    }

    /// Reads `Dlt` and `Old` once each and fills the readers, which are sealed
    /// and kept until [`Self::finish`]. The index is read here, on the calling
    /// thread under the merged index's read owner, and nowhere else; the
    /// caller binds the runtime's buffer cache to this thread.
    ///
    /// Returns the driving deltas, which leave `Q3State` here, and the time
    /// spent preparing them. A second `collect` of one publication errors.
    pub fn collect(&self, pass: Pass) -> Result<Collection, String> {
        let views = self.views()?;
        let (collected, driver_reads, driver_expansions) = measure_collection(|| {
            let mut q3 = Q3Query::new()?;
            let mut q12 = Q12Query::new()?;
            let scanned = self.transaction.scan(pass, &mut [&mut q3, &mut q12])?;
            let (q12_readers, q12_driving) = q12.into_collected()?;
            let (readers, driving) = q3.into_collected(q12_readers)?;
            Ok::<_, String>((readers, driving, q12_driving, scanned))
        });
        let (readers, driving, q12_driving, scanned) = collected?;

        views.set_collected(
            readers,
            SessionReads::new(scanned.counts, driver_reads, driver_expansions),
        )?;
        Ok(Collection {
            driving,
            q12: q12_driving,
            delta_preparation: scanned.delta_preparation,
        })
    }

    /// What each reader of the collected transaction did, per view: the requests it ended with,
    /// the entries it kept, and the values it took from decoded payloads. Errors before the
    /// collection. Read it before [`Self::finish`], which releases the readers.
    pub fn reader_counts(&self) -> Result<Vec<NamedReaderCounts>, String> {
        let views = self.views()?;
        let readers = views.collected()?;
        let named = |view, reader, counts| NamedReaderCounts {
            view,
            reader,
            counts,
        };
        Ok(vec![
            named("V3", "C+", readers.customers.counts()),
            named("V3", "O-", readers.orders.counts()),
            named("V3", "J+", readers.joined.counts()),
            named("V3", "L-", readers.lines.counts()),
            named("V12", "O+", readers.q12.orders.counts()),
            named("V12", "L-", readers.q12.lines.counts()),
        ])
    }

    /// Release the readers and published handles after all transaction
    /// consumers finish, and return what collecting them read from the index
    /// (nothing, if the transaction never collected).
    pub fn finish(&self) -> Result<SessionReads, String> {
        self.transaction.views().finish()
    }

    /// The published `Old` snapshot.
    pub fn old(&self) -> Result<SourceSnapshot, String> {
        Ok(self.views()?.old.clone())
    }

    /// The published `Dlt` run.
    pub fn dlt(&self) -> Result<Arc<MergedIndexBatch>, String> {
        Ok(self.views()?.dlt.clone())
    }

    pub(crate) fn views(&self) -> Result<Arc<Published<CollectedReaders>>, String> {
        self.transaction.views().published()
    }

    /// `C⁺`: the customers after the transaction, driven by `ΔO`: for each
    /// customer of `ΔO`, `Old`'s row and `ΔC`'s rows, consolidated.
    pub fn customers_after(
        &self,
        delta: &SpineSnapshot<OrdersByCustkeyVector>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.customers,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "C⁺",
        )
    }

    /// `O⁻`: the orders before the transaction, driven by `ΔC`: every order
    /// of each customer of `ΔC`.
    pub fn orders_before(
        &self,
        delta: &SpineSnapshot<CustomerByCustkeyVector>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.orders,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "O⁻",
        )
    }

    /// `J⁺`: the joined orders at the requested `(custkey, orderkey)` nodes
    /// after the transaction, driven by `ΔL`. `J` is not stored: the hook built
    /// the rows during the scan, from the customer after times the order after.
    pub fn joined_orders_after(
        &self,
        delta: &SpineSnapshot<LineitemByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String> {
        self.transaction
            .views()
            .partner(|readers| &readers.joined, delta, order_request, "J⁺")
    }

    /// `L⁻`: the line items before the transaction, driven by `ΔJ`: every
    /// line item of each order that `ΔJ` has a row at.
    pub fn lineitems_before(
        &self,
        delta: &SpineSnapshot<JoinedByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String> {
        self.transaction
            .views()
            .partner(|readers| &readers.lines, delta, order_request, "L⁻")
    }
}

/// The request prefix of an order node, and its description for errors.
fn order_request(&Tup2(customer, order): &Tup2<i64, i64>) -> (Vec<u8>, String) {
    (
        prefix_custkey_orderkey(customer, order),
        format!("order ({customer}, {order})"),
    )
}

/// `J = O ⋈ C` on `custkey`, with both historical operands read from the
/// collected readers. `J`'s rows are indexed by `(custkey, orderkey)`, the node
/// at which `V` reads them.
pub fn join_orders_customers<F, It>(
    orders: &Stream<RootCircuit, OrdersByCustkeyVector>,
    customers: &Stream<RootCircuit, CustomerByCustkeyVector>,
    state: Q3State,
    join: F,
) -> Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>
where
    F: Fn(&Tup1<i64>, &Tup3<i64, Date, i32>, &Tup1<SqlString>) -> It + Clone + 'static,
    It: IntoIterator<Item = (Tup2<i64, i64>, Tup3<SqlString, Date, i32>)> + 'static,
{
    let before = state.clone();
    orders.join_index_with_snapshot_readers(
        customers,
        move |delta| {
            state
                .customers_after(delta)
                .expect("Q3 C+ reconstruction failed")
        },
        move |delta| {
            before
                .orders_before(delta)
                .expect("Q3 O- reconstruction failed")
        },
        join,
    )
}

/// `V = L ⋈ J` on `(custkey, orderkey)`, preserving the native delta formula.
pub fn join_lineitems_orders<F, OV>(
    lines: &Stream<RootCircuit, LineitemByCustkeyOrderkeyVector>,
    orders: &Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>,
    state: Q3State,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(
            &Tup2<i64, i64>,
            &Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>,
            &Tup3<SqlString, Date, i32>,
        ) -> OV
        + Clone
        + 'static,
{
    let before = state.clone();
    lines.join_with_snapshot_readers(
        orders,
        move |delta| {
            state
                .joined_orders_after(delta)
                .expect("Q3 J+ reconstruction failed")
        },
        move |delta| {
            before
                .lineitems_before(delta)
                .expect("Q3 L- reconstruction failed")
        },
        join,
    )
}

#[cfg(test)]
mod tests;
