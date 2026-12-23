//! The view circuit over MI_P, written by hand like `q3-trie-view-circuit`.
//!
//! It maintains the views of `../views/`, or the build's subset of them
//! ([`VIEWS`]). Every view starts with joins on `partkey`, the trie's root, whose
//! partner reads come from the merged index (decision of 2026-11-11):
//!
//! * `V14 = Lineitem ⋈ Part` and `V19 = σ(Lineitem) ⋈ Part` are one DBSP join
//!   each: `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`.
//! * `V17`, the line items far below their part's average quantity, is DBSP's
//!   aggregate and two joins, with every state they read from the index too
//!   ([`merged_index_p::q17`]).
//! * `W = Partsupp ⋈ Part` is one join, `ΔW = ΔPS ⋈ P⁺ + PS⁻ ⋈ ΔP`, which `V20`,
//!   `V16` and `V2` share with the union of their columns. `V20` projects `ΔW`.
//! * `V9` joins the lines to their supplies, at the supply, and that join to the
//!   parts: `ΔJ₁ = ΔL ⋈ PS⁺ + L⁻ ⋈ ΔPS`, then `ΔJ₁ ⋈ P⁺ + J₁⁻ ⋈ ΔP`
//!   ([`merged_index_p::q9`]).
//!
//! These operators sit in one named region, [`TRIE_PIPELINE_REGION`], and keep no
//! trace: the index holds their state.
//!
//! `V16`, `V2` and `V9` go on with tables outside the index, as COL's `V5` does
//! (`docs/design/merged-index/pipeline-boundary.md`). Above a sort boundary, where the
//! pipeline's output is re-indexed on the column of the next join, everything has its own
//! state ([`off_trie`]). Supplier and Orders may change, so what the pipeline emits is
//! stored there, in the region [`STORED_W_REGION`]: once for `V16` and `V2`, by supplier,
//! and once for `V9`, by order. `V9` also stores its join with Orders, by supplier.
//! `Stream::shared_pipeline_output` builds each stored `W` and the joins that read it
//! (decision of 2026-12-21); the other operators are stock DBSP. `V2` then joins Nation
//! and Region, and `V9` Nation, both assumed unchanging.
//!
//! The inputs are the transaction's driving deltas `ΔP`, `ΔPS` and `ΔL`, which
//! [`MipViews::collect`] returns, each indexed by `partkey`, and the changes of the
//! tables outside the index ([`OffTrieDeltas`]), which the driver builds from the
//! base circuit's net delta and which never reach the index. The driver sets them
//! into the input handles ([`TrieInputs`]).
//!
//! The views' columns and JSON match the generated circuit's. A line's value
//! carries `l_suppkey` (the reader needs it to keep rows in index order) and the
//! columns of the other views; each view drops what it does not select. There is
//! no `ERROR_VIEW`.

use dbsp::{
    circuit::{Circuit, RootCircuit},
    utils::{Tup1, Tup10, Tup2, Tup3, Tup4, Tup6, Tup7, Tup8, Tup9},
    Error, InputHandle, OrdZSet, Stream,
};
use dbsp_adapters::Catalog;
use feldera_macros::declare_tuple;
use feldera_sqllib::{Date, SqlDecimal, SqlString, Variant};
use feldera_types::{deserialize_table_record, serialize_table_record};
use merged_index_p::{
    mip_deltas::{
        DrivingDeltas, LineitemByPartkeyVector, PartByPartkeyVector, PartsuppByPartkeyVector,
    },
    mip_views::{MipView, MipViews, ViewSet},
    q14, q17, q19,
    q20::{self, SuppliedPart},
    q9,
};

pub mod off_trie;

use off_trie::{
    view_v16, view_v2, view_v9, NationVector, OffTrieDeltas, OrdersVector, RegionVector,
    SoldLineColumns, SoldLineVector, SuppliedPartVector, SupplierVector,
};

// A row of `V2` has thirteen columns, past the tuples that DBSP declares; the SQL
// compiler declares the same type in the generated circuit.
declare_tuple! {Tup13<T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12>}
feldera_types::deserialize_without_context!(
    Tup13, T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12
);

