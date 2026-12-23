use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{cents, integer, string};

/// The base tables' rows. Each carries every column of COL's `schema.sql` (the union of the
/// columns of the eleven queries COL serves; user decision of 2026-12-03), so both modes store
/// the same columns with real values; `base.sql` lists the same columns. Money is a count of
/// hundredths. The view circuit reads only the columns that `view_json` lists: those of Q3, Q12,
/// Q4, Q10, Q5, Q7, and Q8. [`Nation`], [`Supplier`], [`Region`] and [`Part`] lie outside COL:
/// their tables are `base.sql`'s alone.
#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Customer {
    pub key: i64,
    pub name: String,
    pub address: String,
    pub nation_key: i64,
    pub phone: String,
    pub balance_cents: i64,
    pub segment: String,
    pub comment: String,
}

/// A row of Nation, the table that Q10's and Q5's views join outside the merged index. It is
/// assumed unchanging (TPC-H fixes it at 25 rows): it loads in the first load transaction, and a
/// later change is refused (`Pipeline::unchanging_tables_open`).
#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Nation {
    pub key: i64,
    pub name: String,
    pub region_key: i64,
    pub comment: String,
}

/// A row of Supplier, which Q5's view joins outside the merged index. Unlike Nation and Region it
/// may change at any time: the circuit's stored `W` supplies the other delta term.
#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Supplier {
    pub key: i64,
    pub name: String,
    pub address: String,
    pub nation_key: i64,
    pub phone: String,
    pub balance_cents: i64,
    pub comment: String,
}

/// A row of Region, which Q5's view joins outside the merged index. Like Nation it is assumed
/// unchanging (TPC-H fixes it at five rows): it loads in the first load transaction with Nation,
/// and a later change is refused (`Pipeline::unchanging_tables_open`).
#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Region {
    pub key: i64,
    pub name: String,
    pub comment: String,
}

/// A row of Part, which Q8's view joins outside the merged index. Like Supplier it may change at
/// any time: the circuit's second stored `W` supplies the other delta term. Loads in its own
/// batches after the customers, before any order.
#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Part {
    pub key: i64,
    pub name: String,
    pub manufacturer: String,
    pub brand: String,
    pub part_type: String,
    pub size: i32,
    pub container: String,
    pub retail_price_cents: i64,
    pub comment: String,
}

#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf)]
pub struct Order {
    pub key: i64,
    pub customer_key: i64,
    pub status: String,
    pub total_price_cents: i64,
    pub date: String,
    pub priority: String,
    pub ship_priority: i32,
    pub comment: String,
}

#[derive(Clone, Debug, Eq, PartialEq, size_of::SizeOf, serde::Serialize, serde::Deserialize)]
pub struct Line {
    pub order_key: i64,
    pub number: i32,
    pub part_key: i64,
    pub supplier_key: i64,
    pub quantity_hundredths: i64,
    pub price_cents: i64,
    pub discount_hundredths: i64,
    pub return_flag: String,
    pub ship_date: String,
    pub commit_date: String,
    pub receipt_date: String,
    pub ship_mode: String,
}

fn fields(row: &str, count: usize) -> Result<Vec<&str>> {
    let mut parts: Vec<_> = row.split('|').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    if parts.len() != count {
        bail!("expected {count} dbgen fields, got {}", parts.len());
    }
    Ok(parts)
}

pub(crate) fn decimal_hundredths(value: &str, exact_two: bool) -> Result<i64> {
    let (negative, unsigned) = value
        .strip_prefix('-')
        .map_or((false, value), |n| (true, n));
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || (exact_two && fraction.len() != 2)
        || fraction.len() > 2
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        bail!("decimal needs at most two fractional digits: {value}");
    }
    let major: i128 = whole.parse()?;
    let minor: i128 = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i128>()? * 10,
        _ => fraction.parse()?,
    };
    let magnitude = major
        .checked_mul(100)
        .and_then(|n| n.checked_add(minor))
        .context("decimal overflow")?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).context("decimal overflow")
}

