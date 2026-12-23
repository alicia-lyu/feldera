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
//! transaction's driving deltas (the `driving` field that [`ColViews::collect`] returns) into three
//! input handles of DBSP's `Input` operator, as native mode feeds its own, every row at its full
//! trie path and with the union of the views' columns (one delta for each relation, whatever the
//! views; `view-sharing.md`). A join on a prefix of the path re-keys with `map_index`, which is
//! stateless, inside the pipeline's region, and each view takes its own columns out there too. The
//! joins are the snapshot-reader joins of `merged_index_col::q3`, so the four partner reads are
//! `C⁺`, `O⁻`, `J⁺`, and `L⁻`; only their keys differ from the generated circuit's.
//!
//! `V3`'s output columns and JSON match the generated circuit's (`q3.sql`).
//!
//! The same circuit maintains Q12's view `V12 = Orders ⋈ σ(Lineitem)` from the same scan: one
//! join of `ΔL` and `ΔO` on `(custkey, orderkey)`, with `O⁺` and `L⁻` read from the index
//! (`merged_index_col::q12`); both readers are shared with other views, and the join takes `V12`'s
//! columns out of their rows. σ, Q12's predicate that uses no substitution parameter, is applied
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
//! is the chain that `V3` runs, `J = O ⋈ C` and `W = L ⋈ J` (`merged_index_col::q3`), shared by
//! the two views: `V3` projects `ΔW`, and `V10` takes σ over it. `ΔW` is emitted in trie order.
//! With `V10` alone, the chain gates `ΔL` by σ, as `J⁺`'s request filter does. Above a sort boundary, in stock DBSP, `ΔW` is re-indexed on
//! `c_nationkey` and joined to Nation by an index nested-loop join: `stream_join` of `ΔW` with
//! Nation's integral. The other delta term, `W⁻ ⋈ ΔN`, is zero because Nation is assumed
//! unchanging (TPC-H fixes it at 25 rows; user decision of 2026-12-14), so no integral of `W`
//! exists: the only state above the boundary is Nation's integral. The driver guarantees the
//! assumption: Nation loads before any order or line, and a later change to it is refused.
//! Nation's delta goes straight to its input handle, never through the index. `V10`'s columns and
//! JSON match the generated circuit's (`q3.sql`).
//!
//! The same circuit maintains Q5's view `V5 = Customer ⋈ Orders ⋈ Lineitem ⋈ Supplier ⋈ Nation ⋈
//! Region`, joined on `l_suppkey = s_suppkey AND c_nationkey = s_nationkey`. It is the chain's
//! third consumer and the first view whose off-trie partner can change (Supplier), so the first
//! with a stored `W`. Above the sort boundary, `ΔW` is re-indexed on `l_suppkey` with the union of
//! the columns of V5, V7 and V8 (`w_s`), and `w_s`'s integral is built explicitly in a region of
//! its own, [`STORED_W_REGION`]: the one stored copy of `W`, which the pipeline never materializes
//! in trie order, because the index holds that state. The join with Supplier is
//! [`SharedPipelineOutput::join`], DBSP's own two join halves over that one stored trace, so its
//! delta `ΔWS = ΔW ⋈ S⁺ + W⁻ ⋈ ΔS` reads `W⁻` from `stored_w` and `S⁺` from Supplier's own trace;
//! the join's output function keeps the rows with `s_nationkey = c_nationkey`. Nation and Region never
//! change, so the rest are index nested-loop joins (`stream_join` with their integrals),
//! `ΔWS ⋈ N⁺` and then `Δ· ⋈ R⁺`; Nation's integral is shared with `V10`. `V5`'s columns and JSON
//! match the generated circuit's (`q3.sql`).
//!
//! The same circuit maintains Q7's view `V7 = σ(Lineitem) ⋈ Orders ⋈ Customer ⋈ Supplier ⋈ Nation ⋈
//! Nation` and Q8's view `V8 = σ(Orders) ⋈ Customer ⋈ Lineitem ⋈ Supplier ⋈ Part ⋈ Nation ⋈ Nation ⋈
//! Region`. Both are chain consumers that join Supplier above the boundary, so V5, V7 and V8 share
//! one stored `W`, `W_s` (`ΔW` by `l_suppkey` with the union of their columns), through
//! [`Stream::shared_pipeline_output`]: each view's join is `σ_v(ΔW) ⋈ S⁺` on its own filtered rows,
//! and the term `W_s⁻ ⋈ ΔS` is one join that the views share and filter. V7's σ is on the line's
//! `l_shipdate`, a column of `W_s`; V8's is on the order's `o_orderdate`, which the line sources of
//! `J⁺` cannot test, so V8 asks for every line's order and applies its σ to `W_s` above the chain.
//! V8 then re-indexes its Supplier join's output by `l_partkey`, a second stored `W`, `W_p`, which
//! Part joins in the same way (V8's alone, in a second `stored_w` region). The nation joins and
//! Region's are index nested-loop joins, as `V5`'s are.
//!
//! The operators that read the index (the four snapshot-reader joins and `V4`'s aggregate) are
//! built inside one named DBSP region, [`TRIE_PIPELINE_REGION`]. The region groups nodes for the
//! graph profile only, and does not change evaluation. It marks the boundary below which no
//! operator keeps a trace of its own: the driver's guard checks that no trace lies inside it
//! (`col-ivm/src/main.rs`, `traces_by_region`). The stock operators of `V10` and `V5`, the
//! re-indexings and the joins with the tables outside the index, are built outside the region,
//! above the sort boundary.
//!
//! The same circuit maintains Q18's view `V18 = Customer ⋈ Orders ⋈ Lineitem ⋈ (per-order sum of
//! quantities)` (`merged_index_col::q18`): one sum per order, `ΔV18 = ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ`, whose
//! output projects the one sum into the two columns of the native plan's two equal sums. It reads
//! the chain's `J = O ⋈ C` and no `W`. `V18`'s columns and JSON match the generated circuit's
//! (`q3.sql`).
//!
//! Q22's view `V22 = Customer ▷ Orders`, the customers with no order, is the ninth view
//! (`merged_index_col::q22`). It reads `ΔC` and `ΔO` keyed by customer, and neither the chain's
//! joins nor `W`: DBSP's aggregate (a linear count here, where native has a `MIN` of the constant
//! `true`) over `ΔO`, then a left join from `ΔC` that keeps the customers that the aggregate has no
//! row for. Its three partner reads are `N⁺`, `D⁻` and the chain's `C⁺`. `V22`'s columns and JSON
//! match the generated circuit's (`q3.sql`).
//!
//! Q13's view `V13 = Customer ⟕ Orders`, each customer with each of its orders (the order's key and
//! comment) or `NULL`s, is the tenth view (`merged_index_col::q13`). It reads `ΔC` and `ΔO` keyed by
//! customer, and no aggregate, chain join or `W`: DBSP's left join with its state supplied, which
//! reads `ΔC ⟕ O⁻ + C⁺ ⟕ sat(ΔO, O⁻)`. Its partner reads are the chain's two, `O⁻` and `C⁺`, each
//! shared with a source of V13's. `V13`'s columns and JSON match the generated circuit's (`q3.sql`).
//!
//! The circuit maintains a build-time set of these views ([`VIEWS`], user decision of 2026-12-14),
//! selected by the Cargo features `view-v3`, `view-v12`, `view-v4`, `view-v10`, `view-v5`, `view-v18`,
//! `view-v7`, `view-v8`, `view-v22`, `view-v13` and `view-v21` (all on by default). A view outside the set has no input handle, no join and no catalog entry, and
//! the state the circuit is built with ([`ColViews`]) must scan the same set. All the code
//! compiles under every set; the features decide only which views [`view`] builds.
//!
//! There is no `ERROR_VIEW`.