/// The views of this build, from the Cargo features `view-v2` and its siblings.
/// The driver makes its [`MipViews`] for this set.
pub const VIEWS: ViewSet = ViewSet::NONE
    .with(MipView::V2, cfg!(feature = "view-v2"))
    .with(MipView::V9, cfg!(feature = "view-v9"))
    .with(MipView::V14, cfg!(feature = "view-v14"))
    .with(MipView::V16, cfg!(feature = "view-v16"))
    .with(MipView::V17, cfg!(feature = "view-v17"))
    .with(MipView::V19, cfg!(feature = "view-v19"))
    .with(MipView::V20, cfg!(feature = "view-v20"));

/// The name of the circuit region that holds the operators that read the index. No
/// operator in it keeps a trace.
pub const TRIE_PIPELINE_REGION: &str = "trie_pipeline";

/// The name of the circuit region that holds each stored `W`, above the sort boundary:
/// the integral of `Δ(PS ⋈ P)` re-indexed by `ps_suppkey`, for `V16` and `V2`; that of
/// `Δ(L ⋈ PS ⋈ P)` re-indexed by `l_orderkey`, for `V9`; and that of `V9`'s join with
/// Orders, re-indexed by `l_suppkey`.
pub const STORED_W_REGION: &str = "stored_w";

/// A row of `V2`: `(p_partkey, p_mfgr, p_type, p_size, s_suppkey, ps_supplycost,
/// s_name, s_address, s_phone, s_acctbal, s_comment, n_name, r_name)`.
pub type V2Tuple = Tup13<
    i64,
    SqlString,
    SqlString,
    i32,
    i64,
    SqlDecimal<15, 2>,
    SqlString,
    SqlString,
    SqlString,
    SqlDecimal<15, 2>,
    SqlString,
    SqlString,
    SqlString,
>;

/// A row of `V9`: `(p_partkey, p_name, l_orderkey, l_linenumber, l_quantity,
/// l_extendedprice, l_discount, ps_supplycost, o_orderdate, n_name)`.
pub type V9Tuple = Tup10<
    i64,
    SqlString,
    i64,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
    SqlDecimal<15, 2>,
    Date,
    SqlString,
>;

/// A row of `V14`: `(p_partkey, p_type, l_orderkey, l_linenumber,
/// l_extendedprice, l_discount, l_shipdate)`.
pub type V14Tuple = Tup7<i64, SqlString, i64, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// A row of `V16`: `(p_brand, p_type, p_size, supplier_cnt)`.
pub type V16Tuple = Tup4<SqlString, SqlString, i32, i64>;

/// A row of `V17`: `(p_partkey, p_brand, p_container, l_orderkey, l_linenumber,
/// l_extendedprice)`.
pub type V17Tuple = Tup6<i64, SqlString, SqlString, i64, i32, SqlDecimal<15, 2>>;

/// A row of `V19`: `(p_partkey, p_brand, p_container, p_size, l_orderkey,
/// l_linenumber, l_quantity, l_extendedprice, l_discount)`.
pub type V19Tuple = Tup9<
    i64,
    SqlString,
    SqlString,
    i32,
    i64,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
>;

/// A row of `V20`: `(p_partkey, p_name, ps_suppkey, ps_availqty)`.
pub type V20Tuple = Tup4<i64, SqlString, i64, i32>;

/// The circuit's input handles: one for each driving delta of the index, indexed by
/// `partkey`, and one for each table outside it that a built view reads.
#[derive(Clone)]
pub struct TrieInputs {
    pub parts: InputHandle<PartByPartkeyVector>,
    pub supplies: InputHandle<PartsuppByPartkeyVector>,
    pub lines: InputHandle<LineitemByPartkeyVector>,
    /// `None` unless `V16`, `V2` or `V9` is built.
    pub suppliers: Option<InputHandle<SupplierVector>>,
    /// `None` unless `V2` or `V9` is built.
    pub nations: Option<InputHandle<NationVector>>,
    /// `None` unless `V2` is built.
    pub regions: Option<InputHandle<RegionVector>>,
    /// `None` unless `V9` is built.
    pub orders: Option<InputHandle<OrdersVector>>,
}

