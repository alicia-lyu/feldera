-- Q17's view: the line items whose quantity is below a fifth of their part's average quantity. The
-- comparison uses no substitution parameter, so it stays in the view (user decision of 2026-12-04,
-- see docs/design/merged-index/decisions.md). Q17's other predicates, on `p_brand` and
-- `p_container`, use parameters and go to the residual query with the final sum, so the view
-- selects both columns.
CREATE MATERIALIZED VIEW V17 AS
SELECT p.p_partkey, p.p_brand, p.p_container, l.l_orderkey, l.l_linenumber, l.l_extendedprice
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey
WHERE l.l_quantity < (SELECT 0.2 * AVG(i.l_quantity) FROM Lineitem AS i
                      WHERE i.l_partkey = p.p_partkey);