use dbsp::{
    circuit::{Circuit, RootCircuit},
    mono::SharedPipelineOutput,
    utils::{Tup1, Tup2, Tup3, Tup4, Tup5, Tup7, Tup8, Tup9},
    Error, InputHandle, OrdIndexedZSet, OrdZSet, Stream,
};
use dbsp_adapters::Catalog;
use feldera_macros::declare_tuple;
use feldera_sqllib::{Date, SqlDecimal, SqlString, Variant};
use feldera_types::{deserialize_table_record, serialize_table_record};
use merged_index_col::{
    col_deltas::{line_row, CustomerDeltaVector, LineDeltaVector, OrderDeltaVector},
    col_scan::{LinesByNodeVector, OrdersByNodeVector},
    col_views::{ColView, ColViews, Collection, ViewSet},
    q10, q12, q13, q18, q21, q22,
    q3::{
        join_lineitems_orders, join_orders_customers, line_gate, stored_w_gate, ChainRow,
        OrdersByCustkeyVector,
    },
    q4, q7, q8,
};

#[cfg(not(any(
    feature = "view-v3",
    feature = "view-v12",
    feature = "view-v4",
    feature = "view-v10",
    feature = "view-v5",
    feature = "view-v18",
    feature = "view-v7",
    feature = "view-v8",
    feature = "view-v22",
    feature = "view-v13",
    feature = "view-v21"
)))]
compile_error!(
    "the circuit maintains at least one view: enable `view-v3`, `view-v12`, `view-v4`, `view-v10`, \
     `view-v5`, `view-v18`, `view-v7`, `view-v8`, `view-v22`, `view-v13` or `view-v21`"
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
    .with(ColView::V10, cfg!(feature = "view-v10"))
    .with(ColView::V5, cfg!(feature = "view-v5"))
    .with(ColView::V18, cfg!(feature = "view-v18"))
    .with(ColView::V7, cfg!(feature = "view-v7"))
    .with(ColView::V8, cfg!(feature = "view-v8"))
    .with(ColView::V22, cfg!(feature = "view-v22"))
    .with(ColView::V13, cfg!(feature = "view-v13"))
    .with(ColView::V21, cfg!(feature = "view-v21"));

/// The name of the circuit region that holds the trie pipeline, the operators that read the index
/// through the scan session. It is the `label` of one cluster in the graph profile.
pub const TRIE_PIPELINE_REGION: &str = "trie_pipeline";

/// The name of the circuit region that holds a stored `W`: the integral of `w_s`, `ΔW` re-indexed
/// by `l_suppkey` (shared by V5, V7 and V8), and the integral of `w_p`, V8's join output re-indexed
/// by `l_partkey`. It lies outside [`TRIE_PIPELINE_REGION`], above the sort boundary, and each is
/// the one trace of its stream (the joins reuse it). It is the `label` of one cluster in the graph
/// profile for each stored `W`, and the driver's trace listing names it (`col-ivm/src/main.rs`,
/// `traces_by_region`).
pub const STORED_W_REGION: &str = "stored_w";

/// A row of `V3`: `(c_custkey, c_mktsegment, o_orderkey, o_orderdate,
/// o_shippriority, l_linenumber, l_extendedprice, l_discount, l_shipdate)`.
pub type ViewTuple =
    Tup9<i64, SqlString, i64, Date, i32, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// A row of `V12`: `(o_orderkey, l_linenumber, o_orderpriority, l_shipmode, l_receiptdate)`.
pub type ViewTuple12 = Tup5<i64, i32, SqlString, SqlString, Date>;

/// A row of `V4`: `(o_orderkey, o_orderdate, o_orderpriority)`.
pub type ViewTuple4 = Tup3<i64, Date, SqlString>;

/// A row of `V18`: `(c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice, sum_quantity,
/// order_quantity)`. The two sums are equal: the reconstructed circuit computes one.
pub type ViewTuple18 =
    Tup7<i64, SqlString, i64, Date, SqlDecimal<15, 2>, SqlDecimal<38, 2>, SqlDecimal<38, 2>>;

/// A row of `V22`: `(c_custkey, c_phone, c_acctbal)`.
pub type ViewTuple22 = Tup3<i64, SqlString, SqlDecimal<15, 2>>;

/// A row of `V13`: `(c_custkey, o_orderkey, o_comment)`, the last two `NULL` for a customer with
/// no order.
pub type ViewTuple13 = Tup3<i64, Option<i64>, Option<SqlString>>;

/// A row of `V21`: `(o_custkey, o_orderkey, l_linenumber, s_name, n_name)`.
pub type ViewTuple21 = Tup5<i64, i64, i32, SqlString, SqlString>;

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

/// A row of `V5`: `(c_custkey, o_orderkey, o_orderdate, l_linenumber, l_extendedprice,
/// l_discount, n_name, r_name)`.
pub type ViewTuple5 =
    Tup8<i64, i64, Date, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, SqlString, SqlString>;

/// A row of `V7`: `(c_custkey, o_orderkey, l_linenumber, supp_nation, cust_nation, l_shipdate,
/// l_extendedprice, l_discount)`.
pub type ViewTuple7 =
    Tup8<i64, i64, i32, SqlString, SqlString, Date, SqlDecimal<15, 2>, SqlDecimal<4, 2>>;

/// A row of `V8`: `(c_custkey, o_orderkey, l_linenumber, o_orderdate, l_extendedprice, l_discount,
/// p_type, r_name, nation)`, `nation` being the supplier's.
pub type ViewTuple8 =
    Tup9<i64, i64, i32, Date, SqlDecimal<15, 2>, SqlDecimal<4, 2>, SqlString, SqlString, SqlString>;

/// A row of `w_s`, `ΔW` as `V5`, `V7` and `V8` read it: `(c_custkey, o_orderkey, o_orderdate,
/// l_linenumber, l_extendedprice, l_discount, c_nationkey, l_shipdate, l_partkey)`, indexed by
/// `l_suppkey`. The union of the three views' columns. The pipeline emits `ΔW` in trie order, and
/// the stock operators above the sort boundary re-index it.
pub type SuppliedLine =
    Tup9<i64, i64, Date, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, i64, Date, i64>;

/// `ΔW` indexed by `l_suppkey` with the union of the columns of V5, V7 and V8: the stream whose
/// integral is the stored `W` ([`STORED_W_REGION`]).
pub type SuppliedLineVector = OrdIndexedZSet<Tup1<i64>, SuppliedLine>;

/// A row of `w_p`, V8's join with Supplier as Part reads it: `(c_custkey, o_orderkey,
/// l_linenumber, o_orderdate, l_extendedprice, l_discount, c_nationkey, s_nationkey)`, indexed by
/// `l_partkey`: the stream whose integral is V8's own stored `W`.
pub type SuppliedPartLine =
    Tup8<i64, i64, i32, Date, SqlDecimal<15, 2>, SqlDecimal<4, 2>, i64, i64>;

/// [`SuppliedPartLine`] indexed by `l_partkey`.
pub type SuppliedPartLineVector = OrdIndexedZSet<Tup1<i64>, SuppliedPartLine>;

/// A row of `V5` after Nation's join, before Region's: [`ViewTuple5`] with `n_regionkey` in place
/// of `r_name`.
type NationedLine = Tup8<i64, i64, Date, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, SqlString, i64>;

/// A row of `V7` after the supplier's Nation join: `(c_custkey, o_orderkey, l_linenumber,
/// supp_nation, c_nationkey, l_shipdate, l_extendedprice, l_discount)`.
type SuppNationed7 = Tup8<i64, i64, i32, SqlString, i64, Date, SqlDecimal<15, 2>, SqlDecimal<4, 2>>;

/// The rows of Nation, indexed by `n_nationkey`: `(n_name, n_regionkey)`. Nation lies outside the
/// merged index, so the driver builds this delta from the net delta of the base circuit's `Nation`
/// table. `V10` reads `n_name` and `V5` both columns, so they share one input and one integral.
pub type NationVector = OrdIndexedZSet<Tup1<i64>, Tup2<SqlString, i64>>;

/// The rows of Supplier, indexed by `s_suppkey`: `(s_nationkey, s_name)`. Supplier lies outside
/// the merged index and, unlike Nation, may change at any time. V5, V7 and V8 read the nation key
/// and V21 the name too; they share the one trace.
pub type SupplierVector = OrdIndexedZSet<Tup1<i64>, Tup2<i64, SqlString>>;

/// [`SuppliedPartLine`] after Part's join, keyed by the customer's nation: the row's columns, and
/// `p_type` last.
type PartedLineVector = OrdIndexedZSet<
    Tup1<i64>,
    Tup9<i64, i64, i32, Date, SqlDecimal<15, 2>, SqlDecimal<4, 2>, i64, i64, SqlString>,
>;

/// The rows of Part, indexed by `p_partkey`: `(p_type)`. Part lies outside the merged index and,
/// like Supplier, may change at any time.
pub type PartVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

/// The rows of Region, indexed by `r_regionkey`: `(r_name)`. Region lies outside the merged index
/// and never changes once `W` has rows, like Nation.
pub type RegionVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

/// One transaction's changes to the tables outside the merged index. They never reach the index:
/// the driver builds them from the base circuit's net delta.
#[derive(Default)]
pub struct OffTrieDeltas {
    pub nation: NationVector,
    pub supplier: SupplierVector,
    pub region: RegionVector,
    pub part: PartVector,
}

/// The circuit's input handles: the transaction's three driving deltas, one for each relation
/// and shared by every view, each keyed by its full trie path and valued with the union of the
/// views' columns ([`merged_index_col::col_deltas`]), and the tables outside the index.
#[derive(Clone)]
pub struct TrieInputs {
    /// `ΔC`, which only the chain's views, `V22` and `V13` read; `None` when none is built.
    pub customers: Option<InputHandle<CustomerDeltaVector>>,
    pub orders: InputHandle<OrderDeltaVector>,
    pub lines: InputHandle<LineDeltaVector>,
    /// Nation's delta, which stays outside the trie pipeline; `None` unless `V10`, `V5`, `V7` or
    /// `V8` is built.
    pub nation: Option<InputHandle<NationVector>>,
    /// Supplier's delta; `None` unless `V5`, `V7` or `V8` is built.
    pub supplier: Option<InputHandle<SupplierVector>>,
    /// Region's delta; `None` unless `V5` or `V8` is built.
    pub region: Option<InputHandle<RegionVector>>,
    /// Part's delta; `None` unless `V8` is built.
    pub part: Option<InputHandle<PartVector>>,
}

impl TrieInputs {
    /// Hands one transaction's driving deltas to the circuit's one worker. `Input` emits them
    /// on the transaction's next step. `ΔC` of a set with no view that reads the chain, which
    /// [`ColViews::collect`] leaves empty, is dropped, and so is the change to a table outside
    /// the index that no built view reads.
    pub fn set(&self, collection: Collection, off_trie: OffTrieDeltas) {
        let driving = collection.driving;
        if let Some(customers) = &self.customers {
            customers.set_for_worker(0, driving.customers);
        }
        self.orders.set_for_worker(0, driving.orders);
        self.lines.set_for_worker(0, driving.lines);
        if let Some(handle) = &self.nation {
            handle.set_for_worker(0, off_trie.nation);
        }
        if let Some(handle) = &self.supplier {
            handle.set_for_worker(0, off_trie.supplier);
        }
        if let Some(handle) = &self.region {
            handle.set_for_worker(0, off_trie.region);
        }
        if let Some(handle) = &self.part {
            handle.set_for_worker(0, off_trie.part);
        }
    }
}

/// The circuit's views of [`VIEWS`]; the stream of a view outside the set is `None`.
pub struct Views {
    pub v3: Option<Stream<RootCircuit, OrdZSet<ViewTuple>>>,
    pub v12: Option<Stream<RootCircuit, OrdZSet<ViewTuple12>>>,
    pub v4: Option<Stream<RootCircuit, OrdZSet<ViewTuple4>>>,
    pub v10: Option<Stream<RootCircuit, OrdZSet<ViewTuple10>>>,
    pub v5: Option<Stream<RootCircuit, OrdZSet<ViewTuple5>>>,
    pub v18: Option<Stream<RootCircuit, OrdZSet<ViewTuple18>>>,
    pub v7: Option<Stream<RootCircuit, OrdZSet<ViewTuple7>>>,
    pub v8: Option<Stream<RootCircuit, OrdZSet<ViewTuple8>>>,
    pub v22: Option<Stream<RootCircuit, OrdZSet<ViewTuple22>>>,
    pub v13: Option<Stream<RootCircuit, OrdZSet<ViewTuple13>>>,
    pub v21: Option<Stream<RootCircuit, OrdZSet<ViewTuple21>>>,
}

/// Builds the joins of the views in [`VIEWS`] in `circuit` and returns their input handles and
/// streams. `state` must scan exactly that set, or a join would read a part nobody collected.
pub fn view(circuit: &mut RootCircuit, state: ColViews) -> (TrieInputs, Views) {
    assert_eq!(
        state.view_set(),
        VIEWS,
        "the circuit and the COL state maintain different sets of views"
    );
    // `J = O ⋈ C` serves every consumer of the chain; `W = L ⋈ J` only the views that read the
    // joined lines (V18 reads `J`, and `L` through its own aggregate).
    let built = |views: &[ColView]| views.iter().any(|view| VIEWS.contains(*view));
    let chain_built = built(&[
        ColView::V3,
        ColView::V10,
        ColView::V5,
        ColView::V18,
        ColView::V7,
        ColView::V8,
    ]);
    // `ΔC` is read by the chain, and by `V22` and `V13`, which key it by customer for their left
    // joins.
    let customers_built =
        chain_built || VIEWS.contains(ColView::V22) || VIEWS.contains(ColView::V13);
    let w_built = built(&[
        ColView::V3,
        ColView::V10,
        ColView::V5,
        ColView::V7,
        ColView::V8,
    ]);
    // `W_s`, the stored `W` keyed by `l_suppkey`, serves every view that joins Supplier.
    let supplier_built = built(&[ColView::V5, ColView::V7, ColView::V8, ColView::V21]);
    let (orders_delta, orders) = circuit.add_input_stream::<OrderDeltaVector>();
    let (lines_delta, lines) = circuit.add_input_stream::<LineDeltaVector>();
    let customers = customers_built.then(|| circuit.add_input_stream::<CustomerDeltaVector>());
    // Nation is shared by every view that joins it, so one input and one integral serve them.
    let nation = built(&[
        ColView::V10,
        ColView::V5,
        ColView::V7,
        ColView::V8,
        ColView::V21,
    ])
    .then(|| circuit.add_input_stream::<NationVector>());
    let supplier = supplier_built.then(|| circuit.add_input_stream::<SupplierVector>());
    let region =
        built(&[ColView::V5, ColView::V8]).then(|| circuit.add_input_stream::<RegionVector>());
    let part = VIEWS
        .contains(ColView::V8)
        .then(|| circuit.add_input_stream::<PartVector>());

    // Every operator that reads the index sits in one region, so a driver can tell the
    // pipeline from operators above a sort boundary, which keep their own ordinary traces.
    // The `map_index` re-keyings are stateless: they take each view's keys and columns out of
    // the shared driving deltas and keep no trace.
    let (v3, v12, v4, v18, v22, v13, pipeline10, supplied_lines, pipeline21) =
        circuit.region(TRIE_PIPELINE_REGION, || {
            // `ΔL` and `ΔO` at their order's node `(custkey, orderkey)`, which every join reads
            // them by: the line's number joins its columns, the order's date and priority are what
            // `O⁺` holds.
            let lines_by_node: Stream<_, LinesByNodeVector> = lines_delta
                .map_index(|(key, columns)| (Tup2::new(key.0, key.1), line_row(key.2, columns)));
            let orders_by_node: Stream<_, OrdersByNodeVector> =
                orders_delta.map_index(|(key, columns)| {
                    (
                        *key,
                        Tup3::new(columns.0, columns.2.clone(), columns.5.clone()),
                    )
                });

            // The chain, shared by `V3`, `V10`, and `V5`: `J = O ⋈ C`, then `ΔW = L ⋈ J`, with `ΔO` by
            // `custkey` and every column of the union.
            let orders_by_custkey: Option<Stream<_, OrdersByCustkeyVector>> =
                customers_built.then(|| {
                    orders_delta.map_index(|(key, columns)| {
                        (
                            Tup1::new(key.0),
                            Tup5::new(key.1, columns.0, columns.1, columns.3, columns.4.clone()),
                        )
                    })
                });
            let joined = customers
                .as_ref()
                .zip(orders_by_custkey.as_ref())
                .filter(|_| chain_built)
                .map(|((customers_delta, _), orders_by_custkey)| {
                    join_orders_customers(orders_by_custkey, customers_delta, state.clone())
                });
            let chain: Option<Stream<RootCircuit, OrdZSet<ChainRow>>> =
                joined.as_ref().filter(|_| w_built).map(|joined| {
                    join_lineitems_orders(&lines_by_node, joined, state.clone(), line_gate(VIEWS))
                });
            let v3 = VIEWS
                .contains(ColView::V3)
                .then(|| chain.as_ref().expect("V3 reads the chain"))
                .map(|chain| {
                    chain.map(|row| -> ViewTuple {
                        let (node, joined, line) = (&row.0, &row.1, &row.2);
                        Tup9::new(
                            node.0,
                            joined.0 .0.clone(),
                            node.1,
                            joined.1 .0,
                            joined.1 .1,
                            line.0,
                            line.1,
                            line.2,
                            line.3,
                        )
                    })
                });
            let v12 = VIEWS.contains(ColView::V12).then(|| {
                q12::join_lineitems_orders(
                    &lines_by_node,
                    &orders_by_node,
                    state.clone(),
                    |node, line, order| -> ViewTuple12 {
                        Tup5::new(node.1, line.0, order.1.clone(), line.6.clone(), line.5)
                    },
                )
            });
            let v4 = VIEWS.contains(ColView::V4).then(|| {
                q4::view_v4(
                    &lines_by_node,
                    &orders_by_node,
                    state.clone(),
                    |node, order| -> ViewTuple4 { Tup3::new(node.1, order.0, order.1.clone()) },
                )
            });
            // `V18` reads `J = O ⋈ C` and the per-order sum of `ΔL`; it reads no `W`.
            let v18 = VIEWS.contains(ColView::V18).then(|| {
                q18::view_v18(
                    &lines_by_node,
                    joined.as_ref().expect("V18 reads the chain's join"),
                    state.clone(),
                    |node, joined, sum| -> ViewTuple18 {
                        Tup7::new(
                            node.0,
                            joined.0 .1.clone(),
                            node.1,
                            joined.1 .0,
                            joined.1 .2,
                            *sum,
                            *sum,
                        )
                    },
                )
            });
            // `V22` reads `ΔC` and `ΔO` by customer and nothing of the chain's: its aggregate
            // counts the orders of each customer, and its left join is from the customers.
            let v22 = VIEWS.contains(ColView::V22).then(|| {
                q22::view_v22(
                    &customers.as_ref().expect("V22 reads ΔC").0,
                    orders_by_custkey
                        .as_ref()
                        .expect("V22 reads ΔO by customer"),
                    state.clone(),
                    |customer, columns| -> ViewTuple22 {
                        Tup3::new(customer.0, columns.4.clone(), columns.5)
                    },
                )
            });
            // `V13` reads `ΔC` and `ΔO` by customer and nothing of the chain's: a left join from
            // the customers to their orders, with the order's key and comment.
            let v13 = VIEWS.contains(ColView::V13).then(|| {
                q13::view_v13(
                    &customers.as_ref().expect("V13 reads ΔC").0,
                    orders_by_custkey
                        .as_ref()
                        .expect("V13 reads ΔO by customer"),
                    state.clone(),
                    |customer, order| -> ViewTuple13 {
                        Tup3::new(
                            customer.0,
                            order.map(|order| order.0),
                            order.map(|order| order.4.clone()),
                        )
                    },
                )
            });
            // `V10`'s pipeline: `σ(ΔW)` over the shared chain, whose output is the pipeline's
            // `ΔW`. Nation is not read here.
            let pipeline10 = VIEWS
                .contains(ColView::V10)
                .then(|| chain.as_ref().expect("V10 reads the chain"))
                .map(|chain| {
                    chain.filter(|row| q10::passes_view_predicate(&row.2)).map(
                        |row| -> PipelineRow10 {
                            let (node, joined, line) = (&row.0, &row.1, &row.2);
                            let customer = &joined.0;
                            Tup12::new(
                                node.0,
                                customer.1.clone(),
                                customer.2.clone(),
                                customer.3,
                                customer.4.clone(),
                                customer.5,
                                customer.6.clone(),
                                node.1,
                                joined.1 .0,
                                line.0,
                                line.1,
                                line.2,
                            )
                        },
                    )
                });
            // `V5`, `V7` and `V8` take their columns out of the shared `ΔW` and re-index it by
            // `l_suppkey`, the key of their first join above the boundary. Stateless, like the
            // other re-keyings. The stored `W` holds only the lines that these views need: a
            // narrower gate than the chain's own if V10 (or another view) widened the chain's.
            let supplied_lines = supplier_built
                .then(|| chain.as_ref().expect("V5, V7 and V8 read the chain"))
                .map(|chain| {
                    let wanted = match stored_w_gate(VIEWS) {
                        Some(gate) => chain.filter(move |row| gate.passes(&row.2)),
                        None => chain.clone(),
                    };
                    wanted.map_index(|row| -> (Tup1<i64>, SuppliedLine) {
                        let (node, joined, line) = (&row.0, &row.1, &row.2);
                        (
                            Tup1::new(line.8),
                            Tup9::new(
                                node.0,
                                node.1,
                                joined.1 .0,
                                line.0,
                                line.1,
                                line.2,
                                joined.0 .3,
                                line.3,
                                line.10,
                            ),
                        )
                    })
                });
            // `V21`'s pipeline: `ΔV21ₚ` keyed by `l_suppkey`, the key of its join with Supplier. It
            // reads no chain and keeps no state of its own below the boundary.
            let pipeline21 = VIEWS
                .contains(ColView::V21)
                .then(|| q21::view_v21(&lines_by_node, &orders_by_node, state.clone()));
            (
                v3,
                v12,
                v4,
                v18,
                v22,
                v13,
                pipeline10,
                supplied_lines,
                pipeline21,
            )
        });

    // Nation's integral serves every view above the boundary that joins Nation. Nation never
    // changes once `W` has rows (the driver refuses such a change), so no term `W⁻ ⋈ ΔN` exists
    // and the join is an index nested-loop join: one lookup per row of `ΔW`. The integral of
    // Nation (25 rows) is the only state of `V10`'s join.
    let nation_integral = nation.as_ref().map(|(nation, _)| nation.integrate());

    // Above the sort boundary, stock DBSP: `ΔW` is re-indexed on `c_nationkey` and joined to
    // Nation's integral. `stream_join` keeps no integral of `ΔW`.
    let v10 =
        nation_integral
            .as_ref()
            .zip(pipeline10.as_ref())
            .map(|(nation_integral, pipeline)| {
                pipeline
                    .map_index(|row| (Tup1::new(row.3), row.clone()))
                    .stream_join(nation_integral, |_, row, nation| -> ViewTuple10 {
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
    let region_integral = region.as_ref().map(|(region, _)| region.integrate());

    // `W_s`: the one stored `W` keyed by `l_suppkey`, joined with Supplier by each view that
    // needs it. The integral is built here, in the region [`STORED_W_REGION`].
    let stored_w_s = supplied_lines
        .as_ref()
        .map(|lines| lines.shared_pipeline_output(STORED_W_REGION));
    let supplier_stream = supplier.as_ref().map(|(supplier, _)| supplier);
    let boundary = |view: ColView| {
        VIEWS.contains(view).then(|| {
            (
                stored_w_s.as_ref().expect("a view joins W_s"),
                supplier_stream.expect("a view joins Supplier"),
                nation_integral.as_ref().expect("a view joins Nation"),
            )
        })
    };
    let v5 = boundary(ColView::V5).map(|(stored_w_s, supplier, nation_integral)| {
        view_v5(
            stored_w_s,
            supplier,
            nation_integral,
            region_integral.as_ref().expect("V5 joins Region"),
        )
    });
    let v7 = boundary(ColView::V7).map(|(stored_w_s, supplier, nation_integral)| {
        view_v7(stored_w_s, supplier, nation_integral)
    });
    let v8 = boundary(ColView::V8).map(|(stored_w_s, supplier, nation_integral)| {
        view_v8(
            stored_w_s,
            supplier,
            nation_integral,
            region_integral.as_ref().expect("V8 joins Region"),
            &part.as_ref().expect("V8 joins Part").0,
        )
    });
    // `V21`'s own stored `W`, keyed by `l_suppkey` ([`STORED_W_REGION`]), joined with Supplier and
    // then Nation. Its rows are not `W_s`'s: V21 reads no chain, so it has its own.
    let v21 = pipeline21.as_ref().map(|pipeline| {
        view_v21(
            &pipeline.shared_pipeline_output(STORED_W_REGION),
            supplier_stream.expect("V21 joins Supplier"),
            nation_integral.as_ref().expect("V21 joins Nation"),
        )
    });
    let inputs = TrieInputs {
        customers: customers.map(|(_, handle)| handle),
        orders,
        lines,
        nation: nation.map(|(_, handle)| handle),
        supplier: supplier.map(|(_, handle)| handle),
        region: region.map(|(_, handle)| handle),
        part: part.map(|(_, handle)| handle),
    };
    (
        inputs,
        Views {
            v3,
            v12,
            v4,
            v10,
            v5,
            v18,
            v7,
            v8,
            v22,
            v13,
            v21,
        },
    )
}

/// `V5` above the sort boundary: `ΔW` by `l_suppkey` (`w_s`, the stored `W` that
/// [`SharedPipelineOutput`] holds) joined to Supplier on `s_suppkey`, keeping the rows whose
/// supplier is in the customer's nation, then to Nation and Region.
///
/// The join's delta is `ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`: `S⁺` is Supplier's own trace, and `W⁻` is the stored
/// `W` before this transaction (`stored_w`). Nation and Region never change, so their joins have
/// no term for a change of their own: each is an index nested-loop join of the delta with the
/// table's integral.
fn view_v5(
    stored_w_s: &SharedPipelineOutput<Tup1<i64>, SuppliedLine>,
    supplier: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
    region_integral: &Stream<RootCircuit, RegionVector>,
) -> Stream<RootCircuit, OrdZSet<ViewTuple5>> {
    // `l_suppkey = s_suppkey` is the join's key; `c_nationkey = s_nationkey` is checked in its
    // output function, and a row that passes moves on keyed by that nation. V5 filters no row of
    // `W` before the join.
    let in_nation: Stream<RootCircuit, SuppliedLineVector> = stored_w_s.join(
        supplier,
        |_suppkey, _line| true,
        |_suppkey, line, supplier| (supplier.0 == line.6).then(|| (Tup1::new(supplier.0), *line)),
    );
    in_nation
        .stream_join(nation_integral, |_, line, nation| -> NationedLine {
            Tup8::new(
                line.0,
                line.1,
                line.2,
                line.3,
                line.4,
                line.5,
                nation.0.clone(),
                nation.1,
            )
        })
        .map_index(|row| (Tup1::new(row.7), row.clone()))
        .stream_join(region_integral, |_, row, region| -> ViewTuple5 {
            Tup8::new(
                row.0,
                row.1,
                row.2,
                row.3,
                row.4,
                row.5,
                row.6.clone(),
                region.0.clone(),
            )
        })
}

/// `V7` above the sort boundary: the lines shipped in 1995 and 1996 of `w_s` joined to Supplier on
/// `s_suppkey`, then to Nation for the supplier's nation, and, re-indexed by the customer's
/// nation, to Nation again.
///
/// The σ on `l_shipdate` is the join's filter on `W`: a row it rejects costs no lookup in
/// Supplier's trace, and the shared `W_s⁻ ⋈ ΔS` is filtered by it.
fn view_v7(
    stored_w_s: &SharedPipelineOutput<Tup1<i64>, SuppliedLine>,
    supplier: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
) -> Stream<RootCircuit, OrdZSet<ViewTuple7>> {
    let supplied: Stream<RootCircuit, SuppliedLineVector> = stored_w_s.join(
        supplier,
        |_suppkey, line| q7::in_1995_96(line.7),
        |_suppkey, line, supplier| Some((Tup1::new(supplier.0), *line)),
    );
    supplied
        .stream_join(nation_integral, |_, line, nation| -> SuppNationed7 {
            Tup8::new(
                line.0,
                line.1,
                line.3,
                nation.0.clone(),
                line.6,
                line.7,
                line.4,
                line.5,
            )
        })
        .map_index(|row| (Tup1::new(row.4), row.clone()))
        .stream_join(nation_integral, |_, row, nation| -> ViewTuple7 {
            Tup8::new(
                row.0,
                row.1,
                row.2,
                row.3.clone(),
                nation.0.clone(),
                row.5,
                row.6,
                row.7,
            )
        })
}

/// `V8` above the sort boundary: the lines of orders placed in 1995 and 1996 of `w_s` joined to
/// Supplier, re-indexed by `l_partkey` (`w_p`, V8's own stored `W`) and joined to Part, then to
/// Nation for the customer's nation, to Nation again for the supplier's, and to Region for the
/// customer's region.
///
/// Joining Supplier first lets V8 share `W_s` with V5 and V7. The σ on `o_orderdate` is the first
/// join's filter on `W_s`; Part's join filters nothing more.
fn view_v8(
    stored_w_s: &SharedPipelineOutput<Tup1<i64>, SuppliedLine>,
    supplier: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
    region_integral: &Stream<RootCircuit, RegionVector>,
    part: &Stream<RootCircuit, PartVector>,
) -> Stream<RootCircuit, OrdZSet<ViewTuple8>> {
    let by_partkey: Stream<RootCircuit, SuppliedPartLineVector> = stored_w_s.join(
        supplier,
        |_suppkey, line| q8::passes_view_predicate(line.2),
        |_suppkey, line, supplier| -> Option<(Tup1<i64>, SuppliedPartLine)> {
            Some((
                Tup1::new(line.8),
                Tup8::new(
                    line.0, line.1, line.3, line.2, line.4, line.5, line.6, supplier.0,
                ),
            ))
        },
    );
    let stored_w_p = by_partkey.shared_pipeline_output(STORED_W_REGION);
    // Part's value is `p_type`; the row moves on keyed by the customer's nation.
    let parted: Stream<RootCircuit, PartedLineVector> = stored_w_p.join(
        part,
        |_partkey, _line| true,
        |_partkey, line, part| {
            Some((
                Tup1::new(line.6),
                Tup9::new(
                    line.0,
                    line.1,
                    line.2,
                    line.3,
                    line.4,
                    line.5,
                    line.6,
                    line.7,
                    part.0.clone(),
                ),
            ))
        },
    );
    parted
        .stream_join(nation_integral, |_, row, nation| {
            // The customer's nation gives the region key; the row moves on keyed by the
            // supplier's nation.
            Tup9::new(
                row.0,
                row.1,
                row.2,
                row.3,
                row.4,
                row.5,
                row.7,
                row.8.clone(),
                nation.1,
            )
        })
        .map_index(|row| (Tup1::new(row.6), row.clone()))
        .stream_join(nation_integral, |_, row, nation| {
            // The supplier's nation gives `nation`; the row moves on keyed by the region key.
            Tup9::new(
                row.0,
                row.1,
                row.2,
                row.3,
                row.4,
                row.5,
                row.7.clone(),
                nation.0.clone(),
                row.8,
            )
        })
        .map_index(|row| (Tup1::new(row.8), row.clone()))
        .stream_join(region_integral, |_, row, region| -> ViewTuple8 {
            Tup9::new(
                row.0,
                row.1,
                row.2,
                row.3,
                row.4,
                row.5,
                row.6.clone(),
                region.0.clone(),
                row.7.clone(),
            )
        })
}

/// A line of `V21` with its supplier's name, `(custkey, orderkey, linenumber, s_name)`, before
/// Nation's join; indexed by `s_nationkey`.
type NamedSupplierLine = Tup4<i64, i64, i32, SqlString>;
type NamedSupplierLines = OrdIndexedZSet<Tup1<i64>, NamedSupplierLine>;

/// `V21` above the sort boundary: `ΔV21ₚ` by `l_suppkey` (V21's own stored `W`) joined to Supplier
/// on `s_suppkey` for the name and the nation key, then to Nation's integral for `n_name`.
///
/// The join's delta is `ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`, with `W⁻` the stored `W` before this transaction.
/// Nation never changes, so its join is an index nested-loop join. A line whose supplier is not in
/// Supplier has no row, as in an inner join.
fn view_v21(
    stored_w: &SharedPipelineOutput<Tup1<i64>, Tup3<i64, i64, i32>>,
    supplier: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
) -> Stream<RootCircuit, OrdZSet<ViewTuple21>> {
    let supplied: Stream<RootCircuit, NamedSupplierLines> = stored_w.join(
        supplier,
        |_suppkey, _line| true,
        |_suppkey, line, supplier| -> Option<(Tup1<i64>, NamedSupplierLine)> {
            Some((
                Tup1::new(supplier.0),
                Tup4::new(line.0, line.1, line.2, supplier.1.clone()),
            ))
        },
    );
    supplied.stream_join(nation_integral, |_, row, nation| -> ViewTuple21 {
        Tup5::new(row.0, row.1, row.2, row.3.clone(), nation.0.clone())
    })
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

/// `V5` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord5 {
    field0: i64,
    field1: i64,
    field2: Date,
    field3: i32,
    field4: SqlDecimal<15, 2>,
    field5: SqlDecimal<4, 2>,
    field6: SqlString,
    field7: SqlString,
}

impl From<ViewRecord5> for ViewTuple5 {
    fn from(t: ViewRecord5) -> Self {
        Tup8::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
        )
    }
}

impl From<ViewTuple5> for ViewRecord5 {
    fn from(t: ViewTuple5) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
            field5: t.5,
            field6: t.6,
            field7: t.7,
        }
    }
}

deserialize_table_record!(ViewRecord5["v5", Variant, 8] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "o_orderkey", false, i64, |_| None),
    (field2, "o_orderdate", false, Date, |_| None),
    (field3, "l_linenumber", false, i32, |_| None),
    (field4, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field5, "l_discount", false, SqlDecimal<4, 2>, |_| None),
    (field6, "n_name", false, SqlString, |_| None),
    (field7, "r_name", false, SqlString, |_| None)
});
serialize_table_record!(ViewRecord5[8]{
    field0["c_custkey"]: i64,
    field1["o_orderkey"]: i64,
    field2["o_orderdate"]: Date,
    field3["l_linenumber"]: i32,
    field4["l_extendedprice"]: SqlDecimal<15, 2>,
    field5["l_discount"]: SqlDecimal<4, 2>,
    field6["n_name"]: SqlString,
    field7["r_name"]: SqlString
});