impl TrieInputs {
    /// Hands one transaction's driving deltas, and its changes of the tables outside
    /// the index, to the circuit's one worker. `Input` emits them on the
    /// transaction's next step. The change of a table that no built view reads is
    /// dropped.
    pub fn set(&self, deltas: DrivingDeltas, off_trie: OffTrieDeltas) {
        self.parts.set_for_worker(0, deltas.parts);
        self.supplies.set_for_worker(0, deltas.supplies);
        self.lines.set_for_worker(0, deltas.lines);
        if let Some(suppliers) = &self.suppliers {
            suppliers.set_for_worker(0, off_trie.suppliers);
        }
        if let Some(nations) = &self.nations {
            nations.set_for_worker(0, off_trie.nations);
        }
        if let Some(regions) = &self.regions {
            regions.set_for_worker(0, off_trie.regions);
        }
        if let Some(orders) = &self.orders {
            orders.set_for_worker(0, off_trie.orders);
        }
    }
}

/// The streams of the views' changes; `None` for a view that the circuit's
/// [`MipViews`] does not maintain.
pub struct ViewStreams {
    pub v2: Option<Stream<RootCircuit, OrdZSet<V2Tuple>>>,
    pub v9: Option<Stream<RootCircuit, OrdZSet<V9Tuple>>>,
    pub v14: Option<Stream<RootCircuit, OrdZSet<V14Tuple>>>,
    pub v16: Option<Stream<RootCircuit, OrdZSet<V16Tuple>>>,
    pub v17: Option<Stream<RootCircuit, OrdZSet<V17Tuple>>>,
    pub v19: Option<Stream<RootCircuit, OrdZSet<V19Tuple>>>,
    pub v20: Option<Stream<RootCircuit, OrdZSet<V20Tuple>>>,
}

/// What the trie pipeline emits: the changes of the views that end in it, and those of
/// the joins that other views go on with above the sort boundary.
struct PipelineStreams {
    v14: Option<Stream<RootCircuit, OrdZSet<V14Tuple>>>,
    v17: Option<Stream<RootCircuit, OrdZSet<V17Tuple>>>,
    v19: Option<Stream<RootCircuit, OrdZSet<V19Tuple>>>,
    v20: Option<Stream<RootCircuit, OrdZSet<V20Tuple>>>,
    /// `Δ(PS ⋈ P)` by `ps_suppkey`, for `V16` and `V2`.
    supplied_parts: Option<Stream<RootCircuit, SuppliedPartVector>>,
    /// `Δ(L ⋈ PS ⋈ P)` by `l_orderkey`, for `V9`.
    sold_lines: Option<Stream<RootCircuit, SoldLineVector>>,
}

