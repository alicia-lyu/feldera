//! The experiment's rows: the base tables (from dbgen's files or from the
//! circuits' JSON), a transaction's change, the rows of each view, and the
//! in-memory reference that the views are checked against.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::views::View;

/// A base-table row as the circuits' JSON inputs take it.
pub trait Row {
    /// The whole row.
    fn json(&self) -> Value;
    /// The primary key alone, which a deletion from an input map needs.
    fn key_json(&self) -> Value;
}

/// A region. Like Nation, it lies outside the index and is assumed unchanging: it
/// loads first, and `Pipeline::transact` refuses a later change.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Region {
    pub key: i64,
    pub name: String,
    pub comment: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Nation {
    pub key: i64,
    pub name: String,
    pub region_key: i64,
    pub comment: String,
}

/// A supplier. Its table lies outside the index, and its row has every dbgen
/// column. The native view circuit's table takes the ones that its views read.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Supplier {
    pub key: i64,
    pub name: String,
    pub address: String,
    pub nation_key: i64,
    pub phone: String,
    pub balance_cents: i64,
    pub comment: String,
}

/// An order. Its table lies outside the index and may change, as Supplier's may, and
/// its row has every dbgen column.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Order {
    pub key: i64,
    pub customer_key: i64,
    pub status: String,
    pub total_cents: i64,
    pub date: String,
    pub priority: String,
    pub clerk: String,
    pub ship_priority: i32,
    pub comment: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Part {
    pub key: i64,
    pub name: String,
    pub manufacturer: String,
    pub brand: String,
    pub part_type: String,
    pub size: i32,
    pub container: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Partsupp {
    pub part_key: i64,
    pub supplier_key: i64,
    pub available: i32,
    pub cost_cents: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Line {
    pub order_key: i64,
    pub number: i32,
    pub part_key: i64,
    pub supplier_key: i64,
    pub quantity_hundredths: i64,
    pub price_cents: i64,
    pub discount_hundredths: i64,
    pub ship_date: String,
    pub ship_instruction: String,
    pub ship_mode: String,
}

impl Row for Region {
    fn json(&self) -> Value {
        json!({"r_regionkey": self.key, "r_name": self.name, "r_comment": self.comment})
    }

    fn key_json(&self) -> Value {
        json!({"r_regionkey": self.key})
    }
}

impl Region {
    /// A row of dbgen's `region.tbl`.
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 3)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            comment: f[2].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "r_regionkey")?,
            name: string(row, "r_name")?,
            comment: string(row, "r_comment")?,
        })
    }
}

impl Row for Nation {
    fn json(&self) -> Value {
        json!({"n_nationkey": self.key, "n_name": self.name, "n_regionkey": self.region_key,
            "n_comment": self.comment})
    }

    fn key_json(&self) -> Value {
        json!({"n_nationkey": self.key})
    }
}

impl Nation {
    /// A row of dbgen's `nation.tbl`.
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 4)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            region_key: f[2].parse()?,
            comment: f[3].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "n_nationkey")?,
            name: string(row, "n_name")?,
            region_key: integer(row, "n_regionkey")?,
            comment: string(row, "n_comment")?,
        })
    }
}

impl Row for Supplier {
    fn json(&self) -> Value {
        json!({"s_suppkey": self.key, "s_name": self.name, "s_address": self.address,
            "s_nationkey": self.nation_key, "s_phone": self.phone,
            "s_acctbal": decimal_string(self.balance_cents), "s_comment": self.comment})
    }

    fn key_json(&self) -> Value {
        json!({"s_suppkey": self.key})
    }
}

impl Supplier {
    /// A row of dbgen's `supplier.tbl`.
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 7)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            address: f[2].to_owned(),
            nation_key: f[3].parse()?,
            phone: f[4].to_owned(),
            balance_cents: parse_hundredths(f[5])?,
            comment: f[6].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "s_suppkey")?,
            name: string(row, "s_name")?,
            address: string(row, "s_address")?,
            nation_key: integer(row, "s_nationkey")?,
            phone: string(row, "s_phone")?,
            balance_cents: hundredths(row, "s_acctbal")?,
            comment: string(row, "s_comment")?,
        })
    }

    /// Q16's test of a supplier, `s_comment LIKE '%Customer%Complaints%'`: some
    /// "Complaints" starts where some "Customer" has ended. It is written apart
    /// from `q14_trie_view_circuit`'s, which this checks.
    fn has_complaints(&self) -> bool {
        let customer = self.comment.find("Customer");
        let complaints = self.comment.rfind("Complaints");
        customer
            .zip(complaints)
            .is_some_and(|(customer, complaints)| customer + "Customer".len() <= complaints)
    }
}