const VIEW_SCHEMA_5: &str = r#"{"name":"v5","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"n_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"r_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// `V18` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord18 {
    field0: i64,
    field1: SqlString,
    field2: i64,
    field3: Date,
    field4: SqlDecimal<15, 2>,
    field5: SqlDecimal<38, 2>,
    field6: SqlDecimal<38, 2>,
}

impl From<ViewRecord18> for ViewTuple18 {
    fn from(t: ViewRecord18) -> Self {
        Tup7::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6,
        )
    }
}

impl From<ViewTuple18> for ViewRecord18 {
    fn from(t: ViewTuple18) -> Self {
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

deserialize_table_record!(ViewRecord18["v18", Variant, 7] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "c_name", false, SqlString, |_| None),
    (field2, "o_orderkey", false, i64, |_| None),
    (field3, "o_orderdate", false, Date, |_| None),
    (field4, "o_totalprice", false, SqlDecimal<15, 2>, |_| None),
    (field5, "sum_quantity", false, SqlDecimal<38, 2>, |_| None),
    (field6, "order_quantity", false, SqlDecimal<38, 2>, |_| None)
});
serialize_table_record!(ViewRecord18[7]{
    field0["c_custkey"]: i64,
    field1["c_name"]: SqlString,
    field2["o_orderkey"]: i64,
    field3["o_orderdate"]: Date,
    field4["o_totalprice"]: SqlDecimal<15, 2>,
    field5["sum_quantity"]: SqlDecimal<38, 2>,
    field6["order_quantity"]: SqlDecimal<38, 2>
});

