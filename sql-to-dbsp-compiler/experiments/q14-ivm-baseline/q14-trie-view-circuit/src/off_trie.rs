//! What lies above the sort boundary: the tables outside the index, and the stock
//! DBSP operators that join them to the trie pipeline's output
//! (`docs/design/merged-index/pipeline-boundary.md`).

use dbsp::{
    circuit::RootCircuit,
    utils::{Tup1, Tup3, Tup4},
    OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::SqlString;

use crate::V16Tuple;

/// The suppliers, indexed by `s_suppkey`: `(s_comment)`. A supplier may change at
/// any time.
pub type SupplierVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

/// One transaction's changes of the tables outside the index. They never reach it:
/// the driver builds them from the base circuit's net delta.
#[derive(Default)]
pub struct OffTrieDeltas {
    pub suppliers: SupplierVector,
}

/// `V16`'s grouping columns: `(p_brand, p_type, p_size)`.
pub type PartGroup = Tup3<SqlString, SqlString, i32>;

/// `ΔW = Δ(Partsupp ⋈ Part)` by `ps_suppkey`, with the columns that the views above
/// the boundary read. Its integral is the stored `W`
/// ([`STORED_W_REGION`](crate::STORED_W_REGION)).
pub type SuppliedPartVector = OrdIndexedZSet<Tup1<i64>, PartGroup>;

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
/// that have complaints. DBSP's antijoin answers a change of either side from two
/// traces: `W`'s and that of those suppliers' keys. It asks for the integral of
/// `supplied_parts`, and DBSP's trace cache returns the stored `W`
/// ([`STORED_W_REGION`](crate::STORED_W_REGION)); the test
/// `the_graph_holds_one_trace_of_w_and_none_in_the_trie_pipeline` checks that no
/// second copy exists. A supplier that supplies two parts of a group counts once, so
/// the count is over the distinct pairs.
pub fn view_v16(
    supplied_parts: &Stream<RootCircuit, SuppliedPartVector>,
    suppliers: &Stream<RootCircuit, SupplierVector>,
) -> Stream<RootCircuit, OrdZSet<V16Tuple>> {
    let complained = suppliers.filter(|(_, supplier)| has_complaints(&supplier.0));
    supplied_parts
        .antijoin(&complained)
        .map_index(|(supplier, group)| (group.clone(), *supplier))
        .distinct()
        .weighted_count()
        .map(|(group, count)| Tup4::new(group.0.clone(), group.1.clone(), group.2, *count))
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
