//! `prepare`: one test for each row of its table, and the rejection of a contradicting delta.

use std::sync::Arc;

use dbsp::dynamic::DynData;
use dbsp::trace::{BatchReaderFactories, OrdIndexedWSetFactories};
use dbsp::DynZWeight;
use feldera_sqllib::SqlDecimal;

use super::*;
use crate::{build_batch, placeholder};

fn customer(custkey: i64) -> CustomerRow {
    CustomerRow {
        custkey,
        payload: CustomerByCustkeyPayload {
            c_mktsegment: "BUILDING".into(),
            ..placeholder::customer()
        },
    }
}

fn order(orderkey: i64, custkey: i64) -> OrderRow {
    OrderRow {
        custkey,
        orderkey,
        payload: OrdersByCustkeyOrderkeyPayload {
            o_orderpriority: "1-URGENT".into(),
            ..placeholder::orders()
        },
    }
}

fn line(orderkey: i64, linenumber: i32) -> LineRow {
    LineRow {
        orderkey,
        linenumber,
        payload: LineitemByCustkeyOrderkeyLinenumberPayload {
            l_extendedprice: SqlDecimal::new(100, 2).unwrap(),
            l_shipmode: "MAIL".into(),
            ..placeholder::lineitem()
        },
    }
}

/// `Old`: one run holding `rows`.
fn old_index(rows: Vec<SourceRow>) -> Snapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    Snapshot::with_batches(&factories, vec![Arc::new(build_batch(rows).unwrap())])
}

/// The lines of the given orders, at their customers, as `Old` holds them.
fn old_lines(lines: &[(LineRow, i64)]) -> Snapshot {
    old_index(
        lines
            .iter()
            .map(|(line, customer)| line_row(line, *customer, true))
            .collect(),
    )
}

/// The sorted rows of `prepare`, with the base state naming `owners` (order, customer).
fn prepared(
    change: &NetDelta,
    old: &Snapshot,
    orphans: &mut OrphanLines,
    owners: &[(i64, i64)],
) -> Result<Vec<SourceRow>, String> {
    let mut base_owner = |orderkey: i64| {
        Ok(owners
            .iter()
            .find(|(key, _)| *key == orderkey)
            .map(|(_, custkey)| *custkey))
    };
    let mut rows = prepare(change, old, orphans, &mut base_owner)?;
    rows.sort();
    Ok(rows)
}

fn sorted(mut rows: Vec<SourceRow>) -> Vec<SourceRow> {
    rows.sort();
    rows
}

/// Same owner: the delta of the lines folds at the owner, whether the base state or the
/// order's replacement names it, and `Old` is not read.
#[test]
fn lines_of_an_order_with_one_owner_fold_from_the_delta_alone() {
    let unread = old_index(Vec::new());
    let change = NetDelta {
        lines: vec![(line(20, 2), true), (line(20, 1), false)],
        ..NetDelta::default()
    };
    assert_eq!(
        prepared(&change, &unread, &mut OrphanLines::default(), &[(20, 3)]).unwrap(),
        sorted(vec![
            line_row(&line(20, 2), 3, true),
            line_row(&line(20, 1), 3, false),
        ])
    );

    let replaced = NetDelta {
        customers: vec![(customer(2), true)],
        orders: vec![(order(20, 2), false), (order(20, 2), true)],
        lines: vec![(line(20, 3), true)],
    };
    assert_eq!(
        prepared(&replaced, &unread, &mut OrphanLines::default(), &[]).unwrap(),
        sorted(vec![
            customer_row(&customer(2), true),
            order_row(&order(20, 2), false),
            order_row(&order(20, 2), true),
            line_row(&line(20, 3), 2, true),
        ])
    );
}

/// The order moves: every line leaves the old customer and arrives at the new one, those of
/// `Old` and those the delta adds, and a deleted line does not arrive.
#[test]
fn a_moved_order_takes_its_old_and_new_lines_with_it() {
    let old = old_lines(&[(line(20, 1), 2), (line(20, 2), 2), (line(21, 1), 2)]);
    let change = NetDelta {
        orders: vec![(order(20, 2), false), (order(20, 3), true)],
        lines: vec![(line(20, 2), false), (line(20, 3), true)],
        ..NetDelta::default()
    };
    let mut orphans = OrphanLines::default();
    assert_eq!(
        prepared(&change, &old, &mut orphans, &[]).unwrap(),
        sorted(vec![
            order_row(&order(20, 2), false),
            order_row(&order(20, 3), true),
            line_row(&line(20, 1), 2, false),
            line_row(&line(20, 2), 2, false),
            line_row(&line(20, 1), 3, true),
            line_row(&line(20, 3), 3, true),
        ])
    );
    assert!(orphans.is_empty());
}

