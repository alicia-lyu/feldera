-- View circuit: the same tables without keys, so they compile to Z-set inputs, and the
-- predicate-free maintained inputs to the residual computations of TPC-H Q3, Q12, and Q4. The
-- tables carry the union of the columns of the views over them (Q3's, Q12's, and Q4's), not all of COL's. The
-- driver feeds each table the base circuit's net delta (base.sql), with full rows for deletions.
CREATE TABLE Customer (
    c_custkey BIGINT NOT NULL,
    c_mktsegment VARCHAR NOT NULL
);

CREATE TABLE Orders (
    o_orderkey BIGINT NOT NULL,
    o_custkey BIGINT NOT NULL,
    o_orderdate DATE NOT NULL,
    o_orderpriority VARCHAR NOT NULL,
    o_shippriority INTEGER NOT NULL
);

CREATE TABLE Lineitem (
    l_orderkey BIGINT NOT NULL,
    l_linenumber INTEGER NOT NULL,
    l_extendedprice DECIMAL(15, 2) NOT NULL,
    l_discount DECIMAL(4, 2) NOT NULL,
    l_shipdate DATE NOT NULL,
    l_commitdate DATE NOT NULL,
    l_receiptdate DATE NOT NULL,
    l_shipmode VARCHAR NOT NULL
);

-- Q3 without its predicates (all of them use substitution parameters).
CREATE MATERIALIZED VIEW V3 AS
SELECT c.c_custkey, c.c_mktsegment,
       o.o_orderkey, o.o_orderdate, o.o_shippriority,
       l.l_linenumber, l.l_extendedprice, l.l_discount, l.l_shipdate
FROM Customer AS c
JOIN Orders AS o ON c.c_custkey = o.o_custkey
JOIN Lineitem AS l ON o.o_orderkey = l.l_orderkey;

-- Q12 with the predicates that use no substitution parameter. Its `l_shipmode IN (...)` and
-- `l_receiptdate` range go to the residual query, so those columns are selected, with the
-- row's identity (`o_orderkey`, `l_linenumber`) and `o_orderpriority`.
CREATE MATERIALIZED VIEW V12 AS
SELECT o.o_orderkey, l.l_linenumber, o.o_orderpriority, l.l_shipmode, l.l_receiptdate
FROM Orders AS o
JOIN Lineitem AS l ON o.o_orderkey = l.l_orderkey
WHERE l.l_commitdate < l.l_receiptdate AND l.l_shipdate < l.l_commitdate;

-- Q4 with the predicate that uses no substitution parameter: an order is in the view if it has a
-- line that was committed before it was received. The three-month `o_orderdate` window and the
-- count per `o_orderpriority` go to the residual query, so the view keeps the order's identity,
-- its date, and its priority. Calcite plans the `EXISTS` as an aggregate over the late lines, a
-- weigh and an incremental aggregate, joined to `Orders`.
CREATE MATERIALIZED VIEW V4 AS
SELECT o.o_orderkey, o.o_orderdate, o.o_orderpriority
FROM Orders AS o
WHERE EXISTS (SELECT * FROM Lineitem AS l
              WHERE l.l_orderkey = o.o_orderkey AND l.l_commitdate < l.l_receiptdate);