const VIEW_SCHEMA_18: &str = r#"{"name":"v18","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"c_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"o_totalprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"sum_quantity","case_sensitive":false,"columntype":{"nullable":false,"precision":38,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"order_quantity","case_sensitive":false,"columntype":{"nullable":false,"precision":38,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

/// `V7` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord7 {
    field0: i64,
    field1: i64,
    field2: i32,
    field3: SqlString,
    field4: SqlString,
    field5: Date,
    field6: SqlDecimal<15, 2>,
    field7: SqlDecimal<4, 2>,
}

impl From<ViewRecord7> for ViewTuple7 {
    fn from(t: ViewRecord7) -> Self {
        Tup8::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
        )
    }
}

impl From<ViewTuple7> for ViewRecord7 {
    fn from(t: ViewTuple7) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
            field5: t.5,
            field6: t.6,
            field7: t.7,
        }
    }
}

deserialize_table_record!(ViewRecord7["v7", Variant, 8] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "o_orderkey", false, i64, |_| None),
    (field2, "l_linenumber", false, i32, |_| None),
    (field3, "supp_nation", false, SqlString, |_| None),
    (field4, "cust_nation", false, SqlString, |_| None),
    (field5, "l_shipdate", false, Date, |_| None),
    (field6, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field7, "l_discount", false, SqlDecimal<4, 2>, |_| None)
});
serialize_table_record!(ViewRecord7[8]{
    field0["c_custkey"]: i64,
    field1["o_orderkey"]: i64,
    field2["l_linenumber"]: i32,
    field3["supp_nation"]: SqlString,
    field4["cust_nation"]: SqlString,
    field5["l_shipdate"]: Date,
    field6["l_extendedprice"]: SqlDecimal<15, 2>,
    field7["l_discount"]: SqlDecimal<4, 2>
});

