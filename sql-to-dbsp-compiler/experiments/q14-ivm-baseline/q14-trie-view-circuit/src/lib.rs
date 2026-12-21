//! The view circuit over MI_P, written by hand like `q3-trie-view-circuit`.
//!
//! It maintains `V14 = Lineitem ⋈ Part`, `V19 = σ(Lineitem) ⋈ σ(Part)`,
//! `V20 = Partsupp ⋈ Part`, and `V17`, the line items far below their part's
//! average quantity, all on `partkey` (`../views/`), or the build's subset of them
//! ([`VIEWS`]). The first three are one DBSP join each, whose two partner reads
//! come from the merged index (decision of 2026-11-11): `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`,
//! or the same with Partsupp. `V17` is DBSP's aggregate and two joins, with every
//! state they read from the index too ([`merged_index_p::q17`]). The views share
//! the readers of [`merged_index_p::mip_views`] and the three inputs.
//!
//! The inputs are the transaction's driving deltas `ΔP`, `ΔPS` and `ΔL`, which
//! [`MipViews::collect`] returns. The driver sets them into three input handles
//! ([`TrieInputs`]), each indexed by `partkey`, the join key and the trie's
//! root.
//!
//! The views' columns and JSON match the generated circuit's. A line's value
//! carries `l_suppkey` (the reader needs it to keep rows in index order) and the
//! columns of the other views; each view drops what it does not select. There is
//! no `ERROR_VIEW`.

use dbsp::{
    circuit::RootCircuit,
    utils::{Tup4, Tup6, Tup7, Tup9},
    Error, InputHandle, OrdZSet, Stream,
};
use dbsp_adapters::Catalog;
use feldera_sqllib::{Date, SqlDecimal, SqlString, Variant};
use feldera_types::{deserialize_table_record, serialize_table_record};
use merged_index_p::{
    mip_deltas::{
        DrivingDeltas, LineitemByPartkeyVector, PartByPartkeyVector, PartsuppByPartkeyVector,
    },
    mip_views::{MipView, MipViews, ViewSet},
    q14, q17, q19, q20,
};

/// The views of this build, from the Cargo features `view-v14` and its siblings.
/// The driver makes its [`MipViews`] for this set.
pub const VIEWS: ViewSet = ViewSet::NONE
    .with(MipView::V14, cfg!(feature = "view-v14"))
    .with(MipView::V17, cfg!(feature = "view-v17"))
    .with(MipView::V19, cfg!(feature = "view-v19"))
    .with(MipView::V20, cfg!(feature = "view-v20"));

/// A row of `V14`: `(p_partkey, p_type, l_orderkey, l_linenumber,
/// l_extendedprice, l_discount, l_shipdate)`.
pub type V14Tuple = Tup7<i64, SqlString, i64, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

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

/// The circuit's three input handles. Each takes one whole driving delta,
/// indexed by `partkey`.
#[derive(Clone)]
pub struct TrieInputs {
    pub parts: InputHandle<PartByPartkeyVector>,
    pub supplies: InputHandle<PartsuppByPartkeyVector>,
    pub lines: InputHandle<LineitemByPartkeyVector>,
}

impl TrieInputs {
    /// Hands one transaction's driving deltas to the circuit's one worker.
    /// `Input` emits them on the transaction's next step.
    pub fn set(&self, deltas: DrivingDeltas) {
        self.parts.set_for_worker(0, deltas.parts);
        self.supplies.set_for_worker(0, deltas.supplies);
        self.lines.set_for_worker(0, deltas.lines);
    }
}

/// The streams of the views' changes; `None` for a view that the circuit's
/// [`MipViews`] does not maintain.
pub struct ViewStreams {
    pub v14: Option<Stream<RootCircuit, OrdZSet<V14Tuple>>>,
    pub v17: Option<Stream<RootCircuit, OrdZSet<V17Tuple>>>,
    pub v19: Option<Stream<RootCircuit, OrdZSet<V19Tuple>>>,
    pub v20: Option<Stream<RootCircuit, OrdZSet<V20Tuple>>>,
}

/// Builds the operators of the views that `state` maintains, and returns the input
/// handles and the views' changes.
pub fn views(circuit: &mut RootCircuit, state: MipViews) -> (TrieInputs, ViewStreams) {
    let (parts_by_partkey, parts) = circuit.add_input_stream::<PartByPartkeyVector>();
    let (supplies_by_partkey, supplies) = circuit.add_input_stream::<PartsuppByPartkeyVector>();
    let (lines_by_partkey, lines) = circuit.add_input_stream::<LineitemByPartkeyVector>();
    let built = state.view_set();

    // The columns of a line, a supply and a part are `LineRow`, `SupplyRow` and
    // `PartColumns`.
    let v14 = built.contains(MipView::V14).then(|| {
        q14::join_lineitems_parts(
            &lines_by_partkey,
            &parts_by_partkey,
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
            &lines_by_partkey,
            &parts_by_partkey,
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
            &lines_by_partkey,
            &parts_by_partkey,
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
    let v20 = built.contains(MipView::V20).then(|| {
        q20::join_supplies_parts(
            &supplies_by_partkey,
            &parts_by_partkey,
            state.clone(),
            |partkey, supply, part| -> V20Tuple {
                Tup4::new(partkey.0, part.4.clone(), supply.0, supply.1)
            },
        )
    });
    let inputs = TrieInputs {
        parts,
        supplies,
        lines,
    };
    (inputs, ViewStreams { v14, v17, v19, v20 })
}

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
    if let Some(v14) = views.v14 {
        catalog.register_materialized_output_zset_persistent::<_, V14Record>(
            Some("q14-trie-view-circuit/v14"),
            v14,
            V14_SCHEMA,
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
