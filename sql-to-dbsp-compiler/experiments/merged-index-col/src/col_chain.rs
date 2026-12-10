//! The chain `C ⋈ O ⋈ L` of a COL query, as a reusable piece of its hook.
//!
//! Q3, and the queries that follow it (Q5, Q7, Q8, Q10), maintain a view over the chain
//! `Customer ⋈ Orders ⋈ Lineitem` as two joins, `J = O ⋈ C` and `V = L ⋈ J`. Their delta rules
//! need four partner reads, `C⁺`, `O⁻`, `J⁺`, and `L⁻`, and two of them are not stored rows:
//! `J⁺` is built during the scan, and `L⁻` is requested by `ΔJ`, which the scan computes as a
//! request set. [`ColumnChain`] holds those four readers, their three driving deltas, and the
//! customer and order steps that build `J⁺` and `ΔJ`. The generic routing has no notion of a
//! join, so a query's hook ([`ColQuery::visit`](crate::col_transaction::ColQuery::visit)) calls
//! [`ColumnChain::steps`] and then routes the readers of its own.
//!
//! The chain differs between queries only in the columns it projects and in a predicate on the
//! line items, so a query supplies one [`ChainColumns`]. Q3 is [`crate::q3::Q3Columns`]: its own
//! columns and no predicate. A predicate σ on a line item (such as Q10's `l_returnflag = 'R'`)
//! gates the requests that `J⁺` makes, as Q12's `requests_row` gates `O⁺`'s: a line that fails σ
//! asks for no order, because a join below which σ drops it never probes the partner. `L⁻` keeps
//! every line of a requested order, since the circuit applies σ to the partner line itself.
//!
//! Terms over intermediate results stay hand-written in a query's hook (decision of 2026-12-07
//! in `decisions.md`), so this module is a piece of the hook and adds no scan machinery.

use std::marker::PhantomData;

use dbsp::{
    trace::merged_index::{
        consolidate, multiply_weights, DeltaReader, DeltaSink, DrivingDelta, OrderedKey,
        PartnerState, Position, Reader, ReaderDefinition, SealedReader, StoredReader, Weighted,
    },
    utils::{Tup1, Tup2},
    DBData, OrdIndexedZSet,
};

use crate::{
    prefix_custkey_orderkey, CustomerByCustkeyPayload,
    CustomerOrdersLineitemDefinition as Definition, Key, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyPayload, Payload,
    INDEX_ID_CUSTOMER_BY_CUSTKEY, INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
    INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY, TAG_CUSTKEY, TAG_ORDERKEY,
};

/// What one query's chain `C ⋈ O ⋈ L` projects from each table, and which lines it keeps.
///
/// The five types are the rows of the readers: `C⁺` and `L⁻` store a customer and a line, `O⁻`
/// stores an order row (the order's key and columns), and `J⁺` stores a joined order. Each is
/// what the query's circuit reads, so a query chooses them to be the types of its own joins.
pub trait ChainColumns: 'static {
    /// The customer's projected columns: the value of `C⁺`, and the driving value of `O⁻`.
    type Customer: DBData;
    /// The order's projected columns after its keys, which `J` joins to a customer.
    type Order: DBData;
    /// An order as a row of `O⁻` and of `ΔO`: its `orderkey` and its [`Order`](Self::Order).
    type OrderRow: DBData;
    /// A line item's projected columns: the value of `L⁻` and of `ΔL`. A line's value starts
    /// with its line number, so that the rows of one order stay strictly ascending.
    type Line: DBData;
    /// A row of `J = O ⋈ C`, at its `(custkey, orderkey)`: the value of `J⁺`, and the driving
    /// value of `L⁻`.
    type Joined: DBData;

    /// Whether [`line_passes`](Self::line_passes) can say no. A query with no line predicate
    /// leaves it `false`, so the capture unfolds no `ΔL` row for `J⁺`.
    const FILTERS_LINES: bool = false;

    /// The customer's columns.
    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer;

    /// The order's columns after its keys.
    fn order(payload: &OrdersByCustkeyOrderkeyPayload) -> Self::Order;

    /// The row of `O⁻` and `ΔO` that holds this order.
    fn order_row(orderkey: i64, order: &Self::Order) -> Self::OrderRow;

    /// The line item's columns.
    fn line(
        key: &LineitemByCustkeyOrderkeyLinenumberKey,
        payload: &LineitemByCustkeyOrderkeyLinenumberPayload,
    ) -> Self::Line;

    /// The row of `J` for a customer and one of its orders.
    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined;

    /// The line predicate σ: whether a line of `ΔL` makes `J⁺` request its order. The default
    /// keeps every line. Set [`FILTERS_LINES`](Self::FILTERS_LINES) when overriding.
    fn line_passes(_line: &Self::Line) -> bool {
        true
    }
}