const VIEW_SCHEMA_7: &str = r#"{"name":"v7","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"supp_nation","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"cust_nation","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"l_shipdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

/// `V8` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord8 {
    field0: i64,
    field1: i64,
    field2: i32,
    field3: Date,
    field4: SqlDecimal<15, 2>,
    field5: SqlDecimal<4, 2>,
    field6: SqlString,
    field7: SqlString,
    field8: SqlString,
}

impl From<ViewRecord8> for ViewTuple8 {
    fn from(t: ViewRecord8) -> Self {
        Tup9::new(
            t.field0, t.field1, t.field2, t.field3, t.field4, t.field5, t.field6, t.field7,
            t.field8,
        )
    }
}

impl From<ViewTuple8> for ViewRecord8 {
    fn from(t: ViewTuple8) -> Self {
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

deserialize_table_record!(ViewRecord8["v8", Variant, 9] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "o_orderkey", false, i64, |_| None),
    (field2, "l_linenumber", false, i32, |_| None),
    (field3, "o_orderdate", false, Date, |_| None),
    (field4, "l_extendedprice", false, SqlDecimal<15, 2>, |_| None),
    (field5, "l_discount", false, SqlDecimal<4, 2>, |_| None),
    (field6, "p_type", false, SqlString, |_| None),
    (field7, "r_name", false, SqlString, |_| None),
    (field8, "nation", false, SqlString, |_| None)
});
serialize_table_record!(ViewRecord8[9]{
    field0["c_custkey"]: i64,
    field1["o_orderkey"]: i64,
    field2["l_linenumber"]: i32,
    field3["o_orderdate"]: Date,
    field4["l_extendedprice"]: SqlDecimal<15, 2>,
    field5["l_discount"]: SqlDecimal<4, 2>,
    field6["p_type"]: SqlString,
    field7["r_name"]: SqlString,
    field8["nation"]: SqlString
});

