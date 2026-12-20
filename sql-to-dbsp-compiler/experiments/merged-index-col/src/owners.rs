//! Owner derivation for COL: turns the base tables' net delta into the rows of `Dlt`, the
//! transaction's complete change of the index. Any query served by COL needs it, because a line
//! item folds under its order's customer, a column the line item does not carry.
//!
//! The module is typed on COL's own rows (a trie key plus a generated payload), not on a query's
//! row types. A query's experiment converts its net delta into [`NetDelta`], fills the columns its
//! base tables lack, and calls [`prepare`].

use std::collections::{BTreeMap, BTreeSet};

use dbsp::dynamic::{DowncastTrait, Erase};
use dbsp::trace::merged_index::{MergedIndexBatch, MergedIndexDefinition};
use dbsp::trace::{BatchReader, Cursor, SpineSnapshot};
use dbsp::ZWeight;

use crate::{
    decode_payload, prefix_custkey_orderkey_then_linenumber, CustomerByCustkeyKey,
    CustomerByCustkeyPayload, CustomerOrdersLineitemDefinition, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};

/// A snapshot of the index: `Old`.
pub type Snapshot = SpineSnapshot<MergedIndexBatch>;

/// One row of `Dlt`: a key, its payload, and a signed weight.
pub type SourceRow = (Key, Payload, ZWeight);

/// A base `Customer` row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CustomerRow {
    pub custkey: i64,
    pub payload: CustomerByCustkeyPayload,
}

/// A base `Orders` row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderRow {
    pub custkey: i64,
    pub orderkey: i64,
    pub payload: OrdersByCustkeyOrderkeyPayload,
}

/// A base `Lineitem` row. It has no customer: its order's owner supplies it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineRow {
    pub orderkey: i64,
    pub linenumber: i32,
    pub payload: LineitemByCustkeyOrderkeyLinenumberPayload,
}

/// The net change of the base tables in one transaction: each row with `true` for an insertion
/// and `false` for a deletion. A deletion carries the complete row.
#[derive(Clone, Debug, Default)]
pub struct NetDelta {
    pub customers: Vec<(CustomerRow, bool)>,
    pub orders: Vec<(OrderRow, bool)>,
    pub lines: Vec<(LineRow, bool)>,
}

fn weight(insert: bool) -> ZWeight {
    if insert {
        1
    } else {
        -1
    }
}

fn customer_row(row: &CustomerRow, insert: bool) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey {
            custkey: row.custkey,
        }),
        Payload::CustomerByCustkey(row.payload.clone()),
        weight(insert),
    )
}

fn order_row(row: &OrderRow, insert: bool) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey {
            custkey: row.custkey,
            orderkey: row.orderkey,
        }),
        Payload::OrdersByCustkeyOrderkey(row.payload.clone()),
        weight(insert),
    )
}

/// The `Dlt` row of `row` folded under `customer`, its order's owner.
pub fn line_row(row: &LineRow, customer: i64, insert: bool) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey: customer,
            orderkey: row.orderkey,
            linenumber: row.linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(row.payload.clone()),
        weight(insert),
    )
}

/// Line items whose order is absent, by order key and then line number: the side store of
/// orphan lines, beside the index. The index folds a line item under its order's customer, so
/// a line item with no order has no folded key; it waits here until its order arrives, and
/// native Feldera accepts it too (it never joins). The store is part of base maintenance.
///
/// It serializes as packed payload bytes, so a saved store depends on the payload codec, as the
/// index's own files do.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct OrphanLines(BTreeMap<i64, BTreeMap<i32, StoredPayload>>);

impl OrphanLines {
    /// Removes and returns the orphan lines of `orderkey`.
    fn take(&mut self, orderkey: i64) -> Result<BTreeMap<i32, LineRow>, String> {
        self.0
            .remove(&orderkey)
            .unwrap_or_default()
            .into_iter()
            .map(|(linenumber, bytes)| {
                let payload = LineitemByCustkeyOrderkeyLinenumberPayload::decode(&bytes)?;
                Ok((
                    linenumber,
                    LineRow {
                        orderkey,
                        linenumber,
                        payload,
                    },
                ))
            })
            .collect()
    }

