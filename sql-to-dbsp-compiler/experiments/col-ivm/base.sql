-- Base circuit: the three tables of COL's schema with primary keys and no view. The driver
-- applies each transaction here first, so the primary-key input maps hold the base relations
-- and their net delta is what the view circuit (q3.sql) receives. Compile with --alltables,
-- because no view reads the tables.
--
-- The tables carry every column of ../merged-index-col/schema.sql, the union of the columns of
-- the eleven queries COL serves (user decision of 2026-12-03), so that native's base tables
-- and the merged index store the same columns. `base_tables_are_cols_schema` (src/data.rs)
-- fails when the two files' tables differ: edit schema.sql first, then copy its tables here.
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

-- Nation lies outside COL, so it is not in schema.sql, and `base_tables_are_cols_schema` covers
-- only the three tables above. Q10 joins it (and Q5, Q7, Q8 and Q21 will); it is assumed
-- unchanging, so the driver loads it in the first load transaction and refuses a later change.
-- It carries every dbgen column.
CREATE TABLE Nation (
    n_nationkey BIGINT NOT NULL PRIMARY KEY,
    n_name VARCHAR NOT NULL,
    n_regionkey BIGINT NOT NULL,
    n_comment VARCHAR NOT NULL
);