impl Row for Order {
    fn json(&self) -> Value {
        json!({"o_orderkey": self.key, "o_custkey": self.customer_key,
            "o_orderstatus": self.status, "o_totalprice": decimal_string(self.total_cents),
            "o_orderdate": self.date, "o_orderpriority": self.priority, "o_clerk": self.clerk,
            "o_shippriority": self.ship_priority, "o_comment": self.comment})
    }

    fn key_json(&self) -> Value {
        json!({"o_orderkey": self.key})
    }
}

impl Order {
    /// A row of dbgen's `orders.tbl` or of an RF1 file (`orders.tbl.uN`).
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 9)?;
        Ok(Self {
            key: f[0].parse()?,
            customer_key: f[1].parse()?,
            status: f[2].to_owned(),
            total_cents: parse_hundredths(f[3])?,
            date: f[4].to_owned(),
            priority: f[5].to_owned(),
            clerk: f[6].to_owned(),
            ship_priority: f[7].parse()?,
            comment: f[8].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "o_orderkey")?,
            customer_key: integer(row, "o_custkey")?,
            status: string(row, "o_orderstatus")?,
            total_cents: hundredths(row, "o_totalprice")?,
            date: string(row, "o_orderdate")?,
            priority: string(row, "o_orderpriority")?,
            clerk: string(row, "o_clerk")?,
            ship_priority: i32::try_from(integer(row, "o_shippriority")?)?,
            comment: string(row, "o_comment")?,
        })
    }
}

impl Row for Part {
    fn json(&self) -> Value {
        json!({"p_partkey": self.key, "p_name": self.name, "p_mfgr": self.manufacturer,
            "p_brand": self.brand, "p_type": self.part_type, "p_size": self.size, "p_container": self.container})
    }

    fn key_json(&self) -> Value {
        json!({"p_partkey": self.key})
    }
}

impl Part {
    /// A row of dbgen's `part.tbl`.
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 9)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            manufacturer: f[2].to_owned(),
            brand: f[3].to_owned(),
            part_type: f[4].to_owned(),
            size: f[5].parse()?,
            container: f[6].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "p_partkey")?,
            name: string(row, "p_name")?,
            manufacturer: string(row, "p_mfgr")?,
            brand: string(row, "p_brand")?,
            part_type: string(row, "p_type")?,
            size: i32::try_from(integer(row, "p_size")?)?,
            container: string(row, "p_container")?,
        })
    }
}

impl Row for Partsupp {
    fn json(&self) -> Value {
        json!({"ps_partkey": self.part_key, "ps_suppkey": self.supplier_key,
            "ps_availqty": self.available, "ps_supplycost": decimal_string(self.cost_cents)})
    }

    fn key_json(&self) -> Value {
        json!({"ps_partkey": self.part_key, "ps_suppkey": self.supplier_key})
    }
}

impl Partsupp {
    /// A row of dbgen's `partsupp.tbl`.
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 5)?;
        Ok(Self {
            part_key: f[0].parse()?,
            supplier_key: f[1].parse()?,
            available: f[2].parse()?,
            cost_cents: parse_hundredths(f[3])?,
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "ps_partkey")?,
            supplier_key: integer(row, "ps_suppkey")?,
            available: i32::try_from(integer(row, "ps_availqty")?)?,
            cost_cents: hundredths(row, "ps_supplycost")?,
        })
    }
}

impl Row for Line {
    fn json(&self) -> Value {
        json!({"l_orderkey": self.order_key, "l_linenumber": self.number,
            "l_partkey": self.part_key, "l_suppkey": self.supplier_key,
            "l_quantity": decimal_string(self.quantity_hundredths),
            "l_extendedprice": decimal_string(self.price_cents),
            "l_discount": decimal_string(self.discount_hundredths),
            "l_shipdate": self.ship_date,
            "l_shipinstruct": self.ship_instruction,
            "l_shipmode": self.ship_mode})
    }

    fn key_json(&self) -> Value {
        json!({"l_orderkey": self.order_key, "l_linenumber": self.number})
    }
}

