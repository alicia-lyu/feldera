-- View circuit: the same tables without keys, so they compile to Z-set inputs, and the
-- predicate-free maintained inputs to the residual computations of TPC-H Q3, Q12, Q4, Q10, Q5,
-- Q18, Q7, Q8, Q22, and Q13. The tables carry the union of the columns of the views over them (Q3's,
-- Q12's, Q4's, Q10's, Q5's, Q18's, Q7's, Q8's, Q22's, and Q13's), not all of COL's. The driver feeds each table the base circuit's net delta (base.sql), with full rows
-- for deletions.
CREATE TABLE Customer (
    c_custkey BIGINT NOT NULL,
    c_mktsegment VARCHAR NOT NULL,
    c_name VARCHAR NOT NULL,
    c_address VARCHAR NOT NULL,
    c_nationkey BIGINT NOT NULL,
    c_phone VARCHAR NOT NULL,
    c_acctbal DECIMAL(15, 2) NOT NULL,
    c_comment VARCHAR NOT NULL
);

CREATE TABLE Orders (
    o_orderkey BIGINT NOT NULL,
    o_custkey BIGINT NOT NULL,
    o_orderdate DATE NOT NULL,
    o_totalprice DECIMAL(15, 2) NOT NULL,
    o_orderpriority VARCHAR NOT NULL,
    o_shippriority INTEGER NOT NULL,
    o_comment VARCHAR NOT NULL,
    o_orderstatus VARCHAR NOT NULL
);

CREATE TABLE Lineitem (
    l_orderkey BIGINT NOT NULL,
    l_linenumber INTEGER NOT NULL,
    l_partkey BIGINT NOT NULL,
    l_suppkey BIGINT NOT NULL,
    l_quantity DECIMAL(15, 2) NOT NULL,
    l_extendedprice DECIMAL(15, 2) NOT NULL,
    l_discount DECIMAL(4, 2) NOT NULL,
    l_shipdate DATE NOT NULL,
    l_commitdate DATE NOT NULL,
    l_receiptdate DATE NOT NULL,
    l_shipmode VARCHAR NOT NULL,
    l_returnflag VARCHAR NOT NULL
);

-- Nation lies outside the merged index. The views of Q10 and Q5 read it. It is assumed unchanging
-- (TPC-H fixes it at 25 rows): the driver loads it before any order or line and refuses a later
-- change.
CREATE TABLE Nation (
    n_nationkey BIGINT NOT NULL,
    n_name VARCHAR NOT NULL,
    n_regionkey BIGINT NOT NULL
);

-- Supplier and Region lie outside the merged index too, and Q5's view reads both (Q7's and Q8's read
-- Supplier). Region is
-- assumed unchanging like Nation (TPC-H fixes it at 5 rows). Supplier may change.
CREATE TABLE Supplier (
    s_suppkey BIGINT NOT NULL,
    s_nationkey BIGINT NOT NULL,
    s_name VARCHAR NOT NULL
);

CREATE TABLE Region (
    r_regionkey BIGINT NOT NULL,
    r_name VARCHAR NOT NULL
);