const VIEW_SCHEMA_8: &str = r#"{"name":"v8","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"o_orderdate","case_sensitive":false,"columntype":{"nullable":false,"type":"DATE"},"unused":false},{"name":"l_extendedprice","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"l_discount","case_sensitive":false,"columntype":{"nullable":false,"precision":4,"scale":2,"type":"DECIMAL"},"unused":false},{"name":"p_type","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"r_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"nation","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// `V22` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord22 {
    field0: i64,
    field1: SqlString,
    field2: SqlDecimal<15, 2>,
}

impl From<ViewRecord22> for ViewTuple22 {
    fn from(t: ViewRecord22) -> Self {
        Tup3::new(t.field0, t.field1, t.field2)
    }
}

impl From<ViewTuple22> for ViewRecord22 {
    fn from(t: ViewTuple22) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
        }
    }
}

deserialize_table_record!(ViewRecord22["v22", Variant, 3] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "c_phone", false, SqlString, |_| None),
    (field2, "c_acctbal", false, SqlDecimal<15, 2>, |_| None)
});
serialize_table_record!(ViewRecord22[3]{
    field0["c_custkey"]: i64,
    field1["c_phone"]: SqlString,
    field2["c_acctbal"]: SqlDecimal<15, 2>
});

const VIEW_SCHEMA_22: &str = r#"{"name":"v22","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"c_phone","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"c_acctbal","case_sensitive":false,"columntype":{"nullable":false,"precision":15,"scale":2,"type":"DECIMAL"},"unused":false}],"materialized":true}"#;