impl Line {
    /// A row of dbgen's `lineitem.tbl` or of an RF1 file (`lineitem.tbl.uN`).
    pub fn from_tbl(row: &str) -> Result<Self> {
        let f = tbl_fields(row, 16)?;
        Ok(Self {
            order_key: f[0].parse()?,
            number: f[3].parse()?,
            part_key: f[1].parse()?,
            supplier_key: f[2].parse()?,
            quantity_hundredths: parse_hundredths(f[4])?,
            price_cents: parse_hundredths(f[5])?,
            discount_hundredths: parse_hundredths(f[6])?,
            ship_date: f[10].to_owned(),
            ship_instruction: f[13].to_owned(),
            ship_mode: f[14].to_owned(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            order_key: integer(row, "l_orderkey")?,
            number: i32::try_from(integer(row, "l_linenumber")?)?,
            part_key: integer(row, "l_partkey")?,
            supplier_key: integer(row, "l_suppkey")?,
            quantity_hundredths: hundredths(row, "l_quantity")?,
            price_cents: hundredths(row, "l_extendedprice")?,
            discount_hundredths: hundredths(row, "l_discount")?,
            ship_date: string(row, "l_shipdate")?,
            ship_instruction: string(row, "l_shipinstruct")?,
            ship_mode: string(row, "l_shipmode")?,
        })
    }
}

/// One transaction's change, or a net delta: rows with `true` for an insertion
/// and `false` for a deletion. Inserting a row whose primary key exists
/// replaces it.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub regions: Vec<(Region, bool)>,
    pub nations: Vec<(Nation, bool)>,
    pub suppliers: Vec<(Supplier, bool)>,
    pub parts: Vec<(Part, bool)>,
    pub partsupps: Vec<(Partsupp, bool)>,
    pub orders: Vec<(Order, bool)>,
    pub lines: Vec<(Line, bool)>,
}

impl Change {
    pub fn len(&self) -> usize {
        self.regions.len()
            + self.nations.len()
            + self.suppliers.len()
            + self.parts.len()
            + self.partsupps.len()
            + self.orders.len()
            + self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The change as a transaction's steps: with `stepped`, one for each table
    /// (regions, nations, suppliers, parts, Partsupp rows, orders, then line items);
    /// otherwise one in all.
    pub fn steps(self, stepped: bool) -> Vec<Change> {
        if !stepped {
            return vec![self];
        }
        vec![
            Change {
                regions: self.regions,
                ..Change::default()
            },
            Change {
                nations: self.nations,
                ..Change::default()
            },
            Change {
                suppliers: self.suppliers,
                ..Change::default()
            },
            Change {
                parts: self.parts,
                ..Change::default()
            },
            Change {
                partsupps: self.partsupps,
                ..Change::default()
            },
            Change {
                orders: self.orders,
                ..Change::default()
            },
            Change {
                lines: self.lines,
                ..Change::default()
            },
        ]
    }
}

/// A row of `V2`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V2Row {
    pub part_key: i64,
    pub manufacturer: String,
    pub part_type: String,
    pub size: i32,
    pub supplier_key: i64,
    pub cost_cents: i64,
    pub supplier_name: String,
    pub address: String,
    pub phone: String,
    pub balance_cents: i64,
    pub comment: String,
    pub nation: String,
    pub region: String,
}

impl V2Row {
    /// The row of a supply with its part, its supplier, and the supplier's nation and
    /// region: V2 keeps every combination.
    fn of(
        part: &Part,
        supply: &Partsupp,
        supplier: &Supplier,
        nation: &Nation,
        region: &Region,
    ) -> Self {
        Self {
            part_key: part.key,
            manufacturer: part.manufacturer.clone(),
            part_type: part.part_type.clone(),
            size: part.size,
            supplier_key: supplier.key,
            cost_cents: supply.cost_cents,
            supplier_name: supplier.name.clone(),
            address: supplier.address.clone(),
            phone: supplier.phone.clone(),
            balance_cents: supplier.balance_cents,
            comment: supplier.comment.clone(),
            nation: nation.name.clone(),
            region: region.name.clone(),
        }
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            manufacturer: string(row, "p_mfgr")?,
            part_type: string(row, "p_type")?,
            size: i32::try_from(integer(row, "p_size")?)?,
            supplier_key: integer(row, "s_suppkey")?,
            cost_cents: hundredths(row, "ps_supplycost")?,
            supplier_name: string(row, "s_name")?,
            address: string(row, "s_address")?,
            phone: string(row, "s_phone")?,
            balance_cents: hundredths(row, "s_acctbal")?,
            comment: string(row, "s_comment")?,
            nation: string(row, "n_name")?,
            region: string(row, "r_name")?,
        })
    }
}

/// A row of `V9`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V9Row {
    pub part_key: i64,
    pub part_name: String,
    pub order_key: i64,
    pub line_number: i32,
    pub quantity_hundredths: i64,
    pub price_cents: i64,
    pub discount_hundredths: i64,
    pub cost_cents: i64,
    pub order_date: String,
    pub nation: String,
}