    /// Stores the orphan lines of `orderkey`, replacing any; no lines clear the entry.
    fn put(&mut self, orderkey: i64, lines: &BTreeMap<i32, LineRow>) {
        if lines.is_empty() {
            self.0.remove(&orderkey);
        } else {
            self.0.insert(
                orderkey,
                lines
                    .iter()
                    .map(|(number, line)| (*number, line.payload.encode()))
                    .collect(),
            );
        }
    }

    /// The orphan lines of `orderkey`, by line number.
    pub fn lines(&self, orderkey: i64) -> Result<Vec<LineRow>, String> {
        self.0
            .get(&orderkey)
            .into_iter()
            .flatten()
            .map(|(linenumber, bytes)| {
                Ok(LineRow {
                    orderkey,
                    linenumber: *linenumber,
                    payload: LineitemByCustkeyOrderkeyLinenumberPayload::decode(bytes)?,
                })
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Converts the base tables' net delta into the rows of `Dlt`; physical folding and encoding
/// stay in batch construction. Deletions carry complete rows.
///
/// A line item folds under its order's customer, so every changed order `o` has a *before
/// owner* and an *after owner*, each a customer or none. They come from the net delta's
/// deletion and insertion of `o`, or else, when the delta does not mention `o`, from
/// `base_owner`, the base `Orders` state, which the transaction left unchanged. The order's
/// lines before are `L⁻`, and the lines after `L⁺ = L⁻ + ΔL(o)`:
///
/// | Case | `Dlt` line rows | Side store |
/// | --- | --- | --- |
/// | same owner `c` | `ΔL(o)` at `c` | unchanged |
/// | the order moves | `−L⁻` at the old owner, `+L⁺` at the new | unchanged |
/// | the order is deleted, lines kept | `−L⁻` at the old owner | `o ↦ L⁺` |
/// | the order arrives for orphan lines | `+L⁺` at the new owner | remove `o` |
/// | orphan lines only | none | `o ↦ L⁺` |
///
/// `L⁻` is read from `old` at `(owner, o)`, or, for an order with no owner before, from
/// `orphans`. Customers and orders fold from the net delta alone; an order folds at its own
/// `o_custkey`, so customers need no side store.
pub fn prepare(
    change: &NetDelta,
    old: &Snapshot,
    orphans: &mut OrphanLines,
    base_owner: &mut dyn FnMut(i64) -> Result<Option<i64>, String>,
) -> Result<Vec<SourceRow>, String> {
    let mut rows =
        Vec::with_capacity(change.customers.len() + change.orders.len() + change.lines.len());
    for (customer, insert) in &change.customers {
        rows.push(customer_row(customer, *insert));
    }

    // What the delta says about each order: its deletion and its insertion.
    let mut order_changes: BTreeMap<i64, (Option<&OrderRow>, Option<&OrderRow>)> = BTreeMap::new();
    for (order, insert) in &change.orders {
        rows.push(order_row(order, *insert));
        let (deleted, inserted) = order_changes.entry(order.orderkey).or_default();
        let slot = if *insert { inserted } else { deleted };
        if slot.replace(order).is_some() {
            return Err(format!(
                "duplicate Orders {} of order {} in the net delta",
                if *insert { "insertion" } else { "deletion" },
                order.orderkey
            ));
        }
    }

    // ΔL(o) for each order that has any.
    let mut line_changes: BTreeMap<i64, Vec<(&LineRow, bool)>> = BTreeMap::new();
    for (line, insert) in &change.lines {
        line_changes
            .entry(line.orderkey)
            .or_default()
            .push((line, *insert));
    }

    let changed_orders: BTreeSet<i64> = order_changes
        .keys()
        .chain(line_changes.keys())
        .copied()
        .collect();
    for orderkey in changed_orders {
        let (before_owner, after_owner) = match order_changes.get(&orderkey) {
            Some((deleted, inserted)) => (
                deleted.map(|order| order.custkey),
                inserted.map(|order| order.custkey),
            ),
            None => {
                let owner = base_owner(orderkey)?;
                (owner, owner)
            }
        };
        let order_lines = line_changes.get(&orderkey).map_or(&[][..], Vec::as_slice);
        match (before_owner, after_owner) {
            // The lines stay where they are: only ΔL(o) changes the index.
            (Some(before), Some(after)) if before == after => {
                for (line, insert) in order_lines {
                    rows.push(line_row(line, after, *insert));
                }
            }
            _ => move_lines(
                &mut rows,
                old,
                orphans,
                orderkey,
                (before_owner, after_owner),
                order_lines,
            )?,
        }
    }
    Ok(rows)
}

/// The `Dlt` rows of an order whose lines change owner (a customer, or none): `−L⁻` at the
/// before owner and `+L⁺` at the after owner, with the side store holding the lines of an
/// order that has no owner. See [`prepare`].
fn move_lines(
    rows: &mut Vec<SourceRow>,
    old: &Snapshot,
    orphans: &mut OrphanLines,
    orderkey: i64,
    (before_owner, after_owner): (Option<i64>, Option<i64>),
    delta: &[(&LineRow, bool)],
) -> Result<(), String> {
    let lines_before: BTreeMap<i32, LineRow> = match before_owner {
        Some(customer) => lines_below(old, customer, orderkey)?
            .into_iter()
            .map(|line| (line.linenumber, line))
            .collect(),
        None => orphans.take(orderkey)?,
    };

    // Deletions first, so that an upsert's insertion of a line replaces its deletion.
    let mut lines_after = lines_before.clone();
    for (line, _) in delta.iter().filter(|(_, insert)| !insert) {
        if lines_after.remove(&line.linenumber).is_none() {
            return Err(format!(
                "net delta deletes Lineitem ({}, {}), which the order does not hold",
                orderkey, line.linenumber
            ));
        }
    }
    for (line, _) in delta.iter().filter(|(_, insert)| *insert) {
        lines_after.insert(line.linenumber, (*line).clone());
    }

    if let Some(customer) = before_owner {
        for line in lines_before.values() {
            rows.push(line_row(line, customer, false));
        }
    }
    match after_owner {
        Some(customer) => {
            for line in lines_after.values() {
                rows.push(line_row(line, customer, true));
            }
        }
        None => orphans.put(orderkey, &lines_after),
    }
    Ok(())
}

/// Seeks the range below `(custkey, orderkey)` and decodes the line items in it. The scan
/// decodes only matching rows.
pub fn lines_below(
    snapshot: &Snapshot,
    custkey: i64,
    orderkey: i64,
) -> Result<Vec<LineRow>, String> {
    let prefix = prefix_custkey_orderkey_then_linenumber(custkey, orderkey);
    // With the index's prefix filter, only the runs that may hold the customer's group: the
    // prefix begins with it. Without it, every run.
    let retained = match snapshot.factories().filter_spec().prefix {
        Some(spec) => snapshot.retain_prefix(prefix.erase(), &spec),
        None => snapshot.clone(),
    };
    let mut cursor = retained.cursor();
    cursor.seek_key(prefix.erase());
    let mut rows = Vec::new();
    while cursor.key_valid() {
        let key = cursor.key().downcast_checked::<Vec<u8>>().clone();
        if !key.starts_with(&prefix) {
            break;
        }
        let line_key = CustomerOrdersLineitemDefinition::unfold(&key)?;
        let Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey: found_custkey,
            orderkey: found_order,
            linenumber,
        }) = line_key
        else {
            return Err("non-Lineitem row inside Lineitem range".into());
        };
        if found_custkey != custkey || found_order != orderkey {
            return Err("Lineitem range has unexpected identity".into());
        }
        while cursor.val_valid() {
            if **cursor.weight() != 1 {
                return Err("current Lineitem does not have unit multiplicity".into());
            }
            // The stored bytes carry no tag: the key names the fields.
            let stored = cursor.val().downcast_checked::<Vec<u8>>();
            let Payload::LineitemByCustkeyOrderkeyLinenumber(payload) =
                decode_payload(&line_key, stored)?
            else {
                return Err("Lineitem payload has unexpected type".into());
            };
            rows.push(LineRow {
                orderkey,
                linenumber,
                payload,
            });
            cursor.step_val();
        }
        cursor.step_key();
    }
    Ok(rows)
}

#[cfg(test)]
mod tests;