fn date(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        bail!("invalid dbgen date: {value}");
    }
    let year: i32 = value[..4].parse()?;
    let month: u32 = value[5..7].parse()?;
    let day: u32 = value[8..].parse()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month) || day == 0 || day > days[(month - 1) as usize] {
        bail!("invalid dbgen date: {value}");
    }
    Ok(value.to_owned())
}

// A dbgen row has these fields in order, `|`-separated with a trailing `|`:
//   nation:   nationkey, name, regionkey, comment
//   part:     partkey, name, mfgr, brand, type, size, container, retailprice, comment
//   customer: custkey, name, address, nationkey, phone, acctbal, mktsegment, comment
//   orders:   orderkey, custkey, orderstatus, totalprice, orderdate, orderpriority, clerk,
//             shippriority, comment
//   lineitem: orderkey, partkey, suppkey, linenumber, quantity, extendedprice, discount, tax,
//             returnflag, linestatus, shipdate, commitdate, receiptdate, shipinstruct,
//             shipmode, comment
// The columns that COL's schema omits (clerk, tax, linestatus, shipinstruct) are dropped.

impl Customer {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 8)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            address: f[2].to_owned(),
            nation_key: f[3].parse()?,
            phone: f[4].to_owned(),
            balance_cents: decimal_hundredths(f[5], false)?,
            segment: f[6].to_owned(),
            comment: f[7].to_owned(),
        })
    }

    /// The row of the base circuit's `Customer` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"c_custkey": self.key, "c_name": self.name, "c_address": self.address,
            "c_nationkey": self.nation_key, "c_phone": self.phone,
            "c_acctbal": decimal_string(self.balance_cents), "c_mktsegment": self.segment,
            "c_comment": self.comment})
    }

    /// The row of the view circuit's `Customer` table (`q3.sql`): the columns of Q3 (its market
    /// segment) and of Q10; Q12 and Q4 read no customer column.
    pub fn view_json(&self) -> Value {
        json!({"c_custkey": self.key, "c_mktsegment": self.segment, "c_name": self.name,
            "c_address": self.address, "c_nationkey": self.nation_key, "c_phone": self.phone,
            "c_acctbal": decimal_string(self.balance_cents), "c_comment": self.comment})
    }

    /// Reads a row of the base circuit's `Customer` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "c_custkey")?,
            name: string(row, "c_name")?,
            address: string(row, "c_address")?,
            nation_key: integer(row, "c_nationkey")?,
            phone: string(row, "c_phone")?,
            balance_cents: cents(row, "c_acctbal")?,
            segment: string(row, "c_mktsegment")?,
            comment: string(row, "c_comment")?,
        })
    }
}

impl Nation {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 4)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            region_key: f[2].parse()?,
            comment: f[3].to_owned(),
        })
    }

    /// The row of the base circuit's `Nation` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"n_nationkey": self.key, "n_name": self.name, "n_regionkey": self.region_key,
            "n_comment": self.comment})
    }

    /// The row of the view circuit's `Nation` table (`q3.sql`), which has the columns of Q10 and
    /// Q5.
    pub fn view_json(&self) -> Value {
        json!({"n_nationkey": self.key, "n_name": self.name, "n_regionkey": self.region_key})
    }

    /// Reads a row of the base circuit's `Nation` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "n_nationkey")?,
            name: string(row, "n_name")?,
            region_key: integer(row, "n_regionkey")?,
            comment: string(row, "n_comment")?,
        })
    }
}

impl Supplier {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 7)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            address: f[2].to_owned(),
            nation_key: f[3].parse()?,
            phone: f[4].to_owned(),
            balance_cents: decimal_hundredths(f[5], false)?,
            comment: f[6].to_owned(),
        })
    }

    /// The row of the base circuit's `Supplier` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"s_suppkey": self.key, "s_name": self.name, "s_address": self.address,
            "s_nationkey": self.nation_key, "s_phone": self.phone,
            "s_acctbal": decimal_string(self.balance_cents), "s_comment": self.comment})
    }

    /// The row of the view circuit's `Supplier` table (`q3.sql`), which has the columns of Q5 and
    /// Q21 (`s_name`).
    pub fn view_json(&self) -> Value {
        json!({"s_suppkey": self.key, "s_nationkey": self.nation_key, "s_name": self.name})
    }

    /// Reads a row of the base circuit's `Supplier` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "s_suppkey")?,
            name: string(row, "s_name")?,
            address: string(row, "s_address")?,
            nation_key: integer(row, "s_nationkey")?,
            phone: string(row, "s_phone")?,
            balance_cents: cents(row, "s_acctbal")?,
            comment: string(row, "s_comment")?,
        })
    }
}