impl V9Row {
    /// The row of a line item with its part, the supply it was sold from, its order,
    /// and its supplier's nation: V9 keeps every combination.
    fn of(part: &Part, supply: &Partsupp, line: &Line, order: &Order, nation: &Nation) -> Self {
        Self {
            part_key: part.key,
            part_name: part.name.clone(),
            order_key: order.key,
            line_number: line.number,
            quantity_hundredths: line.quantity_hundredths,
            price_cents: line.price_cents,
            discount_hundredths: line.discount_hundredths,
            cost_cents: supply.cost_cents,
            order_date: order.date.clone(),
            nation: nation.name.clone(),
        }
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            part_name: string(row, "p_name")?,
            order_key: integer(row, "l_orderkey")?,
            line_number: i32::try_from(integer(row, "l_linenumber")?)?,
            quantity_hundredths: hundredths(row, "l_quantity")?,
            price_cents: hundredths(row, "l_extendedprice")?,
            discount_hundredths: hundredths(row, "l_discount")?,
            cost_cents: hundredths(row, "ps_supplycost")?,
            order_date: string(row, "o_orderdate")?,
            nation: string(row, "n_name")?,
        })
    }
}

/// A row of `V14`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V14Row {
    pub part_key: i64,
    pub part_type: String,
    pub order_key: i64,
    pub line_number: i32,
    pub price_cents: i64,
    pub discount_hundredths: i64,
    pub ship_date: String,
}

impl V14Row {
    /// The row of a line item and its part: V14 keeps every pair.
    fn of(part: &Part, line: &Line) -> Option<Self> {
        Some(Self {
            part_key: part.key,
            part_type: part.part_type.clone(),
            order_key: line.order_key,
            line_number: line.number,
            price_cents: line.price_cents,
            discount_hundredths: line.discount_hundredths,
            ship_date: line.ship_date.clone(),
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            part_type: string(row, "p_type")?,
            order_key: integer(row, "l_orderkey")?,
            line_number: i32::try_from(integer(row, "l_linenumber")?)?,
            price_cents: hundredths(row, "l_extendedprice")?,
            discount_hundredths: hundredths(row, "l_discount")?,
            ship_date: string(row, "l_shipdate")?,
        })
    }
}

/// A row of `V16`: a group of parts and how many suppliers it has.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V16Row {
    pub brand: String,
    pub part_type: String,
    pub size: i32,
    pub suppliers: i64,
}

impl V16Row {
    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            brand: string(row, "p_brand")?,
            part_type: string(row, "p_type")?,
            size: i32::try_from(integer(row, "p_size")?)?,
            suppliers: integer(row, "supplier_cnt")?,
        })
    }
}

/// A row of `V17`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V17Row {
    pub part_key: i64,
    pub brand: String,
    pub container: String,
    pub order_key: i64,
    pub line_number: i32,
    pub price_cents: i64,
}

impl V17Row {
    /// The row of a line item and its part, if the quantity is below a fifth of
    /// `average`, the average quantity of the part's line items in hundredths,
    /// cut to a whole number as SQL's `DECIMAL(15, 2)` average is.
    fn of(part: &Part, line: &Line, average: i64) -> Option<Self> {
        (5 * line.quantity_hundredths < average).then(|| Self {
            part_key: part.key,
            brand: part.brand.clone(),
            container: part.container.clone(),
            order_key: line.order_key,
            line_number: line.number,
            price_cents: line.price_cents,
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            brand: string(row, "p_brand")?,
            container: string(row, "p_container")?,
            order_key: integer(row, "l_orderkey")?,
            line_number: i32::try_from(integer(row, "l_linenumber")?)?,
            price_cents: hundredths(row, "l_extendedprice")?,
        })
    }
}

/// A row of `V19`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V19Row {
    pub part_key: i64,
    pub brand: String,
    pub container: String,
    pub size: i32,
    pub order_key: i64,
    pub line_number: i32,
    pub quantity_hundredths: i64,
    pub price_cents: i64,
    pub discount_hundredths: i64,
}

impl V19Row {
    /// The row of a line item and its part, if the line passes the tests that
    /// Q19's arms share. Q19's arms, with each arm's containers and sizes, are
    /// the residual query's, so no test of the part's columns is made here
    /// (key_trie_merged_index_order, Section 4.E.15). The tests are written
    /// here from the specification, apart from `views/V19.sql` and
    /// `merged_index_p::q19`, which this checks.
    fn of(part: &Part, line: &Line) -> Option<Self> {
        let by_air = matches!(line.ship_mode.as_str(), "AIR" | "AIR REG");
        let in_person = line.ship_instruction == "DELIVER IN PERSON";
        if !by_air || !in_person {
            return None;
        }
        Some(Self {
            part_key: part.key,
            brand: part.brand.clone(),
            container: part.container.clone(),
            size: part.size,
            order_key: line.order_key,
            line_number: line.number,
            quantity_hundredths: line.quantity_hundredths,
            price_cents: line.price_cents,
            discount_hundredths: line.discount_hundredths,
        })
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            brand: string(row, "p_brand")?,
            container: string(row, "p_container")?,
            size: i32::try_from(integer(row, "p_size")?)?,
            order_key: integer(row, "l_orderkey")?,
            line_number: i32::try_from(integer(row, "l_linenumber")?)?,
            quantity_hundredths: hundredths(row, "l_quantity")?,
            price_cents: hundredths(row, "l_extendedprice")?,
            discount_hundredths: hundredths(row, "l_discount")?,
        })
    }
}

