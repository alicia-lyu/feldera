-- Q9's view: every line item with its part, the supply it was sold from, its order, its supplier and
-- the supplier's nation. Q9's one predicate, the colour in `p_name`, is a substitution parameter (user
-- decision of 2026-12-04, see docs/design/merged-index/decisions.md), so the view has none. The
-- residual query tests it, computes the profit of each line, and sums it by nation and year.
CREATE MATERIALIZED VIEW V9 AS
SELECT p.p_partkey, p.p_name, l.l_orderkey, l.l_linenumber, l.l_quantity, l.l_extendedprice,
       l.l_discount, ps.ps_supplycost, o.o_orderdate, n.n_name
FROM Part AS p
JOIN Partsupp AS ps ON p.p_partkey = ps.ps_partkey
JOIN Lineitem AS l ON l.l_partkey = ps.ps_partkey AND l.l_suppkey = ps.ps_suppkey
JOIN Orders AS o ON l.l_orderkey = o.o_orderkey
JOIN Supplier AS s ON l.l_suppkey = s.s_suppkey
JOIN Nation AS n ON s.s_nationkey = n.n_nationkey;