impl Region {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 3)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            comment: f[2].to_owned(),
        })
    }

    /// The row of the base circuit's `Region` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"r_regionkey": self.key, "r_name": self.name, "r_comment": self.comment})
    }

    /// The row of the view circuit's `Region` table (`q3.sql`), which has the columns of Q5.
    pub fn view_json(&self) -> Value {
        json!({"r_regionkey": self.key, "r_name": self.name})
    }

    /// Reads a row of the base circuit's `Region` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "r_regionkey")?,
            name: string(row, "r_name")?,
            comment: string(row, "r_comment")?,
        })
    }
}

impl Part {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 9)?;
        Ok(Self {
            key: f[0].parse()?,
            name: f[1].to_owned(),
            manufacturer: f[2].to_owned(),
            brand: f[3].to_owned(),
            part_type: f[4].to_owned(),
            size: f[5].parse()?,
            container: f[6].to_owned(),
            retail_price_cents: decimal_hundredths(f[7], false)?,
            comment: f[8].to_owned(),
        })
    }

    /// The row of the base circuit's `Part` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"p_partkey": self.key, "p_name": self.name, "p_mfgr": self.manufacturer,
            "p_brand": self.brand, "p_type": self.part_type, "p_size": self.size,
            "p_container": self.container,
            "p_retailprice": decimal_string(self.retail_price_cents),
            "p_comment": self.comment})
    }

    /// The row of the view circuit's `Part` table (`q3.sql`), which has the columns of Q8.
    pub fn view_json(&self) -> Value {
        json!({"p_partkey": self.key, "p_type": self.part_type})
    }

    /// Reads a row of the base circuit's `Part` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "p_partkey")?,
            name: string(row, "p_name")?,
            manufacturer: string(row, "p_mfgr")?,
            brand: string(row, "p_brand")?,
            part_type: string(row, "p_type")?,
            size: i32::try_from(integer(row, "p_size")?)?,
            container: string(row, "p_container")?,
            retail_price_cents: cents(row, "p_retailprice")?,
            comment: string(row, "p_comment")?,
        })
    }
}

impl Order {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 9)?;
        Ok(Self {
            key: f[0].parse()?,
            customer_key: f[1].parse()?,
            status: f[2].to_owned(),
            total_price_cents: decimal_hundredths(f[3], false)?,
            date: date(f[4])?,
            priority: f[5].to_owned(),
            ship_priority: f[7].parse()?,
            comment: f[8].to_owned(),
        })
    }

    /// The row of the base circuit's `Orders` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"o_orderkey": self.key, "o_custkey": self.customer_key,
            "o_orderstatus": self.status, "o_totalprice": decimal_string(self.total_price_cents),
            "o_orderdate": self.date, "o_orderpriority": self.priority,
            "o_shippriority": self.ship_priority, "o_comment": self.comment})
    }

    /// The row of the view circuit's `Orders` table (`q3.sql`), which has the columns of Q3,
    /// Q12, Q4, Q10, Q18, Q13, and Q21 (`o_orderstatus`).
    pub fn view_json(&self) -> Value {
        json!({"o_orderkey": self.key, "o_custkey": self.customer_key,
            "o_orderdate": self.date, "o_totalprice": decimal_string(self.total_price_cents),
            "o_orderpriority": self.priority,
            "o_shippriority": self.ship_priority, "o_comment": self.comment,
            "o_orderstatus": self.status})
    }

    /// Reads a row of the base circuit's `Orders` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            key: integer(row, "o_orderkey")?,
            customer_key: integer(row, "o_custkey")?,
            status: string(row, "o_orderstatus")?,
            total_price_cents: cents(row, "o_totalprice")?,
            date: string(row, "o_orderdate")?,
            priority: string(row, "o_orderpriority")?,
            ship_priority: i32::try_from(integer(row, "o_shippriority")?)?,
            comment: string(row, "o_comment")?,
        })
    }
}

