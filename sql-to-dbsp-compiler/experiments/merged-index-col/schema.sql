-- Tables of the COL merged index (Customer > Orders > Lineitem).
--
-- COL serves eleven TPC-H queries: Q3, Q4, Q5, Q7, Q8, Q10, Q12, Q13, Q18, Q21,
-- and Q22 (user decision of 2026-12-03). Each table holds its primary key, the
-- columns COL's key trie uses, and the union of the columns that those queries'
-- views read, including the columns that they join on with a table outside COL
-- (c_nationkey, l_partkey, l_suppkey). The per-query derivation is in
-- docs/design/merged-index/col-columns.md.
--
-- Adding a query adds its columns here and in col.mi, then regenerates
-- src/generated.rs ("Adding a query to an existing index" in
-- docs/design/merged-index/new-merged-index.md). Q3's own view definition stays
-- in ../q3-ivm-baseline/query.sql.

CREATE TABLE Customer (
    c_custkey BIGINT NOT NULL PRIMARY KEY,
    c_name VARCHAR NOT NULL,
    c_address VARCHAR NOT NULL,
    c_nationkey BIGINT NOT NULL,
    c_phone VARCHAR NOT NULL,
    c_acctbal DECIMAL(15, 2) NOT NULL,
    c_mktsegment VARCHAR NOT NULL,
    c_comment VARCHAR NOT NULL
);

CREATE TABLE Orders (
    o_orderkey BIGINT NOT NULL PRIMARY KEY,
    o_custkey BIGINT NOT NULL,
    o_orderstatus VARCHAR NOT NULL,
    o_totalprice DECIMAL(15, 2) NOT NULL,
    o_orderdate DATE NOT NULL,
    o_orderpriority VARCHAR NOT NULL,
    o_shippriority INTEGER NOT NULL,
    o_comment VARCHAR NOT NULL
);

CREATE TABLE Lineitem (
    l_orderkey BIGINT NOT NULL,
    l_linenumber INTEGER NOT NULL,
    l_partkey BIGINT NOT NULL,
    l_suppkey BIGINT NOT NULL,
    l_quantity DECIMAL(15, 2) NOT NULL,
    l_extendedprice DECIMAL(15, 2) NOT NULL,
    l_discount DECIMAL(4, 2) NOT NULL,
    l_returnflag VARCHAR NOT NULL,
    l_shipdate DATE NOT NULL,
    l_commitdate DATE NOT NULL,
    l_receiptdate DATE NOT NULL,
    l_shipmode VARCHAR NOT NULL,
    PRIMARY KEY (l_orderkey, l_linenumber)
);

CREATE MATERIALIZED VIEW V AS
SELECT c.c_custkey, o.o_orderkey, l.l_linenumber
FROM Customer AS c
JOIN Orders AS o ON c.c_custkey = o.o_custkey
JOIN Lineitem AS l ON o.o_orderkey = l.l_orderkey;
