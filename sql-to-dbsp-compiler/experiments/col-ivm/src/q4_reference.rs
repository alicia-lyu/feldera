//! Tests of `Reference::evaluate_q4`, the oracle of `V4`. It does not depend on either
//! build's circuits.

use super::*;

fn order(key: i64, priority: &str) -> Order {
    Order {
        key,
        priority: priority.to_owned(),
        date: "1996-01-02".to_owned(),
        ..Order::sample()
    }
}

/// A line committed before it was received.
fn late_line(order_key: i64, number: i32) -> Line {
    Line {
        order_key,
        number,
        commit_date: "1996-02-12".to_owned(),
        receipt_date: "1996-03-22".to_owned(),
        ..Line::sample()
    }
}

/// A line received on the day it was committed, or before it.
fn on_time_line(order_key: i64, number: i32) -> Line {
    Line {
        commit_date: "1996-03-22".to_owned(),
        ..late_line(order_key, number)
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
fn an_order_with_a_late_line_is_included_with_its_date_and_priority() {
    let state = reference(vec![order(7, "1-URGENT")], vec![late_line(7, 1)]);
    let expected = Q4Row {
        order_key: 7,
        order_date: "1996-01-02".to_owned(),
        order_priority: "1-URGENT".to_owned(),
    };
    assert_eq!(state.evaluate_q4(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn an_order_with_many_late_lines_is_one_row() {
    let state = reference(
        vec![order(7, "1-URGENT")],
        vec![late_line(7, 1), late_line(7, 2), late_line(7, 3)],
    );
    assert_eq!(state.evaluate_q4().into_values().collect::<Vec<_>>(), [1]);
}

#[test]
fn a_line_that_is_not_late_does_not_count() {
    let on_the_day = reference(vec![order(7, "A")], vec![on_time_line(7, 1)]);
    assert!(on_the_day.evaluate_q4().is_empty());
    let mixed = reference(
        vec![order(7, "A")],
        vec![on_time_line(7, 1), late_line(7, 2)],
    );
    assert_eq!(mixed.evaluate_q4().len(), 1);
}

#[test]
fn an_order_with_no_lines_and_lines_with_no_order_yield_nothing() {
    let lonely_order = reference(vec![order(7, "A")], vec![]);
    assert!(lonely_order.evaluate_q4().is_empty());
    let orphan_line = reference(vec![], vec![late_line(8, 1)]);
    assert!(orphan_line.evaluate_q4().is_empty());
}

#[test]
fn q4_ignores_customers() {
    let mut state = reference(vec![order(7, "A")], vec![late_line(7, 1)]);
    let without_customers = state.evaluate_q4();
    state.customers.insert(1, Customer::sample());
    assert_eq!(state.evaluate_q4(), without_customers);
}