impl Line {
    pub fn parse(row: &str) -> Result<Self> {
        let f = fields(row, 16)?;
        Ok(Self {
            order_key: f[0].parse()?,
            number: f[3].parse()?,
            part_key: f[1].parse()?,
            supplier_key: f[2].parse()?,
            quantity_hundredths: decimal_hundredths(f[4], false)?,
            price_cents: decimal_hundredths(f[5], true)?,
            discount_hundredths: decimal_hundredths(f[6], true)?,
            return_flag: f[8].to_owned(),
            ship_date: date(f[10])?,
            commit_date: date(f[11])?,
            receipt_date: date(f[12])?,
            ship_mode: f[14].to_owned(),
        })
    }

    /// The row of the base circuit's `Lineitem` table (`base.sql`).
    pub fn json(&self) -> Value {
        json!({"l_orderkey": self.order_key, "l_linenumber": self.number,
            "l_partkey": self.part_key, "l_suppkey": self.supplier_key,
            "l_quantity": decimal_string(self.quantity_hundredths),
            "l_extendedprice": decimal_string(self.price_cents),
            "l_discount": decimal_string(self.discount_hundredths),
            "l_returnflag": self.return_flag, "l_shipdate": self.ship_date,
            "l_commitdate": self.commit_date, "l_receiptdate": self.receipt_date,
            "l_shipmode": self.ship_mode})
    }

    /// The row of the view circuit's `Lineitem` table (`q3.sql`), which has the columns of Q3,
    /// Q12, Q4, Q10, Q5, Q18, Q7, and Q8.
    pub fn view_json(&self) -> Value {
        json!({"l_orderkey": self.order_key, "l_linenumber": self.number,
            "l_partkey": self.part_key, "l_suppkey": self.supplier_key,
            "l_quantity": decimal_string(self.quantity_hundredths),
            "l_extendedprice": decimal_string(self.price_cents),
            "l_discount": decimal_string(self.discount_hundredths),
            "l_shipdate": self.ship_date, "l_commitdate": self.commit_date,
            "l_receiptdate": self.receipt_date, "l_shipmode": self.ship_mode,
            "l_returnflag": self.return_flag})
    }

    /// Reads a row of the base circuit's `Lineitem` table, as `json` writes it.
    pub fn from_json(row: &Value) -> Result<Self> {
        Ok(Self {
            order_key: integer(row, "l_orderkey")?,
            number: i32::try_from(integer(row, "l_linenumber")?)?,
            part_key: integer(row, "l_partkey")?,
            supplier_key: integer(row, "l_suppkey")?,
            quantity_hundredths: cents(row, "l_quantity")?,
            price_cents: cents(row, "l_extendedprice")?,
            discount_hundredths: cents(row, "l_discount")?,
            return_flag: string(row, "l_returnflag")?,
            ship_date: string(row, "l_shipdate")?,
            commit_date: string(row, "l_commitdate")?,
            receipt_date: string(row, "l_receiptdate")?,
            ship_mode: string(row, "l_shipmode")?,
        })
    }
}

/// Rows for tests, every column set to a distinct non-zero value, so that a test whose code
/// loses a column notices. A test overrides the columns it cares about with
/// `..Customer::sample()`.
#[cfg(test)]
impl Customer {
    pub fn sample() -> Self {
        Self {
            key: 1,
            name: "Customer#000000001".to_owned(),
            address: "IVhzIApeRb ot,c,E".to_owned(),
            nation_key: 15,
            phone: "25-989-741-2988".to_owned(),
            balance_cents: 71_156,
            segment: "BUILDING".to_owned(),
            comment: "to the even, regular platelets".to_owned(),
        }
    }
}

