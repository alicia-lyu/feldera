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
//! The same circuit maintains Q10's view `V10 = σ(Lineitem) ⋈ Orders ⋈ Customer ⋈ Nation`, the
//! first view with a table outside the merged index (`pipeline-boundary.md`). Its trie pipeline
//! is the two snapshot-reader joins of `merged_index_col::q10`, `J = O ⋈ C` and `W = σ(L) ⋈ J`,
//! which emit `ΔW` in trie order. Above a sort boundary, in stock DBSP, `ΔW` is re-indexed on
//! `c_nationkey` and joined to Nation by an index nested-loop join: `stream_join` of `ΔW` with
//! Nation's integral. The other delta term, `W⁻ ⋈ ΔN`, is zero because Nation is assumed
//! unchanging (TPC-H fixes it at 25 rows; user decision of 2026-12-14), so no integral of `W`
//! exists: the only state above the boundary is Nation's integral. The driver guarantees the
//! assumption: Nation loads before any order or line, and a later change to it is refused.
//! Nation's delta goes straight to its input handle, never through the index. `V10`'s columns and
//! JSON match the generated circuit's (`q3.sql`).
//!
//! The operators that read the index (the six snapshot-reader joins and `V4`'s aggregate) are
//! built inside one named DBSP region, [`TRIE_PIPELINE_REGION`]. The region groups nodes for the
//! graph profile only, and does not change evaluation. It marks the boundary below which no
//! operator keeps a trace of its own: the driver's guard checks that no trace lies inside it
//! (`col-ivm/src/main.rs`, `traces_by_region`). `V10`'s stock operators, the re-indexing and the
//! join with Nation's integral, are built outside the region, above the sort boundary.
//!
//! The circuit maintains a build-time set of these views ([`VIEWS`], user decision of 2026-12-14),
//! selected by the Cargo features `view-v3`, `view-v12`, `view-v4` and `view-v10` (all on by
//! default). A view outside the set has no input handle, no join and no catalog entry, and the state the circuit
//! is built with ([`ColViews`]) must scan the same set. All the code compiles under every set; the
//! features decide only which views [`view`] builds.
//!
//! There is no `ERROR_VIEW`.

use dbsp::{
    circuit::{Circuit, RootCircuit},
    utils::{Tup1, Tup2, Tup3, Tup5, Tup9},
    Error, InputHandle, OrdIndexedZSet, OrdZSet, Stream,
};
use dbsp_adapters::Catalog;
use feldera_macros::declare_tuple;
use feldera_sqllib::{Date, SqlDecimal, SqlString, Variant};
use feldera_types::{deserialize_table_record, serialize_table_record};
use merged_index_col::{
    col_views::{ColView, ColViews, Collection, ViewSet},
    q10::{self, CustomerByCustkeyVector as Q10CustomerVector, Q10DrivingDeltas},
    q12::{self, OrderPriorityByNodeVector, Q12LineitemVector},
    q3::{
        join_lineitems_orders, join_orders_customers, CustomerByCustkeyVector,
        LineitemByCustkeyOrderkeyVector, OrdersByCustkeyVector,
    },
    q4::{self, OrdersVector, Q4LineitemVector},
};

#[cfg(not(any(
    feature = "view-v3",
    feature = "view-v12",
    feature = "view-v4",
    feature = "view-v10"
)))]
compile_error!(
    "the circuit maintains at least one view: enable `view-v3`, `view-v12`, `view-v4` or `view-v10`"
);

// The row of `V10` and of the pipeline's output has twelve columns, past the tuples that DBSP
// declares; the SQL compiler declares the same type in a generated circuit.
declare_tuple! {Tup12<T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11>}
feldera_types::deserialize_without_context!(
    Tup12, T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11
);

/// The views this build of the circuit maintains, from its Cargo features. The driver forwards
/// its own features here, and the state that [`view`] receives must hold exactly this set.
pub const VIEWS: ViewSet = ViewSet::NONE
    .with(ColView::V3, cfg!(feature = "view-v3"))
    .with(ColView::V12, cfg!(feature = "view-v12"))
    .with(ColView::V4, cfg!(feature = "view-v4"))
    .with(ColView::V10, cfg!(feature = "view-v10"));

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

/// A row of `V10`: `(c_custkey, c_name, c_acctbal, c_address, c_phone, c_comment, n_name,
/// o_orderkey, o_orderdate, l_linenumber, l_extendedprice, l_discount)`.
pub type ViewTuple10 = Tup12<
    i64,
    SqlString,
    SqlDecimal<15, 2>,
    SqlString,
    SqlString,
    SqlString,
    SqlString,
    i64,
    Date,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
>;

