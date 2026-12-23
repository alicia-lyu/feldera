-- Q20's view: every supply with its part. Three predicates of Q20 use a substitution parameter: the
-- prefix of `p_name`, the year of `l_shipdate` in the subquery that sums the shipped quantities, and
-- the nation (user decision of 2026-12-04, see docs/design/merged-index/decisions.md). The
-- correlated `ps_availqty > 0.5 * SUM(...)` uses none, but it is a term over an intermediate result,
-- that subquery's sum. So the view has no predicate, and it selects `p_name` and `ps_availqty`,
-- which the residual query tests. That query also reads Lineitem, Supplier and Nation.
CREATE MATERIALIZED VIEW V20 AS
SELECT p.p_partkey, p.p_name, ps.ps_suppkey, ps.ps_availqty
FROM Part AS p
JOIN Partsupp AS ps ON p.p_partkey = ps.ps_partkey;