// ---- The four reader definitions of a chain ----

/// `C⁺`: the customers after the transaction, driven by `ΔO`. A path read of the Customer
/// stream at `custkey`.
pub struct CustomersAfter<S>(PhantomData<fn() -> S>);

impl<S: ChainColumns> ReaderDefinition for CustomersAfter<S> {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = S::Customer;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = S::OrderRow;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_CUSTOMER_BY_CUSTKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (Key::CustomerByCustkey(key), Payload::CustomerByCustkey(payload)) => {
                Ok((Tup1(key.custkey), S::customer(payload)))
            }
            other => Err(format!("expected a Customer entry, found {other:?}")),
        }
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_order_by_custkey::<S>(key, payload)
    }
}

/// `O⁻`: the orders before the transaction, driven by `ΔC`. A range read of the Orders stream
/// below the customer.
pub struct OrdersBefore<S>(PhantomData<fn() -> S>);

impl<S: ChainColumns> ReaderDefinition for OrdersBefore<S> {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = S::OrderRow;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = S::Customer;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_CUSTOMER_BY_CUSTKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_order_by_custkey::<S>(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        CustomersAfter::<S>::unfold(key, payload)
    }
}

/// `J⁺`: the joined orders after the transaction, driven by `ΔL`. `J` is not stored:
/// [`ColumnChain::steps`] builds its rows during the scan, from the customer and the order of
/// each requested `(custkey, orderkey)` after the transaction. `STATE` below is unused, since
/// the reader stores no partner stream. A line that fails the query's σ makes no request.
pub struct JoinedAfter<S>(PhantomData<fn() -> S>);

