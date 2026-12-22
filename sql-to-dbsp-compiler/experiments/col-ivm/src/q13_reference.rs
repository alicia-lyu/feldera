//! Tests of `Reference::evaluate_q13`, the oracle of `V13`. It does not depend on either build's
//! circuits.

use super::*;

fn customer(key: i64) -> Customer {
    Customer {
        key,
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64, comment: &str) -> Order {
    Order {
        key,
        customer_key,
        comment: comment.to_owned(),
        ..Order::sample()
    }
}

fn reference(customers: Vec<Customer>, orders: Vec<Order>) -> Reference {
    let mut state = Reference::default();
    for customer in customers {
        state.customers.insert(customer.key, customer);
    }
    for order in orders {
        state.orders.insert(order.key, order);
    }
    state
}

fn row(customer_key: i64, order: Option<(i64, &str)>) -> Q13Row {
    Q13Row {
        customer_key,
        order_key: order.map(|(key, _)| key),
        comment: order.map(|(_, comment)| comment.to_owned()),
    }
}

#[test]
fn a_customer_without_an_order_is_one_padded_row() {
    let state = reference(vec![customer(1)], vec![]);
    assert_eq!(state.evaluate_q13(), BTreeMap::from([(row(1, None), 1)]));
}

#[test]
fn a_customer_has_a_row_for_each_order_and_no_padded_row() {
    let state = reference(
        vec![customer(1), customer(2)],
        vec![order(10, 1, "a"), order(11, 1, "b")],
    );
    assert_eq!(
        state.evaluate_q13(),
        BTreeMap::from([
            (row(1, Some((10, "a"))), 1),
            (row(1, Some((11, "b"))), 1),
            (row(2, None), 1),
        ])
    );
}

#[test]
fn an_order_without_a_customer_changes_nothing() {
    let state = reference(vec![customer(1)], vec![order(10, 2, "a")]);
    assert_eq!(state.evaluate_q13(), BTreeMap::from([(row(1, None), 1)]));
}

#[test]
fn q13_keeps_every_comment() {
    // The residual query drops the comments that match its pattern; the view keeps them.
    let state = reference(
        vec![customer(1)],
        vec![order(10, 1, "special requests"), order(11, 1, "")],
    );
    assert_eq!(state.evaluate_q13().len(), 2);
}