/// `V13` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord13 {
    field0: i64,
    field1: Option<i64>,
    field2: Option<SqlString>,
}

impl From<ViewRecord13> for ViewTuple13 {
    fn from(t: ViewRecord13) -> Self {
        Tup3::new(t.field0, t.field1, t.field2)
    }
}

impl From<ViewTuple13> for ViewRecord13 {
    fn from(t: ViewTuple13) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
        }
    }
}

deserialize_table_record!(ViewRecord13["v13", Variant, 3] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "o_orderkey", false, Option<i64>, |_| Some(None)),
    (field2, "o_comment", false, Option<SqlString>, |_| Some(None))
});
serialize_table_record!(ViewRecord13[3]{
    field0["c_custkey"]: i64,
    field1["o_orderkey"]: Option<i64>,
    field2["o_comment"]: Option<SqlString>
});

const VIEW_SCHEMA_13: &str = r#"{"name":"v13","case_sensitive":false,"fields":[{"name":"c_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":true,"type":"BIGINT"},"unused":false},{"name":"o_comment","case_sensitive":false,"columntype":{"nullable":true,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

/// `V21` as the catalog registers it: the same record and relation as the generated circuit's.
#[derive(Clone, Debug, Eq, PartialEq, Default, PartialOrd, Ord)]
pub struct ViewRecord21 {
    field0: i64,
    field1: i64,
    field2: i32,
    field3: SqlString,
    field4: SqlString,
}

