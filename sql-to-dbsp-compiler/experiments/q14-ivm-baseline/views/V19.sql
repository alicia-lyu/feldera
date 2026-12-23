-- Q19's view, as the workbook defines it (key_trie_merged_index_order, Section 4.E.15, Figure
-- 4.18). Q19 is an OR of three arms, and each arm names a brand and a range of `l_quantity`, which
-- are substitution parameters, so the whole OR moves up to the residual query and stops at the sum
-- (user decision of 2026-12-04, see docs/design/merged-index/decisions.md). That includes each
-- arm's containers and range of `p_size`. The tests that all arms share, on the ship modes and the
-- ship instruction, use constants and stay. The view keeps the columns the residual query tests:
-- `p_brand`, `p_container`, `p_size`, and `l_quantity`.
--
-- 'AIR REG' is the specification's text. dbgen writes 'REG AIR', so only 'AIR' matches its data.
CREATE MATERIALIZED VIEW V19 AS
SELECT p.p_partkey, p.p_brand, p.p_container, p.p_size,
       l.l_orderkey, l.l_linenumber, l.l_quantity, l.l_extendedprice, l.l_discount
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey
WHERE l.l_shipmode IN ('AIR', 'AIR REG')
  AND l.l_shipinstruct = 'DELIVER IN PERSON';