/// A row of `V20`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct V20Row {
    pub part_key: i64,
    pub part_name: String,
    pub supplier_key: i64,
    pub available: i32,
}

impl V20Row {
    /// The row of a supply and its part: V20 keeps every pair.
    fn of(part: &Part, supply: &Partsupp) -> Self {
        Self {
            part_key: part.key,
            part_name: part.name.clone(),
            supplier_key: supply.supplier_key,
            available: supply.available,
        }
    }

    pub fn parse(row: &Value) -> Result<Self> {
        Ok(Self {
            part_key: integer(row, "p_partkey")?,
            part_name: string(row, "p_name")?,
            supplier_key: integer(row, "ps_suppkey")?,
            available: i32::try_from(integer(row, "ps_availqty")?)?,
        })
    }
}

/// Every view's rows with their weights, or a change of them. A view outside
/// this build's set has none.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ViewRows {
    pub v2: BTreeMap<V2Row, i64>,
    pub v9: BTreeMap<V9Row, i64>,
    pub v14: BTreeMap<V14Row, i64>,
    pub v16: BTreeMap<V16Row, i64>,
    pub v17: BTreeMap<V17Row, i64>,
    pub v19: BTreeMap<V19Row, i64>,
    pub v20: BTreeMap<V20Row, i64>,
}

impl ViewRows {
    /// The change from `before` to these rows.
    pub fn since(&self, before: &Self) -> Self {
        Self {
            v2: difference(&before.v2, &self.v2),
            v9: difference(&before.v9, &self.v9),
            v14: difference(&before.v14, &self.v14),
            v16: difference(&before.v16, &self.v16),
            v17: difference(&before.v17, &self.v17),
            v19: difference(&before.v19, &self.v19),
            v20: difference(&before.v20, &self.v20),
        }
    }

    pub fn is_empty(&self) -> bool {
        View::ALL
            .into_iter()
            .all(|view| self.weights(view).is_empty())
    }

    /// The weights of `view`'s rows.
    pub fn weights(&self, view: View) -> Vec<i64> {
        match view {
            View::V2 => self.v2.values().copied().collect(),
            View::V9 => self.v9.values().copied().collect(),
            View::V14 => self.v14.values().copied().collect(),
            View::V16 => self.v16.values().copied().collect(),
            View::V17 => self.v17.values().copied().collect(),
            View::V19 => self.v19.values().copied().collect(),
            View::V20 => self.v20.values().copied().collect(),
        }
    }

    /// `view`'s rows as an array of `[row, weight]`, in row order.
    pub fn json(&self, view: View) -> Value {
        match view {
            View::V2 => json!(self.v2.iter().collect::<Vec<_>>()),
            View::V9 => json!(self.v9.iter().collect::<Vec<_>>()),
            View::V14 => json!(self.v14.iter().collect::<Vec<_>>()),
            View::V16 => json!(self.v16.iter().collect::<Vec<_>>()),
            View::V17 => json!(self.v17.iter().collect::<Vec<_>>()),
            View::V19 => json!(self.v19.iter().collect::<Vec<_>>()),
            View::V20 => json!(self.v20.iter().collect::<Vec<_>>()),
        }
    }
}

/// The base tables by primary key, the tests' in-memory oracle.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reference {
    pub regions: BTreeMap<i64, Region>,
    pub nations: BTreeMap<i64, Nation>,
    pub suppliers: BTreeMap<i64, Supplier>,
    pub parts: BTreeMap<i64, Part>,
    pub partsupps: BTreeMap<(i64, i64), Partsupp>,
    pub orders: BTreeMap<i64, Order>,
    pub lines: BTreeMap<(i64, i32), Line>,
}

