# COL's columns: the union of eleven queries

COL's payloads carry the union of the columns that the views of the eleven TPC-H queries it serves read from Customer, Orders, and Lineitem (user decision of 2026-12-03, [decisions.md](decisions.md)). The schema is [`schema.sql`](../../../sql-to-dbsp-compiler/experiments/merged-index-col/schema.sql) and the spec [`col.mi`](../../../sql-to-dbsp-compiler/experiments/merged-index-col/col.mi). This page records where each column comes from, so adding a query is a diff against it.

## Source

Each query's view is `qNN_view.sql` in the sibling repository `merged_index_vldb2026_slides`, under `figures/feldera/tpch-views/` (the parameter filters move up and stop at the grouping, so the columns they test are columns of the view). A query reads a column if its view selects it, filters on it, or joins on it. Customer, Orders, and Lineitem are COL's trie tables; Supplier, Nation, Region, and Part are outside the index: a view joins them above its pipeline's sort boundary, in stock DBSP ([pipeline-boundary.md](pipeline-boundary.md)). A COL row carries the column that joins to them (`c_nationkey`, `l_suppkey`, `l_partkey`).

Columns that are trie keys (`c_custkey`, `o_custkey`, `o_orderkey`, `l_orderkey`, `l_linenumber`) are in the folded key, not the payload.

## Per query

| Query | Customer | Orders | Lineitem |
| --- | --- | --- | --- |
| Q3 | `c_mktsegment` | `o_orderdate`, `o_shippriority` | `l_extendedprice`, `l_discount`, `l_shipdate` |
| Q4 | | `o_orderdate`, `o_orderpriority` | `l_commitdate`, `l_receiptdate` (the `exists` predicate) |
| Q5 | `c_nationkey` (joins Supplier) | `o_orderdate` | `l_suppkey`, `l_extendedprice`, `l_discount` |
| Q7 | `c_nationkey` | | `l_suppkey`, `l_shipdate`, `l_extendedprice`, `l_discount` |
| Q8 | `c_nationkey` | `o_orderdate` | `l_partkey`, `l_suppkey`, `l_extendedprice`, `l_discount` |
| Q10 | `c_name`, `c_address`, `c_nationkey`, `c_phone`, `c_acctbal`, `c_comment` | `o_orderdate` | `l_returnflag`, `l_extendedprice`, `l_discount` |
| Q12 | | `o_orderpriority` | `l_shipmode`, `l_commitdate`, `l_receiptdate`, `l_shipdate` |
| Q13 | | `o_comment` | |
| Q18 | `c_name` | `o_orderdate`, `o_totalprice` | `l_quantity` (summed per order) |
| Q21 | | `o_orderstatus` | `l_suppkey`, `l_commitdate`, `l_receiptdate` |
| Q22 | `c_phone`, `c_acctbal` | | |

## Union, in payload order

Payload order is schema order (TPC-H's column order). The packed bytes follow it, so the golden bytes in `merged-index-col/src/tests.rs` pin it.

| Table | Payload columns | Read by |
| --- | --- | --- |
| Customer (7) | `c_name`, `c_address`, `c_nationkey`, `c_phone`, `c_acctbal`, `c_mktsegment`, `c_comment` | Q10, Q18; Q10; Q5, Q7, Q8, Q10; Q10, Q22; Q10, Q22; Q3; Q10 |
| Orders (6) | `o_orderstatus`, `o_totalprice`, `o_orderdate`, `o_orderpriority`, `o_shippriority`, `o_comment` | Q21; Q18; Q3, Q4, Q5, Q8, Q10, Q18; Q4, Q12; Q3; Q13 |
| Lineitem (10) | `l_partkey`, `l_suppkey`, `l_quantity`, `l_extendedprice`, `l_discount`, `l_returnflag`, `l_shipdate`, `l_commitdate`, `l_receiptdate`, `l_shipmode` | Q8; Q5, Q7, Q8, Q21; Q18; Q3, Q5, Q7, Q8, Q10; Q3, Q5, Q7, Q8, Q10; Q10; Q3, Q7, Q12; Q4, Q12, Q21; Q4, Q12, Q21; Q12 |

`l_partkey` (Q8) has been in Lineitem's payload since version 24. From measurement version 34 it is also in the circuits' line row (`LineColumns` of `merged-index-col`, which holds a column a further view adds last, so the others' positions stay), which `LineRow` widens to eleven columns (`Tup11`, declared in the crate, since DBSP's tuples stop at ten). The index's encoding and `schema.sql` are unchanged.

Left out because no view reads them: `o_clerk`, `l_tax`, `l_linestatus`, `l_shipinstruct`, `l_comment`.

## Types

Keys are `BIGINT` and `l_linenumber` and `o_shippriority` are `INTEGER`, as in Q3. Strings are `VARCHAR` (TPC-H's `CHAR(n)` would pad). Money and quantities are `DECIMAL(15, 2)` as in TPC-H's DDL; `l_discount` stays `DECIMAL(4, 2)` as Q3 already had it. Dates are `DATE`. A column's type decides its packed width (see [storage-layout.md](storage-layout.md)).

## Values

Every query's base tables carry all of `schema.sql`'s columns, so the index stores real values in both modes (user decision of 2026-12-03; Q3 from measurement version 25). `merged_index_col::placeholder` is a test fixture only. See [new-merged-index.md](new-merged-index.md#adding-a-query-to-an-existing-index).
