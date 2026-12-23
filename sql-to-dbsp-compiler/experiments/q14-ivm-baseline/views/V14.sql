-- Q14 without its predicate: the month of `l_shipdate` uses a substitution parameter and goes to
-- the residual query.
CREATE MATERIALIZED VIEW V14 AS
SELECT p.p_partkey, p.p_type,
       l.l_orderkey, l.l_linenumber, l.l_extendedprice, l.l_discount, l.l_shipdate
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey;