impl Reference {
    pub fn apply(&mut self, change: &Change) {
        for (row, insert) in &change.regions {
            if *insert {
                self.regions.insert(row.key, row.clone());
            } else {
                self.regions.remove(&row.key);
            }
        }
        for (row, insert) in &change.nations {
            if *insert {
                self.nations.insert(row.key, row.clone());
            } else {
                self.nations.remove(&row.key);
            }
        }
        for (row, insert) in &change.suppliers {
            if *insert {
                self.suppliers.insert(row.key, row.clone());
            } else {
                self.suppliers.remove(&row.key);
            }
        }
        for (row, insert) in &change.parts {
            if *insert {
                self.parts.insert(row.key, row.clone());
            } else {
                self.parts.remove(&row.key);
            }
        }
        for (row, insert) in &change.partsupps {
            let key = (row.part_key, row.supplier_key);
            if *insert {
                self.partsupps.insert(key, row.clone());
            } else {
                self.partsupps.remove(&key);
            }
        }
        for (row, insert) in &change.orders {
            if *insert {
                self.orders.insert(row.key, row.clone());
            } else {
                self.orders.remove(&row.key);
            }
        }
        for (row, insert) in &change.lines {
            let key = (row.order_key, row.number);
            if *insert {
                self.lines.insert(key, row.clone());
            } else {
                self.lines.remove(&key);
            }
        }
    }

    /// The views of this build: each line item, or each supply for V2, V16 and V20,
    /// joined with its part, if the part exists and the view keeps the pair. V2 goes
    /// on to the supplier, its nation and its region, and V16 counts the suppliers of
    /// each group of parts. V9 joins each line item with everything that its keys name.
    pub fn evaluate(&self) -> ViewRows {
        let averages = self.average_quantities();
        ViewRows {
            v2: count_rows(View::V2, || {
                self.supplied_parts().filter_map(|(part, supply)| {
                    let supplier = self.suppliers.get(&supply.supplier_key)?;
                    let nation = self.nations.get(&supplier.nation_key)?;
                    let region = self.regions.get(&nation.region_key)?;
                    Some(V2Row::of(part, supply, supplier, nation, region))
                })
            }),
            v9: count_rows(View::V9, || {
                self.lines.values().filter_map(|line| {
                    let part = self.parts.get(&line.part_key)?;
                    let supply = self.partsupps.get(&(line.part_key, line.supplier_key))?;
                    let order = self.orders.get(&line.order_key)?;
                    let supplier = self.suppliers.get(&line.supplier_key)?;
                    let nation = self.nations.get(&supplier.nation_key)?;
                    Some(V9Row::of(part, supply, line, order, nation))
                })
            }),
            v14: self.join_lines(View::V14, V14Row::of),
            v16: count_rows(View::V16, || self.supplier_counts()),
            v17: self.join_lines(View::V17, |part, line| {
                V17Row::of(part, line, averages[&part.key])
            }),
            v19: self.join_lines(View::V19, V19Row::of),
            v20: count_rows(View::V20, || {
                self.supplied_parts()
                    .map(|(part, supply)| V20Row::of(part, supply))
            }),
        }
    }

    /// Each supply with its part, if the part exists.
    fn supplied_parts(&self) -> impl Iterator<Item = (&Part, &Partsupp)> {
        self.partsupps
            .values()
            .filter_map(|supply| Some((self.parts.get(&supply.part_key)?, supply)))
    }

    /// V16: each group of parts, by brand, type and size, with the number of
    /// suppliers that supply some part of it, but for those with a complaint. A
    /// supply whose supplier does not exist counts: no complaint names it.
    fn supplier_counts(&self) -> impl Iterator<Item = V16Row> + '_ {
        let mut suppliers: BTreeMap<(&str, &str, i32), BTreeSet<i64>> = BTreeMap::new();
        for (part, supply) in self.supplied_parts() {
            let supplier = self.suppliers.get(&supply.supplier_key);
            if !supplier.is_some_and(Supplier::has_complaints) {
                let group = (part.brand.as_str(), part.part_type.as_str(), part.size);
                suppliers
                    .entry(group)
                    .or_default()
                    .insert(supply.supplier_key);
            }
        }
        suppliers
            .into_iter()
            .map(|((brand, part_type, size), suppliers)| V16Row {
                brand: brand.to_owned(),
                part_type: part_type.to_owned(),
                size,
                suppliers: suppliers.len() as i64,
            })
    }

    /// The average quantity of each part's line items, in hundredths, cut to a
    /// whole number.
    fn average_quantities(&self) -> BTreeMap<i64, i64> {
        let mut totals: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for line in self.lines.values() {
            let (sum, count) = totals.entry(line.part_key).or_default();
            *sum += line.quantity_hundredths;
            *count += 1;
        }
        let averages = totals.into_iter();
        averages
            .map(|(part_key, (sum, count))| (part_key, sum / count))
            .collect()
    }

    fn join_lines<T: Ord>(
        &self,
        view: View,
        row: impl Fn(&Part, &Line) -> Option<T>,
    ) -> BTreeMap<T, i64> {
        count_rows(view, || {
            let lines = self.lines.values();
            lines.filter_map(move |line| row(self.parts.get(&line.part_key)?, line))
        })
    }
}