/// A row of the trie pipeline `W` of `V10`: `(c_custkey, c_name, c_address, c_nationkey, c_phone,
/// c_acctbal, c_comment, o_orderkey, o_orderdate, l_linenumber, l_extendedprice, l_discount)`.
/// The pipeline emits it in trie order, and the stock operators above the sort boundary re-index
/// it on `c_nationkey` (its fourth column).
pub type PipelineRow10 = Tup12<
    i64,
    SqlString,
    SqlString,
    i64,
    SqlString,
    SqlDecimal<15, 2>,
    SqlString,
    i64,
    Date,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
>;

/// The rows of Nation, indexed by `n_nationkey`: `(n_name)`. Nation lies outside the merged index,
/// so the driver builds this delta from the net delta of the base circuit's `Nation` table.
pub type NationVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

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

/// Q10's input handles: the pipeline's three driving deltas, and Nation, which does not come from
/// the index.
#[derive(Clone)]
pub struct Q10Inputs {
    pub customers: InputHandle<Q10CustomerVector>,
    pub orders: InputHandle<q10::OrdersByCustkeyVector>,
    pub lines: InputHandle<q10::LineitemByCustkeyOrderkeyVector>,
    /// Nation's delta, which stays outside the trie pipeline.
    pub nation: InputHandle<NationVector>,
}

/// The circuit's input handles, one group per view of [`VIEWS`]: Q3's three driving deltas,
/// Q12's two, Q4's two, and Q10's three and Nation's. Each takes one whole driving delta, already
/// indexed by its join key, a prefix of its trie path. The group of a view outside the set is
/// `None`.
#[derive(Clone)]
pub struct TrieInputs {
    pub q3: Option<Q3Inputs>,
    pub q12: Option<Q12Inputs>,
    pub q4: Option<Q4Inputs>,
    pub q10: Option<Q10Inputs>,
}

impl TrieInputs {
    /// Hands one transaction's driving deltas to the circuit's one worker. `Input` emits them
    /// on the transaction's next step. The deltas of a view outside the set (which
    /// [`ColViews::collect`] leaves empty) are dropped. `nation` is the transaction's change to
    /// Nation, which never reaches the index.
    pub fn set(&self, collection: Collection, nation: NationVector) {
        let Collection {
            q3, q12, q4, q10, ..
        } = collection;
        if let Some(inputs) = &self.q3 {
            inputs.customers.set_for_worker(0, q3.customers);
            inputs.orders.set_for_worker(0, q3.orders);
            inputs.lines.set_for_worker(0, q3.lines);
        }
        if let Some(inputs) = &self.q12 {
            inputs.orders.set_for_worker(0, q12.orders);
            inputs.lines.set_for_worker(0, q12.lines);
        }
        if let Some(inputs) = &self.q4 {
            inputs.orders.set_for_worker(0, q4.orders);
            inputs.lines.set_for_worker(0, q4.lines);
        }
        if let Some(inputs) = &self.q10 {
            let Q10DrivingDeltas {
                customers,
                orders,
                lines,
            } = q10;
            inputs.customers.set_for_worker(0, customers);
            inputs.orders.set_for_worker(0, orders);
            inputs.lines.set_for_worker(0, lines);
            inputs.nation.set_for_worker(0, nation);
        }
    }
}

/// The circuit's views of [`VIEWS`]; the stream of a view outside the set is `None`.
pub struct Views {
    pub v3: Option<Stream<RootCircuit, OrdZSet<ViewTuple>>>,
    pub v12: Option<Stream<RootCircuit, OrdZSet<ViewTuple12>>>,
    pub v4: Option<Stream<RootCircuit, OrdZSet<ViewTuple4>>>,
    pub v10: Option<Stream<RootCircuit, OrdZSet<ViewTuple10>>>,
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

    let q10_streams = VIEWS.contains(ColView::V10).then(|| {
        (
            circuit.add_input_stream::<Q10CustomerVector>(),
            circuit.add_input_stream::<q10::OrdersByCustkeyVector>(),
            circuit.add_input_stream::<q10::LineitemByCustkeyOrderkeyVector>(),
            circuit.add_input_stream::<NationVector>(),
        )
    });

