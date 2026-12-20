-- Tables of the MI_P merged index (Part > Partsupp > Lineitem).
--
-- Each table holds its primary key, the columns MI_P's key trie uses, and the
-- columns its payloads carry: the union of the columns that the built views, those of
-- Q2, Q9, Q14, Q16, Q17, Q19 and Q20, read. Adding a query adds its columns here and in mi_p.mi, then
-- regenerates src/generated.rs. The views themselves are defined with the circuits,
-- in ../q14-ivm-baseline/views/; the compiler needs one view over the tables, which
-- V is.

CREATE TABLE Part (
    p_partkey BIGINT NOT NULL PRIMARY KEY,
    p_name VARCHAR NOT NULL,
    p_mfgr VARCHAR NOT NULL,
    p_brand VARCHAR NOT NULL,
    p_type VARCHAR NOT NULL,
    p_size INTEGER NOT NULL,
    p_container VARCHAR NOT NULL
);

CREATE TABLE Partsupp (
    ps_partkey BIGINT NOT NULL,
    ps_suppkey BIGINT NOT NULL,
    ps_availqty INTEGER NOT NULL,
    ps_supplycost DECIMAL(15, 2) NOT NULL,
    PRIMARY KEY (ps_partkey, ps_suppkey)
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
    l_shipinstruct VARCHAR NOT NULL,
    l_shipmode VARCHAR NOT NULL,
    PRIMARY KEY (l_orderkey, l_linenumber)
);

CREATE MATERIALIZED VIEW V AS
SELECT p.p_partkey, l.l_orderkey, l.l_linenumber
FROM Part AS p
JOIN Lineitem AS l ON p.p_partkey = l.l_partkey;