#[cfg(test)]
impl Nation {
    /// Nation 15, which `Customer::sample` belongs to.
    pub fn sample() -> Self {
        Self {
            key: 15,
            name: "MOROCCO".to_owned(),
            region_key: 0,
            comment: "rely pending ideas".to_owned(),
        }
    }
}

#[cfg(test)]
impl Supplier {
    /// Supplier 7706, which `Line::sample` belongs to, in nation 15 (`Customer::sample`'s).
    pub fn sample() -> Self {
        Self {
            key: 7_706,
            name: "Supplier#000007706".to_owned(),
            address: "N8L6YhIKKSs".to_owned(),
            nation_key: 15,
            phone: "25-989-741-2988".to_owned(),
            balance_cents: 71_156,
            comment: "the quick".to_owned(),
        }
    }
}

#[cfg(test)]
impl Part {
    /// Part 155190, which `Line::sample` belongs to (its `part_key`).
    pub fn sample() -> Self {
        Self {
            key: 155_190,
            name: "blush thistle blue".to_owned(),
            manufacturer: "Manufacturer#1".to_owned(),
            brand: "Brand#13".to_owned(),
            part_type: "STANDARD POLISHED TIN".to_owned(),
            size: 7,
            container: "JUMBO PKG".to_owned(),
            retail_price_cents: 90_100,
            comment: "even ideas".to_owned(),
        }
    }
}

#[cfg(test)]
impl Region {
    /// Region 0, which `Nation::sample` belongs to.
    pub fn sample() -> Self {
        Self {
            key: 0,
            name: "AFRICA".to_owned(),
            comment: "lar deposits".to_owned(),
        }
    }
}

#[cfg(test)]
impl Order {
    pub fn sample() -> Self {
        Self {
            key: 1,
            customer_key: 1,
            status: "O".to_owned(),
            total_price_cents: 17_366_547,
            date: "1996-01-02".to_owned(),
            priority: "5-LOW".to_owned(),
            ship_priority: 0,
            comment: "nstructions sleep furiously".to_owned(),
        }
    }
}

#[cfg(test)]
impl Line {
    pub fn sample() -> Self {
        Self {
            order_key: 1,
            number: 1,
            part_key: 155_190,
            supplier_key: 7_706,
            quantity_hundredths: 1_700,
            price_cents: 2_116_823,
            discount_hundredths: 4,
            return_flag: "N".to_owned(),
            ship_date: "1996-03-13".to_owned(),
            commit_date: "1996-02-12".to_owned(),
            receipt_date: "1996-03-22".to_owned(),
            ship_mode: "TRUCK".to_owned(),
        }
    }
}

fn decimal_string(cents: i64) -> String {
    let magnitude = i128::from(cents).abs();
    format!(
        "{}{}.{:02}",
        if cents < 0 { "-" } else { "" },
        magnitude / 100,
        magnitude % 100
    )
}