impl<S: ChainColumns> ReaderDefinition for JoinedAfter<S> {
    type Index = Definition;
    type Key = Tup2<i64, i64>;
    type Val = S::Joined;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = S::Line;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = S::FILTERS_LINES;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        S::line_passes(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line::<S>(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, driven by `ΔJ`. A range read of the Lineitem
/// stream below the order. Its driving delta is a join: only the requests exist, and
/// [`ColumnChain::steps`] computes them. It keeps every line of a requested order, σ included.
pub struct LinesBefore<S>(PhantomData<fn() -> S>);

impl<S: ChainColumns> ReaderDefinition for LinesBefore<S> {
    type Index = Definition;
    type Key = Tup2<i64, i64>;
    type Val = S::Line;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = S::Joined;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_line::<S>(key, payload)
    }
}

fn unfold_order_by_custkey<S: ChainColumns>(
    key: &Key,
    payload: &Payload,
) -> Result<(Tup1<i64>, S::OrderRow), String> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup1(key.custkey),
            S::order_row(key.orderkey, &S::order(payload)),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

fn unfold_line<S: ChainColumns>(
    key: &Key,
    payload: &Payload,
) -> Result<(Tup2<i64, i64>, S::Line), String> {
    match (key, payload) {
        (
            Key::LineitemByCustkeyOrderkeyLinenumber(key),
            Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
        ) => Ok((Tup2(key.custkey, key.orderkey), S::line(key, payload))),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

// ---- The steps: what `J⁺` and `ΔJ` need beyond the generic reader machinery ----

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

/// The order of a key below an order node: the customer field, then the orderkey field.
fn orderkey_of(key: &[u8]) -> Result<i64, String> {
    match key.get(GROUP_WIDTH..GROUP_WIDTH + 1 + <i64 as OrderedKey>::WIDTH) {
        Some([tag, value @ ..]) if *tag == TAG_ORDERKEY => {
            <i64 as OrderedKey>::decode_ordered(value)
                .ok_or_else(|| format!("key {key:?} has a malformed orderkey"))
        }
        _ => Err(format!("key {key:?} is not below an order node")),
    }
}

fn customer_columns<S: ChainColumns>(payload: &Payload) -> Result<S::Customer, String> {
    match payload {
        Payload::CustomerByCustkey(payload) => Ok(S::customer(payload)),
        other => Err(format!("expected a Customer payload, found {other:?}")),
    }
}

fn order_columns<S: ChainColumns>(payload: &Payload) -> Result<S::Order, String> {
    match payload {
        Payload::OrdersByCustkeyOrderkey(payload) => Ok(S::order(payload)),
        other => Err(format!("expected an Orders payload, found {other:?}")),
    }
}

/// One touched customer's group as the chain's steps see it.
struct Group<S: ChainColumns> {
    custkey: i64,
    prefix: Vec<u8>,
    /// `ΔC`'s rows of this customer, consolidated: `Dlt`'s values at the customer's entry,
    /// which `Dlt` alone holds. Empty if `Dlt` has none, or if they cancel in the columns the
    /// query reads.
    delta_customers: Weighted<S::Customer>,
    /// The customer's rows after the transaction (`Old`'s plus `ΔC`'s), when the customer step
    /// needed them: `ΔO` or `ΔL` is in the group. Empty otherwise, and when the group has no
    /// customer entry at all.
    customer_after: Weighted<S::Customer>,
}

impl<S: ChainColumns> Group<S> {
    fn empty() -> Self {
        Self {
            custkey: 0,
            prefix: Vec::new(),
            delta_customers: Vec::new(),
            customer_after: Vec::new(),
        }
    }
}

type Delta<R> = dbsp::trace::merged_index::Delta<R>;

/// The chain's four readers and three driving deltas, and the steps that fill `J⁺` and the
/// requests of `L⁻`. The readers are public so that a query can route them with its own.
pub struct ColumnChain<S: ChainColumns> {
    pub customers: Reader<CustomersAfter<S>>,
    pub orders: Reader<OrdersBefore<S>>,
    pub joined: Reader<JoinedAfter<S>>,
    pub lines: Reader<LinesBefore<S>>,
    /// `ΔO` of `C⁺`, `ΔC` of `O⁻`, and `ΔL` of `J⁺`. `L⁻`'s is a join, so it has requests only.
    /// The readers keep the requests, not the deltas.
    pub delta_orders: Delta<CustomersAfter<S>>,
    pub delta_customers: Delta<OrdersBefore<S>>,
    pub delta_lines: Delta<JoinedAfter<S>>,
    group: Group<S>,
}

/// The chain's readers once the scan is over, sealed so that the joins share them.
pub struct ChainReaders<S: ChainColumns> {
    pub customers: SealedReader<CustomersAfter<S>>,
    pub orders: SealedReader<OrdersBefore<S>>,
    pub joined: SealedReader<JoinedAfter<S>>,
    pub lines: SealedReader<LinesBefore<S>>,
}

/// The chain's driving deltas `ΔC`, `ΔO`, and `ΔL`, which the build made from `Dlt`.
pub struct ChainDeltas<S: ChainColumns> {
    pub customers: OrdIndexedZSet<Tup1<i64>, S::Customer>,
    pub orders: OrdIndexedZSet<Tup1<i64>, S::OrderRow>,
    pub lines: OrdIndexedZSet<Tup2<i64, i64>, S::Line>,
}

impl<S: ChainColumns> ColumnChain<S> {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            customers: Reader::new()?,
            orders: Reader::new()?,
            joined: Reader::new()?,
            lines: Reader::new()?,
            delta_orders: Delta::new()?,
            delta_customers: Delta::new()?,
            delta_lines: Delta::new()?,
            group: Group::empty(),
        })
    }

    /// The readers that note requests in the capture of `Dlt`. `L⁻` has none: its requests
    /// come from [`steps`](Self::steps).
    pub fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.customers, &mut self.orders, &mut self.joined]
    }

    /// The driving deltas that the build after the scan fills.
    pub fn delta_sinks(&mut self) -> Vec<&mut dyn DeltaSink<Definition>> {
        vec![
            &mut self.delta_orders,
            &mut self.delta_customers,
            &mut self.delta_lines,
        ]
    }

    /// The readers of stored rows, which the routing fills: `C⁺`, `O⁻`, and `L⁻`. `J⁺` has no
    /// stored rows.
    pub fn stored_readers(&mut self) -> [&mut dyn StoredReader<Definition>; 3] {
        [&mut self.customers, &mut self.orders, &mut self.lines]
    }

    /// A touched group begins.
    pub fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.group = Group {
            custkey: custkey_of_group(prefix)?,
            prefix: prefix.to_vec(),
            ..Group::empty()
        };
        Ok(())
    }

    /// The steps at one position, before the readers route it: the customer step at a customer,
    /// the order step at an order, and nothing at a line item, where `J⁺` and `ΔJ` have been
    /// built already.
    pub fn steps(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let stream = *position
            .key()
            .and_then(|key| key.last())
            .ok_or("a routed position has a key")?;
        match stream {
            INDEX_ID_CUSTOMER_BY_CUSTKEY => self.customer(position),
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => self.order(position),
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => Ok(()),
            other => Err(format!("unknown index stream {other}")),
        }
    }

    /// Seals the readers, so that the worker thread can share them, and moves the driving
    /// deltas out, not cloned: no after read shares them.
    pub fn into_collected(self) -> Result<(ChainReaders<S>, ChainDeltas<S>), String> {
        let readers = ChainReaders {
            customers: self.customers.into_sealed()?,
            orders: self.orders.into_sealed()?,
            joined: self.joined.into_sealed()?,
            lines: self.lines.into_sealed()?,
        };
        let deltas = ChainDeltas {
            customers: self.delta_customers.into_batch()?,
            orders: self.delta_orders.into_batch()?,
            lines: self.delta_lines.into_batch()?,
        };
        Ok((readers, deltas))
    }

    /// The customer's step, at its entry (of `Old`, of `Dlt`, or both): takes `ΔC`'s rows from
    /// `Dlt`'s values there, and computes the customer's rows after the transaction (`Old`'s
    /// plus `ΔC`'s) if `ΔO` or `ΔL` is in the group. `C⁺` is an after reader, so `route` gives
    /// it the same two parts.
    fn customer(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let mut delta_customers: Weighted<S::Customer> = Vec::new();
        for (payload, weight) in position.dlt() {
            delta_customers.push((customer_columns::<S>(payload)?, *weight));
        }
        self.group.delta_customers = consolidate(delta_customers)?;

        // `C⁺` requests the group exactly if `ΔO` has a row in it.
        let delta_orders_here = self.customers.requests_mut().has(&self.group.prefix);
        let lines_here = self.joined.requests_mut().has_below(&self.group.prefix);
        if !delta_orders_here && !lines_here {
            return Ok(());
        }

        let mut rows: Weighted<S::Customer> = Vec::new();
        for (payload, weight) in &position.decoded()?.old {
            rows.push((customer_columns::<S>(payload)?, *weight));
        }
        for (customer, weight) in &self.group.delta_customers {
            rows.push((customer.clone(), *weight));
        }
        self.group.customer_after = consolidate(rows)?;
        Ok(())
    }

    /// The order step at an order entry (of `Old`, of `Dlt`, or both): builds `J⁺`'s rows if
    /// `ΔL` is at the order, and requests the order's line items for `L⁻` if `ΔJ` has a row at
    /// it. `ΔO`'s rows are `Dlt`'s values at the entry. Orders arrive in ascending order, each
    /// once, and the step does nothing at an order that neither `ΔL`, `ΔO`, nor `ΔC` touches.
    fn order(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let order = orderkey_of(position.key().ok_or("a routed position has a key")?)?;
        let prefix = prefix_custkey_orderkey(self.group.custkey, order);
        let mut delta_here: Weighted<S::Order> = Vec::new();
        for (payload, weight) in position.dlt() {
            delta_here.push((order_columns::<S>(payload)?, *weight));
        }
        let delta_here = consolidate(delta_here)?;
        let lines_here = self.joined.requests_mut().has(&prefix);
        // `O⁻` requests the customer exactly if `ΔC` has a row in the group, and
        // `O⁻ ⋈ ΔC` then reaches every order of it.
        let customer_delta_here = !self.group.delta_customers.is_empty();
        if !lines_here && !customer_delta_here && delta_here.is_empty() {
            return Ok(());
        }

        let mut order_before: Weighted<S::Order> = Vec::new();
        if customer_delta_here || lines_here {
            for (payload, weight) in &position.decoded()?.old {
                order_before.push((order_columns::<S>(payload)?, *weight));
            }
        }

        if lines_here {
            // `J⁺`: the customer after, times the order after.
            let order_after = consolidate(
                order_before
                    .iter()
                    .chain(&delta_here)
                    .map(|(value, weight)| (value.clone(), *weight))
                    .collect(),
            )?;
            for (customer, customer_weight) in &self.group.customer_after {
                for (order_value, order_weight) in &order_after {
                    self.joined.push_ordered_row(
                        Tup2(self.group.custkey, order),
                        S::joined(customer, order_value),
                        multiply_weights(*customer_weight, *order_weight)?,
                    )?;
                }
            }
        }

        // `ΔJ` at the order: `ΔO ⋈ C⁺` plus `O⁻ ⋈ ΔC`. It has a row there only if the two terms
        // do not cancel.
        let mut delta_joined: Weighted<S::Joined> = Vec::new();
        for (order_value, delta_weight) in &delta_here {
            for (customer, customer_weight) in &self.group.customer_after {
                delta_joined.push((
                    S::joined(customer, order_value),
                    multiply_weights(*delta_weight, *customer_weight)?,
                ));
            }
        }
        for (order_value, order_weight) in &order_before {
            for (customer, delta_weight) in &self.group.delta_customers {
                delta_joined.push((
                    S::joined(customer, order_value),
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

#[cfg(test)]
mod tests;