/// Builds the operators of the views that `state` maintains, and returns the input
/// handles and the views' changes.
pub fn views(circuit: &mut RootCircuit, state: MipViews) -> (TrieInputs, ViewStreams) {
    let (parts_by_partkey, parts) = circuit.add_input_stream::<PartByPartkeyVector>();
    let (supplies_by_partkey, supplies) = circuit.add_input_stream::<PartsuppByPartkeyVector>();
    let (lines_by_partkey, lines) = circuit.add_input_stream::<LineitemByPartkeyVector>();
    let built = state.view_set();
    // An input for a table that no built view reads would leave its stream dangling.
    let builds_any = |views: &[MipView]| views.iter().any(|view| built.contains(*view));
    let suppliers = builds_any(&[MipView::V16, MipView::V2, MipView::V9])
        .then(|| circuit.add_input_stream::<SupplierVector>());
    let nations =
        builds_any(&[MipView::V2, MipView::V9]).then(|| circuit.add_input_stream::<NationVector>());
    let regions = builds_any(&[MipView::V2]).then(|| circuit.add_input_stream::<RegionVector>());
    let orders = builds_any(&[MipView::V9]).then(|| circuit.add_input_stream::<OrdersVector>());

    let pipeline = circuit.region(TRIE_PIPELINE_REGION, || {
        trie_pipeline(
            &parts_by_partkey,
            &supplies_by_partkey,
            &lines_by_partkey,
            state,
        )
    });

    // `W` by `ps_suppkey`: the one stored `W` that V16 and V2 join
    // ([`Stream::shared_pipeline_output`]), integrated in the region [`STORED_W_REGION`].
    let stored_w_s = pipeline
        .supplied_parts
        .as_ref()
        .map(|supplied_parts| supplied_parts.shared_pipeline_output(STORED_W_REGION));
    // One integral of Nation, for V2 and V9.
    let nation_integral = nations.as_ref().map(|(nations, _)| nations.integrate());
    let region_integral = regions.as_ref().map(|(regions, _)| regions.integrate());
    let supplier_stream = suppliers.as_ref().map(|(suppliers, _)| suppliers);
    let v16 = built.contains(MipView::V16).then(|| {
        view_v16(
            pipeline.supplied_parts.as_ref().expect("V16 reads W"),
            stored_w_s.as_ref().expect("V16 joins the stored W"),
            supplier_stream.expect("V16 reads Supplier"),
        )
    });
    let v2 = built.contains(MipView::V2).then(|| {
        view_v2(
            stored_w_s.as_ref().expect("V2 joins the stored W"),
            supplier_stream.expect("V2 joins Supplier"),
            nation_integral.as_ref().expect("V2 joins Nation"),
            region_integral.as_ref().expect("V2 joins Region"),
        )
    });
    // V9's `W`, by `l_orderkey`, is another; V9 stores its second copy itself, by supplier.
    let v9 = pipeline.sold_lines.as_ref().map(|sold_lines| {
        view_v9(
            &sold_lines.shared_pipeline_output(STORED_W_REGION),
            &orders.as_ref().expect("V9 joins Orders").0,
            supplier_stream.expect("V9 joins Supplier"),
            nation_integral.as_ref().expect("V9 joins Nation"),
        )
    });

    let inputs = TrieInputs {
        parts,
        supplies,
        lines,
        suppliers: suppliers.map(|(_, handle)| handle),
        nations: nations.map(|(_, handle)| handle),
        regions: regions.map(|(_, handle)| handle),
        orders: orders.map(|(_, handle)| handle),
    };
    let streams = ViewStreams {
        v2,
        v9,
        v14: pipeline.v14,
        v16,
        v17: pipeline.v17,
        v19: pipeline.v19,
        v20: pipeline.v20,
    };
    (inputs, streams)
}

