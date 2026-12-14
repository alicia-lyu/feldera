//! The Q3 view circuit, written by hand to meet the two assumptions of buffered
//! execution (`docs/design/merged-index/shared-traversal.md`).
//!
//! The view is `V3 = Customer ⋈ Orders ⋈ Lineitem`, maintained as two joins:
//!
//! * `J = O ⋈ C` on `(custkey)`. `J`'s rows are indexed by `(custkey,
//!   orderkey)`, the node at which `V3` reads them.
//! * `V3 = L ⋈ J` on `(custkey, orderkey)`.
//!
//! **(A1) Join keys on the trie.** Each join's key is a trie node and a prefix
//! of its inputs' sort keys. The inputs are keyed by their full trie paths, which
//! each input row carries: `C` by `(custkey)`, `O` by `(custkey, orderkey)`, and
//! `L` by `(custkey, orderkey, linenumber)`. A line item carries its customer, and
//! `J` keeps `(custkey, orderkey)`.
//!
//! **(A2) Complete deltas.** The inputs are the transaction's `Dlt`: the driver sets the
//! readers' `Dlt` batches (the `driving` field that [`ColViews::collect`] returns) into three input handles of
//! DBSP's `Input` operator, as native mode feeds its own, every row at its full trie path. The joins are the
//! snapshot-reader joins of `merged_index_col::q3`, so the four partner reads are
//! `C⁺`, `O⁻`, `J⁺`, and `L⁻`; only their keys differ from the generated circuit's.
//!
//! `V3`'s output columns and JSON match the generated circuit's (`q3.sql`).
//!
//! The same circuit maintains Q12's view `V12 = Orders ⋈ σ(Lineitem)` from the same scan: one
//! join of `ΔL` and `ΔO` on `(custkey, orderkey)`, with `O⁺` and `L⁻` read from the index
//! (`merged_index_col::q12`). σ, Q12's predicate that uses no substitution parameter, is applied
//! below that join. `V12` has no customer column, so an order that only changes customer nets to
//! zero. `V12`'s columns and JSON match the generated circuit's (`q3.sql`).
//!
//! The same circuit maintains Q4's view `V4`, the orders that have a late line
//! (`merged_index_col::q4`), as the native plan does: the late lines are weighed and aggregated
//! per order, and the aggregate's change joins `ΔO` and `O⁺`. The aggregate is DBSP's own, with
//! its input and output integrals read from the index. `V4`'s columns and JSON match the
//! generated circuit's (`q3.sql`).
//!
//! The operators that read the index (the four snapshot-reader joins and `V4`'s aggregate) are
//! built inside one named DBSP region, [`TRIE_PIPELINE_REGION`]. The region groups nodes for the
//! graph profile only, and does not change evaluation. It marks the boundary below which no
//! operator keeps a trace of its own: the driver's guard checks that no trace lies inside it
//! (`col-ivm/src/main.rs`, `traces_by_region`). A view that later needs stock operators
//! (their own ordinary traces) builds them outside the region, above a sort boundary.
//!
//! The circuit maintains a build-time set of these views ([`VIEWS`], user decision of 2026-12-14),
//! selected by the Cargo features `view-v3`, `view-v12` and `view-v4` (all on by default). A view
//! outside the set has no input handle, no join and no catalog entry, and the state the circuit
//! is built with ([`ColViews`]) must scan the same set. All the code compiles under every set; the
//! features decide only which views [`view`] builds.
//!
//! There is no `ERROR_VIEW`.

use dbsp::{
    circuit::{Circuit, RootCircuit},
    utils::{Tup2, Tup3, Tup5, Tup9},
    Error, InputHandle, OrdZSet, Stream,
};
use dbsp_adapters::Catalog;
use feldera_sqllib::{Date, SqlDecimal, SqlString, Variant};
use feldera_types::{deserialize_table_record, serialize_table_record};
use merged_index_col::{
    col_views::{ColView, ColViews, ViewSet},
    q12::{self, OrderPriorityByNodeVector, Q12DrivingDeltas, Q12LineitemVector},
    q3::{
        join_lineitems_orders, join_orders_customers, CustomerByCustkeyVector, DrivingDeltas,
        LineitemByCustkeyOrderkeyVector, OrdersByCustkeyVector,
    },
    q4::{self, OrdersVector, Q4DrivingDeltas, Q4LineitemVector},
};

