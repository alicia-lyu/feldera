-- Q2's view: every supply with its part, its supplier, and the supplier's nation and region. Each of
-- Q2's predicates uses a substitution parameter (user decision of 2026-12-04, see
-- docs/design/merged-index/decisions.md), so the view has none. The residual query tests `p_size`,
-- the suffix of `p_type` and `r_name`, and keeps each part's cheapest supply among those of the
-- chosen region. The region is a parameter, so the view computes no minimum.
CREATE MATERIALIZED VIEW V2 AS
SELECT p.p_partkey, p.p_mfgr, p.p_type, p.p_size, s.s_suppkey, ps.ps_supplycost, s.s_name,
       s.s_address, s.s_phone, s.s_acctbal, s.s_comment, n.n_name, r.r_name
FROM Part AS p
JOIN Partsupp AS ps ON p.p_partkey = ps.ps_partkey
JOIN Supplier AS s ON ps.ps_suppkey = s.s_suppkey
JOIN Nation AS n ON s.s_nationkey = n.n_nationkey
JOIN Region AS r ON n.n_regionkey = r.r_regionkey;
