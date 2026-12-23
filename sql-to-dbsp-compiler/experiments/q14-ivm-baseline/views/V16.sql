-- Q16's view: how many suppliers without a complaint supply the parts of each brand, type and size.
-- The test of `s_comment` uses no substitution parameter, so it stays in the view (user decision of
-- 2026-12-04, see docs/design/merged-index/decisions.md). Q16's other predicates, on `p_brand`,
-- `p_type` and `p_size`, use parameters. Each tests a grouping column, so the residual query applies
-- them to the groups, and the view keeps Q16's grouping and its count.
CREATE MATERIALIZED VIEW V16 AS
SELECT p.p_brand, p.p_type, p.p_size, COUNT(DISTINCT ps.ps_suppkey) AS supplier_cnt
FROM Part AS p
JOIN Partsupp AS ps ON p.p_partkey = ps.ps_partkey
WHERE ps.ps_suppkey NOT IN (SELECT s.s_suppkey FROM Supplier AS s
                            WHERE s.s_comment LIKE '%Customer%Complaints%')
GROUP BY p.p_brand, p.p_type, p.p_size;
