//! V8's part of the shared chain.
//!
//! Q8 joins Part, Lineitem, Supplier, Orders, Customer, Nation (twice) and Region, with the
//! predicate `o_orderdate BETWEEN '1995-01-01' AND '1996-12-31'` (it uses no substitution
//! parameter, so it stays in the maintained view). V8 is a consumer of the chain `C ⋈ O ⋈ L`
//! ([`crate::q3`]) that asks for the order of every line, as V3 and V5 do: its σ tests the order,
//! which neither a line source on `J⁺` nor the chain's gate on `ΔL` can see, so the circuit
//! applies it to `ΔW`, above the chain ([`passes_view_predicate`]).

use feldera_sqllib::Date;

use crate::q7;

/// Q8's predicate σ on an order's date, the same range as Q7's `l_shipdate` ([`q7::in_1995_96`]).
pub fn passes_view_predicate(order_date: Date) -> bool {
    q7::in_1995_96(order_date)
}