-- Part lies outside the merged index, and only Q8's view reads it. Like Supplier it may change.
CREATE TABLE Part (
    p_partkey BIGINT NOT NULL,
    p_type VARCHAR NOT NULL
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

-- Q10 with the predicate that uses no substitution parameter (`l_returnflag = 'R'`). Its
-- `o_orderdate` range goes to the residual query, so the view selects the order's date, with the
-- columns that Q10 reports. Calcite plans a bushy tree, (Lineitem JOIN Orders) JOIN (Nation JOIN
-- Customer); the reconstructed circuit's plan is left-deep over the merged index, with Nation
-- joined above a sort boundary.
CREATE MATERIALIZED VIEW V10 AS
SELECT c.c_custkey, c.c_name, c.c_acctbal, c.c_address, c.c_phone, c.c_comment, n.n_name,
       o.o_orderkey, o.o_orderdate, l.l_linenumber, l.l_extendedprice, l.l_discount
FROM Customer AS c
JOIN Orders AS o ON c.c_custkey = o.o_custkey
JOIN Lineitem AS l ON l.l_orderkey = o.o_orderkey
JOIN Nation AS n ON c.c_nationkey = n.n_nationkey
WHERE l.l_returnflag = 'R';

-- Q5 without its predicates (`r_name` and the `o_orderdate` range use substitution parameters, and
-- go to the residual query with the grouping on `n_name`): the six-table join of the workbook's
-- Q5 view. A line joins its supplier on `l_suppkey`, and the supplier must be in the customer's
-- nation, which joins Nation and Region. Calcite plans a bushy tree, (Orders JOIN Customer) JOIN
-- ((Supplier JOIN Lineitem) JOIN (Region JOIN Nation)); the reconstructed circuit's plan is
-- left-deep over the merged index, with Supplier, Nation, and Region joined above a sort boundary.
CREATE MATERIALIZED VIEW V5 AS
SELECT c.c_custkey, o.o_orderkey, o.o_orderdate, l.l_linenumber, l.l_extendedprice,
       l.l_discount, n.n_name, r.r_name
FROM Customer AS c
JOIN Orders AS o ON c.c_custkey = o.o_custkey
JOIN Lineitem AS l ON l.l_orderkey = o.o_orderkey
JOIN Supplier AS s ON l.l_suppkey = s.s_suppkey AND c.c_nationkey = s.s_nationkey
JOIN Nation AS n ON s.s_nationkey = n.n_nationkey
JOIN Region AS r ON n.n_regionkey = r.r_regionkey;

-- Q18 without its predicate and its limit (`sum(l_quantity) > 300` has a substitution parameter,
-- and the top 100 is the residual query's): the workbook's view, one row per order with the
-- customer's and the order's columns and the sum of the order's quantities. Calcite plans two
-- aggregates over `Lineitem`, one for the `IN` subquery's group and one for the `GROUP BY`, and
-- joins Lineitem, Orders, Customer, and the first aggregate; the two sums are equal, and the
-- reconstructed circuit computes one.
CREATE MATERIALIZED VIEW V18 AS
SELECT c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice,
       SUM(l_quantity) AS sum_quantity, order_quantity
FROM Customer
JOIN Orders ON c_custkey = o_custkey
JOIN Lineitem ON o_orderkey = l_orderkey
JOIN (SELECT l_orderkey AS q_orderkey, SUM(l_quantity) AS order_quantity
      FROM Lineitem
      GROUP BY l_orderkey) AS order_sum ON q_orderkey = o_orderkey
GROUP BY c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice, order_quantity;

-- Q7 without its predicate on the nation pair (`n1.n_name`, `n2.n_name`, which use substitution
-- parameters, go to the residual query with the grouping and the year of `l_shipdate`): the
-- workbook's view, the lines shipped in 1995 and 1996 with their supplier's and customer's
-- nations. Calcite plans a bushy tree, (Nation JOIN Supplier) JOIN ((Lineitem JOIN Orders) JOIN
-- (Nation JOIN Customer)); the reconstructed circuit's plan is left-deep over the merged index,
-- with Supplier and both Nations joined above a sort boundary.
CREATE MATERIALIZED VIEW V7 AS
SELECT c.c_custkey, o.o_orderkey, l.l_linenumber, n1.n_name AS supp_nation,
       n2.n_name AS cust_nation, l.l_shipdate, l.l_extendedprice, l.l_discount
FROM Supplier AS s
JOIN Lineitem AS l ON s.s_suppkey = l.l_suppkey
JOIN Orders AS o ON o.o_orderkey = l.l_orderkey
JOIN Customer AS c ON c.c_custkey = o.o_custkey
JOIN Nation AS n1 ON s.s_nationkey = n1.n_nationkey
JOIN Nation AS n2 ON c.c_nationkey = n2.n_nationkey
WHERE l.l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31';

-- Q8 without its predicates (`r_name`, `p_type` and the supplier's nation use substitution
-- parameters, and go to the residual query with the grouping on the year of `o_orderdate`): the
-- workbook's view, the lines of orders placed in 1995 and 1996 with their part's type, the
-- customer's region and the supplier's nation. Calcite plans a bushy tree, ((Orders JOIN Customer)
-- JOIN (Region JOIN Nation)) JOIN ((Lineitem JOIN Part) JOIN (Nation JOIN Supplier)); the
-- reconstructed circuit's plan is left-deep over the merged index, with Supplier, Part, both
-- Nations and Region joined above a sort boundary.
CREATE MATERIALIZED VIEW V8 AS
SELECT c.c_custkey, o.o_orderkey, l.l_linenumber, o.o_orderdate, l.l_extendedprice,
       l.l_discount, p.p_type, r.r_name, n2.n_name AS nation
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey
JOIN Supplier AS s ON s.s_suppkey = l.l_suppkey
JOIN Orders AS o ON l.l_orderkey = o.o_orderkey
JOIN Customer AS c ON o.o_custkey = c.c_custkey
JOIN Nation AS n1 ON c.c_nationkey = n1.n_nationkey
JOIN Region AS r ON n1.n_regionkey = r.r_regionkey
JOIN Nation AS n2 ON s.s_nationkey = n2.n_nationkey
WHERE o.o_orderdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31';

-- Q22's antijoin without its predicates (the country codes of `c_phone` and the average balance
-- use substitution parameters and a scalar aggregate, which go to the residual query): the
-- workbook's view, the customers that have placed no order. Calcite decorrelates the NOT EXISTS
-- into a MIN aggregate of the constant `true` over Orders by `o_custkey`, left-joined from
-- Customer, keeping the customers the join pads with NULL. The reconstructed circuit has the
-- same structure, with a linear count in place of the MIN.
CREATE MATERIALIZED VIEW V22 AS
SELECT c_custkey, c_phone, c_acctbal
FROM Customer
WHERE NOT EXISTS (SELECT * FROM Orders WHERE o_custkey = c_custkey);

-- Q13's view: the workbook's left join, every customer with each of its orders, or with NULLs when
-- it has none. Q13's predicate on `o_comment` (a NOT LIKE with substitution parameters) goes to
-- the residual count: as a filter above the join it would drop the customers that the join pads
-- with NULL. Calcite plans one left join of Customer (by `c_custkey`) with Orders (by
-- `o_custkey`), and no aggregate.
CREATE MATERIALIZED VIEW V13 AS
SELECT c_custkey, o_orderkey, o_comment
FROM Customer
LEFT JOIN Orders ON c_custkey = o_custkey;

-- Q21's view: the workbook's view, unchanged except that the parameter filter
-- `n_name = 'SAUDI ARABIA'`, the grouping on `s_name` and the top 100 go to the residual query.
-- The status `'F'` and the late test have no parameter and stay. Calcite decorrelates both
-- subqueries by the pairs (orderkey, suppkey) of the main join (an aggregate for the EXISTS, a
-- MIN of the constant `true` for the NOT EXISTS) and keeps the rows that the second left join
-- pads with NULL. The reconstructed circuit runs each operator once, with a linear count in
-- place of MIN.
CREATE MATERIALIZED VIEW V21 AS
SELECT o_custkey, o_orderkey, l1.l_linenumber, s_name, n_name
FROM Supplier
JOIN Lineitem AS l1 ON s_suppkey = l1.l_suppkey
JOIN Orders ON o_orderkey = l1.l_orderkey
JOIN Nation ON s_nationkey = n_nationkey
WHERE o_orderstatus = 'F'
  AND l1.l_receiptdate > l1.l_commitdate
  AND EXISTS (SELECT * FROM Lineitem AS l2
              WHERE l2.l_orderkey = l1.l_orderkey AND l2.l_suppkey <> l1.l_suppkey)
  AND NOT EXISTS (SELECT * FROM Lineitem AS l3
                  WHERE l3.l_orderkey = l1.l_orderkey AND l3.l_suppkey <> l1.l_suppkey
                    AND l3.l_receiptdate > l3.l_commitdate);