pub fn delete_order_key(row: &str) -> Result<i64> {
    let value = row.strip_suffix('|').unwrap_or(row);
    Ok(value.parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbgen_fields_are_exact() {
        let customer = Customer::parse(
            "1|Customer#000000001|IVhzIApeRb ot,c,E|15|25-989-741-2988|-711.56|BUILDING|to the even|",
        )
        .unwrap();
        assert_eq!(
            customer,
            Customer {
                key: 1,
                name: "Customer#000000001".into(),
                address: "IVhzIApeRb ot,c,E".into(),
                nation_key: 15,
                phone: "25-989-741-2988".into(),
                balance_cents: -71_156,
                segment: "BUILDING".into(),
                comment: "to the even".into(),
            }
        );
        let order =
            Order::parse("1|2|O|173665.47|1996-02-29|5-LOW|Clerk#1|7|the comment|").unwrap();
        assert_eq!(
            order,
            Order {
                key: 1,
                customer_key: 2,
                status: "O".into(),
                total_price_cents: 17_366_547,
                date: "1996-02-29".into(),
                priority: "5-LOW".into(),
                ship_priority: 7,
                comment: "the comment".into(),
            }
        );
        let line =
            Line::parse("1|2|3|4|5|21168.23|0.04|0.02|N|O|1996-03-13|1996-02-12|1996-03-22|i|m|c|")
                .unwrap();
        assert_eq!(
            line,
            Line {
                order_key: 1,
                number: 4,
                part_key: 2,
                supplier_key: 3,
                quantity_hundredths: 500,
                price_cents: 2_116_823,
                discount_hundredths: 4,
                return_flag: "N".into(),
                ship_date: "1996-03-13".into(),
                commit_date: "1996-02-12".into(),
                receipt_date: "1996-03-22".into(),
                ship_mode: "m".into(),
            }
        );
        let nation = Nation::parse("15|MOROCCO|0|rely pending ideas|").unwrap();
        assert_eq!(nation, Nation::sample());
        assert!(Nation::parse("15|MOROCCO|").is_err());
        assert!(Nation::parse("x|MOROCCO|0|c|").is_err());
        let supplier = Supplier::parse(
            "7706|Supplier#000007706|N8L6YhIKKSs|15|25-989-741-2988|711.56|the quick|",
        )
        .unwrap();
        assert_eq!(supplier, Supplier::sample());
        assert!(Supplier::parse("7706|x|").is_err());
        assert!(Supplier::parse("x|n|a|15|p|1.00|c|").is_err());
        let region = Region::parse("0|AFRICA|lar deposits|").unwrap();
        assert_eq!(region, Region::sample());
        assert!(Region::parse("0|AFRICA|").is_err());
        let part = Part::parse(
            "155190|blush thistle blue|Manufacturer#1|Brand#13|STANDARD POLISHED TIN|7|JUMBO PKG|901.00|even ideas|",
        )
        .unwrap();
        assert_eq!(part, Part::sample());
        assert!(Part::parse("155190|x|").is_err());
        assert!(Part::parse("155190|n|m|b|t|big|c|901.00|x|").is_err());
        assert_eq!(delete_order_key("7|").unwrap(), 7);
        assert!(Line::parse("1|2|").is_err());
        assert!(Customer::parse("1|2|").is_err());
        assert!(decimal_hundredths("0.041", true).is_err());
        assert!(decimal_hundredths("92233720368547758.08", true).is_err());
        assert_eq!(decimal_hundredths("-0.04", true).unwrap(), -4);
        assert_eq!(decimal_string(-4), "-0.04");
        assert!(date("1995-02-29").is_err());
        let bad_commit = "1|2|3|4|5|1.00|0.04|0.02|N|O|1996-03-13|1996-02-30|1996-03-22|i|m|c|";
        assert!(Line::parse(bad_commit).is_err());
    }

    #[test]
    fn base_json_round_trips_every_column() {
        let customer = Customer::sample();
        assert_eq!(Customer::from_json(&customer.json()).unwrap(), customer);
        let order = Order::sample();
        assert_eq!(Order::from_json(&order.json()).unwrap(), order);
        let line = Line::sample();
        assert_eq!(Line::from_json(&line.json()).unwrap(), line);
        let nation = Nation::sample();
        assert_eq!(Nation::from_json(&nation.json()).unwrap(), nation);
        let supplier = Supplier::sample();
        assert_eq!(Supplier::from_json(&supplier.json()).unwrap(), supplier);
        let region = Region::sample();
        assert_eq!(Region::from_json(&region.json()).unwrap(), region);
        let part = Part::sample();
        assert_eq!(Part::from_json(&part.json()).unwrap(), part);
    }

    #[test]
    fn view_json_has_only_the_columns_of_the_views() {
        let names = |value: Value| -> Vec<String> {
            let mut names: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
            names.sort();
            names
        };
        assert_eq!(
            names(Customer::sample().view_json()),
            [
                "c_acctbal",
                "c_address",
                "c_comment",
                "c_custkey",
                "c_mktsegment",
                "c_name",
                "c_nationkey",
                "c_phone"
            ]
        );
        assert_eq!(
            names(Nation::sample().view_json()),
            ["n_name", "n_nationkey", "n_regionkey"]
        );
        assert_eq!(
            names(Supplier::sample().view_json()),
            ["s_name", "s_nationkey", "s_suppkey"]
        );
        assert_eq!(
            names(Region::sample().view_json()),
            ["r_name", "r_regionkey"]
        );
        assert_eq!(names(Part::sample().view_json()), ["p_partkey", "p_type"]);
        assert_eq!(
            names(Order::sample().view_json()),
            [
                "o_comment",
                "o_custkey",
                "o_orderdate",
                "o_orderkey",
                "o_orderpriority",
                "o_orderstatus",
                "o_shippriority",
                "o_totalprice"
            ]
        );
        assert_eq!(
            names(Line::sample().view_json()),
            [
                "l_commitdate",
                "l_discount",
                "l_extendedprice",
                "l_linenumber",
                "l_orderkey",
                "l_partkey",
                "l_quantity",
                "l_receiptdate",
                "l_returnflag",
                "l_shipdate",
                "l_shipmode",
                "l_suppkey"
            ]
        );
    }

    /// The column names of each `CREATE TABLE` in `sql`, up to the first view, in text order:
    /// `(table, [column names])`. A `PRIMARY KEY (...)` clause is not a column.
    fn table_columns(sql: &str) -> Vec<(String, Vec<String>)> {
        let without_comments: String = sql
            .lines()
            .map(|line| line.split("--").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let tables = without_comments
            .split("CREATE MATERIALIZED VIEW")
            .next()
            .unwrap();
        tables
            .split("CREATE TABLE")
            .skip(1)
            .map(|statement| {
                let (name, body) = statement.split_once('(').unwrap();
                let columns = body
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with("PRIMARY KEY"))
                    .filter(|line| !line.starts_with(')'))
                    .map(|line| line.to_owned())
                    .collect();
                (name.trim().to_owned(), columns)
            })
            .collect()
    }

    /// `base.sql` and COL's `schema.sql` list the same three tables and columns, with the same
    /// types and keys (user decision of 2026-12-03: both modes store COL's columns). `schema.sql`
    /// is the source of truth, so a column added there fails this test until `base.sql` follows.
    /// `base.sql` also has Nation, Supplier, Region and Part, which lie outside COL and so are not in
    /// `schema.sql`.
    #[test]
    fn base_tables_are_cols_schema() {
        let base = table_columns(include_str!("../base.sql"));
        let col = table_columns(include_str!("../../merged-index-col/schema.sql"));
        assert_eq!(
            base.len(),
            7,
            "base.sql defines COL's three tables, then Nation, Supplier, Region and Part"
        );
        assert_eq!(base[..3], col);
        let outside_col: Vec<&str> = base[3..].iter().map(|(table, _)| table.as_str()).collect();
        assert_eq!(outside_col, ["Nation", "Supplier", "Region", "Part"]);
    }

    /// Every column `json` writes is a column of `base.sql`, and every column of `base.sql` is
    /// one `json` writes, so the base circuit loses and invents nothing.
    #[test]
    fn json_writes_exactly_the_columns_of_base_sql() {
        let base = table_columns(include_str!("../base.sql"));
        let written = [
            ("Customer", Customer::sample().json()),
            ("Orders", Order::sample().json()),
            ("Lineitem", Line::sample().json()),
            ("Nation", Nation::sample().json()),
            ("Supplier", Supplier::sample().json()),
            ("Region", Region::sample().json()),
            ("Part", Part::sample().json()),
        ];
        for ((table, columns), (name, row)) in base.iter().zip(written) {
            assert_eq!(table, name);
            let mut declared: Vec<_> = columns
                .iter()
                .map(|column| column.split_whitespace().next().unwrap().to_owned())
                .collect();
            declared.sort();
            let mut json_columns: Vec<_> = row.as_object().unwrap().keys().cloned().collect();
            json_columns.sort();
            assert_eq!(json_columns, declared, "{table}");
        }
    }
}
