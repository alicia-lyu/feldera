//! What lies above the sort boundary: the tables outside the index, and the stock
//! DBSP operators that join them to the trie pipeline's output
//! (`docs/design/merged-index/pipeline-boundary.md`).

use dbsp::{
    circuit::RootCircuit,
    mono::SharedPipelineOutput,
    utils::{Tup0, Tup1, Tup10, Tup2, Tup3, Tup4, Tup6, Tup8},
    OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{Tup13, V16Tuple, V2Tuple, V9Tuple, STORED_W_REGION};

/// The columns of a supplier that some view reads: `(s_comment, s_name, s_address,
/// s_nationkey, s_phone, s_acctbal)`. A column that a further view adds goes last.
pub type SupplierColumns = Tup6<SqlString, SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>>;

/// The suppliers, indexed by `s_suppkey`. A supplier may change at any time.
pub type SupplierVector = OrdIndexedZSet<Tup1<i64>, SupplierColumns>;

/// The nations, indexed by `n_nationkey`: `(n_name, n_regionkey)`. They are assumed
/// unchanging (decision of 2026-12-14): the driver refuses a change after the load.
pub type NationVector = OrdIndexedZSet<Tup1<i64>, Tup2<SqlString, i64>>;

/// The regions, indexed by `r_regionkey`: `(r_name)`, unchanging as the nations are.
pub type RegionVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

/// The orders, indexed by `o_orderkey`: `(o_orderdate)`. An order may change at any
/// time: TPC-H's refreshes insert and delete orders with their line items.
pub type OrdersVector = OrdIndexedZSet<Tup1<i64>, Tup1<Date>>;

/// One transaction's changes of the tables outside the index. They never reach it:
/// the driver builds them from the base circuit's net delta.
#[derive(Default)]
pub struct OffTrieDeltas {
    pub suppliers: SupplierVector,
    pub nations: NationVector,
    pub regions: RegionVector,
    pub orders: OrdersVector,
}

/// `V16`'s grouping columns: `(p_brand, p_type, p_size)`.
pub type PartGroup = Tup3<SqlString, SqlString, i32>;

/// The columns of a supply and its part that some view above the boundary reads:
/// `(p_brand, p_type, p_size, p_partkey, p_mfgr, ps_supplycost)`. A column that a
/// further view adds goes last.
pub type SuppliedPartColumns = Tup6<SqlString, SqlString, i32, i64, SqlString, SqlDecimal<15, 2>>;

/// `ΔW = Δ(Partsupp ⋈ Part)` by `ps_suppkey`. Its integral is the stored `W`
/// ([`STORED_W_REGION`](crate::STORED_W_REGION)), one for every view that joins
/// Supplier.
pub type SuppliedPartVector = OrdIndexedZSet<Tup1<i64>, SuppliedPartColumns>;

/// The stored `W` of [`SuppliedPartVector`], which `V2` and `V16` join with Supplier
/// and with the suppliers that have complaints.
pub type StoredSuppliedParts = SharedPipelineOutput<Tup1<i64>, SuppliedPartColumns>;

/// The columns of a line item with its part and its supply that `V9` reads:
/// `(p_partkey, p_name, l_linenumber, l_quantity, l_extendedprice, l_discount,
/// ps_supplycost, l_suppkey)`.
pub type SoldLineColumns = Tup8<
    i64,
    SqlString,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
    SqlDecimal<15, 2>,
    i64,
>;

/// `ΔW = Δ(Lineitem ⋈ Partsupp ⋈ Part)` by `l_orderkey`. Its integral is `V9`'s stored
/// `W` ([`STORED_W_REGION`](crate::STORED_W_REGION)).
pub type SoldLineVector = OrdIndexedZSet<Tup1<i64>, SoldLineColumns>;

/// The stored `W` of [`SoldLineVector`], which `V9` joins with Orders.
pub type StoredSoldLines = SharedPipelineOutput<Tup1<i64>, SoldLineColumns>;

/// Q16's test of `s_comment`, `LIKE '%Customer%Complaints%'`: the first word, and
/// the second somewhere after it.
pub fn has_complaints(comment: &SqlString) -> bool {
    comment
        .str()
        .split_once("Customer")
        .is_some_and(|(_, rest)| rest.contains("Complaints"))
}

/// `V16`: for each brand, type and size, how many suppliers without a complaint
/// supply a part of it.
///
/// `NOT IN` is an antijoin, since neither key is nullable: `W` without the suppliers
/// that have complaints. DBSP's antijoin is `W − W ⋈ distinct(keys)`; here the same
/// identity joins through the handle, so its term for a change of those suppliers,
/// `W⁻ ⋈ Δ(keys)`, reads the one stored `W`. A supplier that supplies two parts of a
/// group counts once, so the count is over the distinct pairs.
pub fn view_v16(
    supplied_parts: &Stream<RootCircuit, SuppliedPartVector>,
    stored_w_s: &StoredSuppliedParts,
    suppliers: &Stream<RootCircuit, SupplierVector>,
) -> Stream<RootCircuit, OrdZSet<V16Tuple>> {
    let complained: Stream<RootCircuit, OrdIndexedZSet<Tup1<i64>, Tup0>> = suppliers
        .filter(|(_, supplier)| has_complaints(&supplier.0))
        .map_index(|(suppkey, _)| (*suppkey, Tup0::new()))
        .distinct();
    let excluded: Stream<RootCircuit, SuppliedPartVector> = stored_w_s.join(
        &complained,
        |_suppkey, _part| true,
        |suppkey, part, _| Some((*suppkey, part.clone())),
    );
    supplied_parts
        .minus(&excluded)
        .map_index(|(supplier, part)| {
            let group: PartGroup = Tup3::new(part.0.clone(), part.1.clone(), part.2);
            (group, *supplier)
        })
        .distinct()
        .weighted_count()
        .map(|(group, count)| Tup4::new(group.0.clone(), group.1.clone(), group.2, *count))
}

/// A supply of a part with its supplier: `(s_suppkey, the supply's and the part's
/// columns, the supplier's)`.
type SuppliedBy = Tup3<i64, SuppliedPartColumns, SupplierColumns>;

/// `V2`: `W` joined to Supplier on `s_suppkey`, then to Nation and Region.
///
/// The join with Supplier has the delta `ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`: `S⁺` is Supplier's own
/// trace, and `W⁻` is the stored `W` before the transaction, which the handle reads.
/// Nation and Region never change, so their joins have no term for a change of their
/// own: each is an index nested-loop join of the delta with the table's integral, as in
/// COL's `V5`.
pub fn view_v2(
    stored_w_s: &StoredSuppliedParts,
    suppliers: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
    region_integral: &Stream<RootCircuit, RegionVector>,
) -> Stream<RootCircuit, OrdZSet<V2Tuple>> {
    let by_nation: Stream<RootCircuit, OrdIndexedZSet<Tup1<i64>, SuppliedBy>> = stored_w_s.join(
        suppliers,
        |_suppkey, _part| true,
        |suppkey, part, supplier| {
            let row = Tup3::new(suppkey.0, part.clone(), supplier.clone());
            Some((Tup1::new(supplier.3), row))
        },
    );
    by_nation
        .stream_join(nation_integral, |_, row, nation| {
            Tup2::new(row.clone(), nation.clone())
        })
        .map_index(|Tup2(row, nation)| {
            let value = Tup2::new(row.clone(), nation.0.clone());
            (Tup1::new(nation.1), value)
        })
        .stream_join(
            region_integral,
            |_, Tup2(Tup3(suppkey, part, supplier), nation_name), region| -> V2Tuple {
                Tup13::new(
                    part.3,
                    part.4.clone(),
                    part.1.clone(),
                    part.2,
                    *suppkey,
                    part.5,
                    supplier.1.clone(),
                    supplier.2.clone(),
                    supplier.4.clone(),
                    supplier.5,
                    supplier.0.clone(),
                    nation_name.clone(),
                    region.0.clone(),
                )
            },
        )
}

/// A line item with its order: `(l_orderkey, the line's columns, o_orderdate)`.
type OrderedLine = Tup3<i64, SoldLineColumns, Date>;

/// `V9`: `W` joined to Orders on `l_orderkey`, then to Supplier on `l_suppkey`, then to
/// Nation.
///
/// Orders and Supplier may both change, so each join answers a change of either side
/// from two traces, its partner's and a stored `W`: `W_o`, by order, is the pipeline's
/// output, and `W_s`, by supplier, is the first join's output `W ⋈ Orders`, stored here
/// as COL's `V8` stores its second, `W_p`. Nation never changes, so it is an index
/// nested-loop join, as in [`view_v2`].
pub fn view_v9(
    stored_w_o: &StoredSoldLines,
    orders: &Stream<RootCircuit, OrdersVector>,
    suppliers: &Stream<RootCircuit, SupplierVector>,
    nation_integral: &Stream<RootCircuit, NationVector>,
) -> Stream<RootCircuit, OrdZSet<V9Tuple>> {
    let by_supplier: Stream<RootCircuit, OrdIndexedZSet<Tup1<i64>, OrderedLine>> = stored_w_o.join(
        orders,
        |_orderkey, _line| true,
        |orderkey, line, order| {
            let row = Tup3::new(orderkey.0, line.clone(), order.0);
            Some((Tup1::new(line.7), row))
        },
    );
    let stored_w_s = by_supplier.shared_pipeline_output(STORED_W_REGION);
    let by_nation: Stream<RootCircuit, OrdIndexedZSet<Tup1<i64>, OrderedLine>> = stored_w_s.join(
        suppliers,
        |_suppkey, _row| true,
        |_suppkey, row, supplier| Some((Tup1::new(supplier.3), row.clone())),
    );
    by_nation.stream_join(
        nation_integral,
        |_, Tup3(orderkey, line, orderdate), nation| -> V9Tuple {
            Tup10::new(
                line.0,
                line.1.clone(),
                *orderkey,
                line.2,
                line.3,
                line.4,
                line.5,
                line.6,
                *orderdate,
                nation.0.clone(),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complaint_names_a_customer_first() {
        for (comment, complains) in [
            ("Customer Complaints", true),
            ("the Customer had loud Complaints.", true),
            ("CustomerComplaints", true),
            ("Complaints of a Customer", false),
            ("Complaints: a Customer had Complaints", true),
            ("customer complaints", false),
            ("Customer Recommends", false),
            ("", false),
        ] {
            assert_eq!(has_complaints(&comment.into()), complains, "{comment}");
        }
    }
}