/// The operators that read the index, for the views that `state` maintains. The
/// columns of a line, a supply and a part are `LineRow`, `SupplyRow` and
/// `PartColumns`.
fn trie_pipeline(
    parts_by_partkey: &Stream<RootCircuit, PartByPartkeyVector>,
    supplies_by_partkey: &Stream<RootCircuit, PartsuppByPartkeyVector>,
    lines_by_partkey: &Stream<RootCircuit, LineitemByPartkeyVector>,
    state: MipViews,
) -> PipelineStreams {
    let built = state.view_set();
    let v14 = built.contains(MipView::V14).then(|| {
        q14::join_lineitems_parts(
            lines_by_partkey,
            parts_by_partkey,
            state.clone(),
            |partkey, line, part| -> V14Tuple {
                Tup7::new(
                    partkey.0,
                    part.0.clone(),
                    line.1,
                    line.2,
                    line.3,
                    line.4,
                    line.5,
                )
            },
        )
    });
    let v17 = built.contains(MipView::V17).then(|| {
        q17::view_v17(
            lines_by_partkey,
            parts_by_partkey,
            state.clone(),
            |partkey, line, joined| -> V17Tuple {
                Tup6::new(
                    partkey.0,
                    joined.0.clone(),
                    joined.1.clone(),
                    line.1,
                    line.2,
                    line.3,
                )
            },
        )
    });
    let v19 = built.contains(MipView::V19).then(|| {
        q19::join_lineitems_parts(
            lines_by_partkey,
            parts_by_partkey,
            state.clone(),
            |partkey, line, part| -> V19Tuple {
                Tup9::new(
                    partkey.0,
                    part.1.clone(),
                    part.3.clone(),
                    part.2,
                    line.1,
                    line.2,
                    line.6,
                    line.3,
                    line.4,
                )
            },
        )
    });

    // `Δ(PS ⋈ P)`, shared by `V2`, `V16` and `V20`. `V20` projects it, and the others go
    // on with it above the sort boundary.
    let supplied_parts = [MipView::V2, MipView::V16, MipView::V20]
        .into_iter()
        .any(|view| built.contains(view))
        .then(|| {
            q20::join_supplies_parts(
                supplies_by_partkey,
                parts_by_partkey,
                state.clone(),
                |partkey, supply, part| -> SuppliedPart {
                    Tup3::new(*partkey, *supply, part.clone())
                },
            )
        });
    let v20 = supplied_parts
        .as_ref()
        .filter(|_| built.contains(MipView::V20))
        .map(|supplied_parts| {
            supplied_parts.map(|Tup3(partkey, supply, part)| -> V20Tuple {
                Tup4::new(partkey.0, part.4.clone(), supply.0, supply.1)
            })
        });
    let sold_lines = built.contains(MipView::V9).then(|| {
        q9::join_lines_supplies_parts(
            lines_by_partkey,
            supplies_by_partkey,
            parts_by_partkey,
            state.clone(),
            |supply, line, priced| -> Tup2<i64, SoldLineColumns> {
                let columns = Tup8::new(
                    supply.0,
                    priced.0.clone(),
                    line.1,
                    line.2,
                    line.3,
                    line.4,
                    priced.1,
                    supply.1,
                );
                Tup2::new(line.0, columns)
            },
        )
        .map_index(|Tup2(orderkey, columns)| (Tup1::new(*orderkey), columns.clone()))
    });
    let supplied_parts = supplied_parts
        .filter(|_| built.contains(MipView::V16) || built.contains(MipView::V2))
        .map(|supplied_parts| {
            supplied_parts.map_index(|Tup3(partkey, supply, part)| {
                let columns = Tup6::new(
                    part.1.clone(),
                    part.0.clone(),
                    part.2,
                    partkey.0,
                    part.5.clone(),
                    supply.2,
                );
                (Tup1::new(supply.0), columns)
            })
        });
    PipelineStreams {
        v14,
        v17,
        v19,
        v20,
        supplied_parts,
        sold_lines,
    }
}

/// `V2` as the catalog registers it: the same record and relation as the generated
/// circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V2Record {
    field0: i64,
    field1: SqlString,
    field2: SqlString,
    field3: i32,
    field4: i64,
    field5: SqlDecimal<15, 2>,
    field6: SqlString,
    field7: SqlString,
    field8: SqlString,
    field9: SqlDecimal<15, 2>,
    field10: SqlString,
    field11: SqlString,
    field12: SqlString,
}

impl From<V2Record> for V2Tuple {
    fn from(t: V2Record) -> Self {
        Tup13::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8, t.field9, t.field10, t.field11, t.field12,
        )
    }
}

impl From<V2Tuple> for V2Record {
    fn from(t: V2Tuple) -> Self {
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
            field12: t.12,
        }
    }
}

