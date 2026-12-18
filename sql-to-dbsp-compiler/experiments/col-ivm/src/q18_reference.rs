//! Tests of `Reference::evaluate_q18`, the oracle of `V18`. It does not depend on either build's
//! circuits.

use super::*;

fn customer(key: i64, name: &str) -> Customer {
    Customer {
        key,
        name: name.to_owned(),
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64, total_price_cents: i64) -> Order {
    Order {
        key,
        customer_key,
        total_price_cents,
        date: "1996-01-02".to_owned(),
        ..Order::sample()
    }
}

fn line(order_key: i64, number: i32, quantity_hundredths: i64) -> Line {
    Line {
        order_key,
        number,
        quantity_hundredths,
        ..Line::sample()
    }
}

fn reference(orders: Vec<Order>, lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    state.customers.insert(1, customer(1, "Customer#000000001"));
    for order in orders {
        state.orders.insert(order.key, order);
    }
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    state
}

#[test]
fn an_order_is_one_row_with_the_sum_of_its_quantities_twice() {
    let state = reference(
        vec![order(7, 1, 12_345)],
        vec![line(7, 1, 500), line(7, 2, 1_250)],
    );
    let expected = Q18Row {
        customer_key: 1,
        customer_name: "Customer#000000001".to_owned(),
        order_key: 7,
        order_date: "1996-01-02".to_owned(),
        total_price_cents: 12_345,
        sum_quantity_hundredths: 1_750,
        order_quantity_hundredths: 1_750,
    };
    assert_eq!(state.evaluate_q18(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn each_order_has_its_own_sum() {
    let state = reference(
        vec![order(7, 1, 100), order(8, 1, 200)],
        vec![line(7, 1, 300), line(8, 1, 400), line(8, 2, 500)],
    );
    let sums: Vec<_> = state
        .evaluate_q18()
        .keys()
        .map(|row| (row.order_key, row.sum_quantity_hundredths))
        .collect();
    assert_eq!(sums, [(7, 300), (8, 900)]);
}

#[test]
fn an_order_with_no_lines_and_lines_with_no_order_yield_nothing() {
    let lonely_order = reference(vec![order(7, 1, 100)], vec![]);
    assert!(lonely_order.evaluate_q18().is_empty());
    let orphan_line = reference(vec![], vec![line(8, 1, 100)]);
    assert!(orphan_line.evaluate_q18().is_empty());
}

#[test]
fn an_order_with_no_customer_yields_nothing() {
    let state = reference(vec![order(7, 2, 100)], vec![line(7, 1, 100)]);
    assert!(state.evaluate_q18().is_empty());
}

#[test]
fn q18_has_no_quantity_threshold() {
    // The residual query keeps the orders whose sum exceeds 300 and takes the top 100.
    let state = reference(vec![order(7, 1, 100)], vec![line(7, 1, 1)]);
    assert_eq!(state.evaluate_q18().len(), 1);
}