impl From<ViewRecord21> for ViewTuple21 {
    fn from(t: ViewRecord21) -> Self {
        Tup5::new(t.field0, t.field1, t.field2, t.field3, t.field4)
    }
}

impl From<ViewTuple21> for ViewRecord21 {
    fn from(t: ViewTuple21) -> Self {
        Self {
            field0: t.0,
            field1: t.1,
            field2: t.2,
            field3: t.3,
            field4: t.4,
        }
    }
}

deserialize_table_record!(ViewRecord21["v21", Variant, 5] {
    (field0, "o_custkey", false, i64, |_| None),
    (field1, "o_orderkey", false, i64, |_| None),
    (field2, "l_linenumber", false, i32, |_| None),
    (field3, "s_name", false, SqlString, |_| None),
    (field4, "n_name", false, SqlString, |_| None)
});
serialize_table_record!(ViewRecord21[5]{
    field0["o_custkey"]: i64,
    field1["o_orderkey"]: i64,
    field2["l_linenumber"]: i32,
    field3["s_name"]: SqlString,
    field4["n_name"]: SqlString
});

const VIEW_SCHEMA_21: &str = r#"{"name":"v21","case_sensitive":false,"fields":[{"name":"o_custkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"o_orderkey","case_sensitive":false,"columntype":{"nullable":false,"type":"BIGINT"},"unused":false},{"name":"l_linenumber","case_sensitive":false,"columntype":{"nullable":false,"type":"INTEGER"},"unused":false},{"name":"s_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false},{"name":"n_name","case_sensitive":false,"columntype":{"nullable":false,"precision":-1,"type":"VARCHAR"},"unused":false}],"materialized":true}"#;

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
    if let Some(v5) = views.v5 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord5>(
            Some("q3-trie-view-circuit/v5"),
            v5,
            VIEW_SCHEMA_5,
        );
    }
    if let Some(v18) = views.v18 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord18>(
            Some("q3-trie-view-circuit/v18"),
            v18,
            VIEW_SCHEMA_18,
        );
    }
    if let Some(v7) = views.v7 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord7>(
            Some("q3-trie-view-circuit/v7"),
            v7,
            VIEW_SCHEMA_7,
        );
    }
    if let Some(v8) = views.v8 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord8>(
            Some("q3-trie-view-circuit/v8"),
            v8,
            VIEW_SCHEMA_8,
        );
    }
    if let Some(v22) = views.v22 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord22>(
            Some("q3-trie-view-circuit/v22"),
            v22,
            VIEW_SCHEMA_22,
        );
    }
    if let Some(v13) = views.v13 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord13>(
            Some("q3-trie-view-circuit/v13"),
            v13,
            VIEW_SCHEMA_13,
        );
    }
    if let Some(v21) = views.v21 {
        catalog.register_materialized_output_zset_persistent::<_, ViewRecord21>(
            Some("q3-trie-view-circuit/v21"),
            v21,
            VIEW_SCHEMA_21,
        );
    }
    Ok((catalog, inputs))
}

#[cfg(test)]
mod tests;