deserialize_table_record!(V2Record["v2", Variant, 13] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_mfgr", false, SqlString, |_| None),
    (field2, "p_type", false, SqlString, |_| None),
    (field3, "p_size", false, i32, |_| None),
    (field4, "s_suppkey", false, i64, |_| None),
    (field5, "ps_supplycost", false, SqlDecimal<15, 2>, |_| None),
    (field6, "s_name", false, SqlString, |_| None),
    (field7, "s_address", false, SqlString, |_| None),
    (field8, "s_phone", false, SqlString, |_| None),
    (field9, "s_acctbal", false, SqlDecimal<15, 2>, |_| None),
    (field10, "s_comment", false, SqlString, |_| None),
    (field11, "n_name", false, SqlString, |_| None),
    (field12, "r_name", false, SqlString, |_| None)
});
serialize_table_record!(V2Record[13]{
    field0["p_partkey"]: i64,
    field1["p_mfgr"]: SqlString,
    field2["p_type"]: SqlString,
    field3["p_size"]: i32,
    field4["s_suppkey"]: i64,
    field5["ps_supplycost"]: SqlDecimal<15, 2>,
    field6["s_name"]: SqlString,
    field7["s_address"]: SqlString,
    field8["s_phone"]: SqlString,
    field9["s_acctbal"]: SqlDecimal<15, 2>,
    field10["s_comment"]: SqlString,
    field11["n_name"]: SqlString,
    field12["r_name"]: SqlString
});

const V2_SCHEMA: &str = r#"{"name":"v2","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_mfgr","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_type","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_size","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"s_suppkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"ps_supplycost","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"s_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"s_address","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"s_phone","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"s_acctbal","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"s_comment","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"n_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"r_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// `V9` as the catalog registers it: the same record and relation as the generated
/// circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V9Record {
    field0: i64,
    field1: SqlString,
    field2: i64,
    field3: i32,
    field4: SqlDecimal<15, 2>,
    field5: SqlDecimal<15, 2>,
    field6: SqlDecimal<4, 2>,
    field7: SqlDecimal<15, 2>,
    field8: Date,
    field9: SqlString,
}

impl From<V9Record> for V9Tuple {
    fn from(t: V9Record) -> Self {
        Tup10::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8, t.field9,
        )
    }
}

impl From<V9Tuple> for V9Record {
    fn from(t: V9Tuple) -> Self {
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
        }
    }
}

deserialize_table_record!(V9Record["v9", Variant, 10] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_name", false, SqlString, |_| None),
    (field2, "l_orderkey", false, i64, |_| None),
    (field3, "l_linenumber", false, i32, |_| None),
    (field4, "l_quantity", false, SqlDecimal<15, 2>, |_| None),
    (field5, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field6, "l_discount", false, SqlDecimal<4, 2>, |_| None),
    (field7, "ps_supplycost", false, SqlDecimal<15, 2>, |_| None),
    (field8, "o_orderdate", false, Date, |_| None),
    (field9, "n_name", false, SqlString, |_| None)
});
serialize_table_record!(V9Record[10]{
    field0["p_partkey"]: i64,
    field1["p_name"]: SqlString,
    field2["l_orderkey"]: i64,
    field3["l_linenumber"]: i32,
    field4["l_quantity"]: SqlDecimal<15, 2>,
    field5["l_extendedprice"]: SqlDecimal<15, 2>,
    field6["l_discount"]: SqlDecimal<4, 2>,
    field7["ps_supplycost"]: SqlDecimal<15, 2>,
    field8["o_orderdate"]: Date,
    field9["n_name"]: SqlString
});

const V9_SCHEMA: &str = r#"{"name":"v9","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_quantity","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"ps_supplycost","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"n_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// `V14` as the catalog registers it: the same record and relation as the
/// generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V14Record {
    field0: i64,
    field1: SqlString,
    field2: i64,
    field3: i32,
    field4: SqlDecimal<15, 2>,
    field5: SqlDecimal<4, 2>,
    field6: Date,
}

impl From<V14Record> for V14Tuple {
    fn from(t: V14Record) -> Self {
        Tup7::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6,
        )
    }
}

impl From<V14Tuple> for V14Record {
    fn from(t: V14Tuple) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
            field5: t.5,
            field6: t.6,
        }
    }
}