#[cfg(not(any(feature = "view-v3", feature = "view-v12", feature = "view-v4")))]
compile_error!(
    "the circuit maintains at least one view: enable `view-v3`, `view-v12` or `view-v4`"
);

/// The views this build of the circuit maintains, from its Cargo features. The driver forwards
/// its own features here, and the state that [`view`] receives must hold exactly this set.
pub const VIEWS: ViewSet = ViewSet::NONE
    .with(ColView::V3, cfg!(feature = "view-v3"))
    .with(ColView::V12, cfg!(feature = "view-v12"))
    .with(ColView::V4, cfg!(feature = "view-v4"));

/// The name of the circuit region that holds the trie pipeline, the operators that read the index
/// through the scan session. It is the `label` of one cluster in the graph profile.
pub const TRIE_PIPELINE_REGION: &str = "trie_pipeline";

/// A row of `V3`: `(c_custkey, c_mktsegment, o_orderkey, o_orderdate,
/// o_shippriority, l_linenumber, l_extendedprice, l_discount, l_shipdate)`.
pub type ViewTuple =
    Tup9<i64, SqlString, i64, Date, i32, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// A row of `V12`: `(o_orderkey, l_linenumber, o_orderpriority, l_shipmode, l_receiptdate)`.
pub type ViewTuple12 = Tup5<i64, i32, SqlString, SqlString, Date>;

/// A row of `V4`: `(o_orderkey, o_orderdate, o_orderpriority)`.
pub type ViewTuple4 = Tup3<i64, Date, SqlString>;

/// Q3's input handles, which `V3` has and the other views do not.
#[derive(Clone)]
pub struct Q3Inputs {
    pub customers: InputHandle<CustomerByCustkeyVector>,
    pub orders: InputHandle<OrdersByCustkeyVector>,
    pub lines: InputHandle<LineitemByCustkeyOrderkeyVector>,
}

/// Q12's input handles.
#[derive(Clone)]
pub struct Q12Inputs {
    /// Q12's `ΔO`, driving its `L⁻`.
    pub orders: InputHandle<OrderPriorityByNodeVector>,
    /// Q12's `ΔL`, driving its `O⁺`.
    pub lines: InputHandle<Q12LineitemVector>,
}

/// Q4's input handles.
#[derive(Clone)]
pub struct Q4Inputs {
    /// Q4's `ΔO`, which drives `D⁻`'s read of the join.
    pub orders: InputHandle<OrdersVector>,
    /// Q4's `ΔL`, whose late lines drive the aggregate.
    pub lines: InputHandle<Q4LineitemVector>,
}

/// The circuit's input handles, one group per view of [`VIEWS`]: Q3's three driving deltas,
/// Q12's two, and Q4's two. Each takes one whole driving delta, already indexed by its join key,
/// a prefix of its trie path. The group of a view outside the set is `None`.
#[derive(Clone)]
pub struct TrieInputs {
    pub q3: Option<Q3Inputs>,
    pub q12: Option<Q12Inputs>,
    pub q4: Option<Q4Inputs>,
}

impl TrieInputs {
    /// Hands one transaction's driving deltas to the circuit's one worker. `Input` emits them
    /// on the transaction's next step. The deltas of a view outside the set (which
    /// [`ColViews::collect`] leaves empty) are dropped.
    pub fn set(&self, deltas: DrivingDeltas, q12: Q12DrivingDeltas, q4: Q4DrivingDeltas) {
        if let Some(inputs) = &self.q3 {
            inputs.customers.set_for_worker(0, deltas.customers);
            inputs.orders.set_for_worker(0, deltas.orders);
            inputs.lines.set_for_worker(0, deltas.lines);
        }
        if let Some(inputs) = &self.q12 {
            inputs.orders.set_for_worker(0, q12.orders);
            inputs.lines.set_for_worker(0, q12.lines);
        }
        if let Some(inputs) = &self.q4 {
            inputs.orders.set_for_worker(0, q4.orders);
            inputs.lines.set_for_worker(0, q4.lines);
        }
    }
}

/// The circuit's views of [`VIEWS`]; the stream of a view outside the set is `None`.
pub struct Views {
    pub v3: Option<Stream<RootCircuit, OrdZSet<ViewTuple>>>,
    pub v12: Option<Stream<RootCircuit, OrdZSet<ViewTuple12>>>,
    pub v4: Option<Stream<RootCircuit, OrdZSet<ViewTuple4>>>,
}

