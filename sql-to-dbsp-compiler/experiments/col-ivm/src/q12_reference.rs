//! Tests of `Reference::evaluate_q12`, the oracle of `V12`. It does not depend on either
//! build's circuits.

use super::*;

fn order(key: i64, priority: &str) -> Order {
    Order {
        key,
        priority: priority.to_owned(),
        ..Order::sample()
    }
}

/// A line that passes Q12's predicate: it ships before it is committed, and is committed
/// before it is received.
fn passing_line(order_key: i64, number: i32) -> Line {
    Line {
        order_key,
        number,
        ship_date: "1996-01-20".to_owned(),
        commit_date: "1996-02-12".to_owned(),
        receipt_date: "1996-03-22".to_owned(),
        ship_mode: "MAIL".to_owned(),
        ..Line::sample()
    }
}

fn reference(orders: Vec<Order>, lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    for order in orders {
        state.orders.insert(order.key, order);
    }
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    state
}

#[test]
fn a_passing_line_is_included_with_its_orders_columns() {
    let state = reference(vec![order(7, "1-URGENT")], vec![passing_line(7, 2)]);
    let expected = Q12Row {
        order_key: 7,
        line_number: 2,
        order_priority: "1-URGENT".to_owned(),
        ship_mode: "MAIL".to_owned(),
        receipt_date: "1996-03-22".to_owned(),
    };
    assert_eq!(state.evaluate_q12(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn a_line_that_fails_the_predicate_is_excluded() {
    let shipped_after_commit = Line {
        ship_date: "1996-02-13".to_owned(),
        ..passing_line(7, 1)
    };
    let committed_after_receipt = Line {
        commit_date: "1996-03-23".to_owned(),
        ..passing_line(7, 2)
    };
    let shipped_on_commit_date = Line {
        ship_date: "1996-02-12".to_owned(),
        ..passing_line(7, 3)
    };
    let state = reference(
        vec![order(7, "1-URGENT")],
        vec![
            shipped_after_commit,
            committed_after_receipt,
            shipped_on_commit_date,
            passing_line(7, 4),
        ],
    );
    let rows: Vec<_> = state.evaluate_q12().into_keys().collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].line_number, 4);
}

#[test]
fn an_order_with_no_lines_and_lines_with_no_order_yield_nothing() {
    let lonely_order = reference(vec![order(7, "1-URGENT")], vec![]);
    assert!(lonely_order.evaluate_q12().is_empty());
    let orphan_line = reference(vec![], vec![passing_line(8, 1)]);
    assert!(orphan_line.evaluate_q12().is_empty());
}

#[test]
fn q12_ignores_customers() {
    let mut state = reference(vec![order(7, "1-URGENT")], vec![passing_line(7, 1)]);
    let without_customers = state.evaluate_q12();
    state.customers.insert(1, Customer::sample());
    assert_eq!(state.evaluate_q12(), without_customers);
}