/// How often each row of `rows` occurs; nothing if the build leaves `view` out.
fn count_rows<T: Ord, I: Iterator<Item = T>>(
    view: View,
    rows: impl FnOnce() -> I,
) -> BTreeMap<T, i64> {
    let mut counts = BTreeMap::new();
    if view.is_built() {
        for row in rows() {
            *counts.entry(row).or_default() += 1;
        }
    }
    counts
}

/// `after - before`, without zeros.
pub fn difference<T: Ord + Clone>(
    before: &BTreeMap<T, i64>,
    after: &BTreeMap<T, i64>,
) -> BTreeMap<T, i64> {
    let mut delta = after.clone();
    for (row, weight) in before {
        *delta.entry(row.clone()).or_default() -= weight;
    }
    delta.retain(|_, weight| *weight != 0);
    delta
}

/// The order key of a row of an RF2 file (dbgen's `delete.N`).
pub fn delete_order_key(row: &str) -> Result<i64> {
    Ok(tbl_fields(row, 1)?[0].parse()?)
}

/// The fields of a dbgen row, which ends with `|`; there must be `count`.
fn tbl_fields(row: &str, count: usize) -> Result<Vec<&str>> {
    let fields: Vec<_> = row.strip_suffix('|').unwrap_or(row).split('|').collect();
    if fields.len() != count {
        bail!("expected {count} dbgen fields, got {}: {row}", fields.len());
    }
    Ok(fields)
}

fn field<'a>(row: &'a Value, name: &str) -> Result<&'a Value> {
    row.as_object()
        .context("a row must be a JSON object")?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
        .with_context(|| format!("missing field {name}"))
}

fn integer(row: &Value, name: &str) -> Result<i64> {
    field(row, name)?
        .as_i64()
        .with_context(|| format!("{name} must be an integer"))
}

fn string(row: &Value, name: &str) -> Result<String> {
    field(row, name)?
        .as_str()
        .map(str::to_owned)
        .with_context(|| format!("{name} must be a string"))
}

/// A decimal field in hundredths. DBSP writes decimals as JSON numbers.
fn hundredths(row: &Value, name: &str) -> Result<i64> {
    let value = field(row, name)?;
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    parse_hundredths(&text).with_context(|| format!("field {name}"))
}

/// A decimal with at most two fractional digits, in hundredths.
fn parse_hundredths(text: &str) -> Result<i64> {
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.is_empty()
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        bail!("a decimal needs at most two fractional digits: {text}");
    }
    let magnitude = whole.parse::<i64>()? * 100 + format!("{fraction:0<2}").parse::<i64>()?;
    Ok(if negative { -magnitude } else { magnitude })
}