/// The order is deleted and its lines are kept: they leave the customer and wait in the side
/// store.
#[test]
fn a_deleted_order_leaves_its_kept_lines_in_the_side_store() {
    let old = old_lines(&[(line(20, 1), 2), (line(20, 2), 2)]);
    let change = NetDelta {
        orders: vec![(order(20, 2), false)],
        lines: vec![(line(20, 2), false)],
        ..NetDelta::default()
    };
    let mut orphans = OrphanLines::default();
    assert_eq!(
        prepared(&change, &old, &mut orphans, &[]).unwrap(),
        sorted(vec![
            order_row(&order(20, 2), false),
            line_row(&line(20, 1), 2, false),
            line_row(&line(20, 2), 2, false),
        ])
    );
    assert_eq!(orphans.lines(20).unwrap(), vec![line(20, 1)]);
}

/// Orphan lines only: nothing reaches the index. The order then arrives, and the side store's
/// lines and the delta's fold at its customer.
#[test]
fn an_arriving_order_takes_the_orphan_lines() {
    let old = old_index(Vec::new());
    let mut orphans = OrphanLines::default();
    let orphan_lines = NetDelta {
        lines: vec![(line(20, 1), true), (line(20, 2), true)],
        ..NetDelta::default()
    };
    assert_eq!(
        prepared(&orphan_lines, &old, &mut orphans, &[]).unwrap(),
        Vec::new()
    );
    assert_eq!(orphans.lines(20).unwrap(), vec![line(20, 1), line(20, 2)]);

    let arrival = NetDelta {
        orders: vec![(order(20, 2), true)],
        lines: vec![(line(20, 3), true), (line(20, 1), false)],
        ..NetDelta::default()
    };
    assert_eq!(
        prepared(&arrival, &old, &mut orphans, &[]).unwrap(),
        sorted(vec![
            order_row(&order(20, 2), true),
            line_row(&line(20, 2), 2, true),
            line_row(&line(20, 3), 2, true),
        ])
    );
    assert!(orphans.is_empty());
}

#[test]
fn a_net_delta_that_contradicts_the_state_is_rejected() {
    let old = old_lines(&[(line(20, 1), 2)]);
    let twice = NetDelta {
        orders: vec![(order(20, 2), false), (order(20, 2), false)],
        ..NetDelta::default()
    };
    let error = prepared(&twice, &old, &mut OrphanLines::default(), &[]).unwrap_err();
    assert!(error.contains("duplicate Orders deletion"));

    let missing = NetDelta {
        orders: vec![(order(20, 2), false), (order(20, 3), true)],
        lines: vec![(line(20, 9), false)],
        ..NetDelta::default()
    };
    let error = prepared(&missing, &old, &mut OrphanLines::default(), &[]).unwrap_err();
    assert!(error.contains("does not hold"));
}

/// Every column of a line survives the index: `lines_below` returns what `prepare` folded.
#[test]
fn lines_below_returns_the_complete_stored_row() {
    let old = old_lines(&[(line(20, 1), 2), (line(20, 2), 2), (line(21, 1), 2)]);
    assert_eq!(
        lines_below(&old, 2, 20).unwrap(),
        vec![line(20, 1), line(20, 2)]
    );
    assert_eq!(lines_below(&old, 3, 20).unwrap(), Vec::new());
}

/// The side store serializes as packed bytes and reads back the same lines.
#[test]
fn the_side_store_round_trips_through_json() {
    let old = old_index(Vec::new());
    let mut orphans = OrphanLines::default();
    let change = NetDelta {
        lines: vec![(line(20, 1), true), (line(20, 2), true)],
        ..NetDelta::default()
    };
    prepared(&change, &old, &mut orphans, &[]).unwrap();
    let text = serde_json::to_string(&orphans).unwrap();
    let restored: OrphanLines = serde_json::from_str(&text).unwrap();
    assert_eq!(restored.lines(20).unwrap(), vec![line(20, 1), line(20, 2)]);
}