deserialize_table_record!(V14Record["v14", Variant, 7] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_type", false, SqlString, |_| None),
    (field2, "l_orderkey", false, i64, |_| None),
    (field3, "l_linenumber", false, i32, |_| None),
    (field4, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field5, "l_discount", false, SqlDecimal<4, 2>, |_| None),
    (field6, "l_shipdate", false, Date, |_| None)
});
serialize_table_record!(V14Record[7]{
    field0["p_partkey"]: i64,
    field1["p_type"]: SqlString,
    field2["l_orderkey"]: i64,
    field3["l_linenumber"]: i32,
    field4["l_extendedprice"]: SqlDecimal<15, 2>,
    field5["l_discount"]: SqlDecimal<4, 2>,
    field6["l_shipdate"]: Date
});

const V14_SCHEMA: &str = r#"{"name":"v14","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_type","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_shipdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false}],"materialized":true}"#;

/// `V16` as the catalog registers it: the same record and relation as the
/// generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V16Record {
    field0: SqlString,
    field1: SqlString,
    field2: i32,
    field3: i64,
}

impl From<V16Record> for V16Tuple {
    fn from(t: V16Record) -> Self {
        Tup4::new(t.field0, t.field1, t.field2, t.field3)
    }
}

impl From<V16Tuple> for V16Record {
    fn from(t: V16Tuple) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
        }
    }
}

deserialize_table_record!(V16Record["v16", Variant, 4] {
    (field0, "p_brand", false, SqlString, |_| None),
    (field1, "p_type", false, SqlString, |_| None),
    (field2, "p_size", false, i32, |_| None),
    (field3, "supplier_cnt", false, i64, |_| None)
});
serialize_table_record!(V16Record[4]{
    field0["p_brand"]: SqlString,
    field1["p_type"]: SqlString,
    field2["p_size"]: i32,
    field3["supplier_cnt"]: i64
});

const V16_SCHEMA: &str = r#"{"name":"v16","case_sensitive":false,"fields":[{"name":"p_brand","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_type","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_size","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"supplier_cnt","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false}],"materialized":true}"#;

/// `V17` as the catalog registers it: the same record and relation as the
/// generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V17Record {
    field0: i64,
    field1: SqlString,
    field2: SqlString,
    field3: i64,
    field4: i32,
    field5: SqlDecimal<15, 2>,
}

impl From<V17Record> for V17Tuple {
    fn from(t: V17Record) -> Self {
        Tup6::new(t.field0, t.field1, t.field2, t.field3, t.field4, t.field5)
    }
}

impl From<V17Tuple> for V17Record {
    fn from(t: V17Tuple) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
            field5: t.5,
        }
    }
}

deserialize_table_record!(V17Record["v17", Variant, 6] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_brand", false, SqlString, |_| None),
    (field2, "p_container", false, SqlString, |_| None),
    (field3, "l_orderkey", false, i64, |_| None),
    (field4, "l_linenumber", false, i32, |_| None),
    (field5, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None)
});
serialize_table_record!(V17Record[6]{
    field0["p_partkey"]: i64,
    field1["p_brand"]: SqlString,
    field2["p_container"]: SqlString,
    field3["l_orderkey"]: i64,
    field4["l_linenumber"]: i32,
    field5["l_extendedprice"]: SqlDecimal<15, 2>
});

const V17_SCHEMA: &str = r#"{"name":"v17","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_brand","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_container","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

/// `V19` as the catalog registers it: the same record and relation as the
/// generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V19Record {
    field0: i64,
    field1: SqlString,
    field2: SqlString,
    field3: i32,
    field4: i64,
    field5: i32,
    field6: SqlDecimal<15, 2>,
    field7: SqlDecimal<15, 2>,
    field8: SqlDecimal<4, 2>,
}

impl From<V19Record> for V19Tuple {
    fn from(t: V19Record) -> Self {
        Tup9::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8,
        )
    }
}

