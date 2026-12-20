-- Native view circuit: the tables that the views read, without keys, so they compile to Z-set
-- inputs. generate.sh puts the chosen views after them (views/V14.sql, views/V19.sql). The driver
-- feeds each table the base circuit's net delta (../base.sql), with full rows for deletions. The
-- columns are the union of the views'. No view reads Partsupp, so this circuit has none.
CREATE TABLE Part (
    p_partkey BIGINT NOT NULL,
    p_brand VARCHAR NOT NULL,
    p_type VARCHAR NOT NULL,
    p_size INTEGER NOT NULL,
    p_container VARCHAR NOT NULL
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
    l_shipmode VARCHAR NOT NULL
);