/// Builds the joins of the views in [`VIEWS`] in `circuit` and returns their input handles and
/// streams. `state` must scan exactly that set, or a join would read a part nobody collected.
pub fn view(circuit: &mut RootCircuit, state: ColViews) -> (TrieInputs, Views) {
    assert_eq!(
        state.view_set(),
        VIEWS,
        "the circuit and the COL state maintain different sets of views"
    );
    // A view's inputs, each a stream for the joins and the handle for the driver.
    let q3_streams = VIEWS.contains(ColView::V3).then(|| {
        (
            circuit.add_input_stream::<CustomerByCustkeyVector>(),
            circuit.add_input_stream::<OrdersByCustkeyVector>(),
            circuit.add_input_stream::<LineitemByCustkeyOrderkeyVector>(),
        )
    });
    let q12_streams = VIEWS.contains(ColView::V12).then(|| {
        (
            circuit.add_input_stream::<OrderPriorityByNodeVector>(),
            circuit.add_input_stream::<Q12LineitemVector>(),
        )
    });
    let q4_streams = VIEWS.contains(ColView::V4).then(|| {
        (
            circuit.add_input_stream::<OrdersVector>(),
            circuit.add_input_stream::<Q4LineitemVector>(),
        )
    });

    // Every operator that reads the index sits in one region, so a driver can tell the
    // pipeline from operators above a sort boundary, which keep their own ordinary traces.
    let (v3, v12, v4) = circuit.region(TRIE_PIPELINE_REGION, || {
        // `J` keeps `(custkey, orderkey)`: the node at which `V3` reads it.
        let joined =
            q3_streams
                .as_ref()
                .map(|((customers_by_custkey, _), (orders_by_custkey, _), _)| {
                    join_orders_customers(
                        orders_by_custkey,
                        customers_by_custkey,
                        state.clone(),
                        |custkey, order, customer| {
                            Some((
                                Tup2::new(custkey.0, order.0),
                                Tup3::new(customer.0.clone(), order.1, order.2),
                            ))
                        },
                    )
                });
        let v12 = q12_streams
            .as_ref()
            .map(|((orders_by_node, _), (lines_by_node, _))| {
                q12::join_lineitems_orders(
                    lines_by_node,
                    orders_by_node,
                    state.clone(),
                    |node, line, order| -> ViewTuple12 {
                        Tup5::new(node.1, line.0, order.0.clone(), line.4.clone(), line.3)
                    },
                )
            });
        let v4 = q4_streams
            .as_ref()
            .map(|((orders_by_node, _), (lines_by_node, _))| {
                q4::view_v4(
                    lines_by_node,
                    orders_by_node,
                    state.clone(),
                    |node, order| -> ViewTuple4 { Tup3::new(node.1, order.0, order.1.clone()) },
                )
            });
        let v3 = q3_streams.as_ref().zip(joined.as_ref()).map(
            |((_, _, (lines_by_order, _)), joined)| {
                join_lineitems_orders(
                    lines_by_order,
                    joined,
                    state,
                    |node, line, order| -> ViewTuple {
                        Tup9::new(
                            node.0,
                            order.0.clone(),
                            node.1,
                            order.1,
                            order.2,
                            line.0,
                            line.1,
                            line.2,
                            line.3,
                        )
                    },
                )
            },
        );
        (v3, v12, v4)
    });
    let inputs = TrieInputs {
        q3: q3_streams.map(|((_, customers), (_, orders), (_, lines))| Q3Inputs {
            customers,
            orders,
            lines,
        }),
        q12: q12_streams.map(|((_, orders), (_, lines))| Q12Inputs { orders, lines }),
        q4: q4_streams.map(|((_, orders), (_, lines))| Q4Inputs { orders, lines }),
    };
    (inputs, Views { v3, v12, v4 })
}

/// `V3` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord {
    field0: i64,
    field1: SqlString,
    field2: i64,
    field3: Date,
    field4: i32,
    field5: i32,
    field6: SqlDecimal<15, 2>,
    field7: SqlDecimal<4, 2>,
    field8: Date,
}

impl From<ViewRecord> for ViewTuple {
    fn from(t: ViewRecord) -> Self {
        Tup9::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8,
        )
    }
}

impl From<ViewTuple> for ViewRecord {
    fn from(t: ViewTuple) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
            field5: t.5,
            field6: t.6,
            field7: t.7,
            field8: t.8,
        }
    }
}

