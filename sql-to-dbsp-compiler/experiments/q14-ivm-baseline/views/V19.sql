-- Q19 with the predicates that use no substitution parameter (user decision of 2026-12-04, see
-- docs/design/merged-index/decisions.md). Q19 is an OR of three arms. All three share the ship
-- modes and the ship instruction. Each arm also has four containers and a range of `p_size`, which
-- are constants, and a brand and a range of `l_quantity`, which use parameters. The view keeps
-- what the OR implies once the parameters are dropped. `p_brand` and `l_quantity` go to the
-- residual query, so the view selects them, with `p_container`, which tells the arms apart.
--
-- 'AIR REG' is the specification's text. dbgen writes 'REG AIR', so only 'AIR' matches its data.
CREATE MATERIALIZED VIEW V19 AS
SELECT p.p_partkey, p.p_brand, p.p_container,
       l.l_orderkey, l.l_linenumber, l.l_quantity, l.l_extendedprice, l.l_discount
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey
WHERE l.l_shipmode IN ('AIR', 'AIR REG')
  AND l.l_shipinstruct = 'DELIVER IN PERSON'
  AND ((p.p_container IN ('SM CASE', 'SM BOX', 'SM PACK', 'SM PKG') AND p.p_size BETWEEN 1 AND 5)
    OR (p.p_container IN ('MED BAG', 'MED BOX', 'MED PKG', 'MED PACK') AND p.p_size BETWEEN 1 AND 10)
    OR (p.p_container IN ('LG CASE', 'LG BOX', 'LG PACK', 'LG PKG') AND p.p_size BETWEEN 1 AND 15));