    // Every operator that reads the index sits in one region, so a driver can tell the
    // pipeline from operators above a sort boundary, which keep their own ordinary traces.
    let (v3, v12, v4, pipeline10) = circuit.region(TRIE_PIPELINE_REGION, || {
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
        // `V10`'s pipeline: `J = O ⋈ C`, then `W = σ(L) ⋈ J`, whose output is the pipeline's
        // `ΔW`. Nation is not read here.
        let pipeline10 =
            q10_streams
                .as_ref()
                .map(|((customers, _), (orders, _), (lines, _), _)| {
                    let joined = q10::join_orders_customers(orders, customers, state.clone());
                    q10::join_lineitems_orders(
                        lines,
                        &joined,
                        state.clone(),
                        |node, line, joined| -> PipelineRow10 {
                            Tup12::new(
                                node.0,
                                joined.0.clone(),
                                joined.1.clone(),
                                joined.2,
                                joined.3.clone(),
                                joined.4,
                                joined.5.clone(),
                                node.1,
                                joined.6,
                                line.0,
                                line.1,
                                line.2,
                            )
                        },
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
        (v3, v12, v4, pipeline10)
    });

    // Above the sort boundary, stock DBSP: `ΔW` is re-indexed on `c_nationkey` and joined to
    // Nation's integral, one lookup per row of `ΔW` (an index nested-loop join). `stream_join`
    // keeps no integral of `ΔW`, and the other term of the delta, `W⁻ ⋈ ΔN`, is zero because
    // Nation never changes once `W` has rows (the driver refuses such a change). The integral of
    // Nation (25 rows) is the only state here.
    let v10 =
        q10_streams
            .as_ref()
            .zip(pipeline10.as_ref())
            .map(|((_, _, _, (nation, _)), pipeline)| {
                pipeline
                    .map_index(|row| (Tup1::new(row.3), row.clone()))
                    .stream_join(&nation.integrate(), |_, row, nation| -> ViewTuple10 {
                        Tup12::new(
                            row.0,
                            row.1.clone(),
                            row.5,
                            row.2.clone(),
                            row.4.clone(),
                            row.6.clone(),
                            nation.0.clone(),
                            row.7,
                            row.8,
                            row.9,
                            row.10,
                            row.11,
                        )
                    })
            });
    let inputs = TrieInputs {
        q3: q3_streams.map(|((_, customers), (_, orders), (_, lines))| Q3Inputs {
            customers,
            orders,
            lines,
        }),
        q12: q12_streams.map(|((_, orders), (_, lines))| Q12Inputs { orders, lines }),
        q4: q4_streams.map(|((_, orders), (_, lines))| Q4Inputs { orders, lines }),
        q10: q10_streams.map(
            |((_, customers), (_, orders), (_, lines), (_, nation))| Q10Inputs {
                customers,
                orders,
                lines,
                nation,
            },
        ),
    };
    (inputs, Views { v3, v12, v4, v10 })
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

/// `V10` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord10 {
    field0: i64,
    field1: SqlString,
    field2: SqlDecimal<15, 2>,
    field3: SqlString,
    field4: SqlString,
    field5: SqlString,
    field6: SqlString,
    field7: i64,
    field8: Date,
    field9: i32,
    field10: SqlDecimal<15, 2>,
    field11: SqlDecimal<4, 2>,
}

impl From<ViewRecord10> for ViewTuple10 {
    fn from(t: ViewRecord10) -> Self {
        Tup12::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8, t.field9, t.field10, t.field11,
        )
    }
}

impl From<ViewTuple10> for ViewRecord10 {
    fn from(t: ViewTuple10) -> Self {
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
            field9: t.9,
            field10: t.10,
            field11: t.11,
        }
    }
}

deserialize_table_record!(ViewRecord10["v10", Variant, 12] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "c_name", false, SqlString, |_| None),
    (field2, "c_acctbal", false, SqlDecimal<15, 2>, |_| None),
    (field3, "c_address", false, SqlString, |_| None),
    (field4, "c_phone", false, SqlString, |_| None),
    (field5, "c_comment", false, SqlString, |_| None),
    (field6, "n_name", false, SqlString, |_| None),
    (field7, "o_orderkey", false, i64, |_| None),
    (field8, "o_orderdate", false, Date, |_| None),
    (field9, "l_linenumber", false, i32, |_| None),
    (field10, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field11, "l_discount", false, SqlDecimal<4, 2>, |_| None)
});
serialize_table_record!(ViewRecord10[12]{
    field0["c_custkey"]: i64,
    field1["c_name"]: SqlString,
    field2["c_acctbal"]: SqlDecimal<15, 2>,
    field3["c_address"]: SqlString,
    field4["c_phone"]: SqlString,
    field5["c_comment"]: SqlString,
    field6["n_name"]: SqlString,
    field7["o_orderkey"]: i64,
    field8["o_orderdate"]: Date,
    field9["l_linenumber"]: i32,
    field10["l_extendedprice"]: SqlDecimal<15, 2>,
    field11["l_discount"]: SqlDecimal<4, 2>
});

const VIEW_SCHEMA_10: &str = r#"{"name":"v10","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"c_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"c_acctbal","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"c_address","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"c_phone","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"c_comment","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"n_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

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
    if let Some(v10) = views.v10 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord10>(
            Some("q3-trie-view-circuit/v10"),
            v10,
            VIEW_SCHEMA_10,
        );
    }
    Ok((catalog, inputs))
}

#[cfg(test)]
mod tests;