deserialize_table_record!(ViewRecord["v3", Variant, 9] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "c_mktsegment", false, SqlString, |_| None),
    (field2, "o_orderkey", false, i64, |_| None),
    (field3, "o_orderdate", false, Date, |_| None),
    (field4, "o_shippriority", false, i32, |_| None),
    (field5, "l_linenumber", false, i32, |_| None),
    (field6, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field7, "l_discount", false, SqlDecimal<4, 2>, |_| None),
    (field8, "l_shipdate", false, Date, |_| None)
});
serialize_table_record!(ViewRecord[9]{
    field0["c_custkey"]: i64,
    field1["c_mktsegment"]: SqlString,
    field2["o_orderkey"]: i64,
    field3["o_orderdate"]: Date,
    field4["o_shippriority"]: i32,
    field5["l_linenumber"]: i32,
    field6["l_extendedprice"]: SqlDecimal<15, 2>,
    field7["l_discount"]: SqlDecimal<4, 2>,
    field8["l_shipdate"]: Date
});

const VIEW_SCHEMA: &str = r#"{"name":"v3","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"c_mktsegment","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"o_shippriority","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_shipdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false}],"materialized":true}"#;

/// `V12` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord12 {
    field0: i64,
    field1: i32,
    field2: SqlString,
    field3: SqlString,
    field4: Date,
}

impl From<ViewRecord12> for ViewTuple12 {
    fn from(t: ViewRecord12) -> Self {
        Tup5::new(t.field0, t.field1, t.field2, t.field3, t.field4)
    }
}

impl From<ViewTuple12> for ViewRecord12 {
    fn from(t: ViewTuple12) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
        }
    }
}

deserialize_table_record!(ViewRecord12["v12", Variant, 5] {
    (field0, "o_orderkey", false, i64, |_| None),
    (field1, "l_linenumber", false, i32, |_| None),
    (field2, "o_orderpriority", false, SqlString, |_| None),
    (field3, "l_shipmode", false, SqlString, |_| None),
    (field4, "l_receiptdate", false, Date, |_| None)
});
serialize_table_record!(ViewRecord12[5]{
    field0["o_orderkey"]: i64,
    field1["l_linenumber"]: i32,
    field2["o_orderpriority"]: SqlString,
    field3["l_shipmode"]: SqlString,
    field4["l_receiptdate"]: Date
});

const VIEW_SCHEMA_12: &str = r#"{"name":"v12","case_sensitive":false,"fields":[{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"o_orderpriority","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_shipmode","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_receiptdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false}],"materialized":true}"#;

/// `V4` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord4 {
    field0: i64,
    field1: Date,
    field2: SqlString,
}

impl From<ViewRecord4> for ViewTuple4 {
    fn from(t: ViewRecord4) -> Self {
        Tup3::new(t.field0, t.field1, t.field2)
    }
}

impl From<ViewTuple4> for ViewRecord4 {
    fn from(t: ViewTuple4) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
        }
    }
}

deserialize_table_record!(ViewRecord4["v4", Variant, 3] {
    (field0, "o_orderkey", false, i64, |_| None),
    (field1, "o_orderdate", false, Date, |_| None),
    (field2, "o_orderpriority", false, SqlString, |_| None)
});
serialize_table_record!(ViewRecord4[3]{
    field0["o_orderkey"]: i64,
    field1["o_orderdate"]: Date,
    field2["o_orderpriority"]: SqlString
});

const VIEW_SCHEMA_4: &str = r#"{"name":"v4","case_sensitive":false,"fields":[{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"o_orderpriority","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// Builds the circuit and registers the views of [`VIEWS`] as materialized outputs, as the
/// generated circuit does. Returns the catalog, which holds those views, and the input handles.
pub fn build(circuit: &mut RootCircuit, state: ColViews) -> Result<(Catalog, TrieInputs), Error> {
    let mut catalog = Catalog::new();
    let (inputs, views) = view(circuit, state);
    if let Some(v3) = views.v3 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord>(
            Some("q3-trie-view-circuit/v3"),
            v3,
            VIEW_SCHEMA,
        );
    }
    if let Some(v12) = views.v12 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord12>(
            Some("q3-trie-view-circuit/v12"),
            v12,
            VIEW_SCHEMA_12,
        );
    }
    if let Some(v4) = views.v4 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord4>(
            Some("q3-trie-view-circuit/v4"),
            v4,
            VIEW_SCHEMA_4,
        );
    }
    Ok((catalog, inputs))
}

#[cfg(test)]
mod tests;