impl From<V19Tuple> for V19Record {
    fn from(t: V19Tuple) -> Self {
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

deserialize_table_record!(V19Record["v19", Variant, 9] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_brand", false, SqlString, |_| None),
    (field2, "p_container", false, SqlString, |_| None),
    (field3, "p_size", false, i32, |_| None),
    (field4, "l_orderkey", false, i64, |_| None),
    (field5, "l_linenumber", false, i32, |_| None),
    (field6, "l_quantity", false, SqlDecimal<15, 2>, |_| None),
    (field7, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field8, "l_discount", false, SqlDecimal<4, 2>, |_| None)
});
serialize_table_record!(V19Record[9]{
    field0["p_partkey"]: i64,
    field1["p_brand"]: SqlString,
    field2["p_container"]: SqlString,
    field3["p_size"]: i32,
    field4["l_orderkey"]: i64,
    field5["l_linenumber"]: i32,
    field6["l_quantity"]: SqlDecimal<15, 2>,
    field7["l_extendedprice"]: SqlDecimal<15, 2>,
    field8["l_discount"]: SqlDecimal<4, 2>
});

const V19_SCHEMA: &str = r#"{"name":"v19","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_brand","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_container","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"p_size","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_quantity","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

/// `V20` as the catalog registers it: the same record and relation as the
/// generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct V20Record {
    field0: i64,
    field1: SqlString,
    field2: i64,
    field3: i32,
}

impl From<V20Record> for V20Tuple {
    fn from(t: V20Record) -> Self {
        Tup4::new(t.field0, t.field1, t.field2, t.field3)
    }
}

impl From<V20Tuple> for V20Record {
    fn from(t: V20Tuple) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
        }
    }
}

deserialize_table_record!(V20Record["v20", Variant, 4] {
    (field0, "p_partkey", false, i64, |_| None),
    (field1, "p_name", false, SqlString, |_| None),
    (field2, "ps_suppkey", false, i64, |_| None),
    (field3, "ps_availqty", false, i32, |_| None)
});
serialize_table_record!(V20Record[4]{
    field0["p_partkey"]: i64,
    field1["p_name"]: SqlString,
    field2["ps_suppkey"]: i64,
    field3["ps_availqty"]: i32
});

const V20_SCHEMA: &str = r#"{"name":"v20","case_sensitive":false,"fields":[{"name":"p_partkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"p_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"ps_suppkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"ps_availqty","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false}],"materialized":true}"#;

/// Builds the circuit and registers each view that `state` maintains as a
/// materialized output, as the generated circuit does. Returns the catalog,
/// which holds those views alone, and the input handles.
pub fn build(circuit: &mut RootCircuit, state: MipViews) -> Result<(Catalog, TrieInputs), Error> {
    let mut catalog = Catalog::new();
    let (inputs, views) = views(circuit, state);
    if let Some(v2) = views.v2 {
        catalog.register_materialized_output_zset_persistent::<_, V2Record>(
            Some("q14-trie-view-circuit/v2"),
            v2,
            V2_SCHEMA,
        );
    }
    if let Some(v9) = views.v9 {
        catalog.register_materialized_output_zset_persistent::<_, V9Record>(
            Some("q14-trie-view-circuit/v9"),
            v9,
            V9_SCHEMA,
        );
    }
    if let Some(v14) = views.v14 {
        catalog.register_materialized_output_zset_persistent::<_, V14Record>(
            Some("q14-trie-view-circuit/v14"),
            v14,
            V14_SCHEMA,
        );
    }
    if let Some(v16) = views.v16 {
        catalog.register_materialized_output_zset_persistent::<_, V16Record>(
            Some("q14-trie-view-circuit/v16"),
            v16,
            V16_SCHEMA,
        );
    }
    if let Some(v17) = views.v17 {
        catalog.register_materialized_output_zset_persistent::<_, V17Record>(
            Some("q14-trie-view-circuit/v17"),
            v17,
            V17_SCHEMA,
        );
    }
    if let Some(v19) = views.v19 {
        catalog.register_materialized_output_zset_persistent::<_, V19Record>(
            Some("q14-trie-view-circuit/v19"),
            v19,
            V19_SCHEMA,
        );
    }
    if let Some(v20) = views.v20 {
        catalog.register_materialized_output_zset_persistent::<_, V20Record>(
            Some("q14-trie-view-circuit/v20"),
            v20,
            V20_SCHEMA,
        );
    }
    Ok((catalog, inputs))
}

#[cfg(test)]
mod tests;
