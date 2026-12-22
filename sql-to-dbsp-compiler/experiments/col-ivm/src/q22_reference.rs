//! Tests of `Reference::evaluate_q22`, the oracle of `V22`. It does not depend on either build's
//! circuits.

use super::*;

fn customer(key: i64, phone: &str, balance_cents: i64) -> Customer {
    Customer {
        key,
        phone: phone.to_owned(),
        balance_cents,
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64) -> Order {
    Order {
        key,
        customer_key,
        date: "1996-01-02".to_owned(),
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

#[test]
fn a_customer_without_an_order_is_a_row_with_its_phone_and_balance() {
    let state = reference(vec![customer(1, "13-555-0100", 4_200)], vec![]);
    let expected = Q22Row {
        customer_key: 1,
        phone: "13-555-0100".to_owned(),
        balance_cents: 4_200,
    };
    assert_eq!(state.evaluate_q22(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn a_customer_with_one_order_or_several_is_excluded() {
    let state = reference(
        vec![
            customer(1, "13-555-0100", 100),
            customer(2, "14-555-0200", 200),
            customer(3, "15-555-0300", 300),
        ],
        vec![order(10, 1), order(20, 2), order(21, 2)],
    );
    let keys: Vec<_> = state
        .evaluate_q22()
        .keys()
        .map(|row| row.customer_key)
        .collect();
    assert_eq!(keys, [3]);
}

#[test]
fn an_order_without_a_customer_changes_nothing() {
    let state = reference(vec![customer(1, "13-555-0100", 100)], vec![order(10, 2)]);
    let keys: Vec<_> = state
        .evaluate_q22()
        .keys()
        .map(|row| row.customer_key)
        .collect();
    assert_eq!(keys, [1]);
}

#[test]
fn q22_has_no_country_code_or_balance_filter() {
    // The residual query keeps the country codes it names and the balances above the average.
    let state = reference(
        vec![
            customer(1, "99-555-0100", -5),
            customer(2, "13-555-0100", 0),
        ],
        vec![],
    );
    assert_eq!(state.evaluate_q22().len(), 2);
}