fn decimal_string(hundredths: i64) -> String {
    let sign = if hundredths < 0 { "-" } else { "" };
    let magnitude = hundredths.unsigned_abs();
    format!("{sign}{}.{:02}", magnitude / 100, magnitude % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_round_trip_through_their_json_text() {
        for cents in [0, 5, 100, 123_456, -7] {
            let row = json!({"d": decimal_string(cents)});
            assert_eq!(hundredths(&row, "d").unwrap(), cents);
        }
        assert_eq!(hundredths(&json!({"d": 1.5}), "d").unwrap(), 150);
        assert!(hundredths(&json!({"d": "1.234"}), "d").is_err());
        assert!(hundredths(&json!({"d": ".5"}), "d").is_err());
    }

    #[test]
    fn dbgen_rows_parse_with_exact_field_counts() {
        assert_eq!(
            Region::from_tbl("3|EUROPE|a comment|").unwrap(),
            Region {
                key: 3,
                name: "EUROPE".into(),
                comment: "a comment".into(),
            }
        );
        assert_eq!(
            Nation::from_tbl("6|FRANCE|3|a comment|").unwrap(),
            Nation {
                key: 6,
                name: "FRANCE".into(),
                region_key: 3,
                comment: "a comment".into(),
            }
        );
        assert!(Region::from_tbl("3|EUROPE|").is_err());
        assert!(Nation::from_tbl("6|FRANCE|x|a comment|").is_err());
        assert_eq!(
            Supplier::from_tbl("7|Supplier#7|address|15|25-989-741-2988|-283.84|a comment|")
                .unwrap(),
            Supplier {
                key: 7,
                name: "Supplier#7".into(),
                address: "address".into(),
                nation_key: 15,
                phone: "25-989-741-2988".into(),
                balance_cents: -28_384,
                comment: "a comment".into(),
            }
        );
        assert!(Supplier::from_tbl("7|Supplier#7|").is_err());
        assert_eq!(
            Part::from_tbl(
                "7|name|Manufacturer#1|Brand#13|PROMO BRUSHED TIN|7|JUMBO PKG|907.00|c|"
            )
            .unwrap(),
            Part {
                key: 7,
                name: "name".into(),
                manufacturer: "Manufacturer#1".into(),
                brand: "Brand#13".into(),
                part_type: "PROMO BRUSHED TIN".into(),
                size: 7,
                container: "JUMBO PKG".into(),
            }
        );
        assert_eq!(
            Partsupp::from_tbl("7|8|9|1.50|c|").unwrap(),
            Partsupp {
                part_key: 7,
                supplier_key: 8,
                available: 9,
                cost_cents: 150,
            }
        );
        assert_eq!(
            Line::from_tbl("1|155|8|2|36|45983.16|0.09|0.06|N|O|1996-04-12|1996-02-28|1996-04-20|TAKE BACK RETURN|MAIL|c|")
                .unwrap(),
            Line {
                order_key: 1,
                number: 2,
                part_key: 155,
                supplier_key: 8,
                quantity_hundredths: 3_600,
                price_cents: 4_598_316,
                discount_hundredths: 9,
                ship_date: "1996-04-12".into(),
                ship_instruction: "TAKE BACK RETURN".into(),
                ship_mode: "MAIL".into(),
            }
        );
        assert_eq!(
            Order::from_tbl("7|39136|O|252004.18|1996-01-10|2-HIGH|Clerk#000000470|0|a comment|")
                .unwrap(),
            Order {
                key: 7,
                customer_key: 39_136,
                status: "O".into(),
                total_cents: 25_200_418,
                date: "1996-01-10".into(),
                priority: "2-HIGH".into(),
                clerk: "Clerk#000000470".into(),
                ship_priority: 0,
                comment: "a comment".into(),
            }
        );
        assert!(Order::from_tbl("7|39136|O|252004.18|1996-01-10|2-HIGH|0|a comment|").is_err());
        assert_eq!(delete_order_key("7|").unwrap(), 7);
        assert!(Part::from_tbl("7|name|").is_err());
        assert!(Partsupp::from_tbl("x|8|9|1.50|c|").is_err());
        assert!(delete_order_key("7|8|").is_err());
        assert!(Line::from_tbl("1|155|8|2|36|1.234|0.09|0.06|N|O|1996-04-12|d|d|i|m|c|").is_err());
    }

    /// V16's test needs a "Customer" that ends before some "Complaints" starts.
    #[test]
    fn a_supplier_has_complaints_if_a_customer_comes_before_them() {
        for (comment, complains) in [
            ("a Customer with Complaints", true),
            ("CustomerComplaints", true),
            ("Complaints, then a Customer with Complaints", true),
            ("Complaints of a Customer", false),
            ("a customer with complaints", false),
            ("Customer", false),
            ("", false),
        ] {
            let row = format!("1|name|address|1|phone|1.00|{comment}|");
            let supplier = Supplier::from_tbl(&row).unwrap();
            assert_eq!(supplier.has_complaints(), complains, "{comment}");
        }
    }

    /// A part of every arm, at its bounds and past them, and of no arm, with a
    /// passing line: V19 keeps each, with the part's container and size. Each
    /// line predicate failing alone drops the row.
    #[test]
    fn v19_keeps_every_part_and_tests_the_line_alone() {
        let part = |container: &str, size| Part {
            key: 1,
            name: "name".into(),
            manufacturer: "Manufacturer#1".into(),
            brand: "Brand#12".into(),
            part_type: "T".into(),
            size,
            container: container.into(),
        };
        let line = |instruction: &str, mode: &str| Line {
            order_key: 1,
            number: 1,
            part_key: 1,
            supplier_key: 1,
            quantity_hundredths: 100,
            price_cents: 100,
            discount_hundredths: 1,
            ship_date: "1996-04-12".into(),
            ship_instruction: instruction.into(),
            ship_mode: mode.into(),
        };
        let air = line("DELIVER IN PERSON", "AIR");
        for (container, largest) in [("SM CASE", 5), ("MED BAG", 10), ("LG PKG", 15)] {
            for size in [0, 1, largest, largest + 1] {
                let row = V19Row::of(&part(container, size), &air)
                    .unwrap_or_else(|| panic!("{container} of size {size}"));
                assert_eq!((row.container.as_str(), row.size), (container, size));
            }
        }
        for container in ["SM BAG", "MED CASE", "JUMBO PKG", "SM"] {
            assert!(
                V19Row::of(&part(container, 1), &air).is_some(),
                "{container}"
            );
        }
        for (instruction, mode, kept) in [
            ("DELIVER IN PERSON", "AIR REG", true),
            ("DELIVER IN PERSON", "REG AIR", false),
            ("NONE", "AIR", false),
        ] {
            let row = V19Row::of(&part("SM CASE", 1), &line(instruction, mode));
            assert_eq!(row.is_some(), kept, "{instruction}, {mode}");
        }
    }
}
